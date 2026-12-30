//! RemoteApp: each remote window the server shows becomes a Wayland window of its own,
//! drawn from the graphics surface the server maps to it (MS-RDPEGFX "map surface to
//! window"). Top-level windows are undecorated xdg toplevels, since remote windows draw
//! their own frames; popups (menus, tooltips, drop-downs) are subsurfaces of a top-level
//! window, placed where they are relative to it on the remote desktop, since Wayland
//! lets no client place a toplevel (moved to stay on the screen: see `fit`).
//!
//! The remote desktop's coordinates stay the server's: input on a window goes to its
//! remote position plus the pointer's place in it.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use freerdp::{RailCommand, RailEvent, RailSession, RailWindow};
use remote::Rect;
use smithay_client_toolkit::compositor::FrameCallbackData;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::LoopHandle;
use smithay_client_toolkit::reexports::csd_frame::WindowState;
use smithay_client_toolkit::reexports::protocols::xdg::shell::client::xdg_toplevel::ResizeEdge;
use smithay_client_toolkit::seat::pointer::{CursorIcon, PointerEvent, PointerEventKind, BTN_LEFT};
use smithay_client_toolkit::shell::xdg::window::{Window, WindowConfigure, WindowDecorations};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::SlotPool;
use wayland_client::protocol::{wl_output::WlOutput, wl_shm, wl_subsurface::WlSubsurface, wl_surface::WlSurface};
use wayland_client::QueueHandle;
use wayland_protocols::wp::fractional_scale::v1::client::wp_fractional_scale_v1::WpFractionalScaleV1;
use wayland_protocols::wp::viewporter::client::wp_viewport::WpViewport;
use wayland_protocols::xdg::dialog::v1::client::{xdg_dialog_v1::XdgDialogV1, xdg_wm_dialog_v1::XdgWmDialogV1};

wayland_client::delegate_noop!(App: ignore XdgWmDialogV1);
wayland_client::delegate_noop!(App: ignore XdgDialogV1);

use super::programs::{self, Programs};
use super::App;
use crate::render::Target;

mod aside;
mod fit;

/// Win32 window styles that decide how a window is shown.
const WS_POPUP: u32 = 0x8000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_DISABLED: u32 = 0x0800_0000;
const WS_CAPTION: u32 = 0x00C0_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
/// `SW_HIDE`; `SW_MINIMIZE` is 2 (shown, but minimized).
const SW_HIDE: u32 = 0;
const SW_MINIMIZE: u32 = 2;
/// `SC_CLOSE`: the window's close command.
const SC_CLOSE: u16 = 0xF060;
/// `SC_RESTORE`: back from minimized or maximized.
const SC_RESTORE: u16 = 0xF120;
/// `SC_MAXIMIZE`.
const SC_MAXIMIZE: u16 = 0xF030;
/// `SW_MAXIMIZE`.
const SW_MAXIMIZE: u32 = 3;

/// Where Windows puts minimized windows.
const PARKED: (i32, i32) = (-32000, -32000);

/// Whether a window told of at `offset` is parked: there, or off by its invisible borders.
fn is_parked(offset: (i32, i32)) -> bool {
    const BORDERS: u32 = 100;
    offset.0.abs_diff(PARKED.0) <= BORDERS && offset.1.abs_diff(PARKED.1) <= BORDERS
}

/// What we know of one remote window: its fields merged over every order so far.
#[derive(Default)]
pub(crate) struct Remote {
    owner: u32,
    /// The program it is of, as the server names it, once asked.
    application: Option<freerdp::RailApplication>,
    style: u32,
    ex_style: u32,
    show: u32,
    title: String,
    offset: (i32, i32),
    /// Minimized, and not told of as back in a place of its own since.
    parked: bool,
    size: (u32, u32),
    /// The smallest and largest size it can be resized to (from the server's MinMax).
    min_max: Option<((u32, u32), (u32, u32))>,
    /// Its invisible resize borders (left, top, right, bottom): Windows takes a window
    /// rectangle we send as including them, while window orders leave them out.
    margins: Option<Borders>,
    /// Those at the other scales it was at (in percent).
    other_margins: HashMap<u32, Borders>,
    /// Remote pixels per local logical pixel of its picture: the scale of the monitor
    /// Windows has it on, once Windows has drawn it at that. 0: not known ([`Rail::scale_of`]).
    scale: f64,
    /// On its way to a monitor of another scale.
    crossing: Option<Crossing>,
    /// The scale of the monitor it is on, which it doesn't follow (a program with one size).
    kept: Option<f64>,
    /// An Office dialog ([`Remote::sizes_by_hand`]): its size at 100 %, which we keep it at.
    natural: Option<(f64, f64)>,
    /// One seen to get taller by its monitor's scale with each move ([`stretched`]).
    stretches: bool,
    /// It got taller by that with the focus ([`grew`]), or came back too short ([`unstretched`]):
    /// the server's active window then, and how often with that one.
    sent_back: Option<(Option<u32>, u8)>,
    /// The server's move loop for it runs, since then.
    in_loop: Option<std::time::Instant>,
    /// Its Wayland window, while shown.
    local: Option<Local>,
    /// Popups: the size it was last drawn at (a menu opening again shows what it held
    /// then, before the server draws anew).
    drawn_size: Option<(u32, u32)>,
    /// Its icons from the server: small, then big.
    icons: [Option<freerdp::RailIcon>; 2],
    /// Windows cloaked it: hidden, whatever its show state.
    cloaked: bool,
    /// When it was last asked back from minimized (see [`Remote::ask_back`]).
    asked_back: Option<std::time::Instant>,
    /// Its toplevel was on screen once: deleted, even hidden first, it may have been the
    /// last.
    was_shown: bool,
    /// When the user last asked it to close.
    asked_to_close: Option<std::time::Instant>,
    /// Dialogs: its place on the server instead of its monitor's corner, out of the way of clicks
    /// on its window (see `aside`).
    aside: Option<(i32, i32)>,
}

/// Invisible borders: left, top, right, bottom.
type Borders = (i16, i16, i16, i16);

/// A window on its way to a monitor of another scale. Windows takes the size sent as it is,
/// tells the new place, and only then sizes the window anew, by the ratio of the scales
/// (100 to 330 ms later with Word): what it tells before that is no answer, and a second move
/// would be taken at the new scale already.
#[derive(Clone, Copy, Debug)]
struct Crossing {
    /// Its size before, and the scale it goes to.
    from: (u32, u32),
    to: f64,
    since: std::time::Instant,
}

/// Whether a window that was `from` large follows a change of scale, `by` times, now that it is
/// `size`: nearer to its size times that than to the one it had. (Rounded, or cut to the
/// screen, it isn't quite the ratio.)
fn follows_scale(from: (u32, u32), size: (u32, u32), by: f64) -> bool {
    let area = |s: (u32, u32)| (f64::from(s.0.max(1)) * f64::from(s.1.max(1))).ln();
    let (grown, asked) = (area(size) - area(from), 2.0 * by.ln());
    (grown - asked).abs() < grown.abs()
}

/// Whether a window sent somewhere to be `asked` large sized itself, now that it is `size`: by
/// more than borders not known make.
fn sizes_itself(asked: (u32, u32), size: (u32, u32)) -> bool {
    let off = |a: u32, b: u32| a.abs_diff(b) > (a / 10).max(32);
    off(asked.0, size.0) || off(asked.1, size.1)
}

/// Whether a window sent as `sent`, borders included, came back `size` with its height times
/// `scale`, as Office's dialogs do on a monitor of a larger scale (645 sent at 125 %, 805 got).
fn stretched(sent: Borders, size: (u32, u32), scale: f64) -> bool {
    let len = |from: i16, to: i16| f64::from((i32::from(to) - i32::from(from)).max(0));
    let (w, h) = (len(sent.0, sent.2), len(sent.1, sent.3));
    let within = |less: f64, most: f64| (-3.0..=most).contains(&less);
    h * (scale - 1.0) > 40.0 && within(h * scale - f64::from(size.1), 33.0) && within(w - f64::from(size.0) + 5.0, 45.0)
}

/// Whether an Office dialog that stretched before, sent as `sent` less that ([`App::rail_send_move`]),
/// came back `size`, just so much shorter: it stretches no more. (Word's do as long as Word is on
/// a monitor of another scale than theirs.)
fn unstretched(sent: Borders, size: (u32, u32), scale: f64) -> bool {
    let h = f64::from((i32::from(sent.3) - i32::from(sent.1)).max(0));
    let less = h / scale - f64::from(size.1);
    h - h / scale > 40.0 && (-3.0..=33.0).contains(&less)
}

/// Whether an Office dialog, `was` large, got taller by its monitor's `scale` and is now `size`,
/// with nothing sent: Word's Find and Replace does so on a monitor of a larger scale each time it
/// becomes the active window or no longer is (360, 452, 567, 709 at 125 %).
fn grew(was: (u32, u32), size: (u32, u32), scale: f64) -> bool {
    let more = f64::from(was.1) * (scale - 1.0);
    // (Its invisible border at the bottom grows with it.)
    more > 8.0 && (-2.0..=8.0).contains(&(f64::from(size.1) - f64::from(was.1) - more)) && (0..=8).contains(&(i64::from(size.0) - i64::from(was.0)))
}

/// Whether an Office dialog sent somewhere as large as it `was` got another size, `size`, from
/// its program: not from borders, `known` or not yet, nor (at a larger `scale`) taller only.
fn resized_itself(was: (u32, u32), size: (u32, u32), known: bool, scale: f64) -> bool {
    let less = if known { 8 } else { 45 };
    let other = |was: u32, now: u32| now > was.saturating_add(8) || now.saturating_add(less) < was;
    other(was.0, size.0) || (scale <= 1.0 && other(was.1, size.1))
}

/// Whether two sizes differ by no more than borders told a little differently make.
fn about_as_large(a: (u32, u32), b: (u32, u32)) -> bool {
    a.0.abs_diff(b.0) <= 8 && a.1.abs_diff(b.1) <= 8
}

/// Whether a window at `offset` is at `at` but for its borders.
fn about_there(offset: (i32, i32), at: (i32, i32)) -> bool {
    offset.0.abs_diff(at.0) <= 16 && offset.1.abs_diff(at.1) <= 16
}

/// The invisible borders at a new scale, from where a window sent to `sent` came to be
/// (`offset`), its borders before being `old`: they grow with the scale, rounded Windows'
/// way. `None` if that doesn't show it.
fn moved_borders(old: Borders, sent: Borders, offset: (i32, i32)) -> Option<Borders> {
    let side = offset.0 - i32::from(sent.0);
    let top = offset.1 - i32::from(sent.1);
    let near = if old.1 == 0 { top == 0 } else { (top - side).abs() <= 1 };
    if !(1..=32).contains(&side) || !near || old.0 == 0 {
        return None;
    }
    let side = side as i16;
    Some((side, top as i16, side, if old.3 == 0 { 0 } else { side }))
}

/// The invisible borders of a window sent to `sent` without them, that came to be at `offset`,
/// `size` large.
fn seen_borders(sent: Borders, offset: (i32, i32), size: (u32, u32)) -> Option<Borders> {
    let m = (
        offset.0 - i32::from(sent.0),
        offset.1 - i32::from(sent.1),
        i32::from(sent.2) - offset.0 - size.0 as i32,
        i32::from(sent.3) - offset.1 - size.1 as i32,
    );
    are_borders(m).then_some((m.0 as i16, m.1 as i16, m.2 as i16, m.3 as i16))
}

/// A scale in percent.
fn percent(scale: f64) -> u32 {
    (scale * 100.0).round() as u32
}

/// The scale of a screen that Windows was told as `percent`. A desktop's scales are whole
/// 120ths, and the percentage is rounded: 167 is five thirds. At 1.67 no window would fit its
/// screen's pixels, nor as large a one its monitor.
fn exact_scale(percent: u32) -> f64 {
    (f64::from(percent) * 1.2).round() / 120.0
}

impl Remote {
    /// Whether it crosses to another scale and Windows has yet to size it anew: for so long
    /// it shows as it did.
    fn crosses(&self) -> bool {
        self.crossing.is_some_and(|c| c.since.elapsed() < AWAIT_SIZE_MAX)
    }

    /// Whether it is a dialog as Office draws them, without a frame of Windows': taken to a
    /// monitor of another scale, its contents follow and its size doesn't, so we size it.
    fn sizes_by_hand(&self) -> bool {
        const WS_THICKFRAME: u32 = 0x0004_0000;
        const WS_SYSMENU: u32 = 0x0008_0000;
        self.owner != 0 && self.style & (WS_POPUP | WS_SYSMENU | WS_CAPTION | WS_THICKFRAME) == WS_POPUP | WS_SYSMENU && !self.is_popup()
    }

    /// The size it is to have at `scale`, being one that we size.
    fn natural_at(&mut self, has: f64, scale: f64) -> (u32, u32) {
        let (w, h) = *self.natural.get_or_insert((f64::from(self.size.0) / has, f64::from(self.size.1) / has));
        let long = |v: f64| (v * scale).round().max(1.0) as u32;
        (long(w), long(h))
    }

    /// It goes from scale `from` to `to`, sent to `sent` last: its invisible borders there.
    fn change_margins(&mut self, from: f64, to: f64, sent: Option<Borders>) {
        let Some(old) = self.margins else { return };
        self.other_margins.insert(percent(from), old);
        self.margins = self.other_margins.get(&percent(to)).copied().or_else(|| moved_borders(old, sent?, self.offset));
    }

    /// Whether its last picture stays: it changes scale, and the size or the picture at the
    /// new one isn't there yet (`drawn`: whether the server drew one at its size).
    fn holds_picture(&self, drawn: impl Fn() -> bool) -> bool {
        let Some(l) = self.local.as_ref().filter(|l| l.mapped && l.resize.is_none() && matches!(l.role, Role::Toplevel(_))) else { return false };
        // Just opened, what it shows may be black still.
        if l.opened_at.elapsed() < AWAIT_SIZE_MAX {
            return false;
        }
        self.crosses() || l.settling.is_some_and(|t| t.elapsed() < AWAIT_SIZE_MAX && !drawn())
    }

    fn merge(&mut self, w: &RailWindow) {
        if let Some(o) = w.owner {
            self.owner = o;
        }
        // Office takes its windows' caption, sizing border and WS_VISIBLE off for a moment,
        // again and again, as it draws its own frame, and that is often the last the server
        // tells for seconds. A window that is hidden says so in its show state, and one
        // shown again comes with WS_VISIBLE. Keep the frame, but always follow WS_DISABLED.
        if let Some((s, ex)) = w.style.filter(|(s, _)| s & WS_VISIBLE != 0 || self.style & WS_VISIBLE == 0) {
            self.style = s;
            self.ex_style = ex;
        } else if let Some((s, _)) = w.style {
            self.style = (self.style & !WS_DISABLED) | (s & WS_DISABLED);
        }
        if let Some(s) = w.show {
            self.show = s;
            self.asked_back = None;
            // Never parked before it was shown again: it isn't waited for later.
            self.parked = s == SW_MINIMIZE || (self.parked && is_parked(self.offset));
        }
        if let Some(t) = &w.title {
            self.title = crate::prompt::title(t);
        }
        // The server's numbers, kept to what Wayland's i32 requests and our sums can
        // take (a size past that would end the connection).
        let max = layout::MAX_DESKTOP_DIM;
        if let Some((x, y)) = w.offset {
            self.offset = (x.clamp(-max, max), y.clamp(-max, max));
            // (Minimized and parked may be told in two orders too.)
            self.parked = is_parked(self.offset) && (self.parked || self.show == SW_MINIMIZE);
        }
        if let Some((width, height)) = w.size {
            self.size = (width.min(max as u32), height.min(max as u32));
        }
    }

    /// Whether to ask the server to restore it, now that the user came to it: it is
    /// minimized there, and wasn't just asked back. (Asked twice, one that comes back
    /// maximized would then lose that too.)
    fn ask_back(&mut self, now: std::time::Instant) -> bool {
        let ask = self.show == SW_MINIMIZE && self.asked_back.is_none_or(|t| now.saturating_duration_since(t) >= AWAIT_SIZE_MAX);
        if ask {
            self.asked_back = Some(now);
        }
        ask
    }

    /// Whether it should be on screen: shown, not cloaked, of some size, not a child
    /// control. (A minimized toplevel stays: its Wayland window is minimized, keeping
    /// its taskbar entry.)
    fn visible(&self, screen: (u32, u32)) -> bool {
        self.show != SW_HIDE && !self.cloaked && !self.is_shadow() && (self.show != SW_MINIMIZE || !self.is_popup()) && self.size.0 > 0 && self.size.1 > 0 && self.style & WS_CHILD == 0 && !self.is_overlay(screen)
    }

    /// Whether it is one of the four strips Office lays round its windows as their
    /// shadow: 8 pixels thick (at 100 % and at 150 %), a layered tool
    /// window with no owner that isn't topmost (menus and tooltips are). RemoteApp loses their
    /// transparency, so they'd show as black bands. The shortest seen is a minimized
    /// window's, 8x44.
    fn is_shadow(&self) -> bool {
        const THICK: u32 = 8;
        const WS_EX_TOPMOST: u32 = 0x0000_0008;
        const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
        const WS_EX_LAYERED: u32 = 0x0008_0000;
        const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
        let kind = self.ex_style & (WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE) == WS_EX_TOOLWINDOW | WS_EX_LAYERED;
        let (thin, long) = (self.size.0.min(self.size.1), self.size.0.max(self.size.1));
        self.owner == 0 && self.is_popup() && kind && thin <= THICK && long >= thin.saturating_mul(4)
    }

    /// Its show state, as far as its place goes with it. Restored, a window is told of as
    /// shown and then, in an order of its own at times, as being back in its place: until
    /// then its size is the small one Windows parks minimized windows at, and it counts as
    /// minimized, or it would be sent to its place at that size.
    fn show_state(&self) -> u32 {
        if self.show != SW_HIDE && !self.is_popup() && self.parked && is_parked(self.offset) { SW_MINIMIZE } else { self.show }
    }

    /// A see-through layer as wide or as tall as a whole screen (`screen`: its monitor's,
    /// see [`overlay_screen`]): Windows' invisible overlays, such as Windows 11's Snap Layouts bar while
    /// a window is dragged. Menus and tooltips are never that big. Without alpha they
    /// would show black or white, so they aren't shown. On a monitor wider than 2560 the
    /// bar is only that wide: there, a topmost layer of no window's, over half the screen's
    /// width, is one too. (Not on others: a tooltip may be that wide on a small one.)
    fn is_overlay(&self, screen: (u32, u32)) -> bool {
        const WS_EX_TOPMOST: u32 = 0x0000_0008;
        const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
        const WS_EX_LAYERED: u32 = 0x0008_0000;
        const BAR: u32 = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED;
        let bar = screen.0 > 2560 && self.owner == 0 && self.ex_style & BAR == BAR && self.size.0 >= screen.0.div_ceil(2);
        self.is_popup() && self.ex_style & WS_EX_LAYERED != 0 && (bar || self.size.0 >= screen.0 || self.size.1 >= screen.1)
    }

    /// Whether it is the Snap Layouts bar of [`Remote::is_overlay`] on a monitor (`monitor`)
    /// told at a scale (`told`): there it is at times as wide as the monitor
    /// counted in the units of 100 %, so narrower than it (1535 on 1920 pixels at 125 %).
    /// It lies along the monitor's top, where a tooltip that wide doesn't.
    fn is_scaled_bar(&self, monitor: Edges, told: f64) -> bool {
        const BAR: u32 = 0x0000_0008 | 0x0000_0080 | 0x0008_0000; // topmost, tool window, layered
        let width = (f64::from((monitor.2 - monitor.0).max(1)) / told.max(1.0)) as u32;
        self.is_popup() && self.owner == 0 && self.ex_style & BAR == BAR && self.offset.1 == monitor.1 && self.size.0 + 1 >= width
    }

    /// Whether it has a sizing border (`WS_THICKFRAME`) and isn't maximized.
    fn resizable(&self) -> bool {
        const WS_THICKFRAME: u32 = 0x0004_0000;
        self.style & WS_THICKFRAME != 0 && self.show != SW_MAXIMIZE
    }

    /// Whether the desktop may size its Wayland window (maximize it, tile it): one with a
    /// sizing border and a maximize button, on GNOME (`gnome`). Any other is held at the
    /// remote window's size, by its smallest and largest size.
    fn sized_by_desktop(&self, gnome: bool) -> bool {
        const WS_THICKFRAME: u32 = 0x0004_0000;
        const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
        gnome && self.style & WS_THICKFRAME != 0 && self.style & WS_MAXIMIZEBOX != 0 && !self.is_popup()
    }

    /// A popup without a caption (menus, tooltips, drop-downs) goes on top of another
    /// window; everything else (main windows, dialogs) is a toplevel. A captionless
    /// window with a sizing border that can take focus draws its own frame: a main
    /// window (Chromium, Electron) or a dialog (the common Save As, owned and untitled).
    /// So is an unowned one marked as an app window, and one with a system menu: Office's
    /// dialogs (Word's Font) come without their caption and WS_VISIBLE at first (see
    /// `merge`), and the server may never tell the rest.
    fn is_popup(&self) -> bool {
        is_popup_style(self.style, self.ex_style, self.owner)
    }
}

fn is_popup_style(style: u32, ex_style: u32, owner: u32) -> bool {
    const WS_THICKFRAME: u32 = 0x0004_0000;
    const WS_SYSMENU: u32 = 0x0008_0000;
    const WS_EX_APPWINDOW: u32 = 0x0004_0000;
    const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
    const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
    // (With a border it is `WS_POPUPWINDOW`, which programs make their drop-downs with.)
    let framed = style & WS_THICKFRAME != 0 || style & (WS_SYSMENU | WS_CAPTION) == WS_SYSMENU;
    let main = owner == 0 && ex_style & WS_EX_APPWINDOW != 0;
    let dialog = framed && ex_style & (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) == 0;
    style & WS_POPUP != 0 && style & WS_CAPTION != WS_CAPTION && !main && !dialog
}

/// A rectangle by its edges: left, top, right, bottom.
type Edges = (i32, i32, i32, i32);

/// The monitor under the middle of a remote window at `offset`, of `size`.
fn monitor_at(monitors: &[Edges], offset: (i32, i32), size: (u32, u32)) -> Option<Edges> {
    let mid = (offset.0 + (size.0 / 2) as i32, offset.1 + (size.1 / 2) as i32);
    monitors.iter().find(|m| (m.0..m.2).contains(&mid.0) && (m.1..m.3).contains(&mid.1)).copied()
}

/// The screen a window at `offset`, of `size`, is measured against as an overlay: its
/// monitor, else `smallest` (the smallest monitor's size, or the desktop's).
fn overlay_screen(monitors: &[Edges], offset: (i32, i32), size: (u32, u32), smallest: (u32, u32)) -> (u32, u32) {
    monitor_at(monitors, offset, size).map_or(smallest, |m| ((m.2 - m.0).max(1) as u32, (m.3 - m.1).max(1) as u32))
}

/// The work area for a window maximized locally at `size` (remote pixels): the monitor
/// under the remote window's middle (at `offset`, of `remote_size`), cut to `size` from
/// its top-left corner. The monitor and the area; `None` if no monitor holds it.
fn work_area_for(monitors: &[Edges], offset: (i32, i32), remote_size: (u32, u32), size: (u32, u32)) -> Option<(Edges, Edges)> {
    let m = monitor_at(monitors, offset, remote_size)?;
    let right = (m.0 + size.0 as i32).min(m.2);
    let bottom = (m.1 + size.1 as i32).min(m.3);
    (right > m.0 && bottom > m.1).then_some((m, (m.0, m.1, right, bottom)))
}

/// Whether a work area learnt on a local screen whose remote monitor is `on` goes to
/// remote `monitor`. When the remote desktop covers the local screens (`covers`), only
/// to that screen's own monitor: another screen's bars aren't its.
fn takes_work_area(covers: bool, on: Option<Edges>, monitor: Edges) -> bool {
    !covers || on == Some(monitor)
}

/// A window's surface entered (`entered`) or left screen `output`: update the screens it
/// is on (`outputs`) and its screen (`screen`), the one it was last on alone. A window
/// enters a screen as soon as a pixel touches it, and compositors maximize on the one it
/// mostly covers, so while it straddles two its screen stays; off every screen too.
/// True if its screen changed.
fn on_screens<T: PartialEq + Clone>(outputs: &mut Vec<T>, screen: &mut Option<T>, output: &T, entered: bool) -> bool {
    outputs.retain(|o| o != output);
    if entered {
        outputs.push(output.clone());
    }
    match outputs.as_slice() {
        [only] if screen.as_ref() != Some(only) => {
            *screen = Some(only.clone());
            true
        }
        _ => false,
    }
}

/// Whether a show change takes the window out of maximized. Minimizing doesn't: the
/// window stays maximized underneath and comes back that way.
fn leaves_maximized(from: u32, to: u32) -> bool {
    matches!(from, SW_MAXIMIZE | SW_MINIMIZE) && !matches!(to, SW_MAXIMIZE | SW_MINIMIZE)
}

/// Whether a toplevel going from show state `from` to `to` must be unmaximized locally:
/// it is maximized, or a maximize is asked and not yet confirmed (taken back by the
/// server within one compositor round trip, it would stay maximized otherwise).
fn unmaximize_now(from: u32, to: u32, maximized: bool, maximizing: bool) -> bool {
    leaves_maximized(from, to) && (maximized || maximizing)
}

/// How long a window that is restored keeps its last picture: until the desktop confirms,
/// and then until the server has drawn it at its new size.
const RESTORE_CONFIRMED: Duration = Duration::from_millis(250);
const RESTORE_PAINTED: Duration = Duration::from_millis(150);

/// Whether a window told to be restored `since` a while still keeps its last picture. Drawn
/// before the desktop confirms (`unmaximizing`), it would be small in the corner of the
/// large window, and KDE's animation would show just that, shrinking.
fn keeps_picture(unmaximizing: bool, painted: bool, since: Duration) -> bool {
    if unmaximizing { since < RESTORE_CONFIRMED } else { !painted && since < RESTORE_PAINTED }
}

/// How a window of `logical` size, its picture at `scale` remote pixels to a logical one, is
/// drawn on a screen at `screen` pixels to one: the size in that screen's pixels, and how
/// many times the picture's own. `None`: as it is, where the screen's scale isn't larger.
fn enlarged(logical: (u32, u32), scale: f64, screen: f64) -> Option<((u32, u32), f64)> {
    let by = screen / scale;
    let to = |v: u32| (f64::from(v) * screen).round() as u32;
    (by.is_finite() && by > 1.001).then(|| ((to(logical.0), to(logical.1)), by))
}

/// What the server's word on a window it moves, maximized, to another monitor means
/// (`App::rail_moving_over`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MoveOver {
    /// On its way: nothing of it shows.
    Wait,
    /// Restored: now to be moved and maximized again.
    Again,
    /// It is there, or something else happened: shown as the server has it.
    Over,
}

/// See [`MoveOver`]. `here`: it still is maximized here, on a screen with a monitor of its
/// own; `show`: its show state on the server, told just now or not (`shown`); `there`: it is
/// on that monitor; `again`: it was told to maximize again already.
fn move_over_step(here: bool, show: u32, shown: bool, there: bool, again: bool) -> MoveOver {
    match show {
        _ if !here => MoveOver::Over,
        SW_MINIMIZE | SW_HIDE => MoveOver::Over,
        SW_MAXIMIZE if there || (shown && again) => MoveOver::Over,
        SW_MAXIMIZE => MoveOver::Wait,
        // Restored a second time: by the user.
        _ if shown && again => MoveOver::Over,
        _ if shown => MoveOver::Again,
        _ => MoveOver::Wait,
    }
}

/// Whether a local screen of `logical` size has room on its own remote `monitor` for a window
/// that fills it, at `scale` remote pixels to a logical one. (Not where the screen's scale
/// is below the windows'; a pixel or two are rounding.)
fn has_room(monitor: Edges, logical: (i32, i32), scale: f64) -> bool {
    let need = to_remote((logical.0.max(0) as u32, logical.1.max(0) as u32), scale);
    i64::from(need.0) <= i64::from(monitor.2 - monitor.0) + 2 && i64::from(need.1) <= i64::from(monitor.3 - monitor.1) + 2
}

/// The monitors as Windows is told of them: each at its screen's scale, for Windows to draw
/// the windows on it at. All at one on WSLg, which has no scales but whole ones, and with
/// RUSTYTSC_ONE_SCALE set, to compare.
pub(crate) fn told_scales(layout: layout::Layout) -> layout::Layout {
    if super::caps::is_wslg() || std::env::var_os("RUSTYTSC_ONE_SCALE").is_some() {
        return layout.at_one_scale();
    }
    layout
}

/// How often a maximize the desktop didn't follow is asked again (`refused`).
const MAXIMIZE_AGAIN: u8 = 3;

/// Whether to ask the desktop again to maximize a toplevel with show state `show`, now that
/// a frame of it was shown: it answered with a size and no maximize (`refused`). KWin
/// refuses one held to a single size, and may still have it so: the request counts at once,
/// the commit before it that takes the limits off only once the frame before is ready. A
/// frame shown is after them all. Not without end: some desktops maximize nothing (sway).
fn maximize_again(show: u32, maximizing: bool, refused: bool, left: u8) -> bool {
    show == SW_MAXIMIZE && maximizing && refused && left > 0
}

/// How far a window's buffer may reach past the remote desktop, in remote pixels:
/// Windows keeps windows about its screens (a maximized one overhangs by its borders).
const PAST_DESKTOP: u32 = 256;

/// `size` (remote pixels) kept within `extent` (the remote desktop's size; 0: not
/// known) plus [`PAST_DESKTOP`]. A server may name sizes up to 32766 each way, whose
/// buffers would take gigabytes; input still maps by the real size.
fn cap_size(size: (u32, u32), extent: (u32, u32)) -> (u32, u32) {
    let cap = |s: u32, e: u32| if e == 0 { s } else { s.min(e.saturating_add(PAST_DESKTOP)) };
    (cap(size.0, extent.0), cap(size.1, extent.1))
}

/// The local window's min and max size (logical pixels, at `scale`) that hold it at a
/// remote window's `size`: capped about the remote desktop's `extent` as its buffer and
/// geometry are ([`cap_size`]), so the hints never contradict them.
fn held_local(size: (u32, u32), extent: (u32, u32), scale: f64) -> (u32, u32) {
    to_local(cap_size(size, extent), scale)
}

/// The min and max size (remote pixels) a resize from edge `kind` (`RAIL_WMSZ_*`) holds
/// a remote window at `offset`, of `size`, to: within the server's `min_max` and the
/// screen `area` it may grow into. Remotely every resize moves the right and bottom
/// edges (the window sits at its place), so it may grow to the area's right and bottom,
/// whichever edge is dragged here; Windows draws nothing off-screen, so that part would
/// show white. The dimension not dragged is held at the size, capped about the remote
/// desktop's `extent` as the window's buffer and geometry are ([`cap_size`]).
fn resize_limits(kind: u16, offset: (i32, i32), size: (u32, u32), area: Edges, extent: (u32, u32), min_max: Option<((u32, u32), (u32, u32))>) -> ((u32, u32), (u32, u32)) {
    let size = cap_size(size, extent);
    let (min, max) = min_max.unwrap_or(((1, 1), (u32::MAX, u32::MAX)));
    let room = |v: i32| v.max(1) as u32;
    let horizontal = !matches!(kind, 3 | 6);
    let vertical = !matches!(kind, 1 | 2);
    let max_w = if horizontal { room(area.2 - offset.0) } else { size.0 };
    let max_h = if vertical { room(area.3 - offset.1) } else { size.1 };
    let max_size = (max_w.min(max.0).max(1), max_h.min(max.1).max(1));
    // Never above the size it has: Windows' smallest size counts the invisible borders, so
    // a window at its smallest would grow by them at a click on its edge.
    let min_size = (min.0.min(size.0).clamp(1, max_size.0), min.1.min(size.1).clamp(1, max_size.1));
    (min_size, max_size)
}

/// The size limits the server gave (its MinMax's 16-bit numbers), as [`resize_limits`]
/// takes them. A largest size of 0 or less is a program's "no limit" that didn't fit
/// (0xFFFF comes as -1).
fn size_limits(min: (i16, i16), max: (i16, i16)) -> ((u32, u32), (u32, u32)) {
    let least = |v: i16| v.max(0) as u32;
    let most = |v: i16| if v > 0 { v as u32 } else { u32::MAX };
    ((least(min.0), least(min.1)), (most(max.0), most(max.1)))
}

/// Hold `window` at `size` (logical pixels), or, `free`, let the desktop size it
/// ([`Remote::sized_by_desktop`]). Takes effect with the next commit.
fn hold(window: &Window, free: bool, size: (u32, u32)) {
    let size = (!free).then_some(size);
    window.set_min_size(size);
    window.set_max_size(size);
}

/// How long after a window took a size of the server's a size the compositor gives may
/// still be from before that.
const SIZE_SETTLES: Duration = Duration::from_millis(500);

/// Whether the size a configure gives (`given`, logical pixels) is a new one of the
/// desktop's own choice (tiled, or resized by its shortcuts), for a window at `size`: not
/// the one the last configure gave (`before`), nor one that crossed a size of the
/// server's, taken `since` ago.
fn desktop_sized(given: Option<(u32, u32)>, before: Option<(u32, u32)>, size: (u32, u32), since: Option<Duration>) -> bool {
    given.is_some() && before.is_some() && given != before && given != Some(size) && since.is_none_or(|t| t >= SIZE_SETTLES)
}

/// A size in remote pixels as local logical pixels, at `scale` remote pixels each.
fn to_local(size: (u32, u32), scale: f64) -> (u32, u32) {
    let f = |v: u32| ((f64::from(v) / scale).round() as u32).max(1);
    (f(size.0), f(size.1))
}

