//! Connection bar: mstsc's strip at the top centre of a fullscreen session, on a
//! subsurface of the session window. Shows the computer name and the pin, statistics,
//! minimize, restore and close buttons.
//!
//! Shown only in fullscreen, and only if the `.rdp` file's `displayconnectionbar` allows
//! it. Pinned, it stays; unpinned, it slides up out of view [`HIDE_AFTER`] after the
//! pointer leaves it (taking [`SLIDE_UP`]), and slides back down when the pointer touches
//! the top edge of the screen. Dragging its title area moves it sideways (out of the way
//! of whatever it covers); the position is kept for the session.

use std::time::{Duration, Instant};

use smithay_client_toolkit::compositor::{CompositorState, Region};
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::RegistrationToken;
use smithay_client_toolkit::seat::pointer::{CursorIcon, PointerEvent, PointerEventKind};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shm::slot::Buffer;
use wayland_client::protocol::{wl_shm, wl_subsurface::WlSubsurface, wl_surface::WlSurface};

use super::{App, BTN_LEFT};
use crate::ui::{self, BarButton, BarLook};

/// How long an unpinned bar stays after the pointer leaves it.
const HIDE_AFTER: Duration = Duration::from_millis(1500);
/// The pointer within this many logical pixels of the top edge reveals a hidden bar.
const REVEAL_EDGE: f64 = 2.0;
/// How long hiding takes (the bar slides up out of view).
const SLIDE_UP: Duration = Duration::from_millis(500);
/// How long revealing takes (quicker: the user is waiting for it).
const SLIDE_DOWN: Duration = Duration::from_millis(200);
/// Time between animation frames.
const FRAME: Duration = Duration::from_millis(16);

/// A slide in progress, from one `slide` value to another.
struct Anim {
    from: f64,
    to: f64,
    start: Instant,
    duration: Duration,
}

impl Anim {
    /// Where the bar is at `now` (ease-in-out), and whether the slide is over.
    fn at(&self, now: Instant) -> (f64, bool) {
        let t = (now.saturating_duration_since(self.start).as_secs_f64() / self.duration.as_secs_f64().max(1e-3)).min(1.0);
        let e = if t < 0.5 { 4.0 * t * t * t } else { 1.0 - (-2.0 * t + 2.0).powi(3) / 2.0 };
        (self.from + (self.to - self.from) * e, t >= 1.0)
    }
}

/// Logical x of the bar's left edge: where the user put it (`dragged`), kept fully
/// inside a window `window_width` wide, or centred if never dragged.
fn bar_left(dragged: Option<i32>, window_width: u32, bar_width: u32) -> i32 {
    let room = window_width.saturating_sub(bar_width) as i32;
    dragged.map_or(room / 2, |x| x.clamp(0, room))
}

/// The bar while the window is fullscreen.
pub struct Bar {
    sub: WlSubsurface,
    surface: WlSurface,
    /// The buffer on screen; replaced on each redraw (sctk frees it once released).
    buffer: Option<Buffer>,
    /// Meant to be visible (false once an unpinned bar starts hiding). Only a shown bar
    /// takes input.
    shown: bool,
    /// It has an input area: shown, with no button held that was pressed in the session
    /// ([`App::bar_input`]).
    takes: bool,
    /// Logical x of the bar's left edge within its surface (which spans the window).
    x: i32,
    /// Surface width (the window's), logical.
    canvas_width: u32,
    /// Logical width, from the window width.
    width: u32,
    pointer_in: bool,
    hover: Option<BarButton>,
    /// The button the left button went down on; it acts if released on the same one.
    pressed: Option<BarButton>,
    hide_timer: Option<RegistrationToken>,
    /// While dragging: where in the bar (logical x, bar-local) the left button went down.
    drag: Option<f64>,
    /// The grab-hand cursor is showing (pointer over the title area).
    grab_cursor: bool,
    /// How far it has slid up: 0 fully shown, 1 out of view.
    slide: f64,
    anim: Option<Anim>,
    anim_timer: Option<RegistrationToken>,
}

impl Bar {
    /// Give it an input area where it is drawn, or none; from its next commit on.
    fn set_input(&mut self, compositor: &CompositorState, takes: bool) {
        let Ok(region) = Region::new(compositor) else { return };
        if takes {
            region.add(self.x, 0, self.width as i32, ui::BAR_HEIGHT as i32);
        }
        self.surface.set_input_region(Some(region.wl_region()));
        self.takes = takes;
    }
}

impl Drop for Bar {
    /// Destroy the subsurface before its surface, as the protocol asks.
    fn drop(&mut self) {
        self.sub.destroy();
        self.surface.destroy();
    }
}

