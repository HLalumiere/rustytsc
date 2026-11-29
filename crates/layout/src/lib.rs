//! Converts the local Wayland output arrangement into the monitor layout sent to an
//! RDP server (TS_MONITOR_DEF plus TS_MONITOR_ATTRIBUTES, MS-RDPBCGR 2.2.1.3.6/2.2.1.3.9).
//!
//! Wayland puts outputs in a *logical* coordinate space, where each output's size is
//! its physical pixel size divided by its scale. RDP wants *physical* pixels for every
//! monitor in a single desktop space, with the primary monitor's top-left corner at
//! (0,0). With mixed scales you can't just multiply logical positions by a scale, so
//! [`build`] places each output to the right of (or below) every output that comes
//! before it logically. That guarantees no overlaps and keeps simple side-by-side or
//! stacked setups contiguous.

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
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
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
}

/// Desktop scale factor in percent, as RDP expects (100..=500).
pub fn desktop_scale_factor(scale: f64) -> u32 {
    ((scale * 100.0).round() as i64).clamp(100, 500) as u32
}

/// Device scale factor: only 100, 140 and 180 are valid.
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

/// Place outputs in physical pixel space (see the module docs). Returns id → (x, y).
fn physical_positions(outputs: &[&Output]) -> BTreeMap<u32, (i32, i32)> {
    // Two outputs touch if their logical rectangles share an edge within one logical pixel.
    const TOL: i32 = 1;
    let mut by_x: Vec<&Output> = outputs.to_vec();
    by_x.sort_by_key(|o| (o.logical_x, o.logical_y, o.id));
    let mut xs: BTreeMap<u32, i32> = BTreeMap::new();
    for o in &by_x {
        let x = by_x
            .iter()
            .filter(|p| p.id != o.id && p.logical_x + p.logical_width <= o.logical_x + TOL)
            .map(|p| xs.get(&p.id).copied().unwrap_or(0) + p.pixel_width)
            .max()
            .unwrap_or(0);
        xs.insert(o.id, x);
    }
    let mut by_y: Vec<&Output> = outputs.to_vec();
    by_y.sort_by_key(|o| (o.logical_y, o.logical_x, o.id));
    let mut ys: BTreeMap<u32, i32> = BTreeMap::new();
    for o in &by_y {
        let y = by_y
            .iter()
            .filter(|p| p.id != o.id && p.logical_y + p.logical_height <= o.logical_y + TOL)
            .map(|p| ys.get(&p.id).copied().unwrap_or(0) + p.pixel_height)
            .max()
            .unwrap_or(0);
        ys.insert(o.id, y);
    }
    outputs.iter().map(|o| (o.id, (xs[&o.id], ys[&o.id]))).collect()
}

/// Build the RDP layout.
///
/// `primary` is the output the user treats as primary (Wayland has no such concept,
/// so the caller chooses, e.g. from config or the output under the pointer). If the
/// primary output isn't in the selection, the first selected ID is used, as mstsc does.
pub fn build(outputs: &[Output], primary: u32, mode: &Mode) -> Result<Layout, LayoutError> {
    if outputs.is_empty() {
        return Err(LayoutError::NoOutputs);
    }
    for o in outputs {
        if o.pixel_width <= 0 || o.pixel_height <= 0 || o.logical_width <= 0 || o.logical_height <= 0 {
            return Err(LayoutError::InvalidOutput(o.id));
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
    if selected.len() > MAX_MONITORS {
        return Err(LayoutError::TooManyMonitors(selected.len()));
    }
    let primary_id = if selected.iter().any(|o| o.id == primary) {
        primary
    } else {
        selected[0].id
    };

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