/// A size in local logical pixels as remote pixels.
fn to_remote(size: (u32, u32), scale: f64) -> (u32, u32) {
    let f = |v: u32| ((f64::from(v) * scale).round() as u32).max(1);
    (f(size.0), f(size.1))
}

/// A remote offset as a local logical one.
fn offset_to_local(at: (i32, i32), scale: f64) -> (i32, i32) {
    ((f64::from(at.0) / scale).round() as i32, (f64::from(at.1) / scale).round() as i32)
}

/// How a remote window shows locally.
enum Role {
    Toplevel(Window),
    /// A subsurface of the toplevel of remote window `parent`.
    Popup { surface: WlSurface, sub: WlSubsurface, parent: u32 },
}

/// A popup's parts cut off: left, top, right, bottom ([`Local::crop`]).
type Crop = (u32, u32, u32, u32);

/// A remote window's Wayland window.
pub(crate) struct Local {
    /// Its EGL surface; dropped before the role's surface.
    gl: Option<Target>,
    viewport: Option<WpViewport>,
    /// Tells a toplevel its screen's scale, and what it told last (`None`: nothing yet).
    fractional: Option<WpFractionalScaleV1>,
    screen_scale: Option<f64>,
    role: Role,
    /// Shown size in logical pixels (the remote size at scale 1).
    size: (u32, u32),
    configured: bool,
    frame_pending: bool,
    drawn_at: Option<std::time::Instant>,
    /// The state in the last configure.
    state: Option<WindowState>,
    /// It has a new scale since then, and no picture at it yet: the last one stays.
    settling: Option<std::time::Instant>,
    /// The newest size of a drag of its edge, taken with the next frame (see
    /// [`super::waits_for_frame`]), and whether a timer runs for one that doesn't come.
    resizing_to: Option<WindowConfigure>,
    resize_wait: bool,
    /// Its surface changed since it was last drawn.
    dirty: bool,
    /// The compositor is resizing it (the server asked, from the remote frame).
    resize: Option<Resize>,
    /// The corners (right, bottom) the remote picture sits against while its size and
    /// the local one differ: those of the edges the last resize didn't drag.
    anchor: (bool, bool),
    /// A resize was sent to the server, which hasn't answered with a size yet (see
    /// [`Local::awaiting`]).
    awaiting_size: bool,
    /// The rectangle last sent for it, until the server answers, and when.
    sent: Option<(i16, i16, i16, i16)>,
    sent_at: Option<std::time::Instant>,
    /// An Office dialog sent to its place as large as it was: that size.
    moved_as: Option<(u32, u32)>,
    /// The local size last sent during a resize.
    sent_size: Option<(u32, u32)>,
    /// The remote show state last applied (`SW_*`): maximized and minimized windows are
    /// maximized and minimized locally too.
    show: u32,
    /// Times it was sent to its place in a row, without getting there.
    place_tries: u8,
    /// The size its viewport shows it at.
    shown: (u32, u32),
    /// Asked to leave maximized, and the compositor hasn't confirmed: until it does, the
    /// window must stay at the maximized size (a protocol error otherwise).
    unmaximizing: bool,
    /// Asked to maximize, and the compositor hasn't confirmed.
    maximizing: bool,
    /// It answered without: asked again after the next frame, so many times yet
    /// (`maximize_again`).
    refused: bool,
    maximize_left: u8,
    /// Being restored: since when, and the graphics frame it was then (`keeps_picture`).
    restoring: Option<(std::time::Instant, u64)>,
    /// The server moves it, maximized, to its screen's monitor (`rail_move_over`): since when,
    /// and whether it was restored for that and told to maximize again; and how often it was
    /// asked to since it came to that screen.
    moving_over: Option<(std::time::Instant, bool)>,
    moved_over: u8,
    /// It has drawn once (its Wayland window is mapped).
    mapped: bool,
    /// Toplevels: the surface of the one it was tied to (see [`Rail::tie`]).
    tied: Option<WlSurface>,
    modal: Option<XdgDialogV1>,
    /// Its style made it a popup ([`RemoteWindow::is_popup`]) when it was made; it may
    /// still be a toplevel, when there was no toplevel to go on. Made again only when
    /// the style changes, not when a toplevel to go on turns up.
    style_popup: bool,
    /// The title last given the toplevel (it is set again only when it changes).
    title: String,
    /// The app_id it has, one for each program ([`App::rail_name_windows`]).
    app_id: String,
    /// A popup's parts cut off (left, top, right, bottom), as shown: where it leaves its
    /// parent window left or above (see `popup_crop`), and right and bottom to an even
    /// size at 200 % (see `popup_cut`).
    crop: (u32, u32, u32, u32),
    /// The crop the viewport has.
    shown_crop: (u32, u32, u32, u32),
    /// A popup placed (or new) since its parent last drew: a subsurface's position
    /// takes effect with its parent's commit, so the parent draws first (a new one
    /// shown before would show at the parent's corner, over its title bar, and take
    /// the pointer there).
    placed: bool,
    /// Popups: the place in its window that Windows has it at, as last worked out (its
    /// subsurface goes there, moved by `fit`), and the crop it was for.
    position: Option<((i32, i32), Crop)>,
    /// Popups: how far from there it shows, to be on the screen.
    fit: fit::Fit,
    /// Popups: the graphics frame count when it opened, and when (see POPUP_FIRST_WAIT).
    opened_in: u64,
    opened_at: std::time::Instant,
    /// Popups: since when it is black and held back (see POPUP_BLACK_MAX), and whether it
    /// isn't looked at for black any more (see [`popup_settled`], or black for too long).
    black_since: Option<std::time::Instant>,
    painted: bool,
    /// The buffers of the icons given to its Wayland window (`icons::ToplevelIcons`).
    icon_buffers: Vec<smithay_client_toolkit::shm::slot::Buffer>,
    /// Maximized as the compositor last said, and at what size (remote pixels), if it
    /// gave one.
    maximized: bool,
    maximized_size: Option<(u32, u32)>,
    /// The size the last configure gave (logical pixels), and when the window last took a
    /// size of the server's (see [`desktop_sized`]).
    given: Option<(u32, u32)>,
    sized_at: Option<std::time::Instant>,
    /// Toplevels: the local screens it is on, and the one it was last on alone (see
    /// `on_screens`).
    outputs: Vec<WlOutput>,
    screen: Option<WlOutput>,
}

/// A local resize in progress.
struct Resize {
    /// The compositor has sent a resizing configure.
    started: bool,
    /// When it was asked for.
    asked_at: std::time::Instant,
    /// The pointer came back to the window since it started: the compositor let go of it.
    pointer_back: bool,
    /// The size limits (some compositors don't keep to them).
    min: (u32, u32),
    max: (u32, u32),
}

impl Local {
    /// Its picture has `scale` remote pixels to a logical one from now on.
    fn rescale(&mut self, scale: f64) {
        if let Some(t) = self.gl.as_mut() {
            t.set_scale(scale);
            t.damage_all();
        }
        self.sized_at = Some(std::time::Instant::now());
        self.shown = (0, 0);
        self.position = None;
        self.dirty = true;
    }

    /// Maximized, it has the desktop's size, in the pixels of `scale`.
    fn size_maximized(&mut self, scale: f64) {
        if let (SW_MAXIMIZE, Some(given)) = (self.show, self.given) {
            self.size = to_remote(given, scale);
            self.maximized_size = self.maximized.then_some(self.size);
        }
    }

    /// Whether a size sent to the server still waits for its answer: one it doesn't
    /// answer frees the window again after [`AWAIT_SIZE_MAX`].
    fn awaiting(&self) -> bool {
        awaiting(self.awaiting_size, self.sent_at, std::time::Instant::now())
    }

    fn surface(&self) -> &WlSurface {
        match &self.role {
            Role::Toplevel(w) => w.wl_surface(),
            Role::Popup { surface, .. } => surface,
        }
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        if let Some(dialog) = self.modal.take() {
            dialog.destroy();
        }
        self.gl = None;
        if let Some(v) = self.viewport.take() {
            v.destroy();
        }
        if let Some(f) = self.fractional.take() {
            f.destroy();
        }
        if let Role::Popup { surface, sub, .. } = &self.role {
            sub.destroy();
            surface.destroy();
        }
    }
}

/// How long input waits for the server to make its window active. Mostly it takes some
/// 10 ms; the slowest seen, with several Office programs open, was 375.
const ACTIVE_WITHIN: Duration = Duration::from_millis(400);

/// How long input waits after that. A click that comes as Windows is still at it takes the
/// focus away again (seen with Office: 2 to 20 ms later, to no window or the one before).
const SETTLES_AFTER: Duration = Duration::from_millis(50);

/// Input held until the server says that its window is active. Windows does that apart from
/// input: a click sent along with the activation may be there first, and lands on the
/// window that was on top.
pub(super) struct Waits {
    window: u32,
    /// The active window before.
    before: Option<u32>,
    /// The wait is over but for [`SETTLES_AFTER`].
    settles: bool,
    /// A dialog has yet to be out of the way.
    behind: Option<aside::Behind>,
    pub(super) input: Vec<remote::InputEvent>,
}

impl Waits {
    /// Whether the wait is over with `active`: the window, or another that came instead
    /// (a dialog of its program's, which it can't be active before).
    fn over(&self, active: Option<u32>) -> bool {
        active.is_some() && (active == Some(self.window) || active != self.before)
    }

    /// Its window is gone: a click or the wheel meant for it would be one in whatever lies
    /// there on the remote desktop now. Buttons and keys let go are still told.
    fn window_gone(&mut self) {
        use remote::InputEvent as I;
        self.input.retain(|ev| !matches!(ev, I::MouseButton { down: true, .. } | I::RelButton { down: true, .. } | I::Wheel { .. }));
    }
}

/// How long keyboard focus must stay away from our windows before the server hears.
const DEACTIVATE_AFTER: Duration = Duration::from_millis(100);

/// How long no window may be shown, after the last one closed, before the session is
/// logged off (longer in one of the app's: [`LOGOFF_AFTER_SHARED`]); and how long the
/// server then has to end the connection.
const LOGOFF_AFTER: Duration = Duration::from_secs(2);
const LOGOFF_WAIT: Duration = Duration::from_secs(15);
/// The same, in a session the app can start another program in: closing Word and opening
/// Excel a moment later takes no new sign-in. Less than Windows' own 20 s: it disconnects the
/// session then, takes no logoff any more, and keeps it (seen live, 2026-12-29).
const LOGOFF_AFTER_SHARED: Duration = Duration::from_secs(15);
/// Back in what may be the same session, with none of the windows that were on screen: how
/// long one of them, or another, has to come before the program is started again. The
/// server's list is whole by then, so this is only for one that names windows after it;
/// one later still than that would get a second copy.
const START_AGAIN_AFTER: Duration = Duration::from_secs(5);
/// How long before the connection was found broken a window asked to close may have closed
/// without our hearing of it.
const CLOSED_UNHEARD: Duration = Duration::from_secs(30);
/// How many times more LOGOFF_AFTER passes, at most, while a window waits for its first
/// frame: one the server never draws doesn't keep the session.
const FIRST_FRAME_ROUNDS: u32 = 4;
/// How long the session must show a screen that isn't the program's before the user hears:
/// it may only pass through one, as when it logs off, or signs in again after a reconnect.
const OTHER_SCREEN_AFTER: Duration = Duration::from_secs(5);
/// The program and arguments that log the session off: `logoff.exe` in a console host
/// that shows no window.
pub(super) const LOGOFF_COMMAND: (&str, &str) = ("conhost.exe", "--headless logoff.exe");
/// WSLg menus: how long after a menu's first frame a throwaway surface is made under its
/// window, and how long that surface lives. WSLg makes each menu its own Windows window,
/// created under its parent, and tells Windows which window is active (the top one,
/// which Windows then raises) only when a window comes or goes or draws its first frame.
/// The one sent as a menu opens can arrive before Windows shows the menu, which then
/// stays hidden under its window. A surface coming and going makes WSLg send it again,
/// twice; Windows takes 20 to 170 ms to show a menu.
const NUDGE_AFTER: Duration = Duration::from_millis(80);
const NUDGE_HOLD: Duration = Duration::from_millis(170);
/// A menu opening shows first what its window held from the last time it showed. At the
/// size it showed at then, that is its picture; at another (Notepad's Edit menu opens
/// taller, then shrinks), a light band along its bottom: it waits for the server to draw
/// into it, at most this long.
const POPUP_FIRST_WAIT: Duration = Duration::from_millis(150);

/// The xdg edge for a `RAIL_WMSZ_*` resize kind (none for a move or an unknown kind).
fn resize_edge(kind: u16) -> Option<ResizeEdge> {
    Some(match kind {
        1 => ResizeEdge::Left,
        2 => ResizeEdge::Right,
        3 => ResizeEdge::Top,
        4 => ResizeEdge::TopLeft,
        5 => ResizeEdge::TopRight,
        6 => ResizeEdge::Bottom,
        7 => ResizeEdge::BottomLeft,
        8 => ResizeEdge::BottomRight,
        _ => return None,
    })
}

/// Width of the edge band that resizes a window, and how far its corners reach along
/// the edges, in logical pixels.
const EDGE_BAND: f64 = 6.0;
const CORNER_REACH: f64 = 20.0;

/// The resize kind (`RAIL_WMSZ_*`) for a pointer at `pos` on a window of `size`, if it
/// is in the edge band.
fn edge_at(pos: (f64, f64), size: (u32, u32)) -> Option<u16> {
    let (w, h) = (f64::from(size.0), f64::from(size.1));
    let (x, y) = pos;
    let (left, right, top, bottom) = (x < EDGE_BAND, x >= w - EDGE_BAND, y < EDGE_BAND, y >= h - EDGE_BAND);
    if !(left || right || top || bottom) {
        return None;
    }
    // Near a corner along either edge counts as the corner.
    let (l, r) = (x < CORNER_REACH, x >= w - CORNER_REACH);
    let (t, b) = (y < CORNER_REACH, y >= h - CORNER_REACH);
    Some(match () {
        _ if (top && l) || (left && t) => 4,
        _ if (top && r) || (right && t) => 5,
        _ if (bottom && l) || (left && b) => 7,
        _ if (bottom && r) || (right && b) => 8,
        _ if left => 1,
        _ if right => 2,
        _ if top => 3,
        _ => 6,
    })
}

/// The area (left, top, right, bottom) a window at `w` may grow into, resized from
/// edge `kind`: the monitor holding the corner that stays put, then neighbours that
/// line up with it fully (a screen beside it as tall, or one above or below as wide),
/// so no part of the window ends up where no monitor is.
fn resize_area(monitors: &[(i32, i32, i32, i32)], kind: u16, w: (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    let fixed = (if drags_left(kind) { w.2 - 1 } else { w.0 }, if drags_top(kind) { w.3 - 1 } else { w.1 });
    let inside = |m: &(i32, i32, i32, i32), p: (i32, i32)| p.0 >= m.0 && p.0 < m.2 && p.1 >= m.1 && p.1 < m.3;
    let overlap = |m: &(i32, i32, i32, i32)| i64::from((m.2.min(w.2) - m.0.max(w.0)).max(0)) * i64::from((m.3.min(w.3) - m.1.max(w.1)).max(0));
    let Some(mut a) = monitors.iter().find(|m| inside(m, fixed)).or_else(|| monitors.iter().max_by_key(|m| overlap(m))).copied() else {
        return w;
    };
    loop {
        let before = a;
        for m in monitors {
            if m.1 <= a.1 && m.3 >= a.3 {
                if m.2 == a.0 {
                    a.0 = m.0;
                }
                if m.0 == a.2 {
                    a.2 = m.2;
                }
            }
            if m.0 <= a.0 && m.2 >= a.2 {
                if m.3 == a.1 {
                    a.1 = m.1;
                }
                if m.1 == a.3 {
                    a.3 = m.3;
                }
            }
        }
        if a == before {
            return a;
        }
    }
}

/// A toplevel a popup can go on: its id, remote position, surface and local size.
type ParentTop = (u32, (i32, i32), WlSurface, (u32, u32));

/// What to cut off a popup of `size` at `at` from its parent's corner (left, top,
/// right, bottom): the part left of or above the parent, never all of it. On WSLg
/// that part shows white, as a strip down the window's edge; past the right and
/// bottom edges a popup shows whole (its window's geometry keeps WSLg from growing
/// the window to hold it).
fn popup_crop(at: (i32, i32), size: (u32, u32)) -> (u32, u32, u32, u32) {
    let lead = |from: i32, len: u32| -> u32 {
        let lead = (-from).max(0) as u32;
        if lead >= len { 0 } else { lead }
    };
    (lead(at.0, size.0), lead(at.1, size.1), 0, 0)
}

/// What to cut off a popup: where it leaves its parent left or above (`popup_crop`),
/// then a pixel or so more right and bottom so that what is left is a whole number of
/// logical pixels at an integer `scale`. A popup 539 px tall at 200 % would show 270
/// logical pixels tall, 540 on the screen: WSLg leaves the extra row unpainted, a line
/// along the bottom (and the right) of every menu. (Those edges are a menu's transparent
/// shadow margin.)
fn popup_cut(at: (i32, i32), size: (u32, u32), scale: f64) -> (u32, u32, u32, u32) {
    let c = popup_crop(at, size);
    let k = scale.round().max(1.0) as u32;
    if (scale - f64::from(k)).abs() > 1e-6 {
        return c;
    }
    let extra = |len: u32, cut: u32| -> u32 {
        let left = len.saturating_sub(cut);
        if left > k { left % k } else { 0 }
    };
    (c.0, c.1, c.2 + extra(size.0, c.0 + c.2), c.3 + extra(size.1, c.1 + c.3))
}

/// The order to draw (commit) windows in, from (id, is a popup) and the server's z-order
/// (top first): toplevels, then popups, each from the bottom up (windows the z-order
/// doesn't list first). A menu is placed with its window's commit, so it draws after it.
/// (Menus hidden under their window on WSLg are another matter: see NUDGE_AFTER.)
fn draw_order(shown: &[(u32, bool)], z_order: &[u32]) -> Vec<u32> {
    let rank = |id: u32| z_order.iter().position(|&z| z == id).unwrap_or(usize::MAX);
    let mut ids = shown.to_vec();
    ids.sort_by_key(|&(id, popup)| (popup, std::cmp::Reverse(rank(id)), id));
    ids.into_iter().map(|(id, _)| id).collect()
}

/// The rectangle to send for a window of `size` placed at `at`, with its invisible
/// borders (when known), its size cut to the screen `area` it may cover.
fn placed(at: (i32, i32), margins: Option<(i16, i16, i16, i16)>, size: (u32, u32), area: (i32, i32, i32, i32)) -> (i16, i16, i16, i16) {
    let w = i64::from(size.0).min(i64::from(area.2) - i64::from(at.0)).max(1);
    let h = i64::from(size.1).min(i64::from(area.3) - i64::from(at.1)).max(1);
    let c = |v: i64| v.clamp(i64::from(i16::MIN), i64::from(i16::MAX)) as i16;
    let (l, t) = (i64::from(at.0), i64::from(at.1));
    with_margins((c(l), c(t), c(l + w), c(t + h)), margins.unwrap_or_default())
}

/// The pixels a surface of `size` remote ones has on a screen of the same `scale`: that of its
/// logical size, which is whole. 877 pixels at 125 % are 702 logical ones, and those 878 on the
/// screen: a buffer of 877 would be stretched by the compositor, and blurred.
fn screen_pixels(size: (u32, u32), scale: f64) -> (u32, u32) {
    to_remote(to_local(size, scale), scale)
}

/// The part of `area`, from its corner `at`, that a window may cover before Windows makes it
/// `by` times as large there.
fn area_before(at: (i32, i32), area: Edges, by: f64) -> Edges {
    let shrunk = |from: i32, to: i32| from + (f64::from(to - from) / by).floor() as i32;
    (area.0, area.1, shrunk(at.0, area.2), shrunk(at.1, area.3))
}

/// A window rectangle grown by borders (left, top, right, bottom).
fn with_margins(r: (i16, i16, i16, i16), m: (i16, i16, i16, i16)) -> (i16, i16, i16, i16) {
    (r.0.saturating_sub(m.0), r.1.saturating_sub(m.1), r.2.saturating_add(m.2), r.3.saturating_add(m.3))
}

/// Where a window sent to `sent` with borders `m` was to show, and how large.
fn without_margins(sent: Borders, m: Borders) -> ((i32, i32), (u32, u32)) {
    let (left, top) = (i32::from(sent.0) + i32::from(m.0), i32::from(sent.1) + i32::from(m.1));
    let long = |from: i32, to: i16, border: i16| (i32::from(to) - i32::from(border) - from).max(1) as u32;
    ((left, top), (long(left, sent.2, m.2), long(top, sent.3, m.3)))
}

/// Whether resize kind `kind` drags the left edge (left, top-left, bottom-left).
fn drags_left(kind: u16) -> bool {
    matches!(kind, 1 | 4 | 7)
}

/// Whether resize kind `kind` drags the top edge (top, top-left, top-right).
fn drags_top(kind: u16) -> bool {
    (3..=5).contains(&kind)
}

/// During a resize, how long to wait for the server's answer to one size before
/// sending the next anyway.
const LIVE_RESIZE_WAIT: Duration = Duration::from_millis(200);
/// The longest a window waits for the server to answer a size or place sent to it:
/// past that, its local size and show state are handled again.
const AWAIT_SIZE_MAX: Duration = Duration::from_secs(1);
/// How long Windows' move loop runs at least: ended as it starts, it leaves the Snap Layouts bar.
const MOVE_LOOP_MIN: Duration = Duration::from_millis(300);
/// How often in a row a window is sent to its place, in case Windows keeps it elsewhere.
const MAX_PLACE_TRIES: u8 = 3;

/// See [`Local::awaiting`].
fn awaiting(awaiting_size: bool, sent_at: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    awaiting_size && sent_at.is_none_or(|t| now.saturating_duration_since(t) < AWAIT_SIZE_MAX)
}

/// What a window waits for the server to answer ([`Local::awaiting`]), and whether the
/// server's window is that way already.
#[derive(Clone, Copy)]
enum Awaited {
    /// A size (and place) sent.
    Size { done: bool },
    /// A maximize asked for, the desktop having maximized the window here.
    Maximize { done: bool },
}

/// Whether a window order that names its size (`sized`), place (`placed`) or show state
/// (`shown`) answers what the window waits for. Windows tells these one by one: a place
/// alone, as its move loop ends, doesn't answer a new size, nor a size a maximize; taken
/// for a refusal, the window would go back to how it was. (A real refusal is told by the
/// time, [`AWAIT_SIZE_MAX`].)
fn answers(waits: Option<Awaited>, sized: bool, placed: bool, shown: bool) -> bool {
    match waits {
        Some(Awaited::Maximize { done }) => done && (sized || placed || shown),
        Some(Awaited::Size { done: false }) => sized,
        Some(Awaited::Size { done: true }) | None => sized || placed,
    }
}

/// Most remote windows known at a time, well past what a session has: a server that
/// names more has the rest ignored.
const MAX_WINDOWS: usize = 1024;

/// How long a compositor has to start a resize asked of it. The pointer on the window
/// after that shows it didn't: resizing, it keeps the pointer to itself.
const RESIZE_START_MAX: Duration = Duration::from_millis(500);

/// Whether a resize asked for at `asked_at` (`started`: the compositor said so) never
/// began, now that the pointer is on its window.
fn never_started(started: bool, asked_at: std::time::Instant, now: std::time::Instant) -> bool {
    !started && now.saturating_duration_since(asked_at) >= RESIZE_START_MAX
}

/// How long after the pointer comes back to a window being resized its resize ends, if the
/// compositor hasn't said so by then: a last size may still be on its way.
const RESIZE_END_WAIT: Duration = Duration::from_millis(100);

/// Whether a resize is over: the compositor began it (`started`), and says it no longer
/// resizes, or gave the pointer back (all GNOME 50.1 does: its last
/// configure still says resizing).
fn resize_over(started: bool, resizing: bool, pointer_back: bool) -> bool {
    started && (!resizing || pointer_back)
}

/// Where the button went down for a server move or resize loop of `kind`, in window-order
/// coordinates (0,0 is the primary monitor's corner): the server gives `at` relative to the
/// window (at `offset`) for a move, and from the desktop's corner (`origin`) for a resize.
fn loop_point(kind: u16, at: (i16, i16), offset: (i32, i32), origin: (i32, i32)) -> (i32, i32) {
    let from = if kind == RAIL_WMSZ_MOVE { offset } else { origin };
    (from.0 + i32::from(at.0), from.1 + i32::from(at.1))
}

/// How long a popup that came black is held back for its picture: one still black then
/// is black.
const POPUP_BLACK_MAX: Duration = Duration::from_millis(400);
/// How long after a popup opens its pictures are looked at for black: the first one can
/// come before Windows paints it black (Windows 11's Notepad, the first menu opened after
/// a click in its text).
const POPUP_SETTLES: Duration = Duration::from_millis(1000);

/// Whether a popup opened `open` ago, whose picture isn't black (`painted`: drawn by the
/// server since it opened), is past being painted black.
fn popup_settled(painted: bool, open: Duration) -> bool {
    painted && open >= POPUP_SETTLES
}

/// Whether the difference between a rectangle sent and the one that came back (left, top,
/// right, bottom) is a window's invisible borders: a few pixels, the same (to a pixel's
/// rounding) at the left, the right and the bottom, and at the top the same or none; or at
/// the left and the right alone (Office's "Save your changes?").
/// Anything else is the server's own choice (a program's size limits, a console's whole
/// characters).
fn are_borders(m: (i32, i32, i32, i32)) -> bool {
    let near = |v: i32| (v - m.0).abs() <= 1;
    (1..=32).contains(&m.0) && m.2 > 0 && near(m.2) && ((m.3 > 0 && near(m.3) && (m.1 == 0 || near(m.1))) || (m.1 == 0 && m.3 == 0))
}

/// Whether a window can draw now or soon: not one waiting for a frame callback that is
/// [`super::ACK_AFTER`] late (on another workspace, say), as for the desktop's windows.
fn draws_soon(frame_pending: bool, drawn_at: Option<std::time::Instant>, now: std::time::Instant) -> bool {
    !frame_pending || drawn_at.is_some_and(|t| now.saturating_duration_since(t) < super::ACK_AFTER)
}

/// `RAIL_WMSZ_MOVE`: a move, among the MoveSize kinds (1-8 are edges and corners, 10 and
/// 11 a move and a size by the keyboard).
const RAIL_WMSZ_MOVE: u16 = 9;

/// The session's RemoteApp windows.
#[derive(Default)]
pub(crate) struct Rail {
    windows: HashMap<u32, Remote>,
    /// The programs that run in the session.
    pub(super) programs: Programs,
    /// How long after the last window closed the session is logged off.
    logoff_after: Duration,
    /// Counts the times the last window closed, so that only the last one's timer acts.
    closed_round: u32,
    /// The program of the last window that closed, by its number.
    closed_last: Option<u32>,
    /// Several of them are being placed: drawn once all are.
    placing: bool,
    /// The window with keyboard focus here, before redirecting it to a dialog.
    local_focus: Option<u32>,
    /// The window we tell Windows has focus.
    focused: Option<u32>,
    /// The server's active window, as it last reported it (`None`: none of ours).
    server_active: Option<u32>,
    /// The last window it named active, which it may have since left for none of ours.
    named: Option<u32>,
    /// Windows it didn't say are active when asked, until it names another than `named`.
    /// Windows says nothing of one that is active already, nor of one that a dialog keeps
    /// from it: input isn't held for them again.
    silent: HashSet<u32>,
    /// The server was told that focus left, and of no window active since: what it last
    /// said is active may be from before that.
    let_go: bool,
    /// Some window was shown once (the session then ends when the last one goes).
    shown_once: bool,
    /// The last window closed and the session is being logged off (until a window shows
    /// again: a program asking whether to save, say, which holds the logoff up).
    logging_off: bool,
    /// Counts the logoffs started, so that a LOGOFF_WAIT timer acts only on its own.
    logoff_round: u32,
    /// Every window we showed was hidden, not closed, and the session was disconnected
    /// for it (see `rail_last_hidden`).
    backgrounded: bool,
    /// Counts the hides that left no window on screen, so that only the last one's
    /// LOGOFF_AFTER timer acts.
    hidden_round: u32,
    /// The server's windows, top first (its last z-order).
    z_order: Vec<u32>,
    /// Counts the waits for a window to be active (see [`Waits`]).
    waits_round: u32,
    /// The window edge band under the pointer: window and resize kind.
    edge: Option<(u32, u16)>,
    /// When the pointer left our surfaces, until the server is told or it is back.
    left_at: Option<std::time::Instant>,
    /// The mouse buttons went down, and where the server was told so (while one is down).
    pressed: Option<fit::Pressed>,
    /// The window the server moves or sizes by the keyboard (Alt+Space, then Move).
    key_loop: Option<u32>,
    /// The remote desktop's extent (left, top, right, bottom), when it covers several
    /// monitors; else it is the desktop's size from 0,0.
    bounds: Option<(i32, i32, i32, i32)>,
    /// Each remote monitor's rectangle (left, top, right, bottom, right and bottom
    /// exclusive), when the desktop covers several.
    monitors: Vec<(i32, i32, i32, i32)>,
    /// The server's move or resize loop the compositor is doing locally: it ends with a
    /// button release when the local one is over.
    held: Option<Held>,
    /// Presses on disabled windows: swallow the matching releases too, even if a
    /// dialog closed or the pointer moved in the meantime.
    ignored_buttons: HashSet<u32>,
    /// The smallest remote monitor's size, when the desktop covers several.
    screen: Option<(u32, u32)>,
    /// The monitor layout sent, when the remote desktop covers the local screens, and
    /// `selectedmonitors`: it follows them as they change.
    layout: Option<(layout::Layout, super::multi::Selected)>,
    /// Remote pixels per local logical pixel where a window's own isn't known
    /// ([`Rail::scale_of`]): the scale of the largest monitor. 0 until known (1).
    scale: f64,
    /// The work area sent for each monitor (by its rectangle): Windows maximizes windows
    /// to it. Learnt from the compositor's maximized size, the screen less its bars.
    work_areas: HashMap<Edges, Edges>,
    /// While the server sends every window again (after an auto-reconnect): the windows
    /// named since it began. The others are gone ([`Rail::resync_end`]).
    resync: Option<HashSet<u32>>,
    /// The connection was made again and the desktop isn't hooked yet: what was there
    /// before, to tell whether the session is still the same one.
    back: Option<Back>,
    /// Counts what `back` was, so that a START_AGAIN_AFTER timer acts only on its own.
    back_round: u32,
    /// When the connection broke, until it is made again.
    broke: Option<std::time::Instant>,
    /// The last window that was on screen closed, and none has shown since.
    last_closed: bool,
    /// What the app was told of that (`ToApp::Unused`).
    told_unused: bool,
    /// A desktop waits for the session's end, since then: no waiting for another program.
    makes_way: bool,
    /// The program was started again, in a new session, and has shown nothing yet: the
    /// old session's windows going is no reason to log off.
    starting_again: bool,
    /// The session shows a screen that isn't the program's desktop.
    other_screen: bool,
    /// Counts those screens, so that an OTHER_SCREEN_AFTER timer acts only on its own.
    other_round: u32,
    /// The notice that says so, while it lasts.
    other_notice: Option<crate::notify::Notice>,
    /// Why the program didn't start, while no window is shown: the session ends with it.
    /// (Empty: the app knows why.)
    not_started: Option<String>,
    /// [`MAX_WINDOWS`] was reached, and said (once).
    full_said: bool,
}

/// What we had when the connection was made again, and heard since ([`Rail::back`]).
#[derive(Default)]
struct Back {
    /// The windows known then.
    earlier: HashSet<u32>,
    /// Those of them that had been on screen.
    shown: HashSet<u32>,
    /// The user had closed the program's windows, or asked all of them to close.
    closed: bool,
    /// The server has named one of `shown` since: it is the same session. (Not just any
    /// window: a new session's may have the number of one of the old one's hidden ones.)
    named: bool,
    /// The server has sent every window it has.
    resynced: bool,
    /// The desktop is hooked, and [`START_AGAIN_AFTER`] runs.
    waiting: bool,
}

/// What to do about the program, the desktop being hooked on a new connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Again {
    /// It runs, as far as can be told; or it was closed, in what may be the same session.
    No,
    /// See after [`START_AGAIN_AFTER`]: start it, if there is still no window of it.
    Wait,
    /// Start it.
    Start,
    /// A new session, for a program that was closed: end it.
    End,
}

/// See [`Again`]. Two copies mustn't run in the session, so the program is started again at
/// once only in a session that is clearly a new one: the server gives it another number.
/// The same number may still be a new session's (the computer restarted: the first one gets
/// the same each time), and there may be none. Then the windows say: the server has sent its
/// whole list, with none of those that were on screen, nor any other to see (`any`: the
/// program may have swapped its windows meanwhile).
fn start_again(session: RailSession, back: &Back, any: bool) -> Again {
    match session {
        _ if back.named => Again::No,
        RailSession::Another if back.closed => Again::End,
        RailSession::Another => Again::Start,
        RailSession::Same | RailSession::Unknown if back.resynced && !back.shown.is_empty() && !back.closed && !any => Again::Wait,
        RailSession::Same | RailSession::Unknown => Again::No,
    }
}

/// A server move or size loop kept running while the compositor moves or resizes.
#[derive(Clone, Copy)]
struct Held {
    id: u32,
    /// Where the button went down, in window-order coordinates.
    at: (i32, i32),
}

impl Rail {
    // WS_DISABLED alone may be stale. Only a dialog over the window can
    // receive input meant for it at the same remote coordinates.
    fn blocked(&self, id: Option<u32>) -> bool {
        let Some(id) = id else { return false };
        let Some(owner) = self.windows.get(&id).filter(|r| r.style & WS_DISABLED != 0) else { return false };
        self.windows.iter().any(|(&child, r)| {
            !r.is_popup() && r.show_state() != SW_MINIMIZE && r.visible((u32::MAX, u32::MAX))
                && self.belongs_to(child, |w| std::ptr::eq(w, owner)) == Some(id)
        })
    }