impl App {
    /// Create, move or remove the bar to match the window: present only while fullscreen
    /// (and allowed by the file). Called after every configure.
    pub(super) fn update_bar(&mut self) {
        let want = self.bar_enabled && self.win.as_ref().is_some_and(|w| w.fullscreen && w.configured);
        if !want {
            if let Some(mut bar) = self.bar.take() {
                super::debug_window(|| "bar removed (not fullscreen)".into());
                self.cancel_hide(&mut bar);
                if let Some(t) = bar.anim_timer.take() {
                    self.loop_handle.remove(t);
                }
                drop(bar);
                if let Some(win) = &self.win {
                    win.window.commit();
                }
            }
            return;
        }
        let (Some(sc), Some(win)) = (&self.subcompositor, &self.win) else { return };
        let width = ui::bar_width(win.size.0);
        let x = bar_left(self.bar_x, win.size.0, width);
        let mut created = false;
        if self.bar.is_none() {
            let (sub, surface) = sc.create_subsurface(win.window.wl_surface().clone(), &self.qh);
            sub.set_desync();
            super::debug_window(|| "bar created".into());
            self.bar = Some(Bar {
                sub,
                surface,
                buffer: None,
                shown: true,
                takes: false,
                x,
                canvas_width: win.size.0.max(width),
                width,
                pointer_in: false,
                hover: None,
                pressed: None,
                hide_timer: None,
                drag: None,
                grab_cursor: false,
                slide: 0.0,
                anim: None,
                anim_timer: None,
            });
            created = true;
        }
        if let Some(bar) = self.bar.as_mut() {
            bar.width = width;
            bar.x = x;
            bar.canvas_width = win.size.0.max(width);
            bar.sub.set_position(0, 0);
        }
        // The position is parent state: it applies with the parent's next commit.
        win.window.commit();
        self.draw_bar();
        // Like mstsc: an unpinned bar shows briefly on entering fullscreen.
        if created && !self.bar_pinned {
            self.schedule_hide();
        }
    }

    /// Draw the bar as it is now, slid up by its current `slide`. A hidden bar stays
    /// mapped, fully slid out (transparent) and without an input area: unmapping it (a
    /// null buffer) leaves its last image on screen under WSLg until the desktop below
    /// repaints, while a new buffer is always shown.
    pub(super) fn draw_bar(&mut self) {
        let scale = self.win.as_ref().map_or(1.0, |w| w.scale);
        let title = match &self.user {
            Some(u) => format!("{u} @ {}", self.host),
            None => self.host.clone(),
        };
        let marks: Vec<String> = [(self.view_only, super::VIEW_ONLY), (self.unencrypted, super::NOT_ENCRYPTED)].iter().filter(|(on, _)| *on).map(|(_, mark)| mark.to_lowercase()).collect();
        let title = if marks.is_empty() { title } else { format!("{title} ({})", marks.join(", ")) };
        let (pinned, stats_on) = (self.bar_pinned, self.overlay.is_some());
        let Self { pool, bar, compositor, buttons_down, .. } = self;
        let Some(bar) = bar.as_mut() else { return };
        let look = BarLook { title: &title, pinned, stats_on, hover: bar.hover, slide: bar.slide };
        let Some(img) = ui::bar_panel(bar.width, &look, scale) else { return };
        // The surface spans the window; the bar is drawn at its x within it.
        let s = (img.width / bar.width.max(1)).max(1) as usize;
        let (w, h) = ((bar.canvas_width as usize * s) as i32, img.height as i32);
        let Ok((buffer, canvas)) = pool.create_buffer(w, h, w * 4, wl_shm::Format::Argb8888) else { return };
        canvas.fill(0);
        let (row, img_row) = (w as usize * 4, img.width as usize * 4);
        let left = (bar.x.max(0) as usize * s * 4).min(row.saturating_sub(img_row));
        for y in 0..h as usize {
            canvas[y * row + left..y * row + left + img_row].copy_from_slice(&img.pixels[y * img_row..(y + 1) * img_row]);
        }
        bar.set_input(compositor, bar.shown && buttons_down.is_empty());
        bar.surface.set_buffer_scale(s as i32);
        if buffer.attach_to(&bar.surface).is_err() {
            return;
        }
        bar.surface.damage_buffer(0, 0, w, h);
        bar.surface.commit();
        bar.buffer = Some(buffer);
    }

    /// Buttons went down or up in the session: while one is held, the bar has no input area.
    /// KDE gives a held button's pointer to whichever surface of the window it is over, and
    /// a drag onto the bar would end there.
    pub(super) fn bar_input(&mut self) {
        let Self { bar, compositor, buttons_down, .. } = self;
        let Some(bar) = bar.as_mut() else { return };
        let takes = bar.shown && buttons_down.is_empty();
        if takes != bar.takes {
            bar.set_input(compositor, takes);
            bar.surface.commit();
            super::debug_window(|| if takes { "bar takes the pointer again".into() } else { "bar leaves the pointer to the session".into() });
        }
    }

