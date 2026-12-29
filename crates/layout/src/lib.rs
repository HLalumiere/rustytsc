//! Converts the local Wayland output arrangement into the monitor layout sent to an
//! RDP server (TS_MONITOR_DEF plus TS_MONITOR_ATTRIBUTES, MS-RDPBCGR 2.2.1.3.6/2.2.1.3.9).
//!
//! Wayland puts outputs in a *logical* coordinate space, where each output's size is
//! its physical pixel size divided by its scale. RDP wants *physical* pixels for every
//! monitor in a single desktop space, with the primary monitor's top-left corner at
//! (0,0). With mixed scales you can't just multiply logical positions by a scale, so
//! [`build`] places each output to the right of (or below) every output that comes
//! before it logically, which guarantees no overlaps. On an axis where nothing comes
//! before an output, it keeps its offset from the neighbour it touches: top, bottom
//! and centre alignment are exact in pixels, and other offsets are scaled. A smaller
//! monitor that is bottom-aligned or centred next to a larger one therefore stays that
//! way, so the pointer crosses between screens at the same place as it does locally.

use std::collections::BTreeMap;

/// RDP allows at most 16 monitors.
pub const MAX_MONITORS: usize = 16;
/// Largest desktop dimension accepted by Windows servers.
pub const MAX_DESKTOP_DIM: i32 = 32766;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Orientation {
    #[default]
    Landscape = 0,
    Portrait = 90,
    LandscapeFlipped = 180,
    PortraitFlipped = 270,
}

impl Orientation {
    /// From a `wl_output.transform` value (flipped variants map to their rotation).
    pub fn from_wl_transform(t: u32) -> Self {
        match t % 4 {
            1 => Self::Portrait,
            2 => Self::LandscapeFlipped,
            3 => Self::PortraitFlipped,
            _ => Self::Landscape,
        }
    }

    /// True for 90° and 270°, where width and height swap.
    fn is_rotated(self) -> bool {
        matches!(self, Self::Portrait | Self::PortraitFlipped)
    }
}