    fn ignore_button(&mut self, id: Option<u32>, button: u32, down: bool) -> bool {
        let ignored = self.ignored_buttons.remove(&button);
        if !down {
            return ignored;
        }
        if self.blocked(id) {
            self.ignored_buttons.insert(button);
            return true;
        }
        false
    }

    /// Where a remote window is placed, and the area (left, top, right, bottom) it may
    /// grow into: the top-left corner of the remote monitor `on` (that of the local screen
    /// its window is on), else of the largest, and that monitor with the neighbours lined
    /// up with it right and below. Local positions don't follow remote ones, so they can
    /// be chosen: from a corner, any local resize is a remote resize of the right and
    /// bottom edges, with the whole screen to grow into. On its own screen's monitor, a
    /// maximized window takes that screen's work area.
    ///
    /// A window (at `offset`, of `size`) too big for that monitor's area stays at the
    /// corner of the monitor it is on if it fits there: moved, it would be cut to the
    /// smaller area and never grow back (Windows doesn't resize a window moved to a
    /// smaller monitor either). Only when it fits neither is it cut, as when it opens.
    /// On a monitor of another scale than the window's (`scale`) it has another size.
    fn place(&self, desk: (u32, u32), on: Option<Edges>, offset: (i32, i32), size: (u32, u32), scale: f64) -> ((i32, i32), (i32, i32, i32, i32)) {
        let monitors = if self.monitors.is_empty() { vec![(0, 0, desk.0 as i32, desk.1 as i32)] } else { self.monitors.clone() };
        let big = monitors.iter().max_by_key(|m| i64::from(m.2 - m.0) * i64::from(m.3 - m.1)).copied().unwrap_or((0, 0, 1, 1));
        let corner = |m: &Edges| ((m.0, m.1), resize_area(&monitors, 8, (m.0, m.1, m.0 + 1, m.1 + 1)));
        let current = monitors.iter().find(|m| (m.0..m.2).contains(&offset.0) && (m.1..m.3).contains(&offset.1));
        let fits = |m: &Edges| {
            let (at, area) = corner(m);
            let size = if Some(m) == current { size } else { to_remote(size, self.told(*m) / scale) };
            i64::from(at.0) + i64::from(size.0) <= i64::from(area.2) && i64::from(at.1) + i64::from(size.1) <= i64::from(area.3)
        };
        let wanted = on.filter(|m| monitors.contains(m)).unwrap_or(big);
        if fits(&wanted) {
            return corner(&wanted);
        }
        corner(current.filter(|m| fits(m)).unwrap_or(&wanted))
    }

    /// The remote desktop's size: its extent over several monitors, else `desk`.
    fn extent(&self, desk: (u32, u32)) -> (u32, u32) {
        self.bounds.map_or(desk, |b| ((b.2 - b.0).max(0) as u32, (b.3 - b.1).max(0) as u32))
    }

    /// Remote pixels per local logical pixel (see `scale`).
    fn scale(&self) -> f64 {
        if self.scale > 0.0 { self.scale } else { 1.0 }
    }

    /// Remote pixels per local logical pixel of window `id`; a popup has its window's.
    fn scale_of(&self, id: u32) -> f64 {
        let r = self.windows.get(&id);
        let r = match r.and_then(|r| r.local.as_ref()).map(|l| &l.role) {
            Some(Role::Popup { parent, .. }) => self.windows.get(parent),
            _ => r,
        };
        r.map(|r| r.scale).filter(|&s| s > 0.0).unwrap_or_else(|| self.scale())
    }

    /// The scale Windows was told for `monitor`.
    fn told(&self, monitor: Edges) -> f64 {
        let told = self.layout.as_ref().and_then(|(l, _)| l.monitors.iter().find(|m| (m.left, m.top, m.right, m.bottom) == monitor));
        told.map(|m| exact_scale(m.desktop_scale_factor)).filter(|&s| s > 0.0).unwrap_or_else(|| self.scale())
    }

    /// The scale told for the monitor under a window's middle, if one is there.
    fn told_at(&self, offset: (i32, i32), size: (u32, u32)) -> Option<f64> {
        monitor_at(&self.monitors, offset, size).map(|m| self.told(m))
    }

    /// The remote desktop's top-left corner in window-order coordinates. Those put the
    /// primary monitor's corner at 0,0, while mouse input counts from the desktop's
    /// corner: input points are window points minus this.
    fn origin(&self) -> (i32, i32) {
        self.bounds.map_or((0, 0), |b| (b.0, b.1))
    }

    /// The order to draw our windows in (see [`draw_order`]).
    fn draw_order(&self) -> Vec<u32> {
        let shown: Vec<(u32, bool)> = self.windows.iter().filter_map(|(k, r)| r.local.as_ref().map(|l| (*k, matches!(l.role, Role::Popup { .. })))).collect();
        draw_order(&shown, &self.z_order)
    }

    /// The server named window `id` (an order for it): it is still there.
    fn heard(&mut self, id: u32) {
        if let Some(back) = self.back.as_mut() {
            back.named |= back.shown.contains(&id);
        }
        if let Some(seen) = self.resync.as_mut().filter(|_| self.windows.contains_key(&id)) {
            seen.insert(id);
        }
    }

    /// Window `id`, new if the server hasn't named it before; None past [`MAX_WINDOWS`].
    fn entry(&mut self, id: u32) -> Option<&mut Remote> {
        if self.windows.len() >= MAX_WINDOWS && !self.windows.contains_key(&id) {
            if !std::mem::replace(&mut self.full_said, true) {
                eprintln!("remoteapp: the server has more than {MAX_WINDOWS} windows; the rest are not shown");
            }
            return None;
        }
        self.windows.entry(id).or_default();
        self.heard(id);
        self.windows.get_mut(&id)
    }

    /// Window `id` is gone.
    fn forget(&mut self, id: u32) -> Option<Remote> {
        self.local_focus.take_if(|f| *f == id);
        if self.focused == Some(id) {
            // The document may still have the keyboard here: there won't
            // be another enter event before focus leaves the application.
            self.focused = self.local_focus;
        }
        if let Some(seen) = self.resync.as_mut() {
            seen.remove(&id);
        }
        self.silent.remove(&id);
        self.key_loop.take_if(|k| *k == id);
        self.server_active.take_if(|a| *a == id);
        self.named.take_if(|a| *a == id);
        self.windows.remove(&id)
    }

    /// Whether the server has window `id` active, as far as we know.
    fn has_active(&self, id: u32) -> bool {
        self.server_active == Some(id) && !self.let_go
    }

    /// The server says that window `active` is, or none of ours.
    fn says_active(&mut self, active: Option<u32>) {
        self.server_active = active;
        if active.is_some() && active != self.named {
            self.named = active;
            self.silent.clear();
        }
    }

    /// Asked to make window `id` active, the server didn't say that it is: asked again at
    /// the next click, which isn't held. (It may have said that another still is.)
    fn says_nothing(&mut self, id: u32) {
        self.silent.insert(id);
        self.server_active.take_if(|a| *a == id);
    }

    /// Whether the active window is a menu of window `id`: its program has the input then,
    /// and the server often doesn't say that the window is active.
    fn menu_active(&self, id: u32) -> bool {
        !self.let_go && self.server_active.and_then(|a| self.windows.get(&a)).is_some_and(|r| r.owner == id && r.is_popup() && r.show != SW_HIDE && !r.cloaked)
    }

    /// The server is told that window `id` is active.
    fn activates(&mut self, id: u32) {
        self.server_active = Some(id);
        self.let_go = false;
    }

    /// Whether the user waits for a screen that can't be shown: the program has windows, or
    /// none yet (it may ask for permission to start). With the last one gone, the session
    /// is ending.
    fn waits_on_other_screen(&self) -> bool {
        self.other_screen && !self.logging_off && !self.backgrounded && (self.toplevels() > 0 || !self.shown_once)
    }

    /// How long after the last window closed the session is logged off.
    fn logoff_wait(&self) -> Duration {
        if self.makes_way {
            self.logoff_after.min(LOGOFF_AFTER)
        } else {
            self.logoff_after
        }
    }

    /// Whether the session waits for another program with no window left, if the app is to
    /// hear it: once each time it changes.
    fn unused_news(&mut self) -> Option<bool> {
        (std::mem::replace(&mut self.told_unused, self.last_closed) != self.last_closed).then_some(self.last_closed)
    }

    /// A program didn't start, `why` (empty: the app was told): whether nothing is on
    /// screen, nor will be, which ends the session. (The logoff is started as a program too:
    /// its LOGOFF_WAIT sees to that one.)
    fn start_failed(&mut self, why: String) -> bool {
        // Of a session whose last window closed, the wait before the logoff goes on.
        let waits = why.is_empty() && self.shown_once;
        let ends = !self.logging_off && self.toplevels() == 0 && !waits && !self.programs.awaits_window(std::time::Instant::now());
        if ends {
            self.not_started = Some(why);
        }
        ends
    }

    /// Whether the session is being logged off: no time to start a program.
    pub(super) fn logging_off(&self) -> bool {
        self.logging_off
    }

    /// The name of the program window `id` is of, as far as can be told: the server's word,
    /// or by its turn, or its owner's.
    fn program_of(&self, id: u32) -> Option<String> {
        let own = |id: u32| {
            let named = self.windows.get(&id)?.application.as_ref().map(programs::image_name).filter(|n| !n.is_empty());
            named.or_else(|| self.programs.name_of(id))
        };
        own(id).or_else(|| own(self.belongs_to(id, |r| matches!(&r.local, Some(Local { role: Role::Toplevel(_), .. })))?))
    }

    /// The connection was made again: what the server tells from here on is of the session
    /// it leads to, perhaps another.
    fn reconnected(&mut self) {
        self.resync = None;
        self.key_loop = None;
        self.named = None;
        self.silent.clear();
        let broke = self.broke.take().unwrap_or_else(std::time::Instant::now);
        // Closed as the connection broke, or while it was broken: nothing told us.
        let asked = |r: &Remote| r.asked_to_close.is_some_and(|t| broke.saturating_duration_since(t) <= CLOSED_UNHEARD);
        let closing = |id: &u32| self.windows.get(id).is_some_and(|r| asked(r) || self.windows.get(&r.owner).is_some_and(asked));
        let closed_unheard = self.windows.keys().copied().filter(closing).collect();
        self.programs.reconnected(&closed_unheard, |id| {
            let r = self.windows.get(&id).filter(|r| r.was_shown && r.show != SW_HIDE && !r.cloaked && !r.is_popup())?;
            r.application.as_ref()
        });
        let mut shown: HashSet<u32> = self.windows.iter().filter(|(_, r)| r.was_shown).map(|(id, _)| *id).collect();
        // Broken again before it was settled whether the last connection's session was the
        // same one: the windows it went by, gone from `windows` with that one's list.
        let before = self.back.take().filter(|b| !b.named).unwrap_or_default();
        shown.extend(before.shown);
        let closed = before.closed || shown.iter().all(closing) && (self.last_closed || !shown.is_empty());
        self.back = Some(Back { earlier: self.windows.keys().copied().collect(), shown, closed, ..Back::default() });
        self.back_round = self.back_round.wrapping_add(1);
        // The server tells anew which windows are cloaked, and may say nothing of one that
        // no longer is. Forgotten here, before anything of the new connection, since those
        // messages and the window orders come on two channels, in any order. (One that
        // still is and isn't told would show only if the server draws it.)
        self.windows.values_mut().for_each(|r| r.cloaked = false);
    }

    /// The desktop is hooked, in `session`: what to do about the program, after a
    /// reconnect. With `Wait`, [`waited`](Self::waited) is to be asked later.
    fn hooked(&mut self, session: RailSession) -> Again {
        // Hooked again meanwhile (a monitor layout): the timer runs.
        let Some(back) = self.back.as_ref().filter(|b| !b.waiting) else { return Again::No };
        let again = if self.logging_off || self.backgrounded { Again::No } else { start_again(session, back, self.any_visible()) };
        // One asked for since is for the new session.
        let again = if again == Again::End && self.programs.awaits_window(std::time::Instant::now()) { Again::Start } else { again };
        match again {
            Again::Wait => self.back.iter_mut().for_each(|b| b.waiting = true),
            Again::Start => {}
            // It goes on for a while, for another program, which can be asked for.
            Again::End => self.programs.settled(),
            Again::No => {
                self.back = None;
                self.programs.settled();
            }
        }
        again
    }

    /// [`START_AGAIN_AFTER`] has passed since [`hooked`](Self::hooked) said to wait, when
    /// `back_round` was `round`: whether to start the program again.
    fn waited(&mut self, round: u32) -> bool {
        if self.back_round != round || self.broke.is_some() {
            return false;
        }
        let start = !self.logging_off && !self.backgrounded && !self.any_visible() && self.back.as_ref().is_some_and(|b| b.waiting && !b.named);
        if !start {
            self.back = None;
            self.programs.settled();
        }
        start
    }

    /// The program is started again, or its session ended: the windows of the old one
    /// still here, which are to go.
    fn leave_old(&mut self, start: bool) -> Vec<u32> {
        let earlier = self.back.take().map(|b| b.earlier).unwrap_or_default();
        if start {
            self.starting_again = true;
            self.shown_once = false;
            self.last_closed = false;
            self.server_active = None;
        }
        earlier.into_iter().filter(|id| self.windows.contains_key(id)).collect()
    }

    /// Whether the server has a window to see, drawn yet or not.
    fn any_visible(&self) -> bool {
        self.windows.values().any(|r| r.visible((u32::MAX, u32::MAX)))
    }

    /// Whether it isn't settled yet if the program is to be started again: no window on
    /// screen is no reason to log off then.
    fn unsettled(&self) -> bool {
        self.back.as_ref().is_some_and(|b| !b.closed && !b.named)
    }

    /// The server finished sending every window again: those it didn't send, which
    /// closed while the connection was down (no delete comes for them). None if it
    /// never began.
    fn resync_end(&mut self) -> Vec<u32> {
        let Some(seen) = self.resync.take() else { return Vec::new() };
        if let Some(back) = self.back.as_mut() {
            back.resynced = true;
        }
        let mut gone: Vec<u32> = self.windows.keys().copied().filter(|k| !seen.contains(k)).collect();
        gone.sort_unstable();
        gone
    }

    /// How many toplevels are on screen (minimized ones included): drawn at least once.
    /// A window the server never draws (a leftover updater's, say) never shows, so it
    /// doesn't keep the session going.
    fn toplevels(&self) -> usize {
        self.windows.values().filter(|r| matches!(&r.local, Some(Local { role: Role::Toplevel(_), mapped: true, .. }))).count()
    }

    /// The window that window `id` belongs to, as a dialog does: the first of its owner,
    /// that one's owner and so on that `shows`. None where they go round in a circle.
    fn belongs_to(&self, id: u32, shows: impl Fn(&Remote) -> bool) -> Option<u32> {
        let mut found = None;
        let mut at = self.windows.get(&id)?.owner;
        for _ in 0..self.windows.len() {
            let Some(r) = self.windows.get(&at).filter(|_| at != id) else { break };
            if found.is_none() && shows(r) {
                found = Some(at);
            }
            at = r.owner;
        }
        found.filter(|_| !self.windows.contains_key(&at))
    }

    // A compositor may still give keyboard focus to a disabled document.
    // Keep Windows' active dialog in that case, including nested dialogs.
    fn focus_target(&self, id: u32) -> u32 {
        let Some(active) = self.server_active else { return id };
        if self.windows.get(&id).is_some_and(|r| r.style & WS_DISABLED != 0)
            && self.windows.get(&active).is_some_and(|r| !r.is_popup() && !r.cloaked && r.show != SW_HIDE && r.show != SW_MINIMIZE)
            && self.belongs_to(active, |r| std::ptr::eq(r, &self.windows[&id])) == Some(id)
        {
            return active;
        }
        id
    }

    fn change_focus(&mut self, local: Option<u32>) -> Option<(Option<u32>, Option<u32>)> {
        self.local_focus = local;
        let target = local.map(|id| self.focus_target(id));
        (self.focused != target).then(|| (std::mem::replace(&mut self.focused, target), target))
    }

    /// Have the desktop keep each dialog over the window it belongs to, as Windows does:
    /// a click on a window whose dialog doesn't let it be used would else hide the dialog.
    fn tie(&mut self, manager: Option<&XdgWmDialogV1>, qh: &QueueHandle<App>) {
        let shows = |r: &Remote| matches!(&r.local, Some(Local { role: Role::Toplevel(_), mapped: true, .. }));
        let window = |id: u32| match &self.windows.get(&id)?.local.as_ref()?.role {
            Role::Toplevel(w) => Some(w.clone()),
            Role::Popup { .. } => None,
        };
        let changed: Vec<_> = self
            .windows
            .iter()
            .filter_map(|(id, r)| {
                let l = r.local.as_ref().filter(|l| matches!(l.role, Role::Toplevel(_)))?;
                let to = self.belongs_to(*id, shows).and_then(|p| Some((p, window(p)?)));
                let modal = manager.is_some() && to.as_ref().is_some_and(|(p, _)| self.windows[p].style & WS_DISABLED != 0);
                let retie = to.as_ref().map(|(_, w)| w.wl_surface()) != l.tied.as_ref();
                (retie || modal != l.modal.is_some()).then_some((*id, to, retie, modal))
            })
            .collect();
        // All let go first: two tied to each other, for a moment, is a protocol error.
        for tie in [false, true] {
            for (id, to, retie, modal) in &changed {
                let Some(l) = self.windows.get_mut(id).and_then(|r| r.local.as_mut()) else { continue };
                let Role::Toplevel(w) = &l.role else { continue };
                match to {
                    Some((p, parent)) if tie && *retie => {
                        w.set_parent(Some(parent));
                        l.tied = Some(parent.wl_surface().clone());
                        if crate::flags::debug("rail") {
                            rail_log!("window {id} belongs to window {p}");
                        }
                    }
                    _ if !tie && *retie && l.tied.take().is_some() => w.set_parent(None),
                    _ => {}
                }
                if tie && *modal && l.modal.is_none() {
                    if let Some(manager) = manager {
                        let dialog = manager.get_xdg_dialog(w.xdg_toplevel(), qh, ());
                        dialog.set_modal();
                        l.modal = Some(dialog);
                    }
                } else if !tie && !*modal {
                    if let Some(dialog) = l.modal.take() {
                        dialog.destroy();
                    }
                }
            }
        }
    }

    /// Every window we showed is still there, hidden (none closed, none showing again,
    /// not even one waiting for its first frame): a program gone to the notification
    /// area, which shows none of its icons here.
    fn all_hidden(&self) -> bool {
        self.windows.values().any(|r| r.was_shown) && !self.windows.values().any(|r| matches!(&r.local, Some(Local { role: Role::Toplevel(_), .. })))
    }

    /// A program other than the one whose window closed last has a window it showed and hid.
    fn another_hidden(&self) -> bool {
        self.programs.another_has(self.closed_last, |w| self.windows.get(&w).is_some_and(|r| r.was_shown && r.local.is_none()))
    }

    /// No toplevel is on screen, but one is waiting for its first frame (a program
    /// swapping its splash for its main window, on a slow link, say).
    fn first_frame_awaited(&self) -> bool {
        self.toplevels() == 0 && self.windows.values().any(|r| matches!(&r.local, Some(Local { role: Role::Toplevel(_), mapped: false, .. })))
    }
}

/// The last window we showed was hidden, not closed: a program gone to the notification
/// area, say, which shows none of its icons here, so nothing would be left to reach it
/// by. Unless a window shows again within LOGOFF_AFTER (or the hidden ones are closed,
/// which logs off as usual: see `rail_last_closed`), a desktop notice says so and the
/// session is disconnected, not logged off: the program isn't ended by us, and the
/// server's policy for disconnected sessions decides whether it goes on.
///
/// The time counts from the last such hide (a window hidden, shown and hidden again
/// waits the whole LOGOFF_AFTER again), and while a window waits for its first frame
/// the check waits with it: it may never come, and the session then stays connected.
fn rail_last_hidden(rail: &mut Rail, loop_handle: &LoopHandle<'static, App>) {
    rail.hidden_round = rail.hidden_round.wrapping_add(1);
    let round = rail.hidden_round;
    let timer = Timer::from_duration(LOGOFF_AFTER);
    let _ = loop_handle.insert_source(timer, move |_, _, app: &mut App| {
        let Some(rail) = app.rail.as_mut() else { return TimeoutAction::Drop };
        if rail.hidden_round != round || rail.logging_off || rail.backgrounded || app.session.is_none() {
            return TimeoutAction::Drop;
        }
        if rail.first_frame_awaited() || rail.programs.awaits_window(std::time::Instant::now()) {
            return TimeoutAction::ToDuration(LOGOFF_AFTER);
        }
        if !rail.all_hidden() {
            return TimeoutAction::Drop;
        }
        app.rail_to_background();
        TimeoutAction::Drop
    });
}

/// `--debug=rail`: the app_id window `id` is given. (Program names may be the server's.)
fn rail_name_log(id: u32, app_id: &str, program: Option<&str>) {
    if crate::flags::debug("rail") {
        rail_log!("window {id} has app_id {app_id} (program {})", program.map_or("not known".into(), |p| crate::prompt::clean(p, false)));
    }
}

impl Rail {
    /// The windows of `program`, started with `arguments`. `shared`: the app can start more
    /// in the session; `logoff_after`: set for the tests, in seconds.
    pub(super) fn new(program: &str, arguments: String, shared: bool, logoff_after: Option<u32>) -> Self {
        let usual = if shared { LOGOFF_AFTER_SHARED } else { LOGOFF_AFTER };
        Self { programs: Programs::first(program, arguments), logoff_after: logoff_after.map_or(usual, |s| Duration::from_secs(s.into())), ..Self::default() }
    }
}

impl App {
    /// The remote desktop's extent (left, top, right, bottom) when it covers several
    /// monitors, for keeping resizes on it.
    pub fn set_remote_app_monitors(&mut self, monitors: Vec<(i32, i32, i32, i32)>) {
        let Some(r) = self.rail.as_mut() else { return };
        if monitors.is_empty() {
            return;
        }
        let m = &monitors;
        r.bounds = Some((m.iter().map(|m| m.0).min().unwrap_or(0), m.iter().map(|m| m.1).min().unwrap_or(0), m.iter().map(|m| m.2).max().unwrap_or(0), m.iter().map(|m| m.3).max().unwrap_or(0)));
        r.screen = Some((m.iter().map(|m| (m.2 - m.0).max(1) as u32).min().unwrap_or(1), m.iter().map(|m| (m.3 - m.1).max(1) as u32).min().unwrap_or(1)));
        r.monitors = monitors;
    }

    /// Forget the work areas sent, and send them again from the windows maximized now:
    /// Windows started over (new monitors, or the desktop hooked again after a
    /// reconnect), and a window that stays maximized gets no configure to send its own.
    fn rail_relearn_work_areas(&mut self) {
        let Some(r) = self.rail.as_mut() else { return };
        r.work_areas.clear();
        let ids: Vec<u32> = r.windows.keys().copied().collect();
        for id in ids {
            self.rail_learn_work_area(id);
        }
    }

    /// The remote desktop covers the local screens with `layout` (from `selected`, as
    /// `selectedmonitors`): remember it, to follow the screens as they change.
    pub fn set_remote_app_layout(&mut self, layout: layout::Layout, selected: super::multi::Selected) {
        let rects = layout.monitors.iter().map(|m| (m.left, m.top, m.right, m.bottom)).collect();
        self.set_remote_app_monitors(rects);
        let big = layout.monitors.iter().max_by_key(|m| i64::from(m.right - m.left) * i64::from(m.bottom - m.top));
        let scale = big.map_or(1.0, |m| exact_scale(m.desktop_scale_factor));
        let mut rescaled = Vec::new();
        let gnome = super::caps::is_gnome();
        let desk = { let d = self.shared.desktop(); (d.width, d.height) };
        if let Some(r) = self.rail.as_mut() {
            let extent = r.extent(desk);
            if r.scale != scale && crate::flags::debug("rail") {
                rail_log!("windows show at scale {scale}");
            }
            let before: Vec<(u32, f64)> = r.windows.keys().map(|&id| (id, r.scale_of(id))).collect();
            r.scale = scale;
            let scales: Vec<f64> = layout.monitors.iter().map(|m| exact_scale(m.desktop_scale_factor)).collect();
            r.layout = Some((layout, selected));
            for &(id, _) in &before {
                let told = r.windows.get(&id).and_then(|w| r.told_at(w.offset, w.size));
                if let Some(w) = r.windows.get_mut(&id) {
                    // Minimized it is on none: as it was, while there is such a monitor.
                    let same = Some(w.scale).filter(|s| scales.contains(s));
                    (w.scale, w.crossing, w.kept) = (told.or(same).unwrap_or(0.0), None, None);
                }
            }
            for (id, was) in before {
                let s = r.scale_of(id);
                if s == was {
                    continue;
                }
                // The windows already shown take the new scale: their pictures, sizes and
                // places (a popup's, with its next sync).
                let Some(w) = r.windows.get_mut(&id) else { continue };
                w.change_margins(was, s, None);
                let free = w.sized_by_desktop(gnome);
                let Some(l) = w.local.as_mut() else { continue };
                l.rescale(s);
                l.size_maximized(s);
                if let Role::Toplevel(win) = &l.role {
                    if l.show != SW_MAXIMIZE && l.show != SW_MINIMIZE {
                        hold(win, free, held_local(l.size, extent, s));
                        win.commit();
                    }
                }
                rescaled.push(id);
            }
        }
        // New monitors: Windows starts from their whole screens again. (With the windows'
        // sizes at the new scales.)
        self.rail_relearn_work_areas();
        if !rescaled.is_empty() {
            let qh = self.qh();
            for id in rescaled {
                self.rail_sync(id, &qh);
            }
        }
    }

    /// Remote pixels per logical pixel in a RemoteApp session (`None`: not one), for the
    /// window under the pointer: Windows draws the cursor at its monitor's scale.
    pub(super) fn rail_scale(&self) -> Option<f64> {
        let rail = self.rail.as_ref()?;
        let under = self.rel.focus.as_ref().and_then(|f| rail.windows.iter().find(|(_, r)| r.local.as_ref().is_some_and(|l| l.surface() == f)));
        Some(under.map_or_else(|| rail.scale(), |(&id, _)| rail.scale_of(id)))
    }

    /// The remote desktop follows the local screens.
    pub(super) fn rail_follows_outputs(&self) -> bool {
        self.rail.as_ref().is_some_and(|r| r.layout.is_some())
    }

    /// The local screens changed (settled): lay the remote desktop out again over them.
    /// WSLg, just started, shows one 640x480 screen until Windows sends it the real ones;
    /// a session started then would otherwise stay that small.
    pub(super) fn rail_relayout(&mut self) {
        let Some((old, selected)) = self.rail.as_ref().and_then(|r| r.layout.clone()) else { return };
        let outs = self.outputs();
        if outs.is_empty() {
            return; // all gone for now; wait for them
        }
        if crate::flags::debug("rail") {
            rail_log!("local screens changed:\n{}", crate::outputs::listing(&outs).trim_end());
        }
        let ids = selected.now(&outs);
        let plan = match super::multi::build_plan(outs, false, &ids) {
            Ok(mut p) => {
                p.layout = told_scales(p.layout);
                p
            }
            Err(e) => {
                eprintln!("monitors changed: {e}; keeping the old layout");
                return;
            }
        };
        if plan.layout == old {
            return;
        }
        let rects: Vec<(i32, i32, i32, i32)> = plan.layout.monitors.iter().map(|m| (m.left, m.top, m.right, m.bottom)).collect();
        eprintln!("monitors changed: the remote desktop covers {} screen(s): {rects:?}", rects.len());
        if let Some(s) = &self.session {
            s.send_layout(&plan.layout);
        }
        self.set_remote_app_layout(plan.layout, selected);
    }

    /// An event the session's shared code doesn't know: what only one protocol sends.
    /// RDP's are RemoteApp's, run only for a connection that has RemoteApp, as its
    /// capabilities say.
    pub(super) fn module_event(&mut self, ev: crate::events::Event, qh: &QueueHandle<Self>) {
        use crate::bridge::RdpEvent;
        if let crate::events::Event::Rdp(RdpEvent::Rail(ev)) = ev {
            if self.caps.remote_app {
                self.rail_event(ev, qh);
            }
        }
    }