    /// True if `e` is for the bar's surface; the bar then handles it. Hover, press and
    /// release on its buttons; leaving starts the hide timer when unpinned.
    pub(super) fn bar_pointer(&mut self, e: &PointerEvent) -> bool {
        let Some(bar) = self.bar.as_mut() else { return false };
        if e.surface != bar.surface {
            return false;
        }
        // Bar-local position; the surface is wider than the bar (it spans the window).
        let local = e.position.0 - f64::from(bar.x);
        let inside = local >= 0.0 && local < f64::from(bar.width) && e.position.1 < f64::from(ui::BAR_HEIGHT);
        let hit = if inside { ui::bar_hit(bar.width, local) } else { None };
        let mut redraw = false;
        let mut action = None;
        let mut moved_to = None;
        let mut force_cursor = false;
        match e.kind {
            PointerEventKind::Enter { .. } => {
                bar.pointer_in = true;
                bar.hover = hit;
                force_cursor = true; // the cursor still shows the desktop's
                redraw = true;
            }
            PointerEventKind::Leave { .. } => {
                bar.pointer_in = false;
                bar.hover = None;
                bar.pressed = None;
                bar.drag = None;
                redraw = true;
            }
            PointerEventKind::Motion { .. } => {
                if let Some(grab) = bar.drag {
                    // The surface doesn't move, so its positions are stable: the new left
                    // edge is the pointer minus where in the bar it grabbed.
                    moved_to = Some((e.position.0 - grab).round() as i32);
                } else {
                    redraw = bar.hover != hit;
                    bar.hover = hit;
                }
            }
            PointerEventKind::Press { button: BTN_LEFT, .. } => {
                bar.pressed = hit;
                if inside && hit.is_none() {
                    bar.drag = Some(local);
                }
            }
            PointerEventKind::Release { button: BTN_LEFT, .. } => {
                if bar.pressed.is_some() && bar.pressed == hit {
                    action = hit;
                }
                bar.pressed = None;
                bar.drag = None;
            }
            _ => {}
        }
        // Grab hand over the title area (the drag handle), arrow over the buttons.
        let want_grab = bar.drag.is_some() || (bar.pointer_in && inside && hit.is_none());
        if force_cursor || want_grab != bar.grab_cursor {
            bar.grab_cursor = want_grab;
            if let Some(p) = &self.pointer {
                let icon = if bar.drag.is_some() {
                    CursorIcon::Grabbing
                } else if want_grab {
                    CursorIcon::Grab
                } else {
                    CursorIcon::Default
                };
                if p.set_cursor(&self.conn, icon).is_err() {
                    let _ = p.set_cursor(&self.conn, CursorIcon::Default);
                }
                self.cursor_shown = None;
            }
        }
        if let Some(x) = moved_to {
            self.move_bar(x);
        }
        let left = matches!(e.kind, PointerEventKind::Leave { .. });
        if let Some(mut b) = self.bar.take() {
            if !left {
                self.cancel_hide(&mut b);
            }
            self.bar = Some(b);
        }
        if left && !self.bar_pinned {
            self.schedule_hide();
        }
        if redraw {
            self.draw_bar();
        }
        if let Some(a) = action {
            self.bar_action(a);
        }
        true
    }

    /// The fullscreen window came back (restored, or focused again): show the bar for a
    /// moment, as mstsc does. On WSLg the window then gets no pointer events until it is
    /// clicked, so hovering the top edge alone wouldn't bring a hidden bar back.
    pub(super) fn bar_on_return(&mut self) {
        let Some(bar) = self.bar.as_ref() else { return };
        super::debug_window(|| "bar shown: window came back".into());
        if !bar.shown {
            self.slide_bar(true);
        }
        if !self.bar_pinned {
            self.schedule_hide();
        }
    }

    /// A pointer event on the desktop surface: reveal a hidden bar when it reaches the
    /// top edge.
    pub(super) fn bar_reveal_check(&mut self, e: &PointerEvent) {
        let Some(bar) = self.bar.as_mut() else { return };
        if bar.shown || e.position.1 > REVEAL_EDGE {
            return;
        }
        self.slide_bar(true);
        if !self.bar_pinned {
            self.schedule_hide();
        }
    }