/// One local output as reported by the compositor.
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    /// Stable ID shown by `mstsc /l` and used in `selectedmonitors`.
    pub id: u32,
    pub name: String,
    /// Logical position (xdg-output / compositor space).
    pub logical_x: i32,
    pub logical_y: i32,
    pub logical_width: i32,
    pub logical_height: i32,
    /// Size in device pixels, after the transform is applied.
    pub pixel_width: i32,
    pub pixel_height: i32,
    /// Effective scale (fractional scaling allowed).
    pub scale: f64,
    /// Physical panel size in millimetres, unrotated, as `wl_output.geometry` reports it. 0 if unknown.
    pub physical_width_mm: u32,
    pub physical_height_mm: u32,
    pub orientation: Orientation,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Mode {
    /// Only the primary output (mstsc default fullscreen).
    #[default]
    Single,
    /// One RDP monitor per output (`use multimon`). An empty selection means all outputs.
    Multimon { selected: Vec<u32> },
    /// One RDP monitor covering the bounding box of the outputs (`span monitors`).
    Span { selected: Vec<u32> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Monitor {
    /// The `Output::id` this monitor is shown on (for span, the outputs are in `Layout::outputs`).
    pub output_id: u32,
    /// Desktop rectangle in physical pixels; `right`/`bottom` are exclusive here
    /// (subtract one when encoding TS_MONITOR_DEF, which is inclusive).
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub primary: bool,
    pub physical_width_mm: u32,
    pub physical_height_mm: u32,
    pub orientation: Orientation,
    /// 100..=500
    pub desktop_scale_factor: u32,
    /// 100, 140 or 180
    pub device_scale_factor: u32,
}

impl Monitor {
    /// Width in pixels (`right` is exclusive).
    pub fn width(&self) -> i32 {
        self.right - self.left
    }

    /// Height in pixels (`bottom` is exclusive).
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

/// Where one local output shows the remote desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputPlacement {
    pub output_id: u32,
    /// Region of the remote desktop (physical pixels, exclusive right/bottom).
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub monitors: Vec<Monitor>,
    /// One entry per output that gets a fullscreen surface.
    pub outputs: Vec<OutputPlacement>,
    /// Bounding box of all monitors.
    pub desktop_left: i32,
    pub desktop_top: i32,
    pub desktop_width: i32,
    pub desktop_height: i32,
}

impl Layout {
    /// The same monitors, all at the scale of the largest one: for RemoteApp where its windows
    /// can't be drawn at each screen's own. Windows draws a window anew at the scale of each
    /// monitor it is on.
    pub fn at_one_scale(mut self) -> Self {
        let big = self.monitors.iter().max_by_key(|m| i64::from(m.right - m.left) * i64::from(m.bottom - m.top));
        if let Some((desktop, device)) = big.map(|m| (m.desktop_scale_factor, m.device_scale_factor)) {
            for m in &mut self.monitors {
                (m.desktop_scale_factor, m.device_scale_factor) = (desktop, device);
            }
        }
        self
    }

    /// Convert desktop coordinates (primary monitor at (0,0), others possibly negative, as
    /// in [`Monitor`] and [`OutputPlacement`]) to framebuffer coordinates, where (0,0) is
    /// the top-left of the desktop bounding box. Remote frames and input use framebuffer
    /// coordinates.
    pub fn to_framebuffer(&self, x: i32, y: i32) -> (i32, i32) {
        (x - self.desktop_left, y - self.desktop_top)
    }

    /// This layout with output `id`'s monitor `width` × `height` (a window showing one
    /// monitor at a time follows its own size so). The monitor keeps the edge facing the
    /// primary monitor (its corner stays at 0,0); monitors beyond the moving edges move
    /// with them, so neighbours still touch. `None` for an unknown id, or when that would
    /// make monitors overlap (some beyond both edges, as in a grid or an L), leave one
    /// that touches no other, or make the desktop too large: [`build`] from the outputs, that one at this size, then.
    pub fn resized(&self, id: u32, width: i32, height: i32) -> Option<Layout> {
        let i = self.monitors.iter().position(|m| m.output_id == id)?;
        let old = self.monitors[i].clone();
        let (width, height) = (width.max(1), height.max(1));
        let (dw, dh) = (width - old.width(), height - old.height());
        // Left of or above the primary: grows towards the far side.
        let (back_x, back_y) = (!old.primary && old.right <= 0, !old.primary && old.bottom <= 0);
        // How far a rectangle (left, top, right, bottom) moves.
        let shift = |l: i32, t: i32, r: i32, b: i32| -> (i32, i32) {
            let x = if back_x { if r <= old.left { -dw } else { 0 } } else if l >= old.right { dw } else { 0 };
            let y = if back_y { if b <= old.top { -dh } else { 0 } } else if t >= old.bottom { dh } else { 0 };
            (x, y)
        };
        let (left, right) = if back_x { (old.right - width, old.right) } else { (old.left, old.left + width) };
        let (top, bottom) = if back_y { (old.bottom - height, old.bottom) } else { (old.top, old.top + height) };
        let mut out = self.clone();
        for (j, m) in out.monitors.iter_mut().enumerate() {
            if j == i {
                (m.left, m.top, m.right, m.bottom) = (left, top, right, bottom);
                continue;
            }
            let (x, y) = shift(m.left, m.top, m.right, m.bottom);
            (m.left, m.top, m.right, m.bottom) = (m.left + x, m.top + y, m.right + x, m.bottom + y);
        }
        for p in &mut out.outputs {
            if p.output_id == id {
                (p.left, p.top, p.right, p.bottom) = (left, top, right, bottom);
                continue;
            }
            let (x, y) = shift(p.left, p.top, p.right, p.bottom);
            (p.left, p.top, p.right, p.bottom) = (p.left + x, p.top + y, p.right + x, p.bottom + y);
        }
        let l = out.monitors.iter().map(|m| m.left).min().unwrap_or(0);
        let t = out.monitors.iter().map(|m| m.top).min().unwrap_or(0);
        let r = out.monitors.iter().map(|m| m.right).max().unwrap_or(0);
        let b = out.monitors.iter().map(|m| m.bottom).max().unwrap_or(0);
        (out.desktop_left, out.desktop_top, out.desktop_width, out.desktop_height) = (l, t, r - l, b - t);
        let fits = out.desktop_width <= MAX_DESKTOP_DIM && out.desktop_height <= MAX_DESKTOP_DIM;
        // A monitor further out moves even if it is another one's neighbour.
        let holds = out.connected() || !self.connected();
        (fits && holds && !out.overlaps()).then_some(out)
    }

    /// Whether every monitor can be reached from every other over shared edges.
    fn connected(&self) -> bool {
        let touch = |a: &Monitor, b: &Monitor| {
            let (across, down) = (a.right.min(b.right) - a.left.max(b.left), a.bottom.min(b.bottom) - a.top.max(b.top));
            (across == 0 && down > 0) || (down == 0 && across > 0)
        };
        let mut left: Vec<&Monitor> = self.monitors.iter().collect();
        let mut reached: Vec<&Monitor> = left.pop().into_iter().collect();
        while let Some(m) = reached.pop() {
            let (near, far) = left.into_iter().partition(|o| touch(m, o));
            left = far;
            reached.extend::<Vec<_>>(near);
        }
        left.is_empty()
    }

    /// Whether two monitors overlap.
    fn overlaps(&self) -> bool {
        let m = &self.monitors;
        m.iter().enumerate().any(|(i, a)| m[i + 1..].iter().any(|b| a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom))
    }

    /// The framebuffer rectangle `(x, y, width, height)` that output `id` shows.
    pub fn framebuffer_rect(&self, id: u32) -> Option<(i32, i32, i32, i32)> {
        let p = self.outputs.iter().find(|p| p.output_id == id)?;
        let (x, y) = self.to_framebuffer(p.left, p.top);
        Some((x, y, p.right - p.left, p.bottom - p.top))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LayoutError {
    #[error("no outputs available")]
    NoOutputs,
    #[error("selected monitor {0} does not exist")]
    UnknownMonitor(u32),
    #[error("too many monitors ({0}, maximum {MAX_MONITORS})")]
    TooManyMonitors(usize),
    #[error("desktop of {0}x{1} exceeds the maximum size")]
    DesktopTooLarge(i32, i32),
    #[error("output {0} has an invalid size")]
    InvalidOutput(u32),
    #[error("output id {0} is used more than once")]
    DuplicateOutput(u32),
}

/// Desktop scale factor in percent, as RDP expects. Rounded and clamped to 100..=500,
/// so scales below 1.0 are sent as 100.
pub fn desktop_scale_factor(scale: f64) -> u32 {
    ((scale * 100.0).round() as i64).clamp(100, 500) as u32
}

/// Device scale factor: only 100, 140 and 180 are valid. Below 1.2 → 100, below 1.6 → 140,
/// otherwise 180.
pub fn device_scale_factor(scale: f64) -> u32 {
    if scale < 1.2 {
        100
    } else if scale < 1.6 {
        140
    } else {
        180
    }
}

/// Valid physical sizes are 10..=10000 mm. Anything else is sent as 0 (unknown).
fn sanitize_mm(w: u32, h: u32, o: Orientation) -> (u32, u32) {
    let ok = |v: u32| (10..=10000).contains(&v);
    if !ok(w) || !ok(h) {
        return (0, 0);
    }
    if o.is_rotated() {
        (h, w)
    } else {
        (w, h)
    }
}

/// Two outputs touch if their logical edges are within one logical pixel.
const TOL: i32 = 1;

/// One axis of an output: logical start/length, pixel length, and the same for the cross axis.
#[derive(Clone, Copy)]
struct Span {
    id: u32,
    start: i32,
    len: i32,
    px: i32,
    cross_start: i32,
    scale: f64,
}

/// Project every output onto one axis: x (`vertical` false) or y (`vertical` true).
fn spans(outputs: &[&Output], vertical: bool) -> Vec<Span> {
    outputs
        .iter()
        .map(|o| {
            let (s, l, p, cs) = if vertical {
                (o.logical_y, o.logical_height, o.pixel_height, o.logical_x)
            } else {
                (o.logical_x, o.logical_width, o.pixel_width, o.logical_y)
            };
            Span { id: o.id, start: s, len: l, px: p, cross_start: cs, scale: o.scale }
        })
        .collect()
}

/// Where `o` starts on this axis when it's aligned to neighbour `n` (placed at `n_pos`).
/// Matching start or end edges, or centres, are kept exactly in pixels even when the
/// scales differ. Any other offset is converted with `n`'s scale.
fn align(n: &Span, n_pos: i32, o: &Span) -> i32 {
    let d_start = o.start - n.start;
    let d_end = (o.start + o.len) - (n.start + n.len);
    if d_start.abs() <= TOL {
        n_pos
    } else if d_end.abs() <= TOL {
        n_pos + n.px - o.px
    } else if (d_start + d_end).abs() <= TOL {
        n_pos + (n.px - o.px) / 2
    } else {
        n_pos + (d_start as f64 * n.scale).round() as i32
    }
}

/// Place one axis. `main` holds that axis for every output and `cross` the other axis.
///
/// * If something lies entirely before `o` on this axis, `o` starts right after the
///   furthest of them. Logically separated outputs therefore never overlap.
/// * Otherwise `o` sits beside a neighbour on the cross axis (one touching it above or
///   below for x, left or right for y) and takes its offset from it via [`align`].
///   Without such a neighbour it starts at 0.
fn place_axis(main: &[Span], cross: &[Span]) -> BTreeMap<u32, i32> {
    let mut order: Vec<&Span> = main.iter().collect();
    order.sort_by_key(|s| (s.start, s.cross_start, s.id));
    let mut pos: BTreeMap<u32, i32> = BTreeMap::new();
    for o in &order {
        let after = order
            .iter()
            .filter(|p| p.id != o.id && p.start + p.len <= o.start + TOL && pos.contains_key(&p.id))
            .map(|p| pos[&p.id] + p.px)
            .max();
        let v = after.unwrap_or_else(|| {
            let oc = cross.iter().find(|c| c.id == o.id).unwrap();
            order
                .iter()
                .filter(|n| n.id != o.id && pos.contains_key(&n.id))
                .filter(|n| {
                    let nc = cross.iter().find(|c| c.id == n.id).unwrap();
                    // touching edges on the cross axis, overlapping on this one
                    let touches = (nc.start + nc.len - oc.start).abs() <= TOL
                        || (oc.start + oc.len - nc.start).abs() <= TOL;
                    let overlaps = n.start < o.start + o.len && o.start < n.start + n.len;
                    touches && overlaps
                })
                .map(|n| align(n, pos[&n.id], o))
                .next()
                .unwrap_or(0)
        });
        pos.insert(o.id, v);
    }
    pos
}

/// Place outputs in physical pixel space (see the module docs). Returns id → (x, y) with
/// the first-placed output near 0; [`build`] shifts so the primary is at (0,0). Output ids
/// must be unique.
fn physical_positions(outputs: &[&Output]) -> BTreeMap<u32, (i32, i32)> {
    let (h, v) = (spans(outputs, false), spans(outputs, true));
    let xs = place_axis(&h, &v);
    let ys = place_axis(&v, &h);
    outputs.iter().map(|o| (o.id, (xs[&o.id], ys[&o.id]))).collect()
}

/// Whether two outputs show some of the same part of the local desktop.
pub fn overlap(a: &Output, b: &Output) -> bool {
    let shared = |a: i32, a_len: i32, b: i32, b_len: i32| (a + a_len).min(b + b_len) - a.max(b) > TOL;
    shared(a.logical_x, a.logical_width, b.logical_x, b.logical_width) && shared(a.logical_y, a.logical_height, b.logical_y, b.logical_height)
}

/// A screen's place in an arrangement made by hand, in logical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Place {
    fn at(self, (x, y): (i32, i32)) -> Self {
        Self { x, y, ..self }
    }

    /// Whether the two share any area (touching edges don't).
    pub fn overlaps(&self, o: &Place) -> bool {
        self.x < o.x + o.width && o.x < self.x + self.width && self.y < o.y + o.height && o.y < self.y + self.height
    }
}

/// Where a screen of `len` may start along the side of another (`start`, `side`), near
/// `wanted`: their starts, centres or ends lined up when close to it, else as wanted,
/// still touching for a good part.
fn along(wanted: i32, len: i32, start: i32, side: i32) -> i32 {
    let close = len.min(side) / 8;
    let lined = [start, start + (side - len) / 2, start + side - len];
    let nearest = lined.into_iter().min_by_key(|l| (l - wanted).abs()).unwrap_or(start);
    if (nearest - wanted).abs() <= close {
        return nearest;
    }
    let touch = len.min(side) / 4;
    wanted.clamp(start - len + touch, start + side - touch)
}

/// Where a screen being dragged shows, and the lines it was brought to ([`snap`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Snapped {
    pub x: i32,
    pub y: i32,
    /// The upright line (its x) and the level one (its y) of another screen that it is on.
    pub upright: Option<i32>,
    pub level: Option<i32>,
}

/// A screen being dragged, at `moved`, brought to the lines of the `others` it is within
/// `close` of: its left edge, centre or right edge to one of theirs, and its top,
/// middle or bottom too, each on its own. (An edge meets an edge, a centre a centre.)
pub fn snap(others: &[Place], moved: Place, close: i32) -> Snapped {
    // How far to move, and the line that brings it to.
    let nearest = |start: i32, len: i32, theirs: &dyn Fn(&Place) -> (i32, i32)| {
        let lines = others.iter().map(theirs).flat_map(|(s, l)| {
            let edges = [s, s + l].into_iter().flat_map(move |line| [(line - start, line), (line - start - len, line)]);
            edges.chain([(s + (l - len) / 2 - start, s + l / 2)])
        });
        lines.filter(|(by, _)| by.abs() <= close).min_by_key(|(by, _)| by.abs())
    };
    let across = nearest(moved.x, moved.width, &|o| (o.x, o.width));
    let down = nearest(moved.y, moved.height, &|o| (o.y, o.height));
    Snapped { x: moved.x + across.map_or(0, |s| s.0), y: moved.y + down.map_or(0, |s| s.0), upright: across.map(|s| s.1), level: down.map(|s| s.1) }
}

/// Whether `a` lies against a side of `b`, sharing some of it.
fn against(a: &Place, b: &Place) -> bool {
    let beside = a.x == b.x + b.width || b.x == a.x + a.width;
    let above = a.y == b.y + b.height || b.y == a.y + a.height;
    (beside && a.y < b.y + b.height && b.y < a.y + a.height) || (above && a.x < b.x + b.width && b.x < a.x + a.width)
}

/// Where a screen dropped at `moved` goes: where it is, if it lies against another there
/// and over none; else against a side of the nearest of the `others`, over none of them.
pub fn settle(others: &[Place], moved: Place) -> (i32, i32) {
    if others.iter().any(|o| against(&moved, o)) && !others.iter().any(|o| o.overlaps(&moved)) {
        return (moved.x, moved.y);
    }
    let spots = others.iter().flat_map(|o| {
        let (x, y) = (along(moved.x, moved.width, o.x, o.width), along(moved.y, moved.height, o.y, o.height));
        [(o.x - moved.width, y), (o.x + o.width, y), (x, o.y - moved.height), (x, o.y + o.height)]
    });
    let far = |&(x, y): &(i32, i32)| i64::from(x - moved.x).pow(2) + i64::from(y - moved.y).pow(2);
    let free = |spot: &(i32, i32)| !others.iter().any(|o| o.overlaps(&moved.at(*spot)));
    spots.filter(free).min_by_key(far).unwrap_or_else(|| beside_all(others, moved))
}

/// The next place for the screen `moved` in a direction (`dx`, `dy`: one is -1 or 1, the
/// other 0), for moving it by the arrow keys: against a side of another, lined up with
/// it. `None` when there is none further that way.
pub fn step(others: &[Place], moved: Place, (dx, dy): (i32, i32)) -> Option<(i32, i32)> {
    let lined = |start: i32, side: i32, len: i32| [start, start + (side - len) / 2, start + side - len];
    let spots = others.iter().flat_map(|o| {
        let down = lined(o.y, o.height, moved.height).into_iter().flat_map(|y| [(o.x - moved.width, y), (o.x + o.width, y)]);
        let across = lined(o.x, o.width, moved.width).into_iter().flat_map(|x| [(x, o.y - moved.height), (x, o.y + o.height)]);
        down.chain(across)
    });
    let ahead = |&(x, y): &(i32, i32)| i64::from((x - moved.x) * dx + (y - moved.y) * dy);
    let aside = |&(x, y): &(i32, i32)| i64::from(((x - moved.x) * dy).abs() + ((y - moved.y) * dx).abs());
    spots.filter(|s| ahead(s) > 0 && !others.iter().any(|o| o.overlaps(&moved.at(*s)))).min_by_key(|s| ahead(s) + 2 * aside(s))
}

/// Right of every other screen, its top at the first one's.
fn beside_all(others: &[Place], moved: Place) -> (i32, i32) {
    match others.iter().map(|o| o.x + o.width).max() {
        Some(x) => (x, others[0].y),
        None => (moved.x, moved.y),
    }
}

/// `outputs` without those that show what another of them shows (mirrored displays, or
/// partly over each other): no two remote monitors may overlap, and a window on the one
/// kept shows on both. The output `primary` is kept, then the first ones.
fn without_mirrors(outputs: Vec<&Output>, primary: u32) -> Vec<&Output> {
    let mut kept: Vec<&Output> = Vec::new();
    let (first, rest): (Vec<&Output>, Vec<&Output>) = outputs.iter().partition(|o| o.id == primary);
    for o in first.into_iter().chain(rest) {
        if !kept.iter().any(|k| overlap(k, o)) {
            kept.push(o);
        }
    }
    outputs.into_iter().filter(|o| kept.iter().any(|k| k.id == o.id)).collect()
}

/// Build the RDP layout.
///
/// `primary` is the output the user treats as primary (Wayland has no such concept,
/// so the caller chooses, e.g. from config or the output under the pointer). If the
/// primary output isn't in the selection, the first selected ID is used, as mstsc does.
///
/// Errors: no outputs, a zero or negative size, a duplicate id, a selected id that doesn't
/// exist, more than [`MAX_MONITORS`], or a desktop wider or taller than [`MAX_DESKTOP_DIM`].
/// Monitors never overlap in the result: of outputs that do (mirrored displays), one gets
/// the monitor.
pub fn build(outputs: &[Output], primary: u32, mode: &Mode) -> Result<Layout, LayoutError> {
    if outputs.is_empty() {
        return Err(LayoutError::NoOutputs);
    }
    for (i, o) in outputs.iter().enumerate() {
        if o.pixel_width <= 0 || o.pixel_height <= 0 || o.logical_width <= 0 || o.logical_height <= 0 {
            return Err(LayoutError::InvalidOutput(o.id));
        }
        // Placement is keyed by id; duplicates would silently merge two outputs.
        if outputs[..i].iter().any(|p| p.id == o.id) {
            return Err(LayoutError::DuplicateOutput(o.id));
        }
    }
    let find = |id: u32| outputs.iter().find(|o| o.id == id).ok_or(LayoutError::UnknownMonitor(id));

    let selected: Vec<&Output> = match mode {
        Mode::Single => vec![find(primary).unwrap_or(&outputs[0])],
        Mode::Multimon { selected } | Mode::Span { selected } => {
            if selected.is_empty() {
                outputs.iter().collect()
            } else {
                let mut v = Vec::new();
                for id in selected {
                    let o = find(*id)?;
                    if !v.iter().any(|x: &&Output| x.id == o.id) {
                        v.push(o);
                    }
                }
                v
            }
        }
    };
    let primary_id = if selected.iter().any(|o| o.id == primary) {
        primary
    } else {
        selected[0].id
    };
    let selected = without_mirrors(selected, primary_id);
    if selected.len() > MAX_MONITORS {
        return Err(LayoutError::TooManyMonitors(selected.len()));
    }

    let pos = physical_positions(&selected);
    let (px, py) = pos[&primary_id];

    let mut placements: Vec<OutputPlacement> = selected
        .iter()
        .map(|o| {
            let (x, y) = pos[&o.id];
            OutputPlacement {
                output_id: o.id,
                left: x - px,
                top: y - py,
                right: x - px + o.pixel_width,
                bottom: y - py + o.pixel_height,
            }
        })
        .collect();
    // Primary first, then reading order: stable and predictable for the server.
    placements.sort_by_key(|p| (p.output_id != primary_id, p.top, p.left));

    let bl = placements.iter().map(|p| p.left).min().unwrap();
    let bt = placements.iter().map(|p| p.top).min().unwrap();
    let br = placements.iter().map(|p| p.right).max().unwrap();
    let bb = placements.iter().map(|p| p.bottom).max().unwrap();
    let (dw, dh) = (br - bl, bb - bt);
    if dw > MAX_DESKTOP_DIM || dh > MAX_DESKTOP_DIM {
        return Err(LayoutError::DesktopTooLarge(dw, dh));
    }

    let monitor_for = |p: &OutputPlacement| {
        let o = selected.iter().find(|o| o.id == p.output_id).unwrap();
        let (mm_w, mm_h) = sanitize_mm(o.physical_width_mm, o.physical_height_mm, o.orientation);
        Monitor {
            output_id: o.id,
            left: p.left,
            top: p.top,
            right: p.right,
            bottom: p.bottom,
            primary: o.id == primary_id,
            physical_width_mm: mm_w,
            physical_height_mm: mm_h,
            orientation: o.orientation,
            desktop_scale_factor: desktop_scale_factor(o.scale),
            device_scale_factor: device_scale_factor(o.scale),
        }
    };

    let monitors = match mode {
        Mode::Span { .. } => {
            // One monitor at the origin covering everything; shift placements to match.
            let mut m = monitor_for(&placements[0]);
            m.left = 0;
            m.top = 0;
            m.right = dw;
            m.bottom = dh;
            m.primary = true;
            m.physical_width_mm = 0;
            m.physical_height_mm = 0;
            for p in &mut placements {
                p.left -= bl;
                p.right -= bl;
                p.top -= bt;
                p.bottom -= bt;
            }
            return Ok(Layout {
                monitors: vec![m],
                outputs: placements,
                desktop_left: 0,
                desktop_top: 0,
                desktop_width: dw,
                desktop_height: dh,
            });
        }
        _ => placements.iter().map(monitor_for).collect(),
    };

    Ok(Layout {
        monitors,
        outputs: placements,
        desktop_left: bl,
        desktop_top: bt,
        desktop_width: dw,
        desktop_height: dh,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Monitors from `(id, left, top, right, bottom, primary)`, each on its output.
    fn layout_of(ms: &[(u32, i32, i32, i32, i32, bool)]) -> Layout {
        let monitors: Vec<Monitor> = ms
            .iter()
            .map(|&(id, l, t, r, b, primary)| Monitor {
                output_id: id,
                left: l,
                top: t,
                right: r,
                bottom: b,
                primary,
                physical_width_mm: 0,
                physical_height_mm: 0,
                orientation: Orientation::Landscape,
                desktop_scale_factor: 100,
                device_scale_factor: 100,
            })
            .collect();
        let outputs = monitors.iter().map(|m| OutputPlacement { output_id: m.output_id, left: m.left, top: m.top, right: m.right, bottom: m.bottom }).collect();
        let l = monitors.iter().map(|m| m.left).min().unwrap();
        let t = monitors.iter().map(|m| m.top).min().unwrap();
        let r = monitors.iter().map(|m| m.right).max().unwrap();
        let b = monitors.iter().map(|m| m.bottom).max().unwrap();
        Layout { monitors, outputs, desktop_left: l, desktop_top: t, desktop_width: r - l, desktop_height: b - t }
    }

    fn monitor_rects(l: &Layout) -> Vec<(i32, i32, i32, i32)> {
        l.monitors.iter().map(|m| (m.left, m.top, m.right, m.bottom)).collect()
    }

    #[test]
    fn a_dropped_screen_goes_beside_the_nearest_one() {
        let p = |x, y, width, height| Place { x, y, width, height };
        let main = p(0, 0, 2560, 1440);
        // Nearly at its right, tops nearly level: against it, level.
        assert_eq!(settle(&[main], p(2500, 60, 1920, 1080)), (2560, 0));
        // Dropped over it, to the left, low: against its left side, their bottoms level.
        assert_eq!(settle(&[main], p(-1700, 380, 1920, 1080)), (-1920, 360));
        // Above, and off to a side: stays there as wanted, touching.
        assert_eq!(settle(&[main], p(900, -1000, 1920, 1080)), (900, -1080));
        // The place is taken: never over another screen.
        let second = p(2560, 0, 1920, 1080);
        let (x, y) = settle(&[main, second], p(2700, 100, 1920, 1080));
        assert!(![main, second].iter().any(|o| o.overlaps(&p(x, y, 1920, 1080))), "{x},{y}");
        assert_eq!(settle(&[], p(5, 6, 10, 10)), (5, 6));
    }

    #[test]
    fn a_dragged_screen_snaps_to_edges_and_centres() {
        let p = |x, y, width, height| Place { x, y, width, height };
        let main = p(0, 0, 2560, 1440);
        let at = |x, y| {
            let s = snap(&[main], p(x, y, 1920, 1080), 50);
            (s.x, s.y, s.upright, s.level)
        };
        // Against its right side: tops, middles, bottoms level.
        assert_eq!(at(2530, -20), (2560, 0, Some(2560), Some(0)));
        assert_eq!(at(2590, 200), (2560, 180, Some(2560), Some(720)));
        assert_eq!(at(2560, 340), (2560, 360, Some(2560), Some(1440)));
        // Above it: left edges, centres, right edges.
        assert_eq!(at(30, -1100), (0, -1080, Some(0), Some(0)));
        assert_eq!(at(300, -1050), (320, -1080, Some(1280), Some(0)));
        assert_eq!(at(610, -1080), (640, -1080, Some(2560), Some(0)));
        // Not near any line: where the pointer has it.
        assert_eq!(at(3000, 90), (3000, 90, None, None));
        // Dropped where it showed, it stays, lined up with the neighbour or not.
        for spot in [(2560, 180), (320, -1080), (2560, 101)] {
            assert_eq!(settle(&[main], p(spot.0, spot.1, 1920, 1080)), spot);
        }
    }

    #[test]
    fn the_arrow_keys_take_a_screen_around_the_others() {
        let p = |x, y, width, height| Place { x, y, width, height };
        let main = p(0, 0, 1000, 1000);
        let at = |(x, y)| p(x, y, 1000, 1000);
        let right = at((1000, 0));
        assert_eq!(step(&[main], right, (1, 0)), None, "nothing further right");
        assert_eq!(step(&[main], right, (-1, 0)).map(|s| s.0 < 1000), Some(true));
        let above = step(&[main], right, (0, -1)).unwrap();
        assert!(above.1 < 0 && !main.overlaps(&at(above)));
        // Left as often as it goes: past the other screen, to its left side.
        let mut here = right;
        while let Some(next) = step(&[main], here, (-1, 0)) {
            here = at(next);
        }
        assert_eq!(here.x, -1000);
    }

    #[test]
    fn one_monitor_resized() {
        // The primary 2560x1440, a 1920x1080 on its right.
        let l = layout_of(&[(0, 0, 0, 2560, 1440, true), (1, 2560, 174, 4480, 1254, false)]);
        let a = l.resized(0, 1600, 900).unwrap();
        assert_eq!(monitor_rects(&a), vec![(0, 0, 1600, 900), (1600, 174, 3520, 1254)]);
        assert_eq!((a.desktop_left, a.desktop_top, a.desktop_width, a.desktop_height), (0, 0, 3520, 1254));
        assert_eq!(a.framebuffer_rect(1), Some((1600, 174, 1920, 1080)));
        let b = l.resized(1, 1000, 800).unwrap();
        assert_eq!(monitor_rects(&b), vec![(0, 0, 2560, 1440), (2560, 174, 3560, 974)]);
        assert_eq!(l.resized(7, 100, 100), None);
        // Left of the primary, with another beyond: it grows leftwards, pushing that one.
        let l = layout_of(&[(0, 0, 0, 1920, 1080, true), (1, -1920, 0, 0, 1080, false), (2, -3840, 0, -1920, 1080, false)]);
        let c = l.resized(1, 1000, 700).unwrap();
        assert_eq!(monitor_rects(&c), vec![(0, 0, 1920, 1080), (-1000, 0, 0, 700), (-2920, 0, -1000, 1080)]);
        assert_eq!((c.desktop_left, c.desktop_width), (-2920, 4840));
        // Stacked: the one below moves down.
        let l = layout_of(&[(0, 0, 0, 1920, 1080, true), (1, 0, 1080, 1920, 2160, false)]);
        assert_eq!(monitor_rects(&l.resized(0, 1920, 1200).unwrap()), vec![(0, 0, 1920, 1200), (0, 1200, 1920, 2280)]);
        // One above the primary grows past its right edge: the one beside the primary
        // would go with it, and touch neither.
        let beside = layout_of(&[(0, 0, 0, 2560, 1440, true), (1, 2560, 0, 4480, 1080, false), (2, 500, -1080, 2420, 0, false)]);
        assert_eq!(beside.resized(2, 2320, 1080), None);
        assert!(beside.resized(2, 1920, 900).is_some());
        // Too wide for Windows.
        assert_eq!(l.resized(0, MAX_DESKTOP_DIM + 1, 1080), None);
    }

    #[test]
    fn mirrored_outputs_share_one_monitor() {
        let mode = Mode::Multimon { selected: vec![] };
        let ids = |l: &Layout| l.monitors.iter().map(|m| m.output_id).collect::<Vec<_>>();
        // A laptop and a projector showing the same, at sizes of their own.
        let mirrored = [out(0, 0, 0, 1920, 1080, 1.0), out(1, 0, 0, 3840, 2160, 2.0)];
        let l = build(&mirrored, 0, &mode).unwrap();
        assert_eq!((ids(&l), l.outputs.len(), l.desktop_width), (vec![0], 1, 1920));
        assert_eq!(ids(&build(&mirrored, 1, &mode).unwrap()), [1]);
        // With a third screen beside them, which stays where it is.
        let three = [mirrored[0].clone(), mirrored[1].clone(), out(2, 1920, 0, 1280, 1024, 1.0)];
        let l = build(&three, 2, &mode).unwrap();
        assert_eq!(monitor_rects(&l), [(0, 0, 1280, 1024), (-1920, 0, 0, 1080)]);
        assert_eq!(ids(&l), [2, 0]);
        // One partly over another.
        let partly = [out(0, 0, 0, 1920, 1080, 1.0), out(1, 960, 0, 1920, 1080, 1.0)];
        assert_eq!(ids(&build(&partly, 0, &mode).unwrap()), [0]);
        assert_eq!(build(&partly, 0, &Mode::Span { selected: vec![] }).unwrap().desktop_width, 1920);
        // Chosen alone, each is itself.
        assert_eq!(ids(&build(&mirrored, 0, &Mode::Multimon { selected: vec![1] }).unwrap()), [1]);
        // Whatever the arrangement, no monitors overlap.
        let mut seed = 1u32;
        let mut next = |n: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            ((seed >> 16) % n) as i32
        };
        for _ in 0..2000 {
            let outs: Vec<Output> = (0..4).map(|id| out(id, next(6) * 480, next(6) * 270, 480 * (1 + next(4)), 270 * (1 + next(4)), 1.0)).collect();
            assert_no_overlap(&build(&outs, 0, &mode).unwrap());
        }
    }

    #[test]
    fn resizing_with_neighbours_on_two_sides_rebuilds() {
        // An L: a monitor right of the primary and a laptop centred below it. Shrunk, the
        // two would move into each other; a 2x2 grid likewise.
        let l_shape = vec![out(0, 0, 0, 2560, 1440, 1.0), out(1, 2560, 0, 1920, 1080, 1.0), out(2, 320, 1440, 1920, 1200, 1.0)];
        let grid = vec![out(0, 0, 0, 1920, 1080, 1.0), out(1, 1920, 0, 1920, 1080, 1.0), out(2, 0, 1080, 1920, 1080, 1.0), out(3, 1920, 1080, 1920, 1080, 1.0)];
        for o in [l_shape, grid] {
            let mode = Mode::Multimon { selected: vec![] };
            let l = build(&o, 0, &mode).unwrap();
            assert_eq!(l.resized(0, 1600, 900), None);
            // Built again with the primary at that size instead.
            let mut o = o.clone();
            (o[0].pixel_width, o[0].pixel_height) = (1600, 900);
            let l = build(&o, 0, &mode).unwrap();
            assert_no_overlap(&l);
            assert_eq!(monitor_rects(&l)[0], (0, 0, 1600, 900));
        }
    }

    fn out(id: u32, lx: i32, ly: i32, pw: i32, ph: i32, scale: f64) -> Output {
        Output {
            id,
            name: format!("OUT-{id}"),
            logical_x: lx,
            logical_y: ly,
            logical_width: (pw as f64 / scale).round() as i32,
            logical_height: (ph as f64 / scale).round() as i32,
            pixel_width: pw,
            pixel_height: ph,
            scale,
            physical_width_mm: 600,
            physical_height_mm: 340,
            orientation: Orientation::Landscape,
        }
    }

    fn rects(l: &Layout) -> Vec<(u32, i32, i32, i32, i32)> {
        l.outputs.iter().map(|p| (p.output_id, p.left, p.top, p.right, p.bottom)).collect()
    }

    fn assert_no_overlap(l: &Layout) {
        for (i, a) in l.outputs.iter().enumerate() {
            for b in &l.outputs[i + 1..] {
                let overlap = a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
                assert!(!overlap, "{a:?} overlaps {b:?}");
            }
        }
    }

    #[test]
    fn single_uses_primary_only() {
        let o = [out(0, 0, 0, 1920, 1080, 1.0), out(1, 1920, 0, 1920, 1080, 1.0)];
        let l = build(&o, 1, &Mode::Single).unwrap();
        assert_eq!(rects(&l), vec![(1, 0, 0, 1920, 1080)]);
        assert!(l.monitors[0].primary);
    }

    #[test]
    fn side_by_side_same_scale() {
        let o = [out(0, 0, 0, 1920, 1080, 1.0), out(1, 1920, 0, 2560, 1440, 1.0)];
        let l = build(&o, 0, &Mode::Multimon { selected: vec![] }).unwrap();
        assert_eq!(rects(&l), vec![(0, 0, 0, 1920, 1080), (1, 1920, 0, 4480, 1440)]);
        assert_eq!((l.desktop_width, l.desktop_height), (4480, 1440));
    }

    #[test]
    fn primary_on_the_right_gives_negative_coords() {
        let o = [out(0, 0, 0, 1920, 1080, 1.0), out(1, 1920, 0, 1920, 1080, 1.0)];
        let l = build(&o, 1, &Mode::Multimon { selected: vec![] }).unwrap();
        assert_eq!(rects(&l), vec![(1, 0, 0, 1920, 1080), (0, -1920, 0, 0, 1080)]);
        assert_eq!(l.desktop_left, -1920);
    }

    #[test]
    fn mixed_fractional_scales_stay_contiguous() {
        // 4K at 1.5 (logical 2560x1440) next to a 1080p at 1.0.
        let o = [out(0, 0, 0, 3840, 2160, 1.5), out(1, 2560, 0, 1920, 1080, 1.0)];
        let l = build(&o, 0, &Mode::Multimon { selected: vec![] }).unwrap();
        assert_eq!(rects(&l), vec![(0, 0, 0, 3840, 2160), (1, 3840, 0, 5760, 1080)]);
        assert_eq!(l.monitors[0].desktop_scale_factor, 150);
        assert_eq!(l.monitors[0].device_scale_factor, 140);
        assert_eq!(l.monitors[1].desktop_scale_factor, 100);
        assert_no_overlap(&l);
        // RemoteApp: the same places, at the largest one's scale.
        let one = l.clone().at_one_scale();
        assert_eq!(rects(&one), rects(&l));
        assert!(one.monitors.iter().all(|m| (m.desktop_scale_factor, m.device_scale_factor) == (150, 140)));
    }

    #[test]
    fn framebuffer_coordinates_start_at_bounding_box() {
        // Primary on the right: the left monitor has negative desktop coordinates but
        // starts at framebuffer x = 0.
        let o = [out(0, 0, 360, 1920, 1080, 1.0), out(1, 1920, 0, 2560, 1440, 1.0)];
        let l = build(&o, 1, &Mode::Multimon { selected: vec![] }).unwrap();
        assert_eq!((l.desktop_left, l.desktop_top), (-1920, 0));
        assert_eq!(l.framebuffer_rect(0), Some((0, 360, 1920, 1080)));
        assert_eq!(l.framebuffer_rect(1), Some((1920, 0, 2560, 1440)));
        assert_eq!(l.to_framebuffer(-1, 400), (1919, 400));
        assert_eq!(l.framebuffer_rect(9), None);
    }

    #[test]
    fn duplicate_ids_are_rejected() {
        let o = [out(0, 0, 0, 1920, 1080, 1.0), out(0, 1920, 0, 1920, 1080, 1.0)];
        assert_eq!(build(&o, 0, &Mode::Multimon { selected: vec![] }), Err(LayoutError::DuplicateOutput(0)));
    }

    #[test]
    fn bottom_aligned_mixed_scales() {
        // 4K at 150% (logical 2560x1440), 1080p at 100% bottom-aligned on its right.
        let o = [out(0, 0, 0, 3840, 2160, 1.5), out(1, 2560, 360, 1920, 1080, 1.0)];
        let l = build(&o, 0, &Mode::Multimon { selected: vec![] }).unwrap();
        assert_eq!(rects(&l), vec![(0, 0, 0, 3840, 2160), (1, 3840, 1080, 5760, 2160)]);
    }

    #[test]
    fn centred_smaller_monitor() {
        let o = [out(0, 0, 0, 2560, 1440, 1.0), out(1, 2560, 180, 1920, 1080, 1.0)];
        let l = build(&o, 0, &Mode::Multimon { selected: vec![] }).unwrap();
        assert_eq!(rects(&l), vec![(0, 0, 0, 2560, 1440), (1, 2560, 180, 4480, 1260)]);
    }

    #[test]
    fn laptop_centred_below_monitor() {
        // Laptop 1920x1200 at 125% (logical 1536x960) centred under a 1440p monitor.
        let o = [out(0, 0, 0, 2560, 1440, 1.0), out(1, 512, 1440, 1920, 1200, 1.25)];
        let l = build(&o, 0, &Mode::Multimon { selected: vec![] }).unwrap();
        assert_eq!(rects(&l), vec![(0, 0, 0, 2560, 1440), (1, 320, 1440, 2240, 2640)]);
    }

    #[test]
    fn arbitrary_offset_uses_neighbour_scale() {
        // 200 logical px down beside a 200% monitor is 400 of its pixels.
        let o = [out(0, 0, 0, 3840, 2160, 2.0), out(1, 1920, 200, 1920, 1080, 1.0)];
        let l = build(&o, 0, &Mode::Multimon { selected: vec![] }).unwrap();
        assert_eq!(rects(&l), vec![(0, 0, 0, 3840, 2160), (1, 3840, 400, 5760, 1480)]);
        assert_no_overlap(&l);
    }

    #[test]
    fn bottom_aligned_left_of_taller_primary() {
        let o = [out(0, 0, 360, 1920, 1080, 1.0), out(1, 1920, 0, 2560, 1440, 1.0)];
        let l = build(&o, 1, &Mode::Multimon { selected: vec![] }).unwrap();
        assert_eq!(rects(&l), vec![(1, 0, 0, 2560, 1440), (0, -1920, 360, 0, 1440)]);
    }

    #[test]
    fn random_layouts_never_overlap() {
        // Small LCG so the test is deterministic and needs no extra crates.
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rnd = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) % n) as i32
        };
        let sizes = [(1920, 1080), (2560, 1440), (3840, 2160), (1080, 1920), (1920, 1200), (3440, 1440)];
        let scales = [1.0, 1.25, 1.5, 1.75, 2.0];
        let mut checked = 0;
        for _ in 0..4000 {
            let n = 2 + rnd(3) as u32;
            let mut outs: Vec<Output> = Vec::new();
            for id in 0..n {
                let (pw, ph) = sizes[rnd(sizes.len() as u64) as usize];
                let s = scales[rnd(scales.len() as u64) as usize];
                let mut o = out(id, rnd(6000) - 1000, rnd(4000) - 1000, pw, ph, s);
                // Snap next to an existing output half the time (the common case).
                if let (Some(prev), true) = (outs.last(), rnd(2) == 0) {
                    o.logical_x = prev.logical_x + prev.logical_width;
                    o.logical_y = prev.logical_y + rnd(prev.logical_height as u64) - o.logical_height / 2;
                }
                outs.push(o);
            }
            let logical_overlap = outs.iter().enumerate().any(|(i, a)| {
                outs[i + 1..].iter().any(|b| {
                    a.logical_x < b.logical_x + b.logical_width
                        && b.logical_x < a.logical_x + a.logical_width
                        && a.logical_y < b.logical_y + b.logical_height
                        && b.logical_y < a.logical_y + a.logical_height
                })
            });
            if logical_overlap {
                continue;
            }
            match build(&outs, 0, &Mode::Multimon { selected: vec![] }) {
                Ok(l) => {
                    assert_no_overlap(&l);
                    let p = l.monitors.iter().find(|m| m.primary).unwrap();
                    assert_eq!((p.left, p.top), (0, 0));
                    checked += 1;
                }
                Err(LayoutError::DesktopTooLarge(..)) => {}
                Err(e) => panic!("{e:?} for {outs:?}"),
            }
        }
        assert!(checked > 1000, "only {checked} layouts checked");
    }

    #[test]
    fn stacked_and_grid() {
        let o = [
            out(0, 0, 0, 1920, 1080, 1.0),
            out(1, 1920, 0, 1920, 1080, 1.0),
            out(2, 0, 1080, 1920, 1080, 1.0),
            out(3, 1920, 1080, 1920, 1080, 1.0),
        ];
        let l = build(&o, 0, &Mode::Multimon { selected: vec![] }).unwrap();
        assert_eq!(
            rects(&l),
            vec![
                (0, 0, 0, 1920, 1080),
                (1, 1920, 0, 3840, 1080),
                (2, 0, 1080, 1920, 2160),
                (3, 1920, 1080, 3840, 2160)
            ]
        );
    }

    #[test]
    fn gap_and_offset_never_overlap() {
        let o = [
            out(0, 0, 200, 2560, 1440, 1.25),
            out(1, 2100, 0, 1080, 1920, 1.0),
            out(2, -1500, 900, 3000, 2000, 2.0),
        ];
        let l = build(&o, 0, &Mode::Multimon { selected: vec![] }).unwrap();
        assert_no_overlap(&l);
        let p = l.monitors.iter().find(|m| m.primary).unwrap();
        assert_eq!((p.left, p.top), (0, 0));
    }

    #[test]
    fn selected_monitors_subset_and_primary_fallback() {
        let o = [
            out(0, 0, 0, 1920, 1080, 1.0),
            out(1, 1920, 0, 1920, 1080, 1.0),
            out(2, 3840, 0, 1920, 1080, 1.0),
        ];
        let l = build(&o, 0, &Mode::Multimon { selected: vec![2, 1] }).unwrap();
        // primary 0 isn't selected, so the first selected ID (2) becomes primary
        assert_eq!(rects(&l), vec![(2, 0, 0, 1920, 1080), (1, -1920, 0, 0, 1080)]);
        assert!(matches!(
            build(&o, 0, &Mode::Multimon { selected: vec![7] }),
            Err(LayoutError::UnknownMonitor(7))
        ));
    }

    #[test]
    fn span_is_one_monitor_over_bounding_box() {
        let o = [out(0, 0, 0, 1920, 1080, 1.0), out(1, 1920, 0, 1920, 1080, 1.0)];
        let l = build(&o, 1, &Mode::Span { selected: vec![] }).unwrap();
        assert_eq!(l.monitors.len(), 1);
        let m = &l.monitors[0];
        assert_eq!((m.left, m.top, m.right, m.bottom), (0, 0, 3840, 1080));
        assert_eq!(rects(&l), vec![(1, 1920, 0, 3840, 1080), (0, 0, 0, 1920, 1080)]);
    }

    #[test]
    fn portrait_swaps_mm_and_bad_mm_is_zeroed() {
        let mut a = out(0, 0, 0, 1080, 1920, 1.0);
        a.orientation = Orientation::from_wl_transform(1);
        let mut b = out(1, 1080, 0, 1920, 1080, 1.0);
        b.physical_width_mm = 1;
        let l = build(&[a, b], 0, &Mode::Multimon { selected: vec![] }).unwrap();
        assert_eq!(l.monitors[0].orientation, Orientation::Portrait);
        assert_eq!((l.monitors[0].physical_width_mm, l.monitors[0].physical_height_mm), (340, 600));
        assert_eq!((l.monitors[1].physical_width_mm, l.monitors[1].physical_height_mm), (0, 0));
    }

    #[test]
    fn limits() {
        let many: Vec<_> = (0..17).map(|i| out(i, i as i32 * 100, 0, 100, 100, 1.0)).collect();
        assert!(matches!(
            build(&many, 0, &Mode::Multimon { selected: vec![] }),
            Err(LayoutError::TooManyMonitors(17))
        ));
        assert_eq!(build(&[], 0, &Mode::Single), Err(LayoutError::NoOutputs));
        assert_eq!(device_scale_factor(2.0), 180);
        assert_eq!(desktop_scale_factor(0.5), 100);
    }
}