    /// A RemoteApp event: track the window and show, move or hide its Wayland window.
    fn rail_event(&mut self, ev: RailEvent, qh: &QueueHandle<Self>) {
        let Some(rail) = self.rail.as_mut() else { return };
        match &ev {
            RailEvent::Icon { id, .. } | RailEvent::MinMax { id, .. } | RailEvent::WindowDeleted(id) => rail.heard(*id),
            RailEvent::Desktop { z_order: Some(z), .. } => z.iter().for_each(|&id| rail.heard(id)),
            _ => {}
        }
        match ev {
            RailEvent::Window { window, .. } => {
                let id = window.id;
                let Some(r) = rail.entry(id) else { return };
                let was_maximized = r.show == SW_MAXIMIZE;
                let old_size = r.size;
                r.merge(&window);
                // Its picture at this size may have come before the size did, and been
                // drawn cut to the old one: drawn again, whole, whoever set the local size.
                if let (Some(l), true) = (r.local.as_mut(), r.size != old_size) {
                    l.dirty = true;
                    if let Some(t) = l.gl.as_mut() {
                        t.damage_all();
                    }
                }
                let (sized, placed, shown) = (window.size.is_some(), window.offset.is_some(), window.show.is_some());
                if placed || shown {
                    self.rail_moved_aside(id);
                }
                let stretched = sized && self.rail_stretched(id, old_size);
                let rescaled = self.rail_follow_scale(id, old_size, sized, qh);
                if stretched {
                    if let Some(l) = self.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)).and_then(|r| r.local.as_mut()) {
                        (l.awaiting_size, l.sent, l.place_tries) = (false, None, 0);
                    }
                    self.rail_place(id);
                    self.rail_sync(id, qh);
                    return;
                }
                if self.rail_moving_over(id, shown) {
                    return;
                }
                let Some(rail) = self.rail.as_mut() else { return };
                let Some(r) = rail.windows.get_mut(&id) else { return };
                let waits = r.local.as_ref().filter(|l| l.awaiting()).map(|l| {
                    if l.show == SW_MAXIMIZE { Awaited::Maximize { done: r.show == SW_MAXIMIZE } } else { Awaited::Size { done: l.size == r.size } }
                });
                // Not before Windows has sized one that comes to another scale.
                let resizing = r.local.as_ref().is_some_and(|l| l.resize.is_some());
                let answered = (!r.crosses() || resizing) && answers(waits, sized, placed, shown);
                // Dragged out of maximized: Windows restores it under the pointer, partly
                // off the screen (drawn white there). Its move ends here, and the window
                // goes back to its place; the local move carries on.
                let restored = was_maximized && r.show != SW_MAXIMIZE;
                if restored && rail.held.is_some_and(|h| h.id == id) {
                    self.rail_end_held();
                }
                // It was sent to its place and is there, but sized itself: not sent again.
                let Some(r) = self.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)) else { return };
                let borders = r.margins.unwrap_or_default();
                let (offset, size) = (r.offset, r.size);
                if let Some(l) = r.local.as_mut().filter(|l| answered && l.place_tries > 0) {
                    if l.sent.map(|sent| without_margins(sent, borders)).is_some_and(|(at, asked)| about_there(offset, at) && sizes_itself(asked, size)) {
                        l.place_tries = MAX_PLACE_TRIES;
                    }
                }
                if answered && !rescaled && self.rail_learn_margins(id) {
                    // Sent again with them; the answer to that one is the size to show.
                    return;
                }
                let Some(r) = self.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)) else { return };
                if let (Some(l), true) = (r.local.as_mut(), answered) {
                    l.awaiting_size = false;
                    l.sent = None;
                }
                if answered {
                    self.rail_resize_catch_up(id);
                }
                self.rail_sync(id, qh);
                // Maximized on a monitor it wasn't on before: that one's work area.
                if sized || placed || shown {
                    self.rail_learn_work_area(id);
                }
            }
            RailEvent::WindowDeleted(id) => self.rail_window_deleted(id),
            RailEvent::Resync { begin: true } => rail.resync = Some(HashSet::new()),
            RailEvent::Resync { begin: false } => {
                for id in rail.resync_end() {
                    if crate::flags::debug("rail") {
                        rail_log!("window {id} closed while the connection was down");
                    }
                    self.rail_window_deleted(id);
                }
            }
            RailEvent::Desktop { active, z_order } => {
                if let Some(a) = active {
                    rail.says_active((a != u32::MAX).then_some(a));
                }
                let now = active.and(rail.server_active);
                if let Some(z) = z_order {
                    rail.z_order = z;
                }
                let mut waits = self.rail_waits.borrow_mut();
                if let Some(w) = waits.as_mut().filter(|w| !w.settles && w.over(now)) {
                    w.settles = true;
                    drop(waits);
                    self.rail_go_on_after(SETTLES_AFTER, |_| {});
                }
            }
            RailEvent::MinMax { id, min, max } => {
                if let Some(r) = rail.windows.get_mut(&id) {
                    r.min_max = Some(size_limits(min, max));
                }
            }
            RailEvent::Monitored(on) => {
                rail.other_screen = !on;
                rail.other_round = rail.other_round.wrapping_add(1);
                if on {
                    if rail.other_notice.take().is_some() {
                        eprintln!("remoteapp: the remote computer shows the program's windows again");
                    }
                } else {
                    self.rail_other_screen();
                }
            }
            RailEvent::Started => {
                rail.programs.began(std::time::Instant::now());
                self.start_programs();
            }
            RailEvent::ExecResult { code, raw, program } => {
                let failed = (code != 0).then(|| crate::bridge::not_started(&program, code, raw));
                let told = rail.programs.answered(&program, failed.as_deref());
                let mut ends = false;
                if let Some(why) = failed {
                    // The first program's fate is the session's, if it has no other.
                    let first = !matches!(told, Some(programs::Told::Failed(id, _)) if id != programs::FIRST);
                    ends = rail.start_failed(if first { why } else { String::new() });
                    if ends {
                        self.rail_end_unstarted();
                    }
                    ends &= first;
                }
                self.tell_programs(told.filter(|_| !ends).into_iter().collect());
                self.watch_programs();
            }
            RailEvent::Application { id, application } => {
                let Some(r) = rail.windows.get_mut(&id) else { return };
                rail.programs.window_named(id, &application);
                r.application = Some(application);
                self.rail_name_windows();
                self.watch_programs();
            }
            RailEvent::MoveSize { id, start: true, kind, x, y } => {
                if let Some(r) = rail.windows.get_mut(&id) {
                    r.in_loop = (kind == RAIL_WMSZ_MOVE).then(std::time::Instant::now);
                }
                rail.key_loop = (kind > RAIL_WMSZ_MOVE).then_some(id);
                self.rail_local_move(id, kind, (x, y));
            }
            RailEvent::MoveSize { id, start: false, .. } => {
                rail.key_loop = None;
                self.rail_loop_over(id);
            }
            RailEvent::Cloak { id, cloaked } => {
                if crate::flags::debug("rail") {
                    rail_log!("window {id} {}", if cloaked { "cloaked" } else { "uncloaked" });
                }
                // It may come before the window does.
                let Some(r) = rail.entry(id) else { return };
                if r.cloaked != cloaked {
                    r.cloaked = cloaked;
                    self.rail_sync(id, qh);
                }
            }
            RailEvent::Icon { id, big, icon } => {
                if crate::flags::debug("rail") {
                    rail_log!("window {id}: {} icon {icon:?}", if big { "big" } else { "small" });
                    super::icons::save(&icon, id, big);
                }
                let Some(r) = rail.windows.get_mut(&id) else { return };
                r.icons[usize::from(big)] = Some(icon);
                // A window already shown takes it now.
                if let Some(Local { role: Role::Toplevel(w), icon_buffers, .. }) = &mut r.local {
                    let icons: Vec<&freerdp::RailIcon> = r.icons.iter().flatten().collect();
                    *icon_buffers = self.toplevel_icons.set(w, &icons, &mut self.pool, qh);
                    w.commit();
                }
                self.rail_name_windows();
            }
            RailEvent::Reconnected => rail.reconnected(),
            RailEvent::Rehooked { session } => {
                let again = rail.hooked(session);
                // Asked for while the connection was down, the logoff never got there.
                if rail.logging_off {
                    eprintln!("remoteapp: logging off again, after the reconnect");
                    rail.programs.settled();
                    self.rail_log_off();
                } else {
                    match again {
                        Again::No => self.start_programs(),
                        Again::Wait => self.rail_start_if_gone(),
                        Again::Start => self.rail_start_again(),
                        // With the last of them, the session.
                        Again::End => rail.leave_old(false).into_iter().for_each(|id| self.rail_window_deleted(id)),
                    }
                }
                self.rail_relearn_work_areas();
            }
        }
    }

    /// The connection came back to a session with none of the program's windows: it is
    /// started again, unless one comes within [`START_AGAIN_AFTER`].
    fn rail_start_if_gone(&mut self) {
        let Some(round) = self.rail.as_ref().map(|r| r.back_round) else { return };
        eprintln!("remoteapp: the program's windows are gone after the reconnect; waiting {} s for them", START_AGAIN_AFTER.as_secs());
        let _ = self.loop_handle.insert_source(Timer::from_duration(START_AGAIN_AFTER), move |_, _, app: &mut App| {
            if app.rail.as_mut().is_some_and(|r| r.waited(round)) {
                app.rail_start_again();
            } else {
                app.start_programs();
            }
            TimeoutAction::Drop
        });
    }

    /// Start what ran again, in a new session: the old one's windows go.
    fn rail_start_again(&mut self) {
        let Some(old) = self.rail.as_mut().map(|r| r.leave_old(true)) else { return };
        eprintln!("remoteapp: the connection came back to a new session");
        old.into_iter().for_each(|id| self.rail_window_deleted(id));
        let Some(rail) = self.rail.as_mut() else { return };
        let over = rail.programs.anew();
        if rail.programs.is_empty() {
            rail.starting_again = false;
            eprintln!("remoteapp: no programs to start; disconnecting");
            // (By the settings; there may have been nothing to begin with.)
            if !over.is_empty() {
                crate::notify::nothing_reopened();
            }
            self.ended.get_or_insert(remote::EndReason::Local);
            self.tell_programs(over);
            return;
        }
        self.tell_programs(over);
        self.rail_send(RailCommand::Anew);
        self.start_programs();
    }

    /// The connection broke: what was asked of the server just before may have been done
    /// without our hearing of it.
    pub(super) fn rail_broke(&mut self) {
        if let Some(rail) = self.rail.as_mut() {
            rail.broke.get_or_insert_with(std::time::Instant::now);
            let lost = rail.programs.lost();
            self.tell_programs(lost);
        }
        // As all input of the old connection: not for the new one.
        self.rail_waits.take();
    }

    /// Window `id` is gone: its Wayland window and popups go, and with the last
    /// toplevel, the session.
    fn rail_window_deleted(&mut self, id: u32) {
        // It won't be active any more, and its number may come again.
        let waited = self.rail_waits.borrow_mut().as_mut().filter(|w| w.window == id).map(Waits::window_gone).is_some();
        if waited {
            self.rail_go_on();
        }
        let Some(rail) = self.rail.as_mut() else { return };
        // Hidden before its delete, it has no Wayland window by then; the check after
        // LOGOFF_AFTER still sees any other window shown.
        rail.drop_questions(id);
        let of = rail.programs.number_of(id);
        rail.programs.window_gone(id, std::time::Instant::now());
        let was_toplevel = rail.forget(id).is_some_and(|r| r.was_shown);
        self.rail_moved_aside(id);
        let Some(rail) = self.rail.as_mut() else { return };
        if was_toplevel && rail.toplevels() == 0 {
            rail.last_closed = !rail.starting_again;
            rail.closed_last = of;
            self.rail_last_closed();
            self.rail_tell_unused();
        }
        let Some(rail) = self.rail.as_mut() else { return };
        // Its popups go with it.
        let orphans: Vec<u32> = rail
            .windows
            .iter()
            .filter(|(_, r)| matches!(&r.local, Some(Local { role: Role::Popup { parent, .. }, .. }) if *parent == id))
            .map(|(k, _)| *k)
            .collect();
        for o in orphans {
            if let Some(r) = rail.windows.get_mut(&o) {
                r.local = None;
            }
        }
        self.watch_programs();
    }

    /// Give each window its program's app_id, by which the desktop tells programs apart:
    /// the server's word for one may come after the window, and so may its icon.
    fn rail_name_windows(&mut self) {
        let Some(rail) = self.rail.as_mut() else { return };
        let ids: Vec<u32> = rail.windows.iter().filter(|(_, r)| matches!(&r.local, Some(Local { role: Role::Toplevel(_), .. }))).map(|(id, _)| *id).collect();
        for id in ids {
            let program = rail.program_of(id);
            let Some(r) = rail.windows.get_mut(&id) else { continue };
            let app_id = self.toplevel_icons.app_id(program.as_deref(), r.icons.iter().any(Option::is_some));
            let Some(l) = r.local.as_mut().filter(|l| l.app_id != app_id) else { continue };
            if let Role::Toplevel(w) = &l.role {
                w.set_app_id(app_id.as_str());
                rail_name_log(id, &app_id, program.as_deref());
            }
            l.app_id = app_id;
        }
    }

    /// The user started moving a window from its remote title bar (the server asks the
    /// client to do it, `ALLOWLOCALMOVESIZE`). The compositor moves the Wayland window;
    /// the server is told at once that the move is over with the window where it was,
    /// so its remote position (to which input is mapped) stays put. The button that
    /// started it is released remotely, since the compositor now has the pointer.
    /// A resize from the remote frame is done by the compositor too, and the server hears
    /// the new size when it is over (`rail_configure`).
    fn rail_local_move(&mut self, id: u32, kind: u16, at: (i16, i16)) {
        self.rail_end_held();
        let Some(rail) = self.rail.as_ref() else { return };
        let Some(r) = rail.windows.get(&id) else { return };
        let at = loop_point(kind, at, r.offset, rail.origin());
        let maximized = r.show == SW_MAXIMIZE;
        if kind == RAIL_WMSZ_MOVE {
            let (Some(Local { role: Role::Toplevel(w), .. }), Some(seat)) = (&r.local, self.seat_state.seats().next()) else {
                // A popup (a borderless toolbar, say) is no window the compositor could
                // move: Windows' own loop moves it, with the pointer we go on sending.
                return;
            };
            w.move_(&seat, self.last_serial);
            if maximized {
                // Windows restores a dragged maximized window only once the pointer moves
                // in its loop, and here the compositor has the pointer: its loop ends, and
                // the window is restored outright (then resized here, rail_sync).
                self.rail_release(at);
                self.rail_send(RailCommand::SysCommand { id, command: SC_RESTORE });
                self.rail_loop_ends(id);
                return;
            }
        } else {
            // A resize: Windows' size loop ends at once (no Snap Layouts bar for those),
            // and the sizes are sent as the compositor resizes (`rail_configure`).
            // A keyboard move or size (Alt+Space, then Move or Size) has no edge and no
            // button down: nothing to release, Windows' keyboard loop runs as it is.
            if self.rail_start_resize(id, kind) {
                self.rail_release(at);
            }
            return;
        }
        // Windows' own loop keeps running until the local one is over (ending it at once
        // leaves Windows 11's Snap Layouts bar, which shows as a drag starts, over the
        // screen).
        if let Some(rail) = self.rail.as_mut() {
            rail.held = Some(Held { id, at });
            // The compositor takes the pointer for the move: the leave that follows
            // mustn't end Windows' loop, `rail_end_held` does.
            self.buttons_down.retain(|&(b, _)| b != remote::MouseButton::Left);
        }
    }

    /// End the server's held move or size loop, if there is one: release the button
    /// where it went down (the remote window stays where it was).
    fn rail_end_held(&mut self) {
        if let Some(h) = self.rail.as_mut().and_then(|r| r.held.take()) {
            self.rail_release(h.at);
            self.rail_loop_ends(h.id);
        }
    }

    /// Window `id`, still dragged here, is on another screen now. If that has another scale,
    /// Windows' loop ends already, so that Windows draws it at that one while the desktop goes
    /// on moving it. (Not at once as a drag starts: see `rail_local_move`.)
    fn rail_end_held_over(&mut self, id: u32) {
        let on = self.rail_monitor(id);
        let Some(rail) = self.rail.as_ref().filter(|rail| rail.held.is_some_and(|h| h.id == id)) else { return };
        if on.is_none_or(|m| rail.told(m) == rail.scale_of(id)) {
            return;
        }
        let Some(since) = rail.windows.get(&id).and_then(|r| r.in_loop) else { return };
        let left = MOVE_LOOP_MIN.saturating_sub(since.elapsed());
        if left.is_zero() {
            if crate::flags::debug("rail") {
                rail_log!("window {id} is over on another scale: Windows' move loop ends, the drag here goes on");
            }
            return self.rail_end_held();
        }
        let _ = self.loop_handle.insert_source(Timer::from_duration(left), move |_, _, app: &mut App| {
            app.rail_end_held_over(id);
            TimeoutAction::Drop
        });
    }

    /// Windows' move loop for window `id` was told to end. It says when it has; if it doesn't,
    /// it counts as over after a while.
    fn rail_loop_ends(&mut self, id: u32) {
        let runs = move |app: &App| app.rail.as_ref()?.windows.get(&id)?.in_loop;
        let Some(this) = runs(self) else { return };
        let _ = self.loop_handle.insert_source(Timer::from_duration(AWAIT_SIZE_MAX), move |_, _, app: &mut App| {
            // Not one that began since.
            if runs(app) == Some(this) {
                app.rail_loop_over(id);
            }
            TimeoutAction::Drop
        });
    }

    /// Windows' move loop for window `id` is over: a move to another scale waited for that
    /// (ending, the loop puts the window back, and Windows would scale it to and fro).
    fn rail_loop_over(&mut self, id: u32) {
        let ran = self.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)).is_some_and(|r| r.in_loop.take().is_some());
        if ran {
            self.rail_place(id);
        }
    }

    /// The server told something of window `id` (its size with it or not: `sized`; it was
    /// `was` large before). On a monitor of another scale than its picture's, it takes that
    /// one once Windows has sized it anew. True if it did now.
    fn rail_follow_scale(&mut self, id: u32, was: (u32, u32), sized: bool, qh: &QueueHandle<Self>) -> bool {
        let Some(rail) = self.rail.as_mut() else { return false };
        let has = rail.scale_of(id);
        let Some(r) = rail.windows.get(&id) else { return false };
        let Some(to) = rail.told_at(r.offset, r.size) else { return false };
        let Some(r) = rail.windows.get_mut(&id) else { return false };
        r.kept.take_if(|k| *k != to);
        let Some(l) = r.local.as_ref() else {
            // Not shown yet: as Windows has it.
            (r.scale, r.crossing) = (to, None);
            return false;
        };
        if !matches!(l.role, Role::Toplevel(_)) || r.show_state() == SW_MINIMIZE {
            return false;
        }
        // While its edge is dragged, only a size it was to get before counts.
        if l.resize.is_some() && r.crossing.is_none_or(|c| c.to != to) {
            return false;
        }
        if to == has {
            r.crossing.take_if(|c| c.to == has);
            return false;
        }
        if r.kept.is_some() && r.show != SW_MAXIMIZE {
            return false;
        }
        // Maximized it has the monitor's size, whichever it had before. An Office dialog keeps
        // its size, or has the one we gave it: only its contents are of the new scale.
        // Back from minimized, it had no size to follow from. Not shown yet, it has the scale
        // at once, unless we sent it there.
        if (l.mapped || r.crossing.is_some()) && l.show != SW_MINIMIZE && r.show != SW_MAXIMIZE && !r.sizes_by_hand() {
            if r.crossing.is_none_or(|c| c.to != to) {
                self.rail_cross(id, was, to);
            }
            let from = self.rail.as_ref().and_then(|rail| rail.windows.get(&id)).and_then(|r| Some((r.crossing?.from, r.size)));
            if !sized || !from.is_some_and(|(from, size)| follows_scale(from, size, to / has)) {
                return false;
            }
        }
        self.rail_rescale(id, has, to, qh);
        true
    }

    /// Window `id`, `from` large, goes to a monitor of scale `to`: what it shows stays until
    /// Windows has sized it anew, or doesn't in time.
    fn rail_cross(&mut self, id: u32, from: (u32, u32), to: f64) {
        let Some(r) = self.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)) else { return };
        let since = std::time::Instant::now();
        r.crossing = Some(Crossing { from, to, since });
        if crate::flags::debug("rail") {
            rail_log!("window {id} goes to a monitor at scale {to}");
        }
        let _ = self.loop_handle.insert_source(Timer::from_deadline(since + AWAIT_SIZE_MAX), move |_, _, app: &mut App| {
            if app.rail.as_ref().and_then(|rail| rail.windows.get(&id)?.crossing).is_some_and(|c| c.since == since) {
                if crate::flags::debug("rail") {
                    rail_log!("window {id} keeps its size at scale {to}, so far");
                }
                let qh = app.qh();
                app.rail_sync(id, &qh);
            }
            TimeoutAction::Drop
        });
    }

    /// Windows has sized toplevel `id` anew for its monitor's scale, `to` instead of `from`:
    /// it shows at that one, with the next picture drawn at its size.
    fn rail_rescale(&mut self, id: u32, from: f64, to: f64, qh: &QueueHandle<Self>) {
        let Some(rail) = self.rail.as_mut() else { return };
        let Some(r) = rail.windows.get_mut(&id) else { return };
        if crate::flags::debug("rail") {
            rail_log!("window {id} is drawn at scale {to} now, {:?} large", r.size);
        }
        let by_hand = r.sizes_by_hand();
        let sent = r.crossing.take().is_some() || by_hand;
        // (A size sent as its edge is dragged says nothing of the borders there.)
        let sent = r.local.as_ref().filter(|l| sent && l.resize.is_none()).and_then(|l| l.sent);
        r.change_margins(from, to, sent);
        // One never moved before shows its borders with this answer. (The same rectangle sent
        // again wouldn't: Windows doesn't answer what changes nothing.)
        if let (true, None, Some(sent)) = (by_hand, r.margins, sent) {
            r.margins = seen_borders(sent, r.offset, r.size);
        }
        let natural = by_hand.then(|| r.natural_at(from, to));
        r.scale = to;
        if let Some(l) = r.local.as_mut() {
            l.rescale(to);
            if let Some(size) = natural {
                l.size = size; // as large on the screen as before, whatever comes first
            }
            (l.awaiting_size, l.sent, l.place_tries) = (false, None, 0);
            l.size_maximized(to);
            if let Some(rs) = l.resize.as_mut() {
                // Its edge is dragged: as large here as it is, in the pixels of now.
                let by = |v: u32| (f64::from(v) * to / from).round() as u32;
                (rs.min, rs.max) = ((by(rs.min.0), by(rs.min.1)), (by(rs.max.0), by(rs.max.1)));
                l.size = l.given.map_or((by(l.size.0), by(l.size.1)), |given| to_remote(given, to));
                l.size = (l.size.0.clamp(rs.min.0, rs.max.0.max(rs.min.0)), l.size.1.clamp(rs.min.1, rs.max.1.max(rs.min.1)));
            }
            if l.mapped {
                l.settling = Some(std::time::Instant::now());
                let _ = self.loop_handle.insert_source(Timer::from_duration(AWAIT_SIZE_MAX), |_, _, app: &mut App| {
                    app.rail_present(&app.qh.clone());
                    TimeoutAction::Drop
                });
            }
        }
        let popups: Vec<u32> = rail.windows.iter().filter(|(_, r)| matches!(&r.local, Some(Local { role: Role::Popup { parent, .. }, .. }) if *parent == id)).map(|(k, _)| *k).collect();
        for p in &popups {
            if let Some(l) = rail.windows.get_mut(p).and_then(|r| r.local.as_mut()) {
                l.rescale(to);
            }
        }
        // Drawn with their window, once it has its size (`rail_sync`, which comes next): each on
        // its own, a window with many would take long, and show at its old size meanwhile.
        if let Some(rail) = self.rail.as_mut() {
            rail.placing = true;
        }
        for p in popups {
            self.rail_sync(p, qh);
        }
        if let Some(rail) = self.rail.as_mut() {
            rail.placing = false;
        }
        self.rail_resize_catch_up(id);
        self.apply_cursor(qh);
    }

    /// Release the button at `at` (window-order coordinates): Windows' move or size loop
    /// ends there. Where it went down, the window stays as it was. (No rectangle is
    /// sent, as xfreerdp: Windows reads one as including the invisible resize borders,
    /// and would shrink the window by them.)
    fn rail_release(&mut self, at: (i32, i32)) {
        self.buttons_down.retain(|&(b, _)| b != remote::MouseButton::Left);
        let (ox, oy) = self.rail.as_ref().map_or((0, 0), Rail::origin);
        let (x, y) = (at.0 - ox, at.1 - oy);
        self.send(remote::InputEvent::MouseMove { x, y });
        self.send(remote::InputEvent::MouseButton { button: remote::MouseButton::Left, down: false, x, y });
    }

    /// Have the compositor resize window `id` from edge `kind` (`RAIL_WMSZ_*`), within
    /// the remote window's limits and the remote desktop (Windows draws nothing past
    /// its edge, and a border out there can't be grabbed). The server hears the new size
    /// when it is over. False if it can't be resized.
    fn rail_start_resize(&mut self, id: u32, kind: u16) -> bool {
        let Some(edge) = resize_edge(kind) else { return false };
        self.rail_back_to_corner(id);
        let Some((min_size, max_size)) = self.rail_limits(id, kind) else { return false };
        let scale = self.rail.as_ref().map_or(1.0, |rail| rail.scale_of(id));
        let seat = self.seat_state.seats().next();
        let serial = self.last_serial;
        let Some(r) = self.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)) else { return false };
        let Some(l @ Local { role: Role::Toplevel(_), .. }) = r.local.as_mut() else { return false };
        let Role::Toplevel(w) = &l.role else { return false };
        let Some(seat) = seat else { return false };
        w.set_min_size(Some(to_local(min_size, scale)));
        w.set_max_size(Some(to_local(max_size, scale)));
        w.commit();
        w.resize(&seat, serial, edge);
        l.resize = Some(Resize { started: false, asked_at: std::time::Instant::now(), pointer_back: false, min: min_size, max: max_size });
        l.anchor = (drags_left(kind), drags_top(kind));
        // The server has this one.
        l.sent_size = Some(l.size);
        true
    }

    /// The smallest and largest size a resize of window `id` from edge `kind` may give it
    /// ([`resize_limits`]).
    fn rail_limits(&self, id: u32, kind: u16) -> Option<((u32, u32), (u32, u32))> {
        let desk = { let d = self.shared.desktop(); (d.width, d.height) };
        let on = self.rail_monitor(id);
        let rail = self.rail.as_ref()?;
        let r = rail.windows.get(&id)?;
        let (_, area) = rail.place(desk, on, r.offset, r.size, rail.scale_of(id));
        // On its way to another place there: from that one.
        let sent = r.local.as_ref().filter(|l| l.awaiting()).and_then(|l| l.sent);
        let from = sent.map_or(r.offset, |sent| without_margins(sent, r.margins.unwrap_or_default()).0);
        Some(resize_limits(kind, from, r.size, area, rail.extent(desk), r.min_max))
    }

    /// The desktop gave toplevel `id` a size of its own (tiled it, or resizes it by its own
    /// shortcuts: `resizing`): the remote window takes it, as after a resize from its edge.
    fn rail_take_size(&mut self, id: u32, given: (u32, u32), resizing: bool) {
        const BOTTOM_RIGHT: u16 = 8;
        // Dropped at the screen's edge: the server's move loop is over, and would put the
        // window back.
        self.rail_end_held();
        self.rail_back_to_corner(id);
        let limits = self.rail_limits(id, BOTTOM_RIGHT);
        let Some(rail) = self.rail.as_mut() else { return };
        let size = to_remote(given, rail.scale_of(id));
        let Some(l) = rail.windows.get_mut(&id).and_then(|r| r.local.as_mut()) else { return };
        if crate::flags::debug("rail") {
            rail_log!("window {id}: the desktop sized it {given:?}, resizing {resizing}");
        }
        l.anchor = (false, false);
        if let (true, Some((min, max))) = (resizing, limits) {
            // The configure under way, and those that follow, are this resize's.
            l.resize = Some(Resize { started: true, asked_at: std::time::Instant::now(), pointer_back: false, min, max });
            l.sent_size = Some(l.size);
            return;
        }
        l.size = size;
        l.awaiting_size = true;
        self.rail_send_size(id);
    }

    /// Pointer events on a RemoteApp window's edge: a band wider than the remote frame's
    /// own border shows a resize cursor and starts a resize on a left click. True if the
    /// event was used here.
    pub(super) fn rail_pointer(&mut self, e: &PointerEvent) -> bool {
        // A resize ends with its configure, unless the compositor never started it (the
        // button was up again by then, say): the window follows the server again.
        if !matches!(e.kind, PointerEventKind::Leave { .. }) {
            if let Some(rail) = self.rail.as_mut() {
                rail.left_at = None;
            }
            let now = std::time::Instant::now();
            let stuck = self.rail.as_ref().and_then(|rail| {
                rail.windows.iter().find_map(|(&id, r)| r.local.as_ref().filter(|l| l.surface() == &e.surface && l.resize.as_ref().is_some_and(|rs| never_started(rs.started, rs.asked_at, now))).map(|_| id))
            });
            if let Some(id) = stuck {
                self.rail_cancel_resize(id);
                let qh = self.qh();
                self.rail_sync(id, &qh);
            }
            self.rail_pointer_back(&e.surface);
        }
        // A held server loop: the compositor's move is over when the pointer comes back
        // (or a button shows it never grabbed it).
        if let Some(h) = self.rail.as_ref().and_then(|r| r.held) {
            if matches!(e.kind, PointerEventKind::Enter { .. } | PointerEventKind::Press { .. } | PointerEventKind::Release { .. }) {
                self.rail_end_held();
                // Moved onto another screen: to that one's monitor now.
                self.rail_place(h.id);
            } else if matches!(e.kind, PointerEventKind::Motion { .. }) {
                return true;
            }
        }
        let Some(rail) = self.rail.as_mut() else { return false };
        let hit = rail.windows.iter().find_map(|(&id, r)| match &r.local {
            Some(l @ Local { role: Role::Toplevel(_), .. }) if l.surface() == &e.surface => Some((id, r.resizable(), to_local(l.size, rail.scale_of(id)), l.resize.is_some())),
            _ => None,
        });
        // A wheel over a disabled document can change a control in the dialog.
        if matches!(e.kind, PointerEventKind::Axis { .. }) && rail.blocked(hit.map(|h| h.0)) {
            if crate::flags::debug("rail") {
                rail_log!("ignored wheel on disabled window");
            }
            return true;
        }
        // A disabled window may overlap its modal dialog on the remote desktop.
        // A click sent there can press a button in the dialog instead.
        if let PointerEventKind::Press { button, .. } | PointerEventKind::Release { button, .. } = e.kind {
            let down = matches!(e.kind, PointerEventKind::Press { .. });
            let id = hit.map(|h| h.0);
            if rail.ignore_button(id, button, down) {
                if crate::flags::debug("rail") && down {
                    rail_log!("ignored button {button} on disabled window {id:?}");
                }
                return true;
            }
        }
        let kind = match (&e.kind, hit) {
            (PointerEventKind::Leave { .. }, _) | (_, None) => None,
            (_, Some((_, resizable, size, busy))) => (resizable && !busy).then(|| edge_at(e.position, size)).flatten(),
        };
        let id = hit.map(|h| h.0);
        let was = rail.edge.take();
        rail.edge = kind.zip(id).map(|(k, id)| (id, k));
        if rail.edge != was {
            let qh = self.qh();
            self.apply_cursor(&qh);
        }
        let Some((id, kind)) = self.rail.as_ref().and_then(|r| r.edge) else { return false };
        match e.kind {
            PointerEventKind::Press { button: BTN_LEFT, serial, .. } => {
                self.last_serial = serial;
                self.rail_press(&e.surface);
                if let Some(rail) = self.rail.as_mut() {
                    rail.edge = None;
                }
                self.rail_start_resize(id, kind);
                true
            }
            PointerEventKind::Motion { .. } => true,
            _ => false,
        }
    }

    /// The server answered a rectangle we sent for window `id`: if it came back smaller
    /// by borders we didn't know of, learn them and send the rectangle again with them.
    /// True if it was sent again.
    fn rail_learn_margins(&mut self, id: u32) -> bool {
        let Some(r) = self.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)) else { return false };
        let Some(sent) = r.local.as_mut().and_then(|l| l.sent.take()) else { return false };
        if r.margins.is_some() {
            return false;
        }
        let Some(m) = seen_borders(sent, r.offset, r.size) else { return false };
        r.margins = Some(m);
        let rect = with_margins(sent, m);
        if let Some(l) = r.local.as_mut() {
            l.sent = Some(rect);
            l.sent_at = Some(std::time::Instant::now());
            l.awaiting_size = true;
        }
        if crate::flags::debug("rail") {
            rail_log!("window {id} has invisible borders {m:?}");
        }
        self.rail_send_move(id, rect);
        self.rail_await_answer(id);
        true
    }

    /// A size or place was just sent for window `id`: a server that changes nothing (a
    /// window at its smallest already, say) may not answer. After [`AWAIT_SIZE_MAX`] the
    /// window shows as the server has it.
    fn rail_await_answer(&mut self, id: u32) {
        let sent_at = move |app: &App| app.rail.as_ref()?.windows.get(&id)?.local.as_ref().filter(|l| l.awaiting_size)?.sent_at;
        let Some(at) = sent_at(self) else { return };
        let timer = Timer::from_deadline(at + AWAIT_SIZE_MAX);
        let _ = self.loop_handle.insert_source(timer, move |_, _, app: &mut App| {
            // Answered, or something else was sent since (with a timer of its own).
            if sent_at(app) != Some(at) {
                return TimeoutAction::Drop;
            }
            if let Some(l) = app.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)).and_then(|r| r.local.as_mut()) {
                l.awaiting_size = false;
                l.sent = None;
            }
            let qh = app.qh();
            app.rail_sync(id, &qh);
            TimeoutAction::Drop
        });
    }

    /// Send toplevel `id` to its place (`Rail::place`) if it isn't there: shown normally,
    /// not being resized or waiting for the server. A few tries in a row at most, in
    /// case Windows keeps it elsewhere.
    fn rail_place(&mut self, id: u32) {
        let desk = { let d = self.shared.desktop(); (d.width, d.height) };
        // Before it has a screen here: its owner's, where it most likely opens, or else where
        // Windows opened it. (Not the largest monitor: on the way there and back Windows would
        // size it anew twice.)
        let on = match self.rail.as_ref() {
            Some(rail) if rail.windows.get(&id).and_then(|r| r.local.as_ref()).is_some_and(|l| l.screen.is_none()) => {
                let owner = rail.belongs_to(id, |r| r.local.as_ref().is_some_and(|l| l.screen.is_some()));
                owner.and_then(|o| self.rail_monitor(o)).or_else(|| rail.windows.get(&id).and_then(|r| monitor_at(&rail.monitors, r.offset, r.size)))
            }
            _ => self.rail_monitor(id),
        };
        let Some(rail) = self.rail.as_mut() else { return };
        if rail.held.is_some_and(|h| h.id == id) {
            return;
        }
        let Some((offset, size)) = rail.windows.get(&id).map(|r| (r.offset, r.size)) else { return };
        let scale = rail.scale_of(id);
        let placed_at = rail.place(desk, on, offset, size, scale);
        let (at, area) = rail.place_aside(id, placed_at);
        // To a monitor of another scale, where Windows sizes it anew.
        let to = rail.told_at(at, (1, 1)).filter(|&to| to != scale && rail.told_at(offset, size) != Some(to));
        let Some(r) = rail.windows.get_mut(&id) else { return };
        if to.is_some() && r.in_loop.is_some() {
            return; // once that is over (`rail_loop_over`)
        }
        let by_hand = r.sizes_by_hand();
        let there_scale = to.unwrap_or(scale);
        let wanted = if by_hand { r.natural_at(scale, there_scale) } else { size };
        let margins = to.filter(|_| by_hand).and_then(|to| r.other_margins.get(&percent(to)).copied()).or(r.margins);
        // One that kept its size on its way to another scale, or sizes itself, isn't sent again
        // for its borders' sake.
        let kept = r.crossing.is_some() && !r.crosses();
        // Nor is an Office dialog at a larger scale moved but when it must be, wherever it is on
        // its monitor: each move may stretch it.
        let on_it = by_hand && r.aside.is_none() && there_scale > 1.0 && r.offset.0 >= at.0 - 8 && r.offset.1 >= at.1 - 8;
        // Out of the way, a few pixels are no matter: its borders may be another scale's there.
        let there = (r.offset == at || (kept || r.aside.is_some()) && about_there(r.offset, at) || on_it) && about_as_large(size, wanted);
        let at_place = there && i64::from(r.offset.0) + i64::from(size.0) <= i64::from(area.2) && i64::from(r.offset.1) + i64::from(size.1) <= i64::from(area.3);
        let Some(l @ Local { role: Role::Toplevel(_), .. }) = r.local.as_mut() else { return };
        if at_place {
            l.place_tries = 0;
            return;
        }
        if l.resize.is_some() || l.awaiting() || l.show == SW_MAXIMIZE || l.show == SW_MINIMIZE || r.show == SW_MAXIMIZE || r.show == SW_MINIMIZE || l.place_tries >= MAX_PLACE_TRIES {
            return;
        }
        l.place_tries += 1;
        let by = if by_hand { 1.0 } else { there_scale / scale };
        let rect = placed(at, margins, wanted, area_before(at, area, by));
        l.sent = Some(rect);
        l.sent_at = Some(std::time::Instant::now());
        l.awaiting_size = true;
        l.moved_as = (by_hand && to.is_none() && about_as_large(size, wanted)).then_some(size);
        if let Some(to) = to.filter(|_| !by_hand) {
            self.rail_cross(id, size, to);
        }
        self.rail_send_move(id, rect);
        self.rail_await_answer(id);
    }

    /// Send window `id` to `rect`, borders included: a dialog that Office stretches by the
    /// monitor's scale is sent as much shorter.
    fn rail_send_move(&mut self, id: u32, rect: Borders) {
        let by = self.rail.as_ref().filter(|rail| rail.windows.get(&id).is_some_and(|r| r.stretches)).and_then(|rail| {
            let at = (i32::from(rect.0), i32::from(rect.1));
            rail.told_at(at, ((i32::from(rect.2) - at.0).max(1) as u32, (i32::from(rect.3) - at.1).max(1) as u32))
        });
        let high = f64::from(i32::from(rect.3) - i32::from(rect.1)) / by.unwrap_or(1.0).max(1.0);
        let bottom = (i32::from(rect.1) + high.round() as i32) as i16;
        self.rail_send(RailCommand::Move { id, left: rect.0, top: rect.1, right: rect.2, bottom });
    }

    /// The server told a size of window `id`, which was `was` large. True for an Office dialog
    /// that turns out to stretch in answer to a move, or no longer to, or got taller with the
    /// focus: it is to be sent there again, at its size. (One that the program sized keeps that size from now on.)
    fn rail_stretched(&mut self, id: u32, was: (u32, u32)) -> bool {
        /// How often it is sent back until another window is active: no more, should that be
        /// what makes it grow.
        const MAX_BACK: u8 = 4;
        let Some(rail) = self.rail.as_mut() else { return false };
        let (scale, active) = (rail.scale_of(id), rail.server_active);
        let Some(told) = rail.windows.get(&id).and_then(|r| rail.told_at(r.offset, r.size)) else { return false };
        let Some(r) = rail.windows.get_mut(&id).filter(|r| r.sizes_by_hand()) else { return false };
        let size = r.size;
        let mut again = || {
            let times = r.sent_back.filter(|&(with, _)| with == active).map_or(0, |(_, n)| n);
            r.sent_back = Some((active, times.saturating_add(1)));
            times < MAX_BACK
        };
        let Some(sent) = r.local.as_ref().and_then(|l| l.sent) else {
            if told == scale && grew(was, size, told) && again() {
                r.natural.get_or_insert((f64::from(was.0) / scale, f64::from(was.1) / scale));
                if crate::flags::debug("rail") {
                    rail_log!("window {id} got taller by its monitor's scale, {told}, with nothing sent");
                }
                return true;
            }
            r.natural.take_if(|n| !about_as_large(size, ((n.0 * scale).round() as u32, (n.1 * scale).round() as u32)));
            return false;
        };
        if r.stretches && unstretched(sent, size, told) && again() {
            r.stretches = false;
            if crate::flags::debug("rail") {
                rail_log!("window {id} no longer gets taller with each move");
            }
            return true;
        }
        if r.stretches || !stretched(sent, size, told) {
            // Moved only, and of another size already: the program's own.
            let moved_as = r.local.as_ref().and_then(|l| l.moved_as).filter(|_| told == scale && !r.stretches);
            if moved_as.is_some_and(|was| resized_itself(was, size, r.margins.is_some(), told)) {
                r.natural = None;
            }
            return false;
        }
        r.stretches = true;
        if crate::flags::debug("rail") {
            rail_log!("window {id} gets taller by its monitor's scale, {told}, with each move");
        }
        true
    }

    /// The pointer is on toplevel `surface`: a resize the compositor began on it is over,
    /// since it keeps the pointer to itself while it resizes. It ends with the configure
    /// that says so, or a moment from now.
    fn rail_pointer_back(&mut self, surface: &WlSurface) {
        let Some(rail) = self.rail.as_mut() else { return };
        let found = rail.windows.iter_mut().find_map(|(&id, r)| r.local.as_mut().filter(|l| l.surface() == surface).and_then(|l| l.resize.as_mut()).map(|rs| (id, rs)));
        let Some((id, rs)) = found.filter(|(_, rs)| rs.started && !rs.pointer_back) else { return };
        rs.pointer_back = true;
        let asked_at = rs.asked_at;
        let _ = self.loop_handle.insert_source(Timer::from_duration(RESIZE_END_WAIT), move |_, _, app: &mut App| {
            // Its last size may wait for a frame.
            app.rail_take_resize(id, &app.qh());
            // Still that resize.
            let same = app.rail.as_ref().and_then(|rail| rail.windows.get(&id)?.local.as_ref()?.resize.as_ref()).is_some_and(|rs| rs.asked_at == asked_at);
            if same {
                if crate::flags::debug("rail") {
                    rail_log!("window {id}: the pointer is back, its resize ends");
                }
                let qh = app.qh();
                app.rail_end_resize(id, &qh);
                app.rail_present(&qh);
            }
            TimeoutAction::Drop
        });
    }

    /// The compositor's resize of window `id` is over: held at its size again, which the
    /// server hears if it changed.
    fn rail_end_resize(&mut self, id: u32, qh: &QueueHandle<Self>) {
        let desk = { let d = self.shared.desktop(); (d.width, d.height) };
        let Some(rail) = self.rail.as_mut() else { return };
        let (scale, extent) = (rail.scale_of(id), rail.extent(desk));
        let held = rail.held.take_if(|h| h.id == id);
        let Some(r) = rail.windows.get_mut(&id) else { return };
        let free = r.sized_by_desktop(super::caps::is_gnome());
        let Some(l) = r.local.as_mut() else { return };
        l.resize = None;
        l.dirty = true;
        l.awaiting_size = l.size != r.size;
        // The server's answer may still change it.
        if let Role::Toplevel(w) = &l.role {
            hold(w, free, held_local(l.size, extent, scale));
            w.commit();
        }
        // A click on the edge: the size it had, which the server needn't hear.
        let changed = l.size != r.size || l.sent_size != Some(l.size);
        if let Some(h) = held {
            self.rail_release(h.at);
        }
        if changed {
            self.rail_send_size(id);
        } else {
            // No answer comes: what the server changed meanwhile is taken now.
            self.rail_sync(id, qh);
        }
    }

    /// A resize the compositor never started: back to the window's own size.
    fn rail_cancel_resize(&mut self, id: u32) {
        let desk = { let d = self.shared.desktop(); (d.width, d.height) };
        let Some(rail) = self.rail.as_mut() else { return };
        let scale = rail.scale_of(id);
        let extent = rail.extent(desk);
        let Some(r) = rail.windows.get_mut(&id) else { return };
        let size = held_local(r.size, extent, scale);
        let free = r.sized_by_desktop(super::caps::is_gnome());
        let Some(l) = r.local.as_mut() else { return };
        l.resize = None;
        l.resizing_to = None;
        if let Role::Toplevel(w) = &l.role {
            hold(w, free, size);
            w.commit();
        }
    }

    /// The resize cursor to show instead of the server's, over a window's edge band.
    pub(super) fn rail_edge_cursor(&self) -> Option<CursorIcon> {
        let (_, kind) = self.rail.as_ref()?.edge?;
        Some(match kind {
            1 => CursorIcon::WResize,
            2 => CursorIcon::EResize,
            3 => CursorIcon::NResize,
            4 => CursorIcon::NwResize,
            5 => CursorIcon::NeResize,
            6 => CursorIcon::SResize,
            7 => CursorIcon::SwResize,
            _ => CursorIcon::SeResize,
        })
    }

    /// A button press on `surface`: if it is a RemoteApp window, make it the server's
    /// active window first, so the click lands on it and not on a remote window that
    /// overlaps it there (positions on the remote desktop don't follow local ones).
    pub(super) fn rail_press(&mut self, surface: &WlSurface) {
        let Some(rail) = self.rail.as_mut() else { return };
        // A popup's toplevel stays active (activating the popup would close a menu).
        let id = rail.windows.iter().find(|(_, r)| matches!(&r.local, Some(l) if l.surface() == surface && matches!(l.role, Role::Toplevel(_)))).map(|(k, _)| *k);
        let Some(id) = id else { return };
        // Minimized there, but still on screen here: some desktops (sway) don't minimize.
        let back = rail.windows.get_mut(&id).is_some_and(|r| r.ask_back(std::time::Instant::now()));
        // Compared with what the server last said, not with what we asked: it may not
        // have followed, or moved on since.
        if rail.has_active(id) && !back {
            return;
        }
        if back {
            self.rail_send(RailCommand::SysCommand { id, command: SC_RESTORE });
        }
        self.rail_activate(id);
    }

    /// Have the server make window `id` active; input waits until it has, unless the server
    /// said nothing the last time, or a menu of the window is active.
    fn rail_activate(&mut self, id: u32) {
        // Held for another window: that one's.
        if self.rail_waits.borrow().as_ref().is_some_and(|w| w.window != id) {
            self.rail_go_on();
        }
        let Some(rail) = self.rail.as_mut() else { return };
        if rail.menu_active(id) {
            self.rail_send(RailCommand::Activate { id, active: true });
            return;
        }
        if rail.silent.contains(&id) {
            rail.let_go = false;
            // A new request may change the active window without a reply.
            rail.server_active = None;
            self.rail_send(RailCommand::Activate { id, active: true });
            return;
        }
        let before = rail.server_active;
        rail.activates(id);
        {
            let mut waits = self.rail_waits.borrow_mut();
            let w = waits.get_or_insert_with(|| Waits { window: id, before, settles: false, behind: None, input: Vec::new() });
            w.settles = false;
            w.behind.iter_mut().for_each(|b| b.only = false);
        }
        self.rail_send(RailCommand::Activate { id, active: true });
        self.rail_go_on_after(ACTIVE_WITHIN, move |app| {
            rail_log!("window {id}: the server didn't say that it is active");
            if let Some(rail) = app.rail.as_mut() {
                rail.says_nothing(id);
            }
        });
    }

    /// Let waiting input go `after` a while, and do `then`, unless it is told to go at
    /// another time by then.
    fn rail_go_on_after(&mut self, after: Duration, then: impl Fn(&mut App) + 'static) {
        let Some(rail) = self.rail.as_mut() else { return };
        rail.waits_round = rail.waits_round.wrapping_add(1);
        let round = rail.waits_round;
        let _ = self.loop_handle.insert_source(Timer::from_duration(after), move |_, _, app: &mut App| {
            if app.rail_waits.borrow().is_some() && app.rail.as_ref().is_some_and(|r| r.waits_round == round) {
                // Unless a dialog is still in the way: that is all it waits for then.
                let behind = app.rail_waits.borrow_mut().as_mut().and_then(|w| w.behind.as_mut()).map(|b| b.only = true);
                if behind.is_none() {
                    app.rail_go_on();
                }
                then(app);
            }
            TimeoutAction::Drop
        });
    }

    /// Input that waited for a window to be active goes to the server.
    fn rail_go_on(&self) {
        let waited = self.rail_waits.borrow_mut().take();
        waited.into_iter().flat_map(|w| w.input).for_each(|ev| self.send(ev));
    }

    /// Send a RemoteApp command (logged with `--debug=rail`).
    pub(super) fn rail_send(&self, c: RailCommand) {
        if crate::flags::debug("rail") {
            match &c {
                // Arguments may name a document.
                RailCommand::Execute { program, .. } => rail_log!("sending Execute {{ program: {program:?} }}"),
                c => rail_log!("sending {c:?}"),
            }
        }
        if let Some(s) = self.session.as_deref() {
            crate::bridge::command(s, crate::bridge::RdpCommand::Rail(c));
        }
    }

    /// Bring window `id`'s Wayland window in line with its remote state.
    fn rail_sync(&mut self, id: u32, qh: &QueueHandle<Self>) {
        let (resync, made): (Vec<u32>, bool) = {
            let desk = { let d = self.shared.desktop(); (d.width, d.height) };
            let frames_run = self.gpu.as_ref().map_or(0, |g| g.frames_run());
            let Self { rail, compositor, xdg_shell, subcompositor, viewporter, fractional, title: app_title, loop_handle, toplevel_icons, pool, .. } = self;
            let Some(rail) = rail.as_mut() else { return };
            let Some(r) = rail.windows.get(&id) else { return };
            let screen = overlay_screen(&rail.monitors, r.offset, r.size, rail.screen.unwrap_or(desk));
            let free = r.sized_by_desktop(super::caps::is_gnome());
            let bar = monitor_at(&rail.monitors, r.offset, r.size).is_some_and(|m| r.is_scaled_bar(m, rail.told(m)));
            let (visible, is_popup, size, offset, owner, show) = (r.visible(screen) && !bar, r.is_popup(), r.size, r.offset, r.owner, r.show_state());
            let minimized = r.show == SW_MINIMIZE;
            // The local window's limits and viewport, kept about the remote desktop.
            let held = cap_size(size, rail.extent(desk));
            let title = if r.title.is_empty() { app_title.clone() } else { r.title.clone() };
            // The toplevel it is on now, if a popup, with that one's remote position.
            let on_now = r.local.as_ref().and_then(|l| match &l.role {
                Role::Popup { parent, .. } => rail.windows.get(parent).map(|w| (*parent, w.offset)),
                Role::Toplevel(_) => None,
            });
            // The toplevel a popup goes on: its owner's, else the focused window's, else
            // any toplevel; with its remote position and surface.
            let top = |k: u32| -> Option<ParentTop> {
                let w = rail.windows.get(&k)?;
                match &w.local {
                    Some(l @ Local { role: Role::Toplevel(_), .. }) if k != id => Some((k, w.offset, l.surface().clone(), l.size)),
                    _ => None,
                }
            };
            // Any: one on screen first (one never mapped may never show).
            let mapped = |k: &u32| rail.windows.get(k).is_some_and(|w| w.local.as_ref().is_some_and(|l| l.mapped));
            let any_top = rail.windows.keys().copied().filter(mapped).find_map(top).or_else(|| rail.windows.keys().copied().find_map(top));
            let (parent, why) = match top(owner) {
                Some(t) => (Some(t), "its owner"),
                None => match rail.focused.and_then(top) {
                    Some(t) => (Some(t), "the focused window"),
                    None => (any_top, "any window"),
                },
            };
            // Which toplevel a new popup goes on, and why: on WSLg it shows only above that
            // one (its Windows window is owned by it).
            let new_popup = is_popup && r.local.is_none() && visible;
            let parent_log = (new_popup && crate::flags::debug("rail")).then(|| {
                let tops: Vec<u32> = rail.windows.iter().filter(|(_, w)| matches!(w.local, Some(Local { role: Role::Toplevel(_), .. }))).map(|(k, _)| *k).collect();
                format!("popup {id} (owner {owner}) goes on {:?}, by {why}; focused {:?}, server active {:?}, toplevels {tops:?}", parent.as_ref().map(|p| p.0), rail.focused, rail.server_active)
            });
            if let Some(line) = parent_log {
                rail_log!("{line}");
            }
            let popup = is_popup && parent.is_some() && subcompositor.is_some();
            let parent_at = parent.as_ref().map(|(k, o, ..)| (*k, *o));
            if !visible || rail.windows[&id].local.as_ref().is_some_and(|l| l.style_popup != is_popup) {
                rail.drop_questions(id);
                let entry = rail.windows.get_mut(&id).expect("present");
                // Hidden, or changed kind (a popup becoming a dialog): starts over. Its
                // popups go with its surface, as when it is deleted; they come back on
                // it when it shows again.
                // One still waiting for its first frame counts too: the check after
                // LOGOFF_AFTER then counts from its hide, and acts only if a window
                // was shown.
                let hid_toplevel = matches!(entry.local.take(), Some(Local { role: Role::Toplevel(_), .. })) && !visible;
                for w in rail.windows.values_mut() {
                    if matches!(&w.local, Some(Local { role: Role::Popup { parent, .. }, .. }) if *parent == id) {
                        w.local = None;
                    }
                }
                if hid_toplevel && rail.toplevels() == 0 {
                    rail_last_hidden(rail, loop_handle);
                }
                if !visible {
                    return;
                }
            }
            // A popup has its window's scale.
            let scale = match (&rail.windows[&id].local, popup, &parent) {
                (None, true, Some((p, ..))) => rail.scale_of(*p),
                _ => rail.scale_of(id),
            };
            // A new window of no other is the next program's; one's dialog is its own.
            let new_toplevel = rail.windows[&id].local.is_none() && !popup;
            if new_toplevel && rail.belongs_to(id, |r| matches!(&r.local, Some(Local { role: Role::Toplevel(_), .. }))).is_none() {
                rail.programs.window_came(id, std::time::Instant::now());
            }
            let program = new_toplevel.then(|| rail.program_of(id)).flatten();
            let entry = rail.windows.get_mut(&id).expect("present");
            let mut made_toplevel = false;
            match entry.local.as_mut() {
                None => {
                    // A window showing while the session logs off holds the logoff up (a
                    // program asking whether to save, say): it is the user's to answer,
                    // and the logoff may be cancelled. Closing the last window again
                    // starts over.
                    if rail.logging_off && !popup {
                        rail.logging_off = false;
                        eprintln!("remoteapp: a window showed during the logoff; waiting for it");
                    }
                    let icons: Vec<&freerdp::RailIcon> = entry.icons.iter().flatten().collect();
                    let mut icon_buffers = Vec::new();
                    let app_id = toplevel_icons.app_id(program.as_deref(), !icons.is_empty());
                    let role = match (popup, parent, subcompositor.as_ref()) {
                        (true, Some((p, _, parent_surface, _)), Some(sc)) => {
                            let (sub, surface) = sc.create_subsurface(parent_surface, qh);
                            sub.set_desync();
                            Role::Popup { surface, sub, parent: p }
                        }
                        _ => {
                            let surface = compositor.create_surface(qh);
                            let window = xdg_shell.create_window(surface, WindowDecorations::RequestClient, qh);
                            window.set_title(title.clone());
                            window.set_app_id(app_id.as_str());
                            rail_name_log(id, &app_id, program.as_deref());
                            // Remote windows resize themselves (from their own frames),
                            // so the compositor keeps them at the server's size, but for
                            // those it may maximize and tile.
                            hold(&window, free, to_local(held, scale));
                            icon_buffers = toplevel_icons.set(&window, &icons, pool, qh);
                            window.commit();
                            made_toplevel = true;
                            Role::Toplevel(window)
                        }
                    };
                    // Sized by a viewport when there is one, so the EGL surface stays in
                    // device pixels.
                    let viewport = viewporter.as_ref().and_then(|v| v.get().ok()).map(|vp| {
                        let surface = match &role {
                            Role::Toplevel(w) => w.wl_surface(),
                            Role::Popup { surface, .. } => surface,
                        };
                        let v = vp.get_viewport(surface, qh, ());
                        let local = to_local(held, scale);
                        v.set_destination(local.0 as i32, local.1 as i32);
                        v
                    });
                    let fractional = match &role {
                        Role::Toplevel(w) => fractional.as_ref().and_then(|f| f.get().ok()).map(|f| f.get_fractional_scale(w.wl_surface(), qh, w.wl_surface().clone())),
                        Role::Popup { .. } => None,
                    };
                    let configured = matches!(role, Role::Popup { .. });
                    let placed = configured;
                    // Before the timer, which must find the time over.
                    let opened_at = std::time::Instant::now();
                    if configured {
                        // Drawn by then even if the server draws nothing new into it.
                        let timer = Timer::from_duration(POPUP_FIRST_WAIT);
                        let _ = loop_handle.insert_source(timer, |_, _, app: &mut App| {
                            app.rail_present(&app.qh.clone());
                            TimeoutAction::Drop
                        });
                    }
                    let opened_in = frames_run;
                    entry.local = Some(Local { gl: None, viewport, fractional, screen_scale: None, role, size, configured, frame_pending: false, drawn_at: None, state: None, settling: None, resizing_to: None, resize_wait: false, dirty: true, resize: None, anchor: (false, false), awaiting_size: false, sent: None, sent_at: None, moved_as: None, sent_size: None, show: 0, place_tries: 0, shown: (0, 0), unmaximizing: false, maximizing: false, refused: false, maximize_left: 0, restoring: None, moving_over: None, moved_over: 0, maximized: false, maximized_size: None, given: None, sized_at: None, mapped: false, tied: None, modal: None, crop: (0, 0, 0, 0), shown_crop: (0, 0, 0, 0), placed, position: None, fit: fit::Fit::default(), opened_in, opened_at, black_since: None, painted: false, icon_buffers, outputs: Vec::new(), screen: None, style_popup: is_popup, title, app_id });
                    rail.shown_once = true;
                }
                Some(l) => {
                    if let Role::Toplevel(w) = &l.role {
                        if l.title != title {
                            w.set_title(title.clone());
                            l.title = title;
                        }
                    }
                }
            }
            let crosses = entry.crosses();
            let Some(l) = entry.local.as_mut() else { return };
            // The local size leads while the compositor resizes it.
            // On its way to its screen's monitor, it stays maximized here (`rail_moving_over`).
            if l.resize.is_some() || l.awaiting() || l.moving_over.is_some() || (crosses && l.mapped) {
                return self.rail_present(qh);
            }
            if let (Role::Toplevel(w), true) = (&l.role, show != l.show) {
                // Maximized: the compositor sizes it (the picture shows at its own size
                // from the corner). Minimized: it keeps its size and its taskbar entry.
                // (If the compositor already left maximized, as when the window is
                // dragged, there is nothing to wait for.) Minimized from maximized stays
                // maximized underneath, as on Windows: restoring brings it back maximized.
                if unmaximize_now(l.show, show, l.maximized, l.maximizing) {
                    w.unset_maximized();
                    l.unmaximizing = true;
                    l.restoring = Some((std::time::Instant::now(), frames_run));
                    for after in [RESTORE_PAINTED, RESTORE_CONFIRMED] {
                        let _ = loop_handle.insert_source(Timer::from_duration(after), |_, _, app: &mut App| {
                            app.rail_present(&app.qh.clone());
                            TimeoutAction::Drop
                        });
                    }
                }
                l.maximizing = false;
                match show {
                    SW_MAXIMIZE => {
                        w.set_min_size(None);
                        w.set_max_size(None);
                        // The limits go with a commit, the maximize at once: asked for in
                        // one, GNOME would still hold it to the old limits, and not
                        // maximize a window whose smallest size is larger than what its
                        // bars leave.
                        w.commit();
                        w.set_maximized();
                        l.maximizing = !l.maximized;
                        (l.refused, l.maximize_left) = (false, MAXIMIZE_AGAIN);
                        l.anchor = (false, false);
                    }
                    // Not one that only waits for its place (see `show_state`): shown
                    // from hidden, it would stay minimized here.
                    SW_MINIMIZE if minimized => w.set_minimized(),
                    _ => {}
                }
                w.commit();
                l.show = show;
            }
            // Sizes follow the remote window, except maximized (the compositor's) and
            // minimized (Windows parks it, tiny, far off-screen).
            if l.show != SW_MAXIMIZE && l.show != SW_MINIMIZE && !l.unmaximizing && l.size != size {
                if let Role::Toplevel(w) = &l.role {
                    hold(w, free, to_local(held, scale));
                    w.commit();
                }
                l.size = size;
                l.sized_at = Some(std::time::Instant::now());
                l.dirty = true;
            }
            if let Role::Popup { sub, parent: p, .. } = &l.role {
                // Placed relative to the toplevel it is on (applies with that one's next
                // commit), whichever this pass would pick now, cut where it sticks out
                // left or above.
                if let Some((_, poff)) = parent_at.filter(|(k, ..)| k == p).or(on_now.filter(|(k, ..)| k == p)) {
                    let at = (offset.0 - poff.0, offset.1 - poff.1);
                    l.crop = popup_cut(at, size, scale);
                    let pos = offset_to_local((at.0 + l.crop.0 as i32, at.1 + l.crop.1 as i32), scale);
                    // Only where that changes: its window is drawn again for it.
                    if l.position != Some((pos, l.crop)) {
                        let to = l.fit.shifted(pos);
                        sub.set_position(to.0, to.1);
                        l.position = Some((pos, l.crop));
                        l.dirty = true;
                        l.placed = true;
                    }
                }
            }
            // Shown (again): its popups still up come back on it.
            let popups = rail.windows.iter().filter(|(k, w)| made_toplevel && **k != id && w.owner == id && w.local.is_none() && w.is_popup());
            (popups.map(|(k, _)| *k).collect(), made_toplevel)
        };
        if made {
            // Dialogs too: Windows says whose they are as well.
            if self.rail.as_ref().and_then(|r| r.windows.get(&id)).is_some_and(|r| r.application.is_none()) {
                self.rail_send(RailCommand::AskApplication { id });
            }
            // One that showed during the logoff holds it up: what waited for the end of it
            // is started here after all.
            self.start_programs();
        }
        self.rail_fit(id, qh);
        self.rail_place(id);
        for p in resync {
            self.rail_sync(p, qh);
        }
        self.rail_present(qh);
    }

    /// After a graphics frame: mark the windows whose pictures it changed, with what
    /// changed (their next swap gives the compositor only that), then draw.
    pub(super) fn rail_frame_drawn(&mut self, qh: &QueueHandle<Self>) {
        let mut waiting = false;
        let now = std::time::Instant::now();
        if let (Some(rail), Some(g)) = (self.rail.as_mut(), self.gpu.as_ref()) {
            for (id, r) in rail.windows.iter_mut() {
                let held = r.holds_picture(|| g.window_drawn_at(u64::from(*id), r.size));
                if let Some(l) = r.local.as_mut() {
                    let window = u64::from(*id);
                    if g.window_changed(window) {
                        l.dirty = true;
                        // A window without a target yet draws its first frame whole.
                        if let Some(t) = l.gl.as_mut() {
                            match g.window_damage(window) {
                                Some(damage) => t.set_damage(damage),
                                None => t.damage_all(),
                            }
                        }
                    }
                    waiting |= !held && l.dirty && l.configured && g.has_window(window) && draws_soon(l.frame_pending, l.drawn_at, now);
                }
            }
        }
        // No window has a new picture to show: no swap to acknowledge the frames with.
        if !waiting && !self.pending_acks.is_empty() {
            self.flush_acks();
        }
        self.rail_present(qh);
    }

    /// Draw every shown window that changed and isn't waiting for a frame callback.
    pub(super) fn rail_present(&mut self, qh: &QueueHandle<Self>) {
        let desk = { let d = self.shared.desktop(); (d.width, d.height) };
        let Self { rail, gpu, user, host, compositor, loop_handle, .. } = self;
        let (Some(rail), Some(g)) = (rail.as_mut(), gpu.as_mut()) else { return };
        if rail.placing {
            return;
        }
        // Before a dialog's first frame, which has the desktop place it.
        rail.tie(self.dialogs.as_ref(), qh);
        let extent = rail.extent(desk);
        // Title-bar label of who is signed in where, as on the connection bar.
        let label = match user {
            Some(u) => format!("{u} @ {host}"),
            None => host.clone(),
        };
        let mut drew = false;
        // Parents of popups placed since they last drew: redrawn below (committing).
        let mut recommit = Vec::new();
        // Toplevels drawn (committed) here: their placed popups can draw now.
        let mut committed = Vec::new();
        // A window that showed during the logoff holds it up.
        let mut held_up = false;
        // Popups that drew their first frame here (WSLg: see NUDGE_AFTER).
        let mut first_frames = Vec::new();
        // The scale of the screen each toplevel is on.
        let on_scale: HashMap<u32, f64> = rail.windows.iter().filter_map(|(&k, r)| Some((k, r.local.as_ref()?.screen_scale?))).collect();
        // Bottom up, menus after their window (see `draw_order`).
        for id in rail.draw_order() {
            let id = &id;
            let scale = rail.scale_of(*id);
            let Some(r) = rail.windows.get_mut(id) else { continue };
            if r.holds_picture(|| g.window_drawn_at(u64::from(*id), r.size)) {
                continue;
            }
            let Some(l) = r.local.as_mut() else { continue };
            if let Role::Popup { parent, .. } = &l.role {
                if committed.contains(parent) {
                    // Its window just committed: placed now, and drawn again after it,
                    // to stay on top.
                    l.placed = false;
                    if l.mapped {
                        l.dirty = true;
                    }
                }
            }
            // Nothing to draw before the server maps a surface to it; a frame callback
            // asked for then would never come. Except a minimized toplevel, which gets no
            // surface until restored: it maps blank, to be in the taskbar (from where it
            // is restored).
            let has_picture = g.has_window(u64::from(*id));
            let blank = !has_picture && !l.mapped && r.show == SW_MINIMIZE && matches!(l.role, Role::Toplevel(_));
            if !l.configured || l.frame_pending || !l.dirty || !(has_picture || blank) {
                continue;
            }
            if let Some((at, frame)) = l.restoring.filter(|_| l.mapped) {
                let painted = g.painted_since(u64::from(*id), frame) || g.window_within(u64::from(*id), r.size);
                if keeps_picture(l.unmaximizing, painted, at.elapsed()) {
                    continue;
                }
                if !l.unmaximizing {
                    l.restoring = None;
                }
            }
            if l.mapped && l.moving_over.is_some() {
                continue;
            }
            // One opening waits to hear where it fits on the screen.
            if !l.mapped && l.fit.waits() {
                continue;
            }
            // A menu opening at another size than it was last drawn at waits for a picture
            // drawn since it opened.
            if !l.mapped && matches!(l.role, Role::Popup { .. }) && r.drawn_size != Some(l.size) && !g.painted_since(u64::from(*id), l.opened_in) && l.opened_at.elapsed() < POPUP_FIRST_WAIT {
                if crate::flags::debug("rail") {
                    rail_log!("popup {id} holds its last picture back");
                }
                continue;
            }
            if let (Role::Popup { parent, .. }, true) = (&l.role, l.placed) {
                recommit.push(*parent);
                continue;
            }
            // Each time a menu opens, Windows paints it black for a frame before its
            // picture: those frames are skipped (the last picture stays), for a while.
            if matches!(l.role, Role::Popup { .. }) && !l.painted {
                if g.window_black(u64::from(*id), r.size) {
                    let since = l.black_since.unwrap_or_else(|| {
                        // Never before the time is over: nothing else would show it.
                        let now = std::time::Instant::now();
                        let timer = Timer::from_deadline(now + POPUP_BLACK_MAX);
                        let _ = loop_handle.insert_source(timer, |_, _, app: &mut App| {
                            app.rail_present(&app.qh.clone());
                            TimeoutAction::Drop
                        });
                        now
                    });
                    l.black_since = Some(since);
                    if since.elapsed() < POPUP_BLACK_MAX {
                        if crate::flags::debug("rail") {
                            rail_log!("popup {id} still black, held");
                        }
                        continue;
                    }
                    l.painted = true;
                } else {
                    l.black_since = None;
                    l.painted = popup_settled(g.painted_since(u64::from(*id), l.opened_in), l.opened_at.elapsed());
                }
            }

            if crate::flags::debug("rail") {
                let kind = if matches!(l.role, Role::Popup { .. }) { "popup" } else { "window" };
                rail_log!("{kind} {id} drawn at {:?}, crop {:?}, scale {scale}", l.size, l.crop);
            }
            // A cropped popup's surface is only the part shown, drawn from the crop's
            // corner (a viewport source crop on a subsurface brought WSLg down).
            let (cl, ct, cr, cb) = l.crop;
            let out = cap_size((l.size.0.saturating_sub(cl + cr).max(1), l.size.1.saturating_sub(ct + cb).max(1)), extent);
            if l.gl.is_none() {
                match g.target(l.surface(), out.0, out.1) {
                    Ok(mut t) => {
                        // Remote windows are framed in the connection bar's blue, to tell
                        // them from local ones (not their menus and other popups), unless the
                        // user wants them plain.
                        t.set_scale(scale);
                        if matches!(l.role, Role::Toplevel(_)) {
                            let marked = !crate::flags::plain_windows();
                            t.set_outline(marked.then_some(crate::ui::ACCENT));
                            t.set_labelled(marked);
                        } else {
                            // Menus' rounded corners and shadow come as black.
                            t.set_keyed(true);
                        }
                        l.gl = Some(t)
                    }
                    Err(e) => {
                        eprintln!("remoteapp: EGL surface failed ({e})");
                        l.configured = false;
                        continue;
                    }
                }
            }
            // The shown size changes with the picture drawn at it (committed by the swap
            // below): committed before, the old picture would show stretched.
            // Remote pixels shown 1:1 on the screen's pixels: the surface is the size over
            // the scale.
            if l.shown != l.size || l.shown_crop != l.crop {
                let local = to_local(out, scale);
                if let Some(v) = &l.viewport {
                    v.set_destination(local.0 as i32, local.1 as i32);
                }
                // The window is its own surface: without this, xdg takes the box around
                // it and its menus, and WSLg grows the Windows window to hold them.
                if let Role::Toplevel(w) = &l.role {
                    smithay_client_toolkit::shell::xdg::XdgSurface::xdg_surface(w).set_window_geometry(0, 0, local.0 as i32, local.1 as i32);
                }
                l.shown = l.size;
                l.shown_crop = l.crop;
            }
            let surface = l.surface().clone();
            let top = if let Role::Popup { parent, .. } = &l.role { parent } else { id };
            let screen = on_scale.get(top).copied().filter(|_| l.viewport.is_some());
            l.settling = None;
            let Some(t) = l.gl.as_mut() else { continue };
            if matches!(l.role, Role::Toplevel(_)) {
                g.set_label(&label, scale);
            }
            t.set_enlarged(screen.and_then(|s| enlarged(to_local(out, scale), scale, s)));
            // A toplevel without alpha draws opaque all over (menus are keyed: not).
            // On a screen of its picture's scale: that screen's pixels, one for one.
            let exact = screen == Some(scale) && !super::caps::is_wslg();
            let pixels = if exact { screen_pixels(out, scale) } else { out };
            let opaque = matches!(l.role, Role::Toplevel(_)) && (blank || !g.window_alpha(u64::from(*id)));
            let logical = if l.viewport.is_some() { to_local(out, scale) } else { out };
            super::mark_opaque(compositor, &surface, t, opaque.then_some(logical));
            surface.frame(qh, FrameCallbackData(surface.clone()));
            // While the compositor resizes it, and until the server has the new size, the
            // remote picture is shown unscaled against the edges not dragged.
            let drawn = if blank {
                g.draw_blank(t, pixels)
            } else if l.resize.is_some() || r.size != l.size {
                g.draw_window_unscaled(t, u64::from(*id), r.size, pixels, l.anchor)
            } else {
                let src = Rect { x: cl as i32, y: ct as i32, width: out.0 as i32, height: out.1 as i32 };
                if pixels == out {
                    g.draw_window(t, u64::from(*id), src, out)
                } else {
                    g.draw_window_exact(t, u64::from(*id), src, pixels)
                }
            };
            match drawn {
                Ok(()) => {
                    l.frame_pending = true;
                    l.drawn_at = Some(std::time::Instant::now());
                    l.dirty = false;
                    drew = true;
                    // Minimizing an unmapped window does nothing: again once it shows.
                    if !l.mapped && l.show == SW_MINIMIZE && r.show == SW_MINIMIZE {
                        if let Role::Toplevel(w) = &l.role {
                            w.set_minimized();
                        }
                    }
                    if matches!(l.role, Role::Popup { .. }) {
                        if !l.mapped {
                            first_frames.push(*id);
                        }
                        r.drawn_size = Some(l.size);
                    }
                    let first = !std::mem::replace(&mut l.mapped, true);
                    if matches!(l.role, Role::Toplevel(_)) {
                        // Made before the logoff began, drawn only now: as one that shows
                        // during it (see `rail_sync`).
                        if first && std::mem::take(&mut rail.logging_off) {
                            eprintln!("remoteapp: a window showed during the logoff; waiting for it");
                            held_up = true;
                        }
                        committed.push(*id);
                        r.was_shown = true;
                        rail.not_started = None;
                        rail.starting_again = false;
                        rail.last_closed = false;
                        rail.makes_way = false;
                    }
                }
                Err(e) => eprintln!("remoteapp: {e}"),
            }
        }
        // A window that showed only now may have dialogs.
        rail.tie(self.dialogs.as_ref(), qh);
        if held_up {
            self.start_programs();
        }
        self.rail_tell_unused();
        if drew && !self.pending_acks.is_empty() {
            self.flush_acks();
        }
        // A popup shows (where placed) only once its parent commits: redraw the parent
        // (a bare commit could apply a configure the old buffer doesn't fit), then the
        // popup.
        let mut again = false;
        if let Some(rail) = self.rail.as_mut() {
            for r in rail.windows.values_mut() {
                if let Some(l) = r.local.as_mut() {
                    if let (Role::Popup { parent, .. }, true) = (&l.role, l.placed) {
                        if committed.contains(parent) {
                            l.placed = false;
                            l.dirty = true;
                            again = true;
                        }
                    }
                }
            }
            recommit.retain(|p| !committed.contains(p));
            recommit.sort_unstable();
            recommit.dedup();
            for p in recommit {
                if let Some(l) = rail.windows.get_mut(&p).and_then(|r| r.local.as_mut()) {
                    // Again now only if it was waiting on nothing (and only once: one
                    // that still doesn't draw goes with its next frame).
                    again |= !l.frame_pending && !l.dirty;
                    l.dirty = true;
                    if crate::flags::debug("rail") {
                        rail_log!("parent {p} to commit (frame pending: {}, configured: {})", l.frame_pending, l.configured);
                    }
                }
            }
        }
        if !first_frames.is_empty() && super::caps::is_wslg() {
            for id in first_frames {
                let timer = Timer::from_duration(NUDGE_AFTER);
                let _ = self.loop_handle.insert_source(timer, move |_, _, app: &mut App| {
                    app.rail_nudge(id);
                    TimeoutAction::Drop
                });
            }
        }
        if again {
            self.rail_present(qh);
        }
    }

    /// WSLg: popup `id` showed its first frame a moment ago. A 1x1 transparent
    /// surface goes under its window (placed with the window's next commit) and away
    /// again after NUDGE_HOLD; see NUDGE_AFTER.
    fn rail_nudge(&mut self, id: u32) {
        let qh = self.qh.clone();
        let Some(rail) = self.rail.as_mut() else { return };
        let Some(Local { role: Role::Popup { parent, .. }, mapped: true, .. }) = rail.windows.get(&id).and_then(|r| r.local.as_ref()) else { return };
        let parent = *parent;
        let Some(pl) = rail.windows.get_mut(&parent).and_then(|r| r.local.as_mut()) else { return };
        let Some(sc) = self.subcompositor.as_ref() else { return };
        let parent_surface = pl.surface().clone();
        let mut pool = match SlotPool::new(4, &self.shm) {
            Ok(p) => p,
            Err(e) => return eprintln!("remoteapp: nudge buffer failed ({e})"),
        };
        let (buffer, canvas) = match pool.create_buffer(1, 1, 4, wl_shm::Format::Argb8888) {
            Ok(b) => b,
            Err(e) => return eprintln!("remoteapp: nudge buffer failed ({e})"),
        };
        canvas.fill(0);
        let (sub, surface) = sc.create_subsurface(parent_surface.clone(), &qh);
        // Synchronized: shown with the window's next commit, already placed under it.
        // (desync, it could show before the placement applies, on top: the active one.)
        sub.place_below(&parent_surface);
        if buffer.attach_to(&surface).is_err() {
            sub.destroy();
            surface.destroy();
            return;
        }
        surface.damage_buffer(0, 0, 1, 1);
        surface.commit();
        // That commit: the window drawn again now.
        pl.dirty = true;
        if crate::flags::debug("rail") {
            rail_log!("popup {id}: nudge surface made under {parent}");
        }
        self.rail_present(&qh);
        let timer = Timer::from_duration(NUDGE_HOLD);
        let mut keep = Some((buffer, pool));
        let _ = self.loop_handle.insert_source(timer, move |_, _, _: &mut App| {
            sub.destroy();
            surface.destroy();
            keep.take();
            if crate::flags::debug("rail") {
                rail_log!("popup {id}: nudge surface gone");
            }
            TimeoutAction::Drop
        });
    }

    /// A frame callback for one of our windows: a size that waited for it is taken. True if
    /// `surface` is a RemoteApp window.
    pub(super) fn rail_frame_done(&mut self, surface: &WlSurface, qh: &QueueHandle<Self>) -> bool {
        let Some(rail) = self.rail.as_mut() else { return false };
        for (&id, r) in &mut rail.windows {
            if let Some(l) = r.local.as_mut().filter(|l| l.surface() == surface) {
                l.frame_pending = false;
                if crate::flags::debug("rail") && matches!(l.role, Role::Popup { .. }) {
                    rail_log!("popup frame done");
                }
                if let (Role::Toplevel(w), true) = (&l.role, maximize_again(l.show, l.maximizing, l.refused, l.maximize_left)) {
                    w.set_maximized();
                    l.refused = false;
                    l.maximize_left -= 1;
                    if crate::flags::debug("rail") {
                        rail_log!("a maximize the desktop didn't follow is asked again");
                    }
                }
                self.rail_take_resize(id, qh);
                return true;
            }
        }
        false
    }

    /// A toplevel was configured: it can be drawn now, at the compositor's size while it
    /// resizes it. True if it is a RemoteApp window.
    pub(super) fn rail_configure(&mut self, window: &Window, c: &WindowConfigure, qh: &QueueHandle<Self>) -> bool {
        let desk = { let d = self.shared.desktop(); (d.width, d.height) };
        let Some(rail) = self.rail.as_mut() else { return false };
        let extent = rail.extent(desk);
        let found = rail.windows.iter().find(|(_, r)| matches!(&r.local, Some(Local { role: Role::Toplevel(w), .. }) if w == window));
        let Some(id) = found.map(|(&id, _)| id) else { return false };
        let scale = rail.scale_of(id);
        let Some(r) = rail.windows.get_mut(&id) else { return false };
        let free = r.sized_by_desktop(super::caps::is_gnome());
        let Some(l) = r.local.as_mut() else { return false };
        if crate::flags::debug("rail") {
            rail_log!("window {id} configured: {:?}, maximized {}, resizing {}, active {}; resize {:?}", c.new_size, c.is_maximized(), c.is_resizing(), c.is_activated(), l.resize.as_ref().map(|rs| (rs.started, rs.pointer_back)));
        }
        // While its edge is dragged, KWin and GNOME send a size for every step of the pointer
        // (200 a second seen). Each drawn, a large window took all the time there is, and
        // the server's answers lay unread for over a second.
        let same = l.state.replace(c.state) == Some(c.state);
        let back = l.resize.as_ref().is_some_and(|rs| rs.pointer_back);
        if super::waits_for_frame(c.is_resizing() && same && !back, l.frame_pending, l.drawn_at, std::time::Instant::now()) {
            l.resizing_to = Some(c.clone());
            if !std::mem::replace(&mut l.resize_wait, true) {
                let _ = self.loop_handle.insert_source(Timer::from_duration(super::RESIZE_FRAME_WAIT), move |_, _, app: &mut App| {
                    if let Some(l) = app.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)?.local.as_mut()) {
                        l.resize_wait = false;
                    }
                    app.rail_take_resize(id, &app.qh());
                    TimeoutAction::Drop
                });
            }
            return true;
        }
        // One that says nothing of a size ends a drag at the one that waited.
        let waited = l.resizing_to.take().filter(|_| c.new_size.0.is_none()).map(|w| w.new_size);
        l.configured = true;
        l.frame_pending = false;
        l.dirty = true;
        let mut done = false;
        let mut live = false;
        // Left maximized: the remote window's size again. Left maximized here while
        // the remote window still is (the compositor's own doing): restored remotely too.
        let mut unmaximized = false;
        let mut restore_remote = false;
        let was = std::mem::replace(&mut l.maximized, c.is_maximized());
        if l.maximized {
            l.maximizing = false;
        }
        l.refused = l.maximizing;
        if l.unmaximizing && !l.maximized {
            l.unmaximizing = false;
            unmaximized = true;
        } else if was && !l.maximized && l.show == SW_MAXIMIZE && !l.maximizing {
            restore_remote = true;
        }
        // Maximized here (the compositor's shortcut, a drag to the top) while the remote
        // window isn't: maximized there too, or its menu and buttons would still offer it.
        let maximize_remote = l.maximized && !was && !l.unmaximizing && l.show != SW_MAXIMIZE && l.show != SW_MINIMIZE;
        if maximize_remote {
            l.show = SW_MAXIMIZE;
            l.resize = None;
            l.anchor = (false, false);
            // Unless the server follows, it goes back (`rail_await_answer`).
            l.awaiting_size = true;
            l.sent = None;
            l.sent_at = Some(std::time::Instant::now());
            window.set_min_size(None);
            window.set_max_size(None);
            window.commit();
        }
        let given = c.new_size.0.zip(c.new_size.1).map(|(w, h)| (w.get(), h.get()));
        let before = std::mem::replace(&mut l.given, given);
        let normal = !l.maximized && !was && !unmaximized && !l.unmaximizing && l.show != SW_MAXIMIZE && l.show != SW_MINIMIZE;
        let own = free && normal && l.resize.is_none() && desktop_sized(given, before, held_local(l.size, extent, scale), l.sized_at.map(|t| t.elapsed()));
        // Maximized, the compositor's size; the remote picture shows from the corner.
        if !l.maximized {
            l.maximized_size = None;
        }
        if let (SW_MAXIMIZE, (Some(w), Some(h))) = (l.show, c.new_size) {
            let size = to_remote((w.get(), h.get()), scale);
            if size != l.size {
                l.size = size;
            }
            if l.maximized {
                l.maximized_size = Some(size);
            }
        }
        if let (true, Some(given)) = (own, given) {
            self.rail_take_size(id, given, c.is_resizing());
        }
        if maximize_remote {
            // Dropped at the top of the screen: the server's move loop is over.
            self.rail_end_held();
            self.rail_send(RailCommand::SysCommand { id, command: SC_MAXIMIZE });
            self.rail_await_answer(id);
        }
        self.rail_learn_work_area(id);
        let Some(r) = self.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)) else { return true };
        let Some(l) = r.local.as_mut() else { return true };
        if let Some(rs) = l.resize.as_mut() {
            if let (Some(w), Some(h)) = waited.unwrap_or(c.new_size) {
                let size = to_remote((w.get(), h.get()), scale);
                let size = (size.0.clamp(rs.min.0, rs.max.0), size.1.clamp(rs.min.1, rs.max.1));
                if size != l.size {
                    l.size = size;
                    // Windows redraws at each size as it goes: one size in flight at a
                    // time (or after a while without an answer).
                    let idle = l.sent.is_none() || l.sent_at.is_none_or(|t| t.elapsed() >= LIVE_RESIZE_WAIT);
                    live = idle && c.is_resizing();
                }
            }
            if c.is_resizing() {
                rs.started = true;
            }
            done = resize_over(rs.started, c.is_resizing(), rs.pointer_back);
        }
        if live && !done {
            self.rail_send_size(id);
        }
        if done {
            self.rail_end_resize(id, qh);
        }
        if restore_remote {
            self.rail_send(RailCommand::SysCommand { id, command: SC_RESTORE });
        }
        if unmaximized {
            // Sent to its place already, its size is as the server told it all the same.
            if let Some(r) = self.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)) {
                let size = r.size;
                if let Some(l) = r.local.as_mut() {
                    (l.size, l.moved_over, l.dirty) = (size, 0, true);
                }
            }
            // Held at the remote window's size again. rail_sync does that only for a new
            // size, and a maximize taken back before it was confirmed changed none.
            // They go with the picture at that size, drawn at once or a moment from now
            // (`keeps_picture`): in a commit before it, the large one would show there.
            if let Some(r) = self.rail.as_ref().and_then(|rail| rail.windows.get(&id)) {
                if let Some(Local { role: Role::Toplevel(w), mapped, .. }) = &r.local {
                    hold(w, r.sized_by_desktop(super::caps::is_gnome()), held_local(r.size, extent, scale));
                    if !mapped {
                        w.commit();
                    }
                }
            }
            // Back to the remote window's size (rail_sync draws).
            self.rail_sync(id, qh);
        } else {
            self.rail_present(qh);
        }
        true
    }

    /// The newest size of a drag of window `id`'s edge, if one waits: the window takes it
    /// (and draws).
    fn rail_take_resize(&mut self, id: u32, qh: &QueueHandle<Self>) {
        let Some(l) = self.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)?.local.as_mut()) else { return };
        let (Role::Toplevel(window), Some(c)) = (&l.role, l.resizing_to.take()) else { return };
        let window = window.clone();
        self.rail_configure(&window, &c, qh);
    }

    /// Toplevel `id` is maximized: its size is the screen less the desktop's bars
    /// (GNOME's top bar and dock). Windows, which maximized it to the whole monitor,
    /// hears that as the monitor's work area, and maximizes windows there to it.
    fn rail_learn_work_area(&mut self, id: u32) {
        let desk = { let d = self.shared.desktop(); (d.width, d.height) };
        let on = self.rail_monitor(id);
        let Some(rail) = self.rail.as_mut() else { return };
        let Some(r) = rail.windows.get(&id) else { return };
        let Some(Local { role: Role::Toplevel(_), show: SW_MAXIMIZE, maximized_size: Some(size), outputs, .. }) = r.local.as_ref() else { return };
        // Across two screens, which one it was maximized on shows once it is on that one
        // alone (`rail_surface_output`).
        if rail.layout.is_some() && outputs.len() != 1 {
            return;
        }
        let monitors = if rail.monitors.is_empty() { vec![(0, 0, desk.0 as i32, desk.1 as i32)] } else { rail.monitors.clone() };
        let Some((monitor, area)) = work_area_for(&monitors, r.offset, r.size, *size) else { return };
        // Maximized on another screen than its remote monitor's (moved there maximized):
        // that screen's area isn't this monitor's.
        if !takes_work_area(rail.layout.is_some(), on, monitor) {
            if crate::flags::debug("rail") {
                rail_log!("window {id}: maximized on another screen than its monitor {monitor:?}; work area not taken");
            }
            self.rail_move_over(id);
            return;
        }
        // Nor is its size, while its picture has another scale than that monitor.
        if rail.told(monitor) != rail.scale_of(id) {
            return;
        }
        if rail.work_areas.insert(monitor, area) != Some(area) {
            self.rail_send(RailCommand::WorkArea { left: area.0 as i16, top: area.1 as i16, right: area.2 as i16, bottom: area.3 as i16 });
        }
    }

    /// Toplevel `id` is maximized here on another screen than on the server, whose picture
    /// has that one's size: the server restores it, and once it has, moves it to its
    /// screen's monitor and maximizes it again (`rail_moving_over`). Here it stays as it is.
    fn rail_move_over(&mut self, id: u32) {
        const MAX_TRIES: u8 = 2;
        if self.rail_monitor(id).is_none() {
            return;
        }
        let Some(rail) = self.rail.as_mut().filter(|r| r.held.is_none()) else { return };
        let Some(r) = rail.windows.get_mut(&id).filter(|r| r.show == SW_MAXIMIZE) else { return };
        let Some(l) = r.local.as_mut().filter(|l| l.maximized && l.moving_over.is_none() && l.moved_over < MAX_TRIES) else { return };
        let at = std::time::Instant::now();
        l.moving_over = Some((at, false));
        l.moved_over += 1;
        if crate::flags::debug("rail") {
            rail_log!("window {id} goes to its screen's monitor, maximized");
        }
        self.rail_send(RailCommand::SysCommand { id, command: SC_RESTORE });
        let _ = self.loop_handle.insert_source(Timer::from_duration(AWAIT_SIZE_MAX), move |_, _, app: &mut App| {
            let l = app.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)).and_then(|r| r.local.as_mut());
            if let Some(l) = l.filter(|l| l.moving_over.is_some_and(|(since, _)| since == at)) {
                l.moving_over = None;
                let qh = app.qh();
                app.rail_sync(id, &qh);
            }
            TimeoutAction::Drop
        });
    }

    /// The server told something of window `id`, its show state with it or not (`shown`). True
    /// while it is on its way to its screen's monitor: nothing of that shows here.
    fn rail_moving_over(&mut self, id: u32, shown: bool) -> bool {
        let on = self.rail_monitor(id);
        let Some(rail) = self.rail.as_mut() else { return false };
        let monitors = rail.monitors.clone();
        // Windows sizes it anew there, at another scale.
        let by = on.map_or(1.0, |m| rail.told(m) / rail.scale_of(id));
        let Some(r) = rail.windows.get_mut(&id) else { return false };
        let (show, size, offset, margins) = (r.show, r.size, r.offset, r.margins);
        let Some((l, (since, again))) = r.local.as_mut().and_then(|l| l.moving_over.map(|m| (l, m))) else { return false };
        let there = on.is_some() && monitor_at(&monitors, offset, size) == on;
        let step = move_over_step(l.maximized && on.is_some(), show, shown, there, again);
        let (MoveOver::Again, Some(m)) = (step, on) else {
            if step == MoveOver::Over {
                l.moving_over = None;
                l.dirty = true;
            }
            return step != MoveOver::Over;
        };
        l.moving_over = Some((since, true));
        let rect = placed((m.0, m.1), margins, size, area_before((m.0, m.1), m, by));
        self.rail_send(RailCommand::Move { id, left: rect.0, top: rect.1, right: rect.2, bottom: rect.3 });
        self.rail_send(RailCommand::SysCommand { id, command: SC_MAXIMIZE });
        true
    }

    /// The remote monitor (left, top, right, bottom) of the local screen toplevel `id`
    /// is on, when the remote desktop covers the local screens and that monitor has room for
    /// a window as large as the screen (`has_room`: where Windows was told another scale than
    /// the screen's, it may not); `None` otherwise, or before it is on one.
    fn rail_monitor(&self, id: u32) -> Option<Edges> {
        let rail = self.rail.as_ref()?;
        let (layout, _) = rail.layout.as_ref()?;
        let output = rail.windows.get(&id)?.local.as_ref()?.screen.as_ref()?;
        let o = self.outputs().into_iter().find(|o| &o.wl == output)?.info;
        let m = layout.monitors.iter().find(|m| m.output_id == o.id)?;
        let m = (m.left, m.top, m.right, m.bottom);
        has_room(m, (o.logical_width, o.logical_height), rail.told(m)).then_some(m)
    }

    /// A RemoteApp toplevel's `surface` entered (`entered`) or left local screen
    /// `output`. On another screen (`on_screens`), its remote window goes to that
    /// screen's monitor (`Rail::place`); on one screen alone, a maximized one learns that
    /// screen's work area.
    pub(super) fn rail_surface_output(&mut self, surface: &WlSurface, output: &WlOutput, entered: bool) {
        let Some(rail) = self.rail.as_mut() else { return };
        let found = rail.windows.iter_mut().find_map(|(k, r)| r.local.as_mut().filter(|l| matches!(l.role, Role::Toplevel(_)) && l.surface() == surface).map(|l| (*k, l)));
        let Some((id, l)) = found else { return };
        if on_screens(&mut l.outputs, &mut l.screen, output, entered) {
            (l.place_tries, l.moved_over) = (0, 0);
            if crate::flags::debug("rail") {
                rail_log!("window {id} moved to another screen, of monitor {:?}", self.rail_monitor(id));
            }
            self.rail_end_held_over(id);
            self.rail_place(id);
        }
        self.rail_learn_work_area(id);
    }

    /// The screen toplevel `surface` is on is at `scale` now: it and its menus are drawn at
    /// that screen's pixels.
    pub(super) fn rail_surface_scale(&mut self, surface: &WlSurface, scale: f64, qh: &QueueHandle<Self>) {
        let Some(rail) = self.rail.as_mut() else { return };
        let found = rail.windows.iter_mut().find_map(|(k, r)| r.local.as_mut().filter(|l| matches!(l.role, Role::Toplevel(_)) && l.surface() == surface).map(|l| (*k, l)));
        let Some((id, l)) = found else { return };
        if l.screen_scale.replace(scale) == Some(scale) {
            return;
        }
        if crate::flags::debug("rail") {
            rail_log!("window {id} is on a screen at scale {scale}");
        }
        for (k, r) in rail.windows.iter_mut() {
            if let Some(l) = r.local.as_mut().filter(|l| *k == id || matches!(l.role, Role::Popup { parent, .. } if parent == id)) {
                l.dirty = true;
            }
        }
        self.rail_present(qh);
    }

    /// Send window `id`'s local size to the server: from where it is, right and bottom
    /// edges moved, with its invisible borders once known (`rail_learn_margins`).
    fn rail_send_size(&mut self, id: u32) {
        let Some(r) = self.rail.as_mut().and_then(|rail| rail.windows.get_mut(&id)) else { return };
        let (offset, margins, scale) = (r.offset, r.margins, r.scale);
        // A size of our own: none that comes back now is Windows' for another scale.
        // (Unless it was sent there a moment ago: Windows' may be on its way.)
        let crosses = r.crosses();
        let Some(l) = r.local.as_mut() else { return };
        match r.crossing.as_mut() {
            Some(c) if crosses => c.from = l.size,
            Some(c) => {
                r.kept = Some(c.to);
                r.crossing = None;
            }
            None => {}
        }
        l.moved_as = None;
        let rect = placed(offset, margins, l.size, (i32::MIN / 2, i32::MIN / 2, i32::MAX / 2, i32::MAX / 2));
        l.sent = Some(rect);
        l.sent_at = Some(std::time::Instant::now());
        l.sent_size = Some(l.size);
        let (resizing, size) = (l.resize.is_some(), l.size);
        r.natural = (scale > 0.0).then_some((f64::from(size.0) / scale, f64::from(size.1) / scale));
        self.rail_send_move(id, rect);
        self.rail_await_answer(id);
        // Without an answer in time, the latest size goes anyway.
        if resizing {
            let timer = Timer::from_duration(LIVE_RESIZE_WAIT);
            let _ = self.loop_handle.insert_source(timer, move |_, _, app: &mut App| {
                app.rail_resize_catch_up(id);
                TimeoutAction::Drop
            });
        }
    }

    /// During a resize, send the local size if it changed since the last one sent (the
    /// pointer stopped while a size was in flight: the last one would wait for release).
    fn rail_resize_catch_up(&mut self, id: u32) {
        let Some(l) = self.rail.as_ref().and_then(|rail| rail.windows.get(&id)).and_then(|r| r.local.as_ref()) else { return };
        if l.resize.is_some() && l.sent_size != Some(l.size) {
            self.rail_send_size(id);
        }
    }

    /// The last window we showed is gone. A RemoteApp session would stay behind with
    /// whatever the server or the program leaves running (hidden windows, updaters), and
    /// the next start would add a window to it; so, unless a window shows again within
    /// `logoff_after` (a program swapping its splash for its main window, say; a little longer
    /// while one waits for its first frame: FIRST_FRAME_ROUNDS; and while a program just
    /// started has shown none), the session is logged off, by starting `logoff.exe` in it, without a console window
    /// (`conhost.exe --headless`; Windows 11 would show one). The server then ends the
    /// connection, which ends this client. If it doesn't (the program isn't allowed, say),
    /// the connection is closed after LOGOFF_WAIT, leaving the session to the server's
    /// disconnected-session policy; unless a window showed meanwhile (see `logging_off`).
    fn rail_last_closed(&mut self) {
        if let Some(after) = self.rail.as_ref().map(Rail::logoff_wait) {
            self.rail_log_off_after(after);
        }
    }

    /// A desktop is to open on the same computer: with no window left, the session waits for
    /// no other program, only as long as one never shared does (a program may be swapping its
    /// splash for its main window).
    pub(super) fn rail_make_way(&mut self) {
        let Some(rail) = self.rail.as_mut().filter(|r| r.last_closed && r.toplevels() == 0 && !r.logging_off) else { return };
        rail.makes_way = true;
        let after = rail.logoff_wait();
        eprintln!("remoteapp: a desktop is to open here: not waiting for another program");
        self.rail_log_off_after(after);
    }

    /// Tell the app whether the session has no window left, if that changed.
    fn rail_tell_unused(&mut self) {
        if let Some(on) = self.rail.as_mut().and_then(Rail::unused_news) {
            self.host_send(hostproto::ToApp::Unused(on));
        }
    }

    /// The wait before the logoff (see [`rail_last_closed`](Self::rail_last_closed)), from now;
    /// one that runs is over.
    fn rail_log_off_after(&mut self, after: Duration) {
        let Some(rail) = self.rail.as_mut() else { return };
        rail.closed_round = rail.closed_round.wrapping_add(1);
        let closed = rail.closed_round;
        let timer = Timer::from_duration(after);
        let mut rounds = 0;
        let _ = self.loop_handle.insert_source(timer, move |_, _, app: &mut App| {
            let Some(rail) = app.rail.as_mut().filter(|r| r.closed_round == closed) else { return TimeoutAction::Drop };
            if rail.toplevels() > 0 || rail.logging_off || rail.starting_again || rail.backgrounded || app.session.is_none() {
                return TimeoutAction::Drop;
            }
            // The connection is being made again, and the program perhaps started again; or
            // another was asked for, and has yet to show.
            if rail.unsettled() || rail.programs.awaits_window(std::time::Instant::now()) {
                return TimeoutAction::ToDuration(LOGOFF_AFTER);
            }
            if rail.first_frame_awaited() && rounds < FIRST_FRAME_ROUNDS {
                rounds += 1;
                return TimeoutAction::ToDuration(LOGOFF_AFTER);
            }
            // Another program is still there, in the notification area, say: not ours to end.
            if rail.another_hidden() {
                app.rail_to_background();
                return TimeoutAction::Drop;
            }
            rail.logging_off = true;
            rail.logoff_round = rail.logoff_round.wrapping_add(1);
            let round = rail.logoff_round;
            eprintln!("remoteapp: the last window closed; logging off the remote session");
            app.rail_log_off();
            let timer = Timer::from_duration(LOGOFF_WAIT);
            let _ = app.loop_handle.insert_source(timer, move |_, _, app: &mut App| {
                // Still this logoff: not one a window held up, then started again.
                let waiting = app.rail.as_ref().is_some_and(|r| r.logging_off && r.logoff_round == round);
                if waiting && app.session.is_some() {
                    eprintln!("remoteapp: the server didn't log off; disconnecting");
                    app.disconnect();
                }
                TimeoutAction::Drop
            });
            TimeoutAction::Drop
        });
    }

    /// What is left of the session has no window to see: it is disconnected, not logged off,
    /// and a desktop notice says so.
    fn rail_to_background(&mut self) {
        let Some(rail) = self.rail.as_mut() else { return };
        rail.backgrounded = true;
        eprintln!("remoteapp: the last window was hidden, not closed; disconnecting");
        crate::notify::program_hidden();
        self.disconnect();
    }

    /// The remote session switched to a screen the server tells no windows of: ours are
    /// frozen, and nothing in them could say why. If it lasts, a desktop notice does,
    /// until the session is back.
    fn rail_other_screen(&mut self) {
        let Some(round) = self.rail.as_ref().map(|r| r.other_round) else { return };
        let _ = self.loop_handle.insert_source(Timer::from_duration(OTHER_SCREEN_AFTER), move |_, _, app: &mut App| {
            if let Some(rail) = app.rail.as_mut().filter(|r| r.other_round == round && r.waits_on_other_screen()) {
                eprintln!("remoteapp: the remote computer shows a screen that isn't the program's (locked, or asking for permission, say)");
                let (summary, body) = crate::notify::OTHER_SCREEN;
                rail.other_notice = crate::notify::Notice::show(summary, body);
            }
            TimeoutAction::Drop
        });
    }

    /// The program didn't start and nothing is on screen: end the session, or it would
    /// stay behind unseen. A window waiting for its first frame (another program's, in a
    /// session that was there already) has as long as in `rail_last_closed` to show.
    fn rail_end_unstarted(&mut self) {
        let mut rounds = 0;
        let _ = self.loop_handle.insert_source(Timer::immediate(), move |_, _, app: &mut App| {
            let Some(rail) = app.rail.as_ref().filter(|r| r.not_started.is_some()) else { return TimeoutAction::Drop };
            if rail.first_frame_awaited() && rounds < FIRST_FRAME_ROUNDS {
                rounds += 1;
                return TimeoutAction::ToDuration(LOGOFF_AFTER);
            }
            app.ended.get_or_insert(remote::EndReason::Local);
            TimeoutAction::Drop
        });
    }

    /// Why the session ends, if it is that the program didn't start.
    pub fn rail_not_started(&mut self) -> Option<String> {
        self.rail.as_mut()?.not_started.take().filter(|why| !why.is_empty())
    }

    /// Log the remote session off ([`LOGOFF_COMMAND`]).
    fn rail_log_off(&self) {
        let (program, arguments) = LOGOFF_COMMAND;
        self.rail_send(RailCommand::Execute { program: program.into(), arguments: arguments.into(), in_folder: false });
    }

    /// The user closed a toplevel: ask the remote window to close, as its own close
    /// button would. True if it is a RemoteApp window.
    pub(super) fn rail_close(&mut self, window: &Window) -> bool {
        let Some(rail) = self.rail.as_mut() else { return false };
        let found = rail.windows.iter_mut().find(|(_, r)| matches!(&r.local, Some(Local { role: Role::Toplevel(w), .. }) if w == window));
        let Some((&id, r)) = found else { return false };
        r.asked_to_close = Some(std::time::Instant::now());
        self.rail_send(RailCommand::SysCommand { id, command: SC_CLOSE });
        true
    }

    /// The remote desktop point under the pointer at `pos` on `surface`, if it is a
    /// RemoteApp window.
    pub(super) fn rail_point(&self, surface: &WlSurface, pos: (f64, f64)) -> Option<(i32, i32)> {
        let rail = self.rail.as_ref()?;
        let (&id, r) = rail.windows.iter().find(|(_, r)| r.local.as_ref().is_some_and(|l| l.surface() == surface))?;
        let l = r.local.as_ref()?;
        // Menus may show away from where the server has them (a popup's own points count from
        // its corner, wherever it is).
        let by = rail.bend(id, pos, rail.pressed.filter(|_| !self.buttons_down.is_empty()));
        // Shown unscaled while the sizes differ (a resize not yet applied remotely).
        let dx = if l.anchor.0 { r.size.0 as f64 - l.size.0 as f64 } else { 0.0 };
        let dy = if l.anchor.1 { r.size.1 as f64 - l.size.1 as f64 } else { 0.0 };
        // A cropped popup's surface starts at the crop.
        let (dx, dy) = (dx + f64::from(l.crop.0), dy + f64::from(l.crop.1));
        let (ox, oy) = rail.origin();
        let s = rail.scale_of(id);
        Some((r.offset.0 + (pos.0 * s + dx).floor() as i32 - ox + by.0, r.offset.1 + (pos.1 * s + dy).floor() as i32 - oy + by.1))
    }

    /// `--debug=rail`: trace a pointer event on a RemoteApp window. Enter and leave are
    /// always logged; motion on popups (menus), and on our other windows while one
    /// shows, with the crop and the remote point it maps to. `taken` names the handler that kept the event from going to the
    /// server, if one did.
    pub(super) fn rail_trace(&self, e: &PointerEvent, taken: Option<&str>) {
        let Some(rail) = self.rail.as_ref() else { return };
        if !crate::flags::debug("rail") {
            return;
        }
        let found = rail.windows.iter().find_map(|(id, r)| r.local.as_ref().filter(|l| l.surface() == &e.surface).map(|l| (*id, r, l)));
        let what = match found {
            Some((id, _, l)) => match l.role {
                Role::Popup { parent, .. } => format!("popup {id} (of {parent})"),
                Role::Toplevel(_) => format!("window {id}"),
            },
            None => "other surface".to_string(),
        };
        let is_popup = found.is_some_and(|(_, _, l)| matches!(l.role, Role::Popup { .. }));
        // While a menu shows, motion over its window too (from one menu-bar item to the
        // next).
        let menu_open = rail.windows.values().any(|r| r.local.as_ref().is_some_and(|l| matches!(l.role, Role::Popup { .. }) && l.mapped));
        let event = match e.kind {
            PointerEventKind::Enter { .. } => "enter",
            PointerEventKind::Leave { .. } => "leave",
            PointerEventKind::Motion { .. } if is_popup || (menu_open && found.is_some()) => "motion",
            _ => return,
        };
        let (x, y) = e.position;
        let mut line = format!("pointer {event} {what} at {x:.1},{y:.1}");
        if let Some((_, r, l)) = found {
            if let Some((rx, ry)) = self.rail_point(&e.surface, e.position) {
                line += &format!(" -> remote {rx},{ry}");
            }
            line += &format!(" (window at {:?} size {:?}, shown {:?}, crop {:?})", r.offset, r.size, l.size, l.crop);
        }
        if let Some(t) = taken {
            line += &format!(", taken by {t}");
        }
        rail_log!("{line}");
    }

    /// Keyboard focus moved to `surface` (`None`: away from us): tell the server which
    /// window is active, as mstsc does.
    pub(super) fn rail_focus(&mut self, surface: Option<&WlSurface>) {
        let Some(rail) = self.rail.as_mut() else { return };
        // A click on a menu gives the keyboard to the menu's surface (WSLg): that is its
        // window's focus still.
        let id = surface.and_then(|s| {
            rail.windows.iter().find_map(|(k, r)| match &r.local {
                Some(l) if l.surface() == s => Some(match l.role {
                    Role::Toplevel(_) => *k,
                    Role::Popup { parent, .. } => parent,
                }),
                _ => None,
            })
        });
        let Some((old, id)) = rail.change_focus(id) else { return };
        match (old, id) {
            // Back (from one of its menus, say) to the window the server has active: an
            // activate now would close its menus, and the click that brought it here with
            // them.
            (_, Some(n)) if rail.has_active(n) && rail.windows.get(&n).is_none_or(|r| r.show != SW_MINIMIZE) => {}
            (_, Some(n)) => {
                // Brought back from the taskbar: restored remotely too.
                let back = rail.windows.get_mut(&n).is_some_and(|r| r.ask_back(std::time::Instant::now()));
                if back {
                    self.rail_send(RailCommand::SysCommand { id: n, command: SC_RESTORE });
                }
                self.rail_activate(n);
            }
            // Focus left: the server is told a moment later, and only if it didn't come
            // to another of our windows meanwhile (Wayland sends leave before enter). A
            // deactivate just before an activate leaves the server with no active window.
            (Some(o), None) => {
                let timer = Timer::from_duration(DEACTIVATE_AFTER);
                let _ = self.loop_handle.insert_source(timer, move |_, _, app: &mut App| {
                    if app.rail.as_ref().is_some_and(|r| r.focused.is_none()) {
                        // What was typed there still goes first.
                        app.rail_go_on();
                        if let Some(rail) = app.rail.as_mut() {
                            rail.let_go = true;
                        }
                        app.rail_send(RailCommand::Activate { id: o, active: false });
                    }
                    TimeoutAction::Drop
                });
            }
            (None, None) => {}
        }
    }
}