    /// Start sliding the bar into view (`show`) or out of it, from wherever it is now.
    /// Input follows the target at once: a hiding bar stops taking clicks immediately.
    fn slide_bar(&mut self, show: bool) {
        let Some(bar) = self.bar.as_mut() else { return };
        super::debug_window(|| format!("bar slides {}", if show { "down" } else { "up" }));
        bar.shown = show;
        let to = if show { 0.0 } else { 1.0 };
        let full = if show { SLIDE_DOWN } else { SLIDE_UP };
        // A slide that starts part way takes proportionally less time.
        let duration = full.mul_f64((to - bar.slide).abs().max(0.05));
        bar.anim = Some(Anim { from: bar.slide, to, start: Instant::now(), duration });
        if bar.anim_timer.is_some() {
            return; // the running timer picks up the new slide
        }
        bar.anim_timer = self
            .loop_handle
            .insert_source(Timer::immediate(), |_, _, app: &mut App| {
                let Some(bar) = app.bar.as_mut() else { return TimeoutAction::Drop };
                let Some(anim) = &bar.anim else {
                    bar.anim_timer = None;
                    return TimeoutAction::Drop;
                };
                let (slide, done) = anim.at(Instant::now());
                bar.slide = slide;
                if done {
                    bar.anim = None;
                    bar.anim_timer = None;
                }
                app.draw_bar();
                if done {
                    TimeoutAction::Drop
                } else {
                    TimeoutAction::ToDuration(FRAME)
                }
            })
            .ok();
    }

    /// Move the bar so its left edge is at logical `x` (kept on screen) and remember it.
    /// The surface itself stays put (it spans the window), so pointer positions during
    /// a drag don't shift under the user: the bar is just drawn further along.
    fn move_bar(&mut self, x: i32) {
        let Some(bar) = self.bar.as_mut() else { return };
        let x = bar_left(Some(x), bar.canvas_width, bar.width);
        if x == bar.x {
            return;
        }
        bar.x = x;
        self.bar_x = Some(x);
        self.draw_bar();
    }

    /// Do what a bar button does.
    fn bar_action(&mut self, button: BarButton) {
        match button {
            BarButton::Pin => {
                self.bar_pinned = !self.bar_pinned;
                self.draw_bar();
            }
            BarButton::Stats => {
                self.toggle_overlay();
                self.draw_bar();
            }
            BarButton::Minimize => {
                if let Some(win) = &self.win {
                    win.window.set_minimized();
                }
            }
            BarButton::Restore => self.leave_fullscreen(),
            BarButton::Close => self.end_session(),
        }
    }

    /// Hide the bar after [`HIDE_AFTER`] unless the pointer is back on it or it was
    /// pinned meanwhile. Replaces a pending hide.
    fn schedule_hide(&mut self) {
        let Some(mut bar) = self.bar.take() else { return };
        self.cancel_hide(&mut bar);
        bar.hide_timer = self
            .loop_handle
            .insert_source(Timer::from_duration(HIDE_AFTER), |_, _, app: &mut App| {
                let pinned = app.bar_pinned;
                let hide = app.bar.as_mut().is_some_and(|bar| {
                    bar.hide_timer = None;
                    !pinned && !bar.pointer_in && bar.shown
                });
                if hide {
                    app.slide_bar(false);
                }
                TimeoutAction::Drop
            })
            .ok();
        self.bar = Some(bar);
    }

    /// Remove a pending hide, if any.
    fn cancel_hide(&self, bar: &mut Bar) {
        if let Some(t) = bar.hide_timer.take() {
            self.loop_handle.remove(t);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Centred until dragged; dragged positions stay inside the window.
    #[test]
    fn bar_position() {
        assert_eq!(bar_left(None, 2560, 580), 990);
        assert_eq!(bar_left(Some(100), 2560, 580), 100);
        assert_eq!(bar_left(Some(-50), 2560, 580), 0);
        assert_eq!(bar_left(Some(5000), 2560, 580), 1980);
        assert_eq!(bar_left(Some(10), 300, 580), 0);
    }

    /// The slide eases from `from` to `to` over its duration and reports the end.
    #[test]
    fn slide_eases_to_the_end() {
        let start = Instant::now();
        let a = Anim { from: 0.0, to: 1.0, start, duration: Duration::from_millis(500) };
        assert_eq!(a.at(start), (0.0, false));
        let (mid, done) = a.at(start + Duration::from_millis(250));
        assert!((mid - 0.5).abs() < 1e-9 && !done);
        let (early, _) = a.at(start + Duration::from_millis(100));
        assert!(early < 0.1, "ease-in starts slowly: {early}");
        assert_eq!(a.at(start + Duration::from_millis(600)), (1.0, true));
        let back = Anim { from: 1.0, to: 0.0, start, duration: Duration::from_millis(200) };
        assert_eq!(back.at(start + Duration::from_millis(200)), (0.0, true));
    }
}