/// A program as the server names it.
#[cfg(test)]
fn application(process: u32, image: &str) -> freerdp::RailApplication {
    freerdp::RailApplication { id: String::new(), process: Some(process), image: image.into() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A restore told in two orders: the state, then the place and size.
    #[test]
    fn a_restored_window_waits_for_its_place() {
        let mut r = Remote { show: 5, size: (1368, 843), style: WS_CAPTION, ..Default::default() };
        r.merge(&RailWindow { show: Some(SW_MINIMIZE), ..RailWindow::default() });
        r.merge(&RailWindow { offset: Some((-32000, -32000)), size: Some((160, 28)), ..RailWindow::default() });
        assert_eq!(r.show_state(), SW_MINIMIZE);
        r.merge(&RailWindow { show: Some(5), ..RailWindow::default() });
        assert_eq!(r.show_state(), SW_MINIMIZE, "still at the parked size");
        r.merge(&RailWindow { offset: Some((0, 0)), size: Some((1368, 843)), ..RailWindow::default() });
        assert_eq!(r.show_state(), 5);
        r.merge(&RailWindow { show: Some(SW_HIDE), offset: Some((-32000, -32000)), ..RailWindow::default() });
        assert_eq!(r.show_state(), SW_HIDE);

        // Minimized with its old place, and parked in an order after that.
        r.merge(&RailWindow { show: Some(SW_MINIMIZE), offset: Some((0, 0)), ..RailWindow::default() });
        r.merge(&RailWindow { offset: Some(PARKED), size: Some((160, 28)), ..RailWindow::default() });
        r.merge(&RailWindow { show: Some(5), ..RailWindow::default() });
        assert_eq!(r.show_state(), SW_MINIMIZE);
        r.merge(&RailWindow { offset: Some((0, 0)), size: Some((1368, 843)), ..RailWindow::default() });
        assert_eq!(r.show_state(), 5);

        // Shown again before it was parked: at that place later, it is no minimized one.
        r.merge(&RailWindow { show: Some(SW_MINIMIZE), ..RailWindow::default() });
        r.merge(&RailWindow { show: Some(5), ..RailWindow::default() });
        assert_eq!(r.show_state(), 5);
        r.merge(&RailWindow { offset: Some(PARKED), ..RailWindow::default() });
        assert_eq!(r.show_state(), 5);

        // One with invisible borders (Explorer), which aren't part of its place.
        r.merge(&RailWindow { show: Some(SW_MINIMIZE), ..RailWindow::default() });
        r.merge(&RailWindow { offset: Some((-31993, -32000)), size: Some((146, 21)), ..RailWindow::default() });
        r.merge(&RailWindow { show: Some(5), ..RailWindow::default() });
        assert_eq!(r.show_state(), SW_MINIMIZE);

        // A program that puts its window there itself: it is to be brought back.
        let mut r = Remote { style: WS_CAPTION, ..Default::default() };
        r.merge(&RailWindow { show: Some(5), offset: Some(PARKED), size: Some((640, 400)), ..RailWindow::default() });
        assert_eq!(r.show_state(), 5);
    }

    /// A second copy in the same session is worse than none: only a session that is
    /// clearly a new one gets the program again at once.
    #[test]
    fn only_a_new_session_gets_the_program_again() {
        use RailSession::{Another, Same, Unknown};
        let back = |shown: &[u32], named, resynced| Back { shown: shown.iter().copied().collect(), named, resynced, ..Back::default() };
        assert_eq!(start_again(Another, &back(&[1], false, true), false), Again::Start);
        // Whatever it shows already, and if nothing was shown before the cut.
        assert_eq!(start_again(Another, &back(&[], false, false), true), Again::Start);
        // The user had closed it.
        assert_eq!(start_again(Another, &Back { closed: true, ..back(&[1], false, true) }, false), Again::End);
        // The windows are back: whatever the number, it is the same.
        assert_eq!(start_again(Another, &back(&[1], true, true), false), Again::No);
        // The same number (a computer that restarted gives its first session the same
        // again), or none to go by: all the windows gone, and nothing else to see.
        for session in [Same, Unknown] {
            assert_eq!(start_again(session, &back(&[1], false, true), false), Again::Wait);
            assert_eq!(start_again(session, &Back { closed: true, ..back(&[1], false, true) }, false), Again::No);
            assert_eq!(start_again(session, &back(&[1], true, true), false), Again::No);
            assert_eq!(start_again(session, &back(&[1], false, true), true), Again::No);
            assert_eq!(start_again(session, &back(&[1], false, false), false), Again::No);
            assert_eq!(start_again(session, &back(&[], false, true), false), Again::No);
        }
    }

    /// The connection made again, and the server's whole list: `named`.
    fn reconnected_to(rail: &mut Rail, named: &[u32]) {
        rail.reconnected();
        rail.resync = Some(HashSet::new());
        for &id in named {
            rail.entry(id);
        }
        for id in rail.resync_end() {
            rail.forget(id);
        }
    }

    fn on_screen(ids: &[u32]) -> Rail {
        let mut rail = Rail::default();
        for &id in ids {
            rail.entry(id).unwrap().was_shown = true;
        }
        rail
    }

    /// The computer restarted, and its first session has the same number (review
    /// 2026-12-26 #22, second round).
    #[test]
    fn a_restarted_computer_gets_the_program_again() {
        let mut rail = on_screen(&[1]);
        rail.entry(2); // hidden: the shell's, say
        // A new session's own window may have a hidden one's number.
        reconnected_to(&mut rail, &[2, 3]);
        assert_eq!(rail.hooked(RailSession::Same), Again::Wait);
        assert!(rail.unsettled());
        // Hooked again meanwhile: one timer is enough.
        assert_eq!(rail.hooked(RailSession::Same), Again::No);
        assert!(rail.waited(rail.back_round));
        rail.leave_old(true);
        assert!(rail.starting_again && !rail.unsettled());
        assert!(!rail.waited(rail.back_round), "once");
        // Hidden windows' numbers say nothing where the session has another number, either.
        let mut rail = on_screen(&[1]);
        rail.entry(2);
        reconnected_to(&mut rail, &[2]);
        assert_eq!(rail.hooked(RailSession::Another), Again::Start);
    }

    /// A server that names the windows only after its list: no second copy.
    #[test]
    fn windows_named_late_keep_the_program_from_starting_twice() {
        let mut rail = on_screen(&[1]);
        reconnected_to(&mut rail, &[]);
        assert_eq!(rail.hooked(RailSession::Same), Again::Wait);
        rail.entry(1);
        assert!(!rail.waited(rail.back_round) && !rail.unsettled());
        // Another window to see, the program's perhaps.
        let mut rail = on_screen(&[1]);
        reconnected_to(&mut rail, &[]);
        assert_eq!(rail.hooked(RailSession::Same), Again::Wait);
        let r = rail.entry(5).unwrap();
        (r.show, r.size) = (1, (300, 200));
        assert!(!rail.waited(rail.back_round));
        // Broken again meanwhile: that timer does nothing, and the next connection's has
        // what this one went by.
        let mut rail = on_screen(&[1]);
        reconnected_to(&mut rail, &[]);
        assert_eq!(rail.hooked(RailSession::Same), Again::Wait);
        let round = rail.back_round;
        rail.broke = Some(std::time::Instant::now());
        assert!(!rail.waited(round) && rail.unsettled());
        reconnected_to(&mut rail, &[]);
        assert!(!rail.waited(round));
        assert_eq!(rail.hooked(RailSession::Same), Again::Wait);
        assert!(rail.waited(rail.back_round));
    }

    /// Closed by the user just before the connection broke, or while it was broken.
    #[test]
    fn a_program_the_user_closed_isnt_started_again() {
        let now = std::time::Instant::now();
        let asked = |ids: &[u32], before: Duration| {
            let mut rail = on_screen(&[1, 2]);
            rail.windows.get_mut(&2).unwrap().owner = 1;
            ids.iter().for_each(|id| rail.windows.get_mut(id).unwrap().asked_to_close = Some(now));
            rail.broke = Some(now + before);
            rail
        };
        let soon = Duration::from_secs(3);
        for (session, then) in [(RailSession::Same, Again::No), (RailSession::Another, Again::End)] {
            // The windows it owns go with it.
            let mut rail = asked(&[1], soon);
            reconnected_to(&mut rail, &[]);
            assert_eq!(rail.hooked(session), then);
            assert!(!rail.unsettled(), "the session may be logged off");
            rail.programs.ask_for_test(9);
            assert!(rail.programs.asks_now(), "and may start another program until then");
        }
        // It is still there (it asks whether to save, say).
        let mut rail = asked(&[1], soon);
        reconnected_to(&mut rail, &[1]);
        assert_eq!(rail.hooked(RailSession::Another), Again::No);
        // One of its windows only; or long before, and it stayed.
        for mut rail in [asked(&[2], soon), asked(&[1], CLOSED_UNHEARD + soon)] {
            reconnected_to(&mut rail, &[]);
            assert_eq!(rail.hooked(RailSession::Same), Again::Wait);
        }
        // Gone before the connection broke, the session not logged off yet.
        let mut rail = Rail { last_closed: true, ..Rail::default() };
        reconnected_to(&mut rail, &[]);
        assert_eq!(rail.hooked(RailSession::Another), Again::End);
    }

    #[test]
    fn a_reconnect_tells_a_new_session_from_the_old() {
        // Sent again, one of the two: the same session, and the other closed meanwhile.
        let mut rail = on_screen(&[1, 2]);
        rail.reconnected();
        rail.resync = Some(HashSet::new());
        rail.entry(1);
        assert_eq!(rail.resync_end(), [2]);
        assert_eq!(rail.hooked(RailSession::Unknown), Again::No);
        assert!(!rail.starting_again);
        // A window named only as it goes was there too.
        let mut rail = on_screen(&[1]);
        rail.reconnected();
        rail.heard(1);
        rail.forget(1);
        assert_eq!(rail.hooked(RailSession::Another), Again::No);
        // Another session, whose server sends no list: the old windows are to go.
        let mut rail = on_screen(&[1]);
        rail.reconnected();
        assert_eq!(rail.hooked(RailSession::Another), Again::Start);
        assert_eq!(rail.leave_old(true), [1]);
        assert!(rail.starting_again);
        // Hooked again later on the same connection (a monitor layout): nothing to do.
        assert_eq!(rail.hooked(RailSession::Same), Again::No);
        // The old one was being logged off: this one is too.
        let mut rail = on_screen(&[1]);
        rail.logging_off = true;
        rail.reconnected();
        assert_eq!(rail.hooked(RailSession::Another), Again::No);
    }

    /// Uncloaked while the connection was down, a window shows again; one the server says
    /// is cloaked stays hidden, whether it says so before its list of windows or after.
    #[test]
    fn a_reconnect_forgets_which_windows_were_cloaked() {
        let mut rail = Rail::default();
        for id in [1, 2] {
            rail.entry(id).unwrap().cloaked = true;
        }
        rail.reconnected();
        rail.entry(2).unwrap().cloaked = true;
        rail.resync = Some(HashSet::new());
        rail.entry(1);
        rail.entry(2);
        rail.resync_end();
        rail.hooked(RailSession::Same);
        assert_eq!([1, 2].map(|id| rail.windows[&id].cloaked), [false, true]);
    }

    /// Another of the program's windows going meanwhile, hidden before, starts the wait anew.
    #[test]
    fn a_session_that_makes_way_waits_no_longer_again() {
        let mut rail = Rail { logoff_after: LOGOFF_AFTER_SHARED, ..Rail::default() };
        assert_eq!(rail.logoff_wait(), LOGOFF_AFTER_SHARED);
        rail.makes_way = true;
        assert_eq!(rail.logoff_wait(), LOGOFF_AFTER);
        rail.logoff_after = Duration::ZERO;
        assert_eq!(rail.logoff_wait(), Duration::ZERO);
    }

    #[test]
    fn the_app_hears_once_that_no_window_is_left() {
        let mut rail = Rail::default();
        assert_eq!(rail.unused_news(), None);
        rail.last_closed = true;
        assert_eq!([rail.unused_news(), rail.unused_news()], [Some(true), None]);
        rail.last_closed = false;
        assert_eq!([rail.unused_news(), rail.unused_news()], [Some(false), None]);
    }

    #[test]
    fn a_session_that_ends_is_no_other_screen_to_wait_on() {
        let rail = |other_screen, shown_once, logging_off| Rail { other_screen, shown_once, logging_off, ..Rail::default() };
        // Asking for permission as the program starts.
        assert!(rail(true, false, false).waits_on_other_screen());
        // The program's screen; its last window closed; the logoff.
        assert!(!rail(false, false, false).waits_on_other_screen());
        assert!(!rail(true, true, false).waits_on_other_screen());
        assert!(!rail(true, false, true).waits_on_other_screen());
    }

    #[test]
    fn a_program_that_didnt_start_is_why_the_session_ends() {
        let mut rail = Rail::default();
        let why = crate::bridge::not_started("||note\u{202e}pad", 3, 5);
        assert!(rail.start_failed(why.clone()));
        assert_eq!(rail.not_started.as_deref(), Some("||note?pad didn't start: the program isn't on the server's RemoteApp allow list (code 3, 0x5)"));
        // The logoff's own program.
        let mut rail = Rail { logging_off: true, ..Rail::default() };
        assert!(!rail.start_failed(why.clone()) && rail.not_started.is_none());
        // Another program was started, and has yet to show.
        let mut rail = Rail::new("||word", String::new(), true, None);
        assert!(!rail.start_failed(why) && rail.not_started.is_none());
        // Nothing left, and the app knows why: it ends without another word, but for the
        // wait before the logoff.
        let mut rail = Rail::default();
        assert!(rail.start_failed(String::new()) && rail.not_started.as_deref() == Some(""));
        let mut rail = Rail { shown_once: true, ..Rail::default() };
        assert!(!rail.start_failed(String::new()) && rail.not_started.is_none());
    }

    #[test]
    fn a_session_the_app_shares_waits_longer_for_the_next_program() {
        let after = |shared, set| Rail::new("||word", String::new(), shared, set).logoff_after.as_secs();
        assert_eq!((after(false, None), after(true, None), after(true, Some(3))), (2, 15, 3));
    }

    /// A program's window and its dialog, clicked in turn: Windows leaves the dialog active
    /// and says nothing. Each is waited for once, until another window is active.
    #[test]
    fn a_window_the_server_says_nothing_of_is_waited_for_once() {
        let mut rail = Rail::default();
        rail.says_active(Some(9));
        rail.says_nothing(7);
        rail.says_nothing(9);
        assert!(rail.silent.contains(&7) && rail.silent.contains(&9));
        assert!(!rail.has_active(7) && !rail.has_active(9), "asked again");
        rail.says_active(Some(9));
        rail.says_nothing(7);
        assert!(rail.has_active(9), "it said that the dialog is");
        rail.says_active(None);
        rail.says_active(Some(9));
        assert!(rail.silent.contains(&7), "still the dialog");
        rail.says_active(Some(7));
        assert!(rail.silent.is_empty(), "the dialog closed");
        rail.says_nothing(7);
        rail.forget(7);
        assert!(rail.silent.is_empty(), "its number may be another's");
    }

    #[test]
    fn a_window_whose_menu_is_active_isnt_waited_for() {
        let mut rail = Rail::default();
        for (id, owner, style) in [(7, 0, 0), (8, 7, WS_POPUP), (9, 7, 0)] {
            let r = rail.entry(id).unwrap();
            (r.owner, r.style) = (owner, style);
        }
        rail.says_active(Some(8));
        rail.windows.get_mut(&8).unwrap().show = SW_HIDE;
        assert!(!rail.menu_active(7));
        rail.windows.get_mut(&8).unwrap().show = 5;
        assert!(rail.menu_active(7) && !rail.menu_active(9));
        rail.let_go = true;
        assert!(!rail.menu_active(7), "the focus was elsewhere since");
        rail.activates(9);
        assert!(!rail.menu_active(7), "a dialog");
        rail.forget(9);
        assert!(!rail.has_active(9), "the number can be reused");
    }

    /// Back before the server answered that focus left (or with its word from before
    /// that still coming in): the window is activated again.
    #[test]
    fn a_window_let_go_is_activated_again() {
        let mut rail = Rail::default();
        rail.activates(7);
        assert!(rail.has_active(7) && !rail.has_active(8));
        rail.let_go = true;
        assert!(!rail.has_active(7));
        rail.server_active = Some(7);
        assert!(!rail.has_active(7));
        rail.activates(7);
        assert!(rail.has_active(7));
    }

    /// Input for a window waits for the server to have it active, or something newer.
    #[test]
    fn input_waits_for_its_window_to_be_active() {
        let w = Waits { window: 7, before: Some(5), settles: false, behind: None, input: Vec::new() };
        assert!(w.over(Some(7)));
        assert!(!w.over(Some(5)), "word from before");
        assert!(!w.over(None), "none is, for a moment");
        assert!(w.over(Some(9)), "its dialog");
    }

    /// Its window gone, a click that waited isn't one in what lies there now.
    #[test]
    fn a_click_that_waited_goes_with_its_window() {
        use remote::{InputEvent as I, MouseButton::Left};
        let button = |down| I::MouseButton { button: Left, down, x: 5, y: 6 };
        let key = |down| I::Key { scancode: 30, down, repeat: false, keysym: 0 };
        let mut w = Waits { window: 7, before: Some(5), settles: false, behind: None, input: Vec::new() };
        w.input = vec![I::MouseMove { x: 5, y: 6 }, key(true), button(true), button(false), I::Wheel { delta: 120, horizontal: false }, key(false)];
        w.window_gone();
        assert_eq!(w.input, [I::MouseMove { x: 5, y: 6 }, key(true), button(false), key(false)]);
    }

    /// A keyboard move ends with its window, told or not.
    #[test]
    fn a_keyboard_move_ends_with_its_window() {
        let mut rail = on_screen(&[7, 9]);
        rail.key_loop = Some(7);
        rail.forget(9);
        assert_eq!(rail.key_loop, Some(7));
        rail.forget(7);
        assert_eq!(rail.key_loop, None);
    }

    /// A click where the desktop doesn't minimize (sway) brings focus and a press: one
    /// restore, not two.
    #[test]
    fn a_minimized_window_is_asked_back_once() {
        let at = std::time::Instant::now();
        let show = |s| RailWindow { show: Some(s), ..Default::default() };
        let mut r = Remote::default();
        r.merge(&show(5));
        assert!(!r.ask_back(at));
        r.merge(&show(SW_MINIMIZE));
        assert!(r.ask_back(at) && !r.ask_back(at));
        // Never answered: asked again.
        assert!(r.ask_back(at + AWAIT_SIZE_MAX));
        // Back, then minimized again.
        r.merge(&show(SW_MAXIMIZE));
        assert!(!r.ask_back(at));
        r.merge(&show(SW_MINIMIZE));
        assert!(r.ask_back(at));
    }

    #[test]
    fn a_size_the_server_never_answers_stops_being_awaited() {
        let at = std::time::Instant::now();
        assert!(!awaiting(false, Some(at), at));
        assert!(awaiting(true, Some(at), at + AWAIT_SIZE_MAX / 2));
        assert!(!awaiting(true, Some(at), at + AWAIT_SIZE_MAX));
    }

    #[test]
    fn the_servers_sizes_offsets_and_titles_are_kept_in_bounds() {
        let mut r = Remote::default();
        let huge = RailWindow { size: Some((u32::MAX, 70_000)), offset: Some((i32::MIN, i32::MAX)), title: Some("t".repeat(70_000)), ..Default::default() };
        r.merge(&huge);
        let max = layout::MAX_DESKTOP_DIM;
        assert_eq!(r.size, (max as u32, max as u32));
        assert_eq!(r.offset, (-max, max));
        assert_eq!(r.title.len(), crate::prompt::MAX_TITLE);
        r.merge(&RailWindow { size: Some((640, 480)), offset: Some((-8, 20)), ..Default::default() });
        assert_eq!((r.size, r.offset), ((640, 480), (-8, 20)));
    }

    #[test]
    fn a_disabled_document_keeps_its_dialog_active() {
        let mut rail = Rail::default();
        rail.entry(1).unwrap().style = WS_DISABLED;
        let dialog = rail.entry(2).unwrap();
        dialog.owner = 1;
        dialog.show = 5;
        rail.server_active = Some(2);
        assert_eq!(rail.focus_target(1), 2);
        assert_eq!(rail.focus_target(3), 3);
        rail.entry(3).unwrap().owner = 2;
        rail.windows.get_mut(&3).unwrap().show = 5;
        rail.server_active = Some(3);
        assert_eq!(rail.focus_target(1), 3);
        rail.windows.get_mut(&3).unwrap().show = SW_MINIMIZE;
        assert_eq!(rail.focus_target(1), 1);
        rail.server_active = Some(2);
        rail.windows.get_mut(&1).unwrap().style = 0;
        assert_eq!(rail.focus_target(1), 1);
    }

    #[test]
    fn leaving_the_document_after_its_dialog_closes_deactivates_it() {
        let mut rail = Rail::default();
        rail.entry(1).unwrap().style = WS_DISABLED;
        let dialog = rail.entry(2).unwrap();
        dialog.owner = 1;
        dialog.show = 5;
        rail.server_active = Some(2);
        assert_eq!(rail.change_focus(Some(2)), Some((None, Some(2))));
        assert_eq!(rail.change_focus(Some(1)), None);
        rail.forget(2);
        assert_eq!(rail.change_focus(None), Some((Some(1), None)));
    }

    #[test]
    fn disabled_windows_do_not_send_clicks_to_their_dialogs() {
        let mut rail = Rail::default();
        let frame = WS_VISIBLE | WS_CAPTION;
        let owner = rail.entry(1).unwrap();
        owner.style = frame;
        owner.merge(&RailWindow { style: Some((WS_DISABLED, 0)), ..Default::default() });
        assert_eq!(owner.style, frame | WS_DISABLED);
        assert!(!rail.ignore_button(Some(1), BTN_LEFT, true), "no dialog");
        assert!(!rail.ignore_button(Some(1), BTN_LEFT, false));
        let dialog = rail.entry(2).unwrap();
        dialog.owner = 1;
        dialog.size = (300, 200);
        dialog.show = SW_HIDE;
        assert!(!rail.blocked(Some(1)));
        rail.windows.get_mut(&2).unwrap().show = SW_MINIMIZE;
        assert!(!rail.blocked(Some(1)));
        rail.windows.get_mut(&2).unwrap().show = 5;
        rail.windows.get_mut(&2).unwrap().style = WS_POPUP;
        assert!(!rail.blocked(Some(1)), "a menu");
        rail.windows.get_mut(&2).unwrap().style = WS_CAPTION;
        assert!(rail.ignore_button(Some(1), BTN_LEFT, true));
        rail.forget(2);
        assert!(!rail.blocked(Some(1)), "stale disabled bit");
        rail.windows.get_mut(&1).unwrap().merge(&RailWindow { style: Some((0, 0)), ..Default::default() });
        assert_eq!(rail.windows[&1].style, frame);
        assert!(!rail.blocked(Some(1)));
        assert!(rail.ignore_button(Some(2), BTN_LEFT, false));
        assert!(!rail.ignore_button(Some(2), BTN_LEFT, true));
        rail.windows.get_mut(&1).unwrap().style = WS_DISABLED;
        assert!(!rail.ignore_button(Some(1), BTN_LEFT, false));
    }

    #[test]
    fn captionless_windows_sort_into_menus_and_dialogs() {
        let (popup, sizable, sysmenu) = (WS_POPUP, 0x0004_0000, 0x0008_0000);
        // A menu or tooltip: a popup.
        assert!(is_popup_style(popup, 0, 7));
        // The Save As dialog: owned, untitled, resizable.
        assert!(!is_popup_style(popup | sizable | sysmenu, 0, 7));
        // A resizable drop-down that never takes focus stays a popup.
        assert!(is_popup_style(popup | sizable, 0x0800_0000, 7));
        assert!(is_popup_style(popup | sizable, 0x80, 7));
        // Word's Font dialog, as the server first and last told of it.
        assert!(!is_popup_style(popup | sysmenu, 0, 7));
        // A drop-down made with WS_POPUPWINDOW: a thin border and a system menu.
        assert!(is_popup_style(popup | 0x0080_0000 | sysmenu, 0, 7));
        // The shell's own tool windows have a system menu too.
        assert!(is_popup_style(popup | sysmenu | 0x0003_0000, 0x0800_0088, 0));
        // A self-drawn main window.
        assert!(!is_popup_style(popup, 0x0004_0000, 0));
    }

    #[test]
    fn sizes_convert_between_remote_and_local_pixels() {
        assert_eq!(to_local((1222, 642), 2.0), (611, 321));
        assert_eq!(to_remote((611, 321), 2.0), (1222, 642));
        assert_eq!(to_local((1222, 642), 1.0), (1222, 642));
        // Never zero, and rounded at fractional scales.
        assert_eq!(to_local((1, 1), 2.0), (1, 1));
        assert_eq!(to_local((100, 101), 1.5), (67, 67));
        assert_eq!(offset_to_local((-10, 76), 2.0), (-5, 38));
    }

    #[test]
    fn a_program_whose_shown_windows_are_all_hidden_went_to_the_background() {
        let mut rail = Rail::default();
        assert!(!rail.all_hidden(), "no window yet");
        rail.windows.insert(1, Remote { was_shown: true, ..Default::default() });
        assert!(rail.all_hidden(), "its one window hidden");
        rail.windows.insert(2, Remote::default());
        assert!(rail.all_hidden(), "a window never shown doesn't count");
        rail.windows.insert(3, Remote { was_shown: true, ..Default::default() });
        assert!(rail.all_hidden(), "two shown windows, both hidden");
        rail.windows.remove(&1);
        rail.windows.remove(&3);
        assert!(!rail.all_hidden(), "closed, not hidden: a logoff instead");
    }

    #[test]
    fn cloaked_windows_are_hidden() {
        let mut r = Remote { show: 5, size: (800, 600), style: WS_CAPTION, ..Default::default() };
        assert!(r.visible((1920, 1080)));
        r.cloaked = true;
        assert!(!r.visible((1920, 1080)));
        r.cloaked = false;
        r.show = SW_MINIMIZE;
        assert!(r.visible((1920, 1080)), "a minimized toplevel stays");
    }

    #[test]
    fn windows_not_sent_again_after_a_reconnect_are_gone() {
        let mut rail = Rail::default();
        for id in [1, 2, 3, 4] {
            rail.windows.insert(id, Remote::default());
        }
        // Nothing began: nothing is gone.
        rail.heard(1);
        assert!(rail.resync_end().is_empty());
        rail.resync = Some(HashSet::new());
        rail.heard(1);
        rail.heard(3);
        rail.heard(9); // a new one
        assert_eq!(rail.resync_end(), [2, 4]);
        assert!(rail.resync.is_none() && rail.resync_end().is_empty());
    }

    #[test]
    fn the_windows_a_server_names_are_bounded() {
        let mut rail = Rail { resync: Some(HashSet::new()), ..Rail::default() };
        for id in 0..2 * MAX_WINDOWS as u32 {
            assert_eq!(rail.entry(id).is_some(), (id as usize) < MAX_WINDOWS);
            rail.heard(id);
        }
        assert_eq!(rail.windows.len(), MAX_WINDOWS);
        assert_eq!(rail.resync.as_ref().map(HashSet::len), Some(MAX_WINDOWS));
        // Those known go on, and one that goes makes room for another.
        assert!(rail.entry(3).is_some());
        assert!(rail.forget(3).is_some());
        assert!(rail.entry(5000).is_some() && rail.entry(5001).is_none());
        // New ones came with the server's windows: they are there.
        assert!(rail.resync_end().is_empty());
    }

    #[test]
    fn a_resize_the_compositor_never_starts_is_over() {
        let at = std::time::Instant::now();
        // Events under way as it was asked say nothing yet.
        assert!(!never_started(false, at, at + RESIZE_START_MAX / 2));
        assert!(never_started(false, at, at + RESIZE_START_MAX));
        assert!(!never_started(true, at, at + RESIZE_START_MAX * 10));
    }

    #[test]
    fn office_shadows_are_hidden() {
        let strip = |ex_style, size| Remote { show: 5, style: WS_POPUP, ex_style, size, ..Default::default() };
        let screen = (1920, 1080);
        assert!(!strip(0x0008_0080, (1492, 8)).visible(screen));
        assert!(!strip(0x0008_0080, (8, 844)).visible(screen));
        assert!(strip(0x0008_0080, (300, 200)).visible(screen), "a layered popup of some size");
        assert!(strip(0x0008_0080, (8, 8)).visible(screen), "a small one that is no strip");
        assert!(strip(0x0808_0008, (629, 10)).visible(screen), "Office's other thin windows");
        assert!(strip(0x0008_0088, (300, 8)).visible(screen), "topmost");
        assert!(!strip(0x0008_0080, (8, 44)).visible(screen), "a minimized window's");
        assert!(Remote { owner: 7, ..strip(0x0008_0080, (300, 8)) }.visible(screen), "another window's own");
        assert!(strip(0x0008_0080, (1480, 9)).visible(screen), "a thicker one");
    }

    #[test]
    fn only_a_frame_is_taken_for_borders() {
        for m in [(7, 0, 7, 7), (5, 0, 5, 5), (8, 8, 8, 8), (11, 0, 10, 11), (7, 0, 7, 0)] {
            assert!(are_borders(m), "{m:?}");
        }
        // Nothing, a console's whole characters, a size limit, a window moved, too much.
        for m in [(0, 0, 0, 0), (0, 0, 5, 9), (0, 0, 7, 0), (7, 0, -7, 7), (7, 0, 7, 20), (40, 0, 40, 40)] {
            assert!(!are_borders(m), "{m:?}");
        }
    }

    #[test]
    fn frames_dont_wait_for_a_window_that_has_stopped_drawing() {
        use super::super::ACK_AFTER;
        let at = std::time::Instant::now();
        assert!(draws_soon(false, None, at) && draws_soon(false, Some(at), at + ACK_AFTER * 9));
        assert!(draws_soon(true, Some(at), at + ACK_AFTER / 2));
        assert!(!draws_soon(true, Some(at), at + ACK_AFTER));
    }

    #[test]
    fn a_maximize_taken_back_unmaximizes() {
        // Maximized, then restored.
        assert!(unmaximize_now(SW_MAXIMIZE, 5, true, false));
        // Restored before the compositor confirmed the maximize.
        assert!(unmaximize_now(SW_MAXIMIZE, 5, false, true));
        // Never maximized locally, nothing asked: nothing to undo.
        assert!(!unmaximize_now(SW_MAXIMIZE, 5, false, false));
        assert!(!unmaximize_now(SW_MAXIMIZE, SW_MINIMIZE, true, false));
    }

    #[test]
    fn a_restored_window_keeps_its_picture_a_moment() {
        let ms = Duration::from_millis;
        // Until the desktop confirms, whatever the server drew; then until it drew.
        assert!(keeps_picture(true, true, ms(100)) && keeps_picture(false, false, ms(100)));
        assert!(!keeps_picture(false, true, ms(1)));
        // Never for long.
        assert!(!keeps_picture(true, false, RESTORE_CONFIRMED) && !keeps_picture(false, false, RESTORE_PAINTED));
    }

    #[test]
    fn a_window_is_drawn_at_its_screens_pixels_where_those_are_more() {
        assert_eq!(enlarged((1536, 864), 1.0, 1.25), Some(((1920, 1080), 1.25)));
        assert_eq!(enlarged((641, 401), 1.0, 1.25), Some(((801, 501), 1.25)));
        assert_eq!(enlarged((640, 400), 1.25, 2.0), Some(((1280, 800), 1.6)));
        // The screen's scale is the picture's, or smaller: one to one, as before.
        assert_eq!(enlarged((641, 401), 1.25, 1.25), None);
        assert_eq!(enlarged((640, 400), 2.0, 1.0), None);
    }

    #[test]
    fn a_maximized_window_moves_to_another_monitor() {
        let normal = 5;
        // Something about it before the server restored it; restored; moved; maximized there.
        assert_eq!(move_over_step(true, SW_MAXIMIZE, false, false, false), MoveOver::Wait);
        assert_eq!(move_over_step(true, normal, true, false, false), MoveOver::Again);
        assert_eq!(move_over_step(true, normal, false, true, true), MoveOver::Wait);
        assert_eq!(move_over_step(true, SW_MAXIMIZE, true, true, true), MoveOver::Over);
        // Maximized where it was, all the same: not asked for ever.
        assert_eq!(move_over_step(true, SW_MAXIMIZE, true, false, true), MoveOver::Over);
        // Restored or minimized by the user meanwhile, there or here.
        assert_eq!(move_over_step(true, normal, true, false, true), MoveOver::Over);
        assert_eq!(move_over_step(true, SW_MINIMIZE, true, false, false), MoveOver::Over);
        assert_eq!(move_over_step(false, normal, true, false, false), MoveOver::Over);
    }

    #[test]
    fn a_scaled_screen_has_room_on_its_monitor() {
        let monitor = (2560, 151, 4480, 1231);
        // 1920x1080 at 125 %, the windows at 100 %, and both at one scale.
        assert!(has_room(monitor, (1536, 864), 1.0) && has_room(monitor, (1920, 1080), 1.0));
        assert!(has_room(monitor, (1097, 617), 1.75), "rounded");
        // At 100 %, the windows at 200 %.
        assert!(!has_room(monitor, (1920, 1080), 2.0));
    }

    #[test]
    fn a_refused_maximize_is_asked_again_a_few_times() {
        assert!(maximize_again(SW_MAXIMIZE, true, true, MAXIMIZE_AGAIN));
        // No answer yet, followed after all, or refused each time.
        assert!(!maximize_again(SW_MAXIMIZE, true, false, MAXIMIZE_AGAIN));
        assert!(!maximize_again(SW_MAXIMIZE, false, true, MAXIMIZE_AGAIN));
        assert!(!maximize_again(SW_MAXIMIZE, true, true, 0));
        // Restored or minimized by the server meanwhile.
        assert!(!maximize_again(5, true, true, 1) && !maximize_again(SW_MINIMIZE, true, true, 1));
    }

    #[test]
    fn overlays_are_measured_against_their_own_monitor() {
        // 2560x1440 beside a portrait 1080x1920: the smallest sides are 1080 and 1440.
        let mons = [(0, 0, 2560, 1440), (2560, 0, 3640, 1920)];
        let smallest = (1080, 1440);
        let layered = |offset, size| Remote { show: 5, style: WS_POPUP, ex_style: 0x0008_0000, offset, size, ..Default::default() };
        // A 1200 px wide layered drop-down on the big monitor shows.
        let menu = layered((100, 100), (1200, 400));
        assert!(menu.visible(overlay_screen(&mons, menu.offset, menu.size, smallest)));
        // Snap Layouts' overlay, as wide as its monitor, doesn't.
        let snap = layered((0, 0), (2560, 200));
        assert!(!snap.visible(overlay_screen(&mons, snap.offset, snap.size, smallest)));
        let snap = layered((2560, 0), (1080, 200));
        assert!(!snap.visible(overlay_screen(&mons, snap.offset, snap.size, smallest)));
        // Off every monitor: against the smallest.
        assert_eq!(overlay_screen(&mons, (9000, 0), (10, 10), smallest), smallest);
        // The snap bar on a monitor wider than it, and what is only like it.
        let bar = |ex_style, size| Remote { show: 5, style: WS_POPUP, ex_style, size, ..Default::default() };
        assert!(!bar(0x0008_0088, (2560, 360)).visible((3840, 2160)));
        assert!(bar(0x0008_0088, (397, 67)).visible((3840, 2160)), "Word's floating toolbar");
        assert!(bar(0x0000_0088, (2560, 360)).visible((3840, 2160)), "not see-through");
        assert!(bar(0x0008_0088, (400, 60)).visible((720, 480)), "a wide tooltip on a small screen");
        assert!(!bar(0x0008_0088, (720, 60)).visible((720, 480)), "the bar there");
        assert!(Remote { owner: 7, ..bar(0x0008_0088, (2560, 360)) }.visible((3840, 2160)), "a window's own");
    }

    /// The numbers of Word's window, sent between monitors at 100 and 125 % (2026-12-28).
    #[test]
    fn a_window_sized_anew_for_a_scale_is_known() {
        assert!(follows_scale((1038, 766), (1299, 958), 1.25));
        assert!(follows_scale((1031, 638), (824, 510), 0.8));
        assert!(follows_scale((1255, 636), (1001, 507), 0.8));
        // Told the size it was sent first; or not changed; or off by a border.
        assert!(!follows_scale((1255, 636), (1253, 635), 0.8));
        assert!(!follows_scale((1263, 640), (1261, 639), 1.25));
        assert!(!follows_scale((800, 600), (800, 600), 1.25));
        // Cut to the screen.
        assert!(follows_scale((1500, 850), (1875, 1000), 1.25));
        assert!(!follows_scale((800, 600), (640, 480), 1.25), "the other way");
        assert!(!follows_scale((800, 600), (0, 0), 1.25));
    }

    #[test]
    fn borders_grow_with_the_scale() {
        // Sent to 2553,151 with borders of 7, it came to 2561,151: 8 there.
        assert_eq!(moved_borders((7, 0, 7, 7), (2553, 151, 3605, 924), (2561, 151)), Some((8, 0, 8, 8)));
        assert_eq!(moved_borders((7, 0, 7, 0), (2553, 151, 3000, 465), (2561, 151)), Some((8, 0, 8, 0)), "a dialog's");
        assert_eq!(moved_borders((8, 8, 8, 8), (-8, -8, 500, 500), (-1, -1)), Some((7, 7, 7, 7)));
        // Windows put it elsewhere; or it has none.
        assert_eq!(moved_borders((7, 0, 7, 7), (2553, 151, 3605, 924), (2600, 151)), None);
        assert_eq!(moved_borders((7, 0, 7, 7), (2553, 151, 3605, 924), (2561, 160)), None);
        assert_eq!(moved_borders((0, 0, 0, 0), (2560, 151, 3605, 924), (2560, 151)), None);
        // Back at a scale it was at before, it has the ones it had there.
        let mut r = Remote { margins: Some((7, 0, 7, 7)), offset: (2561, 151), ..Default::default() };
        r.change_margins(1.0, 1.25, Some((2553, 151, 3605, 924)));
        assert_eq!(r.margins, Some((8, 0, 8, 8)));
        r.offset = (300, 300);
        r.change_margins(1.25, 1.0, None);
        assert_eq!(r.margins, Some((7, 0, 7, 7)));
    }

    /// Two monitors of different scales side by side, the larger one at 100 %.
    fn two_scales() -> Rail {
        let m = |output_id: u32, (left, top, right, bottom): Edges, percent| layout::Monitor { output_id, left, top, right, bottom, primary: left == 0, physical_width_mm: 0, physical_height_mm: 0, orientation: layout::Orientation::Landscape, desktop_scale_factor: percent, device_scale_factor: 100 };
        let monitors = vec![(0, 0, 2560, 1440), (2560, 0, 4480, 1080)];
        let l = layout::Layout { monitors: vec![m(1, monitors[0], 100), m(2, monitors[1], 125)], outputs: Vec::new(), desktop_left: 0, desktop_top: 0, desktop_width: 4480, desktop_height: 1440 };
        Rail { monitors, scale: 1.0, layout: Some((l, Default::default())), ..Default::default() }
    }

    #[test]
    fn a_scale_told_in_percent_is_the_screens() {
        // Every scale a desktop can have, as it was told, or as near as a percentage tells.
        for n in 120..=600u32 {
            let screen = f64::from(n) / 120.0;
            let told = exact_scale(layout::desktop_scale_factor(screen));
            assert!((told - screen).abs() < 0.009, "{screen} -> {told}");
            assert_eq!(percent(told), layout::desktop_scale_factor(screen));
        }
        for (percent, n) in [(100, 120), (105, 126), (110, 132), (117, 140), (125, 150), (133, 160), (150, 180), (167, 200), (175, 210), (200, 240)] {
            assert_eq!(exact_scale(percent), f64::from(n) / 120.0);
        }
        // GNOME's 167 % of a 4K screen: a window as large has room there, and its pixels fit.
        assert!(has_room((0, 0, 3840, 2160), (2304, 1296), exact_scale(167)));
        assert_eq!(enlarged(to_local((1200, 800), exact_scale(167)), exact_scale(167), 200.0 / 120.0), None);
    }

    #[test]
    fn a_dialogs_own_size_is_known_from_an_answer() {
        assert!(!resized_itself((446, 312), (432, 305), false, 1.0) && resized_itself((446, 312), (432, 305), true, 1.0));
        assert!(!resized_itself((446, 312), (446, 312), true, 1.0));
        assert!(resized_itself((446, 312), (446, 336), false, 1.0));
        // Taller alone, where moves stretch some.
        assert!(!resized_itself((446, 150), (446, 187), true, 1.25) && resized_itself((446, 150), (470, 150), true, 1.25));
    }

    #[test]
    fn a_window_fills_whole_pixels_of_its_screen() {
        assert_eq!(screen_pixels((875, 625), 1.25), (875, 625));
        assert_eq!(screen_pixels((877, 626), 1.25), (878, 626));
        assert_eq!(screen_pixels((1579, 801), 1.25), (1579, 801));
        assert_eq!(screen_pixels((641, 401), 1.0), (641, 401));
        for w in 100..400 {
            let on = screen_pixels((w, w), 1.5).0;
            assert!(on.abs_diff(w) <= 1 && screen_pixels((on, on), 1.5).0 == on, "{w} -> {on}");
        }
    }

    #[test]
    fn a_window_that_sizes_itself_is_known() {
        // Word's Font dialog on a monitor at 125 %, and the answer to its borders.
        let (at, asked) = without_margins((2551, 151, 3088, 790), (9, 0, 9, 9));
        assert_eq!((at, asked), ((2560, 151), (519, 630)));
        assert!(about_there((2558, 151), at) && sizes_itself(asked, (521, 790)));
        // Borders not known yet, or of another scale, are no such thing.
        assert!(!sizes_itself((519, 630), (501, 621)) && !sizes_itself((200, 100), (182, 91)));
        assert!(!about_there((0, 0), at));
    }

    /// Word's Find and Replace at 125 %, moved there: with Word at 100 %, and then at 125 % too.
    #[test]
    fn an_office_dialog_that_stretches_no_more_is_known() {
        assert!(!unstretched((2553, 151, 3267, 445), (698, 285), 1.25), "it does");
        assert!(unstretched((3775, 946, 4487, 1239), (695, 225), 1.25));
        assert!(!unstretched((3775, 946, 4487, 1239), (695, 225), 1.0));
    }

    /// Word's Find and Replace at 125 %, clicked in and out of (2026-12-29).
    #[test]
    fn an_office_dialog_that_grows_with_the_focus_is_known() {
        for (was, now) in [((698, 286), (701, 360)), ((701, 360), (703, 452)), ((703, 452), (707, 567)), ((705, 565), (707, 709)), ((710, 889), (713, 1114))] {
            assert!(grew(was, now, 1.25), "{was:?} {now:?}");
            assert!(!grew(was, now, 1.0) && !grew(now, was, 1.25), "{was:?} {now:?}");
        }
        // Its "More" makes it larger by another measure, and a program may make one wider too.
        assert!(!grew((698, 286), (698, 560), 1.25));
        assert!(!grew((698, 286), (872, 358), 1.25));
        assert!(!grew((698, 286), (698, 286), 1.25));
    }

    #[test]
    fn an_office_dialog_is_sized_by_us() {
        // Heights Word's dialogs came back with at 125 %, and with the first move.
        assert!(stretched((2551, 151, 3197, 796), (631, 797), 1.25));
        assert!(stretched((2551, 151, 3213, 1239), (646, 1351), 1.25));
        assert!(!stretched((2560, 151, 3188, 788), (610, 629), 1.25));
        assert!(!stretched((-9, 0, 645, 1255), (640, 1248), 1.0));
        // One that Windows sizes anew gets wider as well.
        assert!(!stretched((2553, 151, 3800, 901), (1543, 930), 1.25));

        let mut r = Remote { owner: 1, style: WS_POPUP | 0x0008_0000, size: (628, 637), ..Default::default() };
        assert!(r.sizes_by_hand());
        assert_eq!(r.natural_at(1.25, 1.0), (502, 510));
        r.size = (505, 512);
        assert_eq!(r.natural_at(1.0, 1.25), (628, 637), "back at its size, however often");
        assert!(!Remote { style: WS_CAPTION | r.style, owner: 1, ..Default::default() }.sizes_by_hand(), "a dialog of Windows'");
        assert!(!Remote { style: r.style, ..Default::default() }.sizes_by_hand(), "nobody's");
        // Never moved before, it shows its borders as it comes to a monitor at 100 %.
        assert_eq!(seen_borders((0, 0, 413, 545), (7, 0), (399, 538)), Some((7, 0, 7, 7)));
        assert_eq!(seen_borders((2560, 151, 3076, 832), (2569, 151), (498, 672)), Some((9, 0, 9, 9)));
        assert_eq!(seen_borders((0, 0, 413, 545), (0, 0), (413, 545)), None);
    }

    #[test]
    fn a_window_has_its_monitors_scale() {
        let mut rail = two_scales();
        assert_eq!((rail.told(rail.monitors[0]), rail.told(rail.monitors[1])), (1.0, 1.25));
        assert_eq!(rail.told_at((2561, 151), (800, 600)), Some(1.25));
        assert_eq!(rail.told_at((2300, 151), (400, 300)), Some(1.0), "its middle is on the first");
        assert_eq!(rail.told_at((9000, 0), (400, 300)), None);
        assert_eq!(rail.scale_of(7), 1.0, "not known: the largest monitor's");
        rail.windows.insert(7, Remote { scale: 1.25, ..Default::default() });
        assert_eq!(rail.scale_of(7), 1.25);
    }

    #[test]
    fn a_place_goes_by_the_size_there() {
        let rail = two_scales();
        let right = Some(rail.monitors[1]);
        let place = |on, offset, size, scale| rail.place((4480, 1440), on, offset, size, scale).0;
        assert_eq!(place(right, (0, 0), (1500, 800), 1.0), (2560, 0), "1875x1000 there");
        assert_eq!(place(right, (0, 0), (1600, 1000), 1.0), (0, 0), "2000x1250 there: too large");
        // There already without having followed the scale, it is as large as it is.
        assert_eq!(place(right, (2560, 0), (1600, 1000), 1.0), (2560, 0));
        assert_eq!(place(Some(rail.monitors[0]), (2560, 0), (1900, 1000), 1.25), (0, 0));
        // Too large for either, it is cut to what gives the monitor's size.
        assert_eq!(area_before((2560, 0), (2560, 0, 4480, 1080), 1.25), (2560, 0, 4096, 864));
        assert_eq!(area_before((0, 0), (0, 0, 2560, 1440), 1.0), (0, 0, 2560, 1440));
    }

    /// Windows' bar over a dragged window, as told on a 1920x1080 monitor at 125 %.
    #[test]
    fn the_snap_bar_is_known_at_a_monitors_scale() {
        let monitor = (2560, 151, 4480, 1231);
        let bar = |ex_style, offset, size| Remote { show: 5, style: WS_POPUP, ex_style, offset, size, ..Default::default() };
        let seen = bar(0x0008_0088, (2560, 151), (1535, 450));
        assert!(seen.visible((1920, 1080)), "too narrow for the rule by the monitor's width");
        assert!(seen.is_scaled_bar(monitor, 1.25));
        assert!(bar(0x0008_0088, (2560, 151), (1920, 450)).is_scaled_bar(monitor, 1.25));
        assert!(!seen.is_scaled_bar(monitor, 1.0));
        assert!(!bar(0x0008_0088, (2560, 151), (397, 67)).is_scaled_bar(monitor, 1.25), "Word's floating toolbar");
        assert!(!bar(0x0008_0088, (2560, 600), (1535, 450)).is_scaled_bar(monitor, 1.25), "not along the top");
        assert!(!bar(0x0000_0088, (2560, 151), (1535, 450)).is_scaled_bar(monitor, 1.25), "not see-through");
        assert!(!Remote { owner: 7, ..seen }.is_scaled_bar(monitor, 1.25), "a window's own");
    }

    #[test]
    fn window_buffers_stay_about_the_desktop() {
        assert_eq!(cap_size((800, 600), (1920, 1080)), (800, 600));
        assert_eq!(cap_size((1940, 1100), (1920, 1080)), (1940, 1100), "a maximized window's borders");
        assert_eq!(cap_size((16384, 16384), (1920, 1080)), (1920 + PAST_DESKTOP, 1080 + PAST_DESKTOP));
        assert_eq!(cap_size((16384, 600), (0, 0)), (16384, 600), "the desktop not known yet");
        // The min and max size hints are capped as the buffer is, then made logical.
        assert_eq!(held_local((16384, 16384), (1920, 1080), 2.0), ((1920 + PAST_DESKTOP) / 2, (1080 + PAST_DESKTOP) / 2));
        assert_eq!(held_local((800, 600), (1920, 1080), 2.0), (400, 300));
        let rail = Rail { bounds: Some((-1920, 0, 2560, 1440)), ..Default::default() };
        assert_eq!(rail.extent((2560, 1440)), (4480, 1440));
        assert_eq!(Rail::default().extent((2560, 1440)), (2560, 1440));
    }

    /// A resize holds the dimension not dragged at the window's size, capped as its
    /// buffer is, whatever the server names; the dragged one grows to the screen area.
    #[test]
    fn resize_limits_stay_about_the_desktop() {
        let area = (0, 0, 1920, 1080);
        let huge = Some(((16384, 100), (16384, 10000)));
        // The bottom edge: the width is held, at the capped size.
        let wide = 1920 + PAST_DESKTOP;
        assert_eq!(resize_limits(6, (0, 0), (16384, 600), area, (1920, 1080), huge), ((wide, 100), (wide, 1080)));
        // The right edge: the height is held, at the capped size.
        let tall = Some(((100, 16384), (10000, 16384)));
        let high = 1080 + PAST_DESKTOP;
        assert_eq!(resize_limits(2, (0, 0), (800, 16384), area, (1920, 1080), tall), ((100, high), (1920, high)));
        // A window within the desktop is held at its own size.
        assert_eq!(resize_limits(6, (100, 100), (800, 600), area, (1920, 1080), None), ((1, 1), (800, 980)));
    }

    /// Windows' smallest size counts the invisible borders (7 pixels at the left, right and
    /// bottom), a window's size doesn't: at its smallest, a resize begins at that size.
    #[test]
    fn a_resize_never_begins_by_growing_the_window() {
        let area = (0, 0, 1920, 1080);
        let min = Some(((414, 207), (1920, 1080)));
        assert_eq!(resize_limits(8, (0, 0), (400, 200), area, (1920, 1080), min), ((400, 200), (1920, 1080)));
        assert_eq!(resize_limits(8, (0, 0), (800, 600), area, (1920, 1080), min), ((414, 207), (1920, 1080)));
    }

    /// A program that sets no largest size (0xFFFF, or 0x10000) can still be resized.
    #[test]
    fn a_largest_size_past_16_bits_is_no_limit() {
        assert_eq!(size_limits((100, -5), (-1, 0)), ((100, 0), (u32::MAX, u32::MAX)));
        assert_eq!(size_limits((0, 0), (800, -1)), ((0, 0), (800, u32::MAX)));
        let limits = resize_limits(8, (0, 0), (400, 200), (0, 0, 1920, 1080), (1920, 1080), Some(size_limits((100, 50), (-1, 0))));
        assert_eq!(limits, ((100, 50), (1920, 1080)));
    }

    /// The button goes up where it went down, on a desktop with monitors left of and above
    /// the primary one too: elsewhere, Windows sizes the window to there.
    #[test]
    fn a_server_loop_ends_where_it_began() {
        let (origin, offset) = ((-4560, -367), (-3840, -367));
        // The corner of a 332x202 window, 1051,201 from the desktop's corner.
        assert_eq!(loop_point(8, (1051, 201), offset, origin), (-3509, -166));
        assert_eq!(loop_point(8, (1051, 201), (720, 0), (0, 0)), (1051, 201));
        // A move's point counts from the window.
        assert_eq!(loop_point(RAIL_WMSZ_MOVE, (425, 29), offset, origin), (-3415, -338));
    }

    /// Dragged off a tile, the place comes before the size; maximized by GNOME, the size
    /// before the show state (both seen from Windows 11, 2026-12-25).
    #[test]
    fn an_order_for_something_else_is_no_answer() {
        let (size, max) = (|done| Some(Awaited::Size { done }), |done| Some(Awaited::Maximize { done }));
        assert!(!answers(size(false), false, true, false));
        assert!(answers(size(false), true, false, false));
        // Only its place was sent.
        assert!(answers(size(true), false, true, false));
        assert!(!answers(max(false), true, true, false));
        assert!(answers(max(true), false, false, true));
        // Nothing waited for.
        assert!(answers(None, false, true, false) && !answers(None, false, false, true));
    }

    /// Office's windows drop their frame's styles for a moment, over and over.
    #[test]
    fn a_passing_style_leaves_the_window_its_frame() {
        let style = |s, ex| RailWindow { style: Some((s, ex)), ..RailWindow::default() };
        let mut r = Remote::default();
        r.merge(&style(0x06CF_0000, 0x100));
        assert_eq!(r.style, 0x06CF_0000, "not shown yet: as told");
        r.merge(&style(0x16CF_0000, 0x110));
        r.merge(&style(0x000B_0000, 0));
        assert_eq!((r.style, r.ex_style), (0x16CF_0000, 0x110));
        assert!(r.sized_by_desktop(true) && r.resizable());
        // A real change comes with WS_VISIBLE.
        r.merge(&style(0x16CA_0000, 0x110));
        assert!(!r.sized_by_desktop(true));
    }

    /// GNOME may size a window that can be resized and maximized remotely, no other.
    #[test]
    fn the_desktop_sizes_only_windows_that_can_be_maximized() {
        let window = |style| Remote { style, ..Remote::default() };
        // Notepad's, a dialog's (no sizing border), one with no maximize button.
        assert!(window(0x00CF_0000).sized_by_desktop(true));
        assert!(!window(0x00CF_0000).sized_by_desktop(false));
        assert!(!window(0x00C8_0000).sized_by_desktop(true));
        assert!(!window(0x00CE_0000).sized_by_desktop(true));
    }

    #[test]
    fn a_tiled_windows_size_is_taken_and_a_late_one_isnt() {
        let (size, tile) = (Some((800, 600)), Some((1247, 1408)));
        let at = (800, 600);
        assert!(desktop_sized(tile, size, at, None));
        assert!(desktop_sized(tile, size, at, Some(SIZE_SETTLES)));
        // No size given, the first one, the window's own.
        assert!(!desktop_sized(None, size, at, None));
        assert!(!desktop_sized(tile, None, at, None));
        assert!(!desktop_sized(size, tile, at, None));
        // The program refused the tile's size: it isn't asked for again and again.
        assert!(!desktop_sized(tile, tile, (1300, 1408), None));
        // From before the size the server just gave.
        assert!(!desktop_sized(size, tile, (900, 700), Some(Duration::from_millis(20))));
    }

    #[test]
    fn a_resize_ends_when_the_pointer_comes_back() {
        assert!(!resize_over(false, false, false));
        assert!(!resize_over(true, true, false));
        assert!(resize_over(true, false, false));
        assert!(resize_over(true, true, true));
    }

    /// A menu's first picture doesn't end the watch for black: black can follow it.
    #[test]
    fn a_menu_is_watched_for_black_past_its_first_picture() {
        assert!(!popup_settled(true, Duration::from_millis(50)));
        assert!(!popup_settled(false, POPUP_SETTLES));
        assert!(popup_settled(true, POPUP_SETTLES));
    }

    #[test]
    fn minimizing_keeps_maximized() {
        assert!(!leaves_maximized(SW_MAXIMIZE, SW_MINIMIZE));
        assert!(!leaves_maximized(SW_MINIMIZE, SW_MAXIMIZE));
        assert!(leaves_maximized(SW_MAXIMIZE, 1));
        assert!(leaves_maximized(SW_MINIMIZE, 1));
        assert!(!leaves_maximized(1, SW_MINIMIZE));
    }

    #[test]
    fn the_work_area_is_the_maximized_size_on_the_windows_monitor() {
        // GNOME at 1920x1200 with its top bar (32) and dock (67): maximized at 1853x1168.
        // Windows maximized to the whole screen, borders out past its edges.
        let one = [(0, 0, 1920, 1200)];
        assert_eq!(work_area_for(&one, (-10, -10), (1940, 1220), (1853, 1168)), Some((one[0], (0, 0, 1853, 1168))));
        // On the monitor left of the primary, where the window's middle is.
        let two = [(-1920, 0, 0, 1080), (0, 0, 2560, 1440)];
        assert_eq!(work_area_for(&two, (-1930, -10), (1940, 1100), (1853, 1048)), Some((two[0], (-1920, 0, -67, 1048))));
        assert_eq!(work_area_for(&two, (-10, -10), (2580, 1460), (2493, 1408)), Some((two[1], (0, 0, 2493, 1408))));
        // Never past the monitor; nowhere when no monitor holds the window.
        assert_eq!(work_area_for(&one, (0, 0), (1920, 1200), (2000, 1300)), Some((one[0], (0, 0, 1920, 1200))));
        assert_eq!(work_area_for(&one, (3000, 0), (100, 100), (1853, 1168)), None);
    }

    #[test]
    fn rectangles_grow_by_borders() {
        assert_eq!(with_margins((10, 20, 110, 70), (5, 0, 5, 5)), (5, 20, 115, 75));
        assert_eq!(placed((0, 0), (5, 0, 5, 5).into(), (1600, 900), (0, 0, 2560, 1440)), (-5, 0, 1605, 905));
        // Larger than the screen area: cut to it.
        assert_eq!(placed((0, 0), None, (3000, 900), (0, 0, 2560, 1440)), (0, 0, 2560, 900));
        assert!(resize_edge(9).is_none());
    }

    #[test]
    fn windows_go_to_their_screens_monitor() {
        // A 2560x1440 primary and a 1920x1080 on its left.
        let rail = Rail { monitors: vec![(-1920, 0, 0, 1080), (0, 0, 2560, 1440)], ..Default::default() };
        let small = ((0, 0), (800, 600));
        // Not on a screen yet (or at another scale): the largest monitor.
        assert_eq!(rail.place((4480, 1440), None, small.0, small.1, 1.0), ((0, 0), (0, 0, 2560, 1440)));
        // On the left screen: its corner, growing right across the taller primary.
        assert_eq!(rail.place((4480, 1440), Some((-1920, 0, 0, 1080)), small.0, small.1, 1.0), ((-1920, 0), (-1920, 0, 2560, 1080)));
        // A monitor gone since: the largest again.
        assert_eq!(rail.place((4480, 1440), Some((5000, 0, 6000, 1000)), small.0, small.1, 1.0).0, (0, 0));
        // One work area per monitor, from its own screen.
        let (left, primary) = (rail.monitors[0], rail.monitors[1]);
        assert!(takes_work_area(true, Some(left), left));
        assert!(!takes_work_area(true, Some(primary), left));
        assert!(!takes_work_area(true, None, left));
        // A remote desktop of its own size: from whichever screen.
        assert!(takes_work_area(false, None, primary));
    }

    #[test]
    fn windows_too_big_for_their_screens_monitor_stay() {
        // A 2560x1440 primary and a 1920x1080 on its right.
        let rail = Rail { monitors: vec![(0, 0, 2560, 1440), (2560, 0, 4480, 1080)], ..Default::default() };
        let right = Some(rail.monitors[1]);
        // A window that fits from the right monitor's corner goes there.
        assert_eq!(rail.place((4480, 1440), right, (0, 0), (1800, 1000), 1.0).0, (2560, 0));
        // One too big for it stays on the primary, uncut.
        assert_eq!(rail.place((4480, 1440), right, (0, 0), (2400, 1300), 1.0), ((0, 0), (0, 0, 2560, 1440)));
        // Too big for both: to its screen's monitor, cut there, as when it opens.
        assert_eq!(rail.place((4480, 1440), right, (0, 0), (3000, 1500), 1.0).0, (2560, 0));
        // Off every monitor and too big: likewise.
        assert_eq!(rail.place((4480, 1440), right, (9000, 0), (2400, 1300), 1.0).0, (2560, 0));
        // Back on the primary's screen: there, whatever its size.
        assert_eq!(rail.place((4480, 1440), Some(rail.monitors[0]), (2560, 0), (1800, 1000), 1.0).0, (0, 0));
    }

    #[test]
    fn a_window_across_two_screens_keeps_its_screen() {
        let (mut outputs, mut screen) = (Vec::new(), None);
        // Opens on screen 1.
        assert!(on_screens(&mut outputs, &mut screen, &1, true));
        assert_eq!(screen, Some(1));
        // Its edge touches screen 2: still screen 1's, though 2 was entered last.
        assert!(!on_screens(&mut outputs, &mut screen, &2, true));
        assert_eq!((outputs.as_slice(), screen), (&[1, 2][..], Some(1)));
        // Back off screen 2: no change.
        assert!(!on_screens(&mut outputs, &mut screen, &2, false));
        assert_eq!(screen, Some(1));
        // Dragged over to screen 2 and off 1: screen 2's.
        assert!(!on_screens(&mut outputs, &mut screen, &2, true));
        assert!(on_screens(&mut outputs, &mut screen, &1, false));
        assert_eq!((outputs.as_slice(), screen), (&[2][..], Some(2)));
        // Off every screen (one unplugged): it keeps its screen.
        assert!(!on_screens(&mut outputs, &mut screen, &2, false));
        assert_eq!((outputs.is_empty(), screen), (true, Some(2)));
    }

    #[test]
    fn resize_area_stays_on_screens_that_line_up() {
        // Two equal screens side by side, and a shorter one to the left.
        let mons = [(0, 0, 2560, 1440), (2560, 0, 5120, 1440), (-640, 200, 0, 1000)];
        let w = (100, 100, 1100, 900);
        // Growing right or down: both equal screens, not the short one.
        assert_eq!(resize_area(&mons, 8, w), (0, 0, 5120, 1440));
        // Growing left from the primary: the short screen isn't as tall, so it stops.
        assert_eq!(resize_area(&mons, 1, w), (0, 0, 5120, 1440));
        // A window on the short screen may grow right across the taller ones (they
        // cover its height), but not above or below it.
        assert_eq!(resize_area(&mons, 8, (-600, 300, -100, 800)), (-640, 200, 5120, 1000));
    }

    #[test]
    fn popups_cut_to_whole_logical_pixels() {
        // 539 tall at 200 %: one row more off the bottom.
        assert_eq!(popup_cut((10, 10), (504, 539), 2.0), (0, 0, 0, 1));
        // With the left edge cut, what is left counts.
        assert_eq!(popup_cut((-5, 0), (504, 538), 2.0), (5, 0, 1, 0));
        // At 100 % and at fractional scales, nothing more.
        assert_eq!(popup_cut((10, 10), (251, 539), 1.0), (0, 0, 0, 0));
        assert_eq!(popup_cut((10, 10), (251, 539), 1.5), (0, 0, 0, 0));
    }

    #[test]
    fn popups_are_cut_left_and_above_their_parent() {
        assert_eq!(popup_crop((-9, 76), (252, 460)), (9, 0, 0, 0));
        assert_eq!(popup_crop((10, -4), (100, 100)), (0, 4, 0, 0));
        // Past the right and bottom edges: shown whole.
        assert_eq!(popup_crop((1150, 600), (100, 100)), (0, 0, 0, 0));
        // Entirely outside: shown whole rather than not at all.
        assert_eq!(popup_crop((-200, 0), (100, 100)), (0, 0, 0, 0));
    }

    #[test]
    fn a_dialog_belongs_to_the_window_shown_that_owns_it() {
        let mut rail = Rail::default();
        for (id, owner, show) in [(1, 0, 5), (2, 1, 5), (3, 2, 5), (4, 9, 5), (5, 4_294_967_294, 5), (6, 7, 5), (7, 6, 5), (8, 6, 5)] {
            let r = rail.entry(id).unwrap();
            (r.owner, r.show) = (owner, show);
        }
        let of = |rail: &Rail, id| rail.belongs_to(id, |r| r.show != SW_HIDE);
        assert_eq!((of(&rail, 1), of(&rail, 2), of(&rail, 3)), (None, Some(1), Some(2)));
        assert_eq!((of(&rail, 4), of(&rail, 5)), (None, None), "owned by none of ours");
        assert_eq!((of(&rail, 6), of(&rail, 7), of(&rail, 8)), (None, None, None), "a circle");
        rail.windows.get_mut(&2).unwrap().show = SW_HIDE;
        assert_eq!(of(&rail, 3), Some(1), "its owner hidden, to that one's");
    }

    #[test]
    fn windows_draw_bottom_up_and_menus_last() {
        // Server z-order, top first: menu 7, window 1, menu 9, window 2.
        let z = [7, 1, 9, 2];
        let shown = [(1, false), (7, true), (2, false), (9, true), (5, false)];
        // Unlisted window 5 first, then windows bottom up, then menus bottom up.
        assert_eq!(draw_order(&shown, &z), vec![5, 2, 1, 9, 7]);
        // No z-order yet: windows, then menus, by id.
        assert_eq!(draw_order(&shown, &[]), vec![1, 2, 5, 7, 9]);
    }

    #[test]
    fn edge_band_finds_sides_and_corners() {
        let size = (400, 300);
        assert_eq!(edge_at((200.0, 150.0), size), None);
        assert_eq!(edge_at((2.0, 150.0), size), Some(1));
        assert_eq!(edge_at((398.0, 150.0), size), Some(2));
        assert_eq!(edge_at((200.0, 1.0), size), Some(3));
        assert_eq!(edge_at((200.0, 299.0), size), Some(6));
        // Corners reach along both edges.
        assert_eq!(edge_at((15.0, 2.0), size), Some(4));
        assert_eq!(edge_at((399.0, 285.0), size), Some(8));
        assert_eq!(edge_at((2.0, 290.0), size), Some(7));
        assert_eq!(edge_at((390.0, 3.0), size), Some(5));
    }
}
