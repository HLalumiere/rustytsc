//! Where the monitors are and which is the primary one, asked when the desktop doesn't
//! say (`promptproto::ToLauncher::Screens`): a picture of them, to drag into place, and
//! a list to choose the primary one from and to type exact places in.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, glib};
use layout::Place;
use promptproto::{Screen, ScreensAnswer, ToSession};

/// The picture's size, and the least it keeps free around the monitors.
const WIDTH: i32 = 420;
const HEIGHT: i32 = 190;
const MARGIN: f64 = 12.0;

/// How near another's edge or centre line a dragged monitor goes to it, in the picture.
const CLOSE: f64 = 7.0;

/// The furthest from 0 a place may be typed (as the session takes it).
const FURTHEST: f64 = 100_000.0;

/// What the picture shows.
struct Picture {
    screens: Vec<Screen>,
    places: Vec<Place>,
    /// The primary one, by its index.
    primary: usize,
    /// The one the keyboard moves (the last one touched).
    current: usize,
    /// The one being dragged, and where it was.
    dragged: Option<(usize, Place)>,
    /// The scale and offset while dragging, so the picture holds still under the pointer.
    held: Option<(f64, f64, f64)>,
    /// The lines of another monitor that the dragged one is on: x, and y.
    lines: (Option<i32>, Option<i32>),
}

impl Picture {
    /// Scale and offset from logical pixels to a picture of `w`x`h`.
    fn view(&self, w: f64, h: f64) -> (f64, f64, f64) {
        self.held.unwrap_or_else(|| fit(&self.places, w, h))
    }

    /// The monitor at a point of the picture (the one drawn last, on top, first).
    fn at(&self, x: f64, y: f64, w: f64, h: f64) -> Option<usize> {
        let (k, dx, dy) = self.view(w, h);
        let (x, y) = ((x - dx) / k, (y - dy) / k);
        let inside = |p: &Place| x >= f64::from(p.x) && y >= f64::from(p.y) && x < f64::from(p.x + p.width) && y < f64::from(p.y + p.height);
        self.places.iter().rposition(inside)
    }

    fn others(&self, but: usize) -> Vec<Place> {
        self.places.iter().enumerate().filter(|(i, _)| *i != but).map(|(_, p)| *p).collect()
    }

    /// Put monitor `i` at `to`, and all of them from 0,0 on.
    fn put(&mut self, i: usize, (x, y): (i32, i32)) {
        self.places[i] = Place { x, y, ..self.places[i] };
        let (left, top) = (self.places.iter().map(|p| p.x).min().unwrap_or(0), self.places.iter().map(|p| p.y).min().unwrap_or(0));
        for p in &mut self.places {
            (p.x, p.y) = (p.x - left, p.y - top);
        }
    }

    /// Whether one lies over another, as places typed may.
    fn over(&self) -> bool {
        self.places.iter().enumerate().any(|(i, a)| self.places[..i].iter().any(|b| a.overlaps(b)))
    }

    fn answer(&self) -> ScreensAnswer {
        let places = self.screens.iter().zip(&self.places).map(|(s, p)| (s.id, p.x, p.y)).collect();
        ScreensAnswer { primary: self.screens[self.primary].id, places }
    }
}

/// The scale and offset that show all of `places` in the middle of `w`x`h`.
fn fit(places: &[Place], w: f64, h: f64) -> (f64, f64, f64) {
    let edge = |f: fn(&Place) -> i32| places.iter().map(f);
    let (left, top) = (edge(|p| p.x).min().unwrap_or(0), edge(|p| p.y).min().unwrap_or(0));
    let (right, bottom) = (edge(|p| p.x + p.width).max().unwrap_or(1), edge(|p| p.y + p.height).max().unwrap_or(1));
    let (all_w, all_h) = (f64::from((right - left).max(1)), f64::from((bottom - top).max(1)));
    let k = ((w - 2.0 * MARGIN) / all_w).min((h - 2.0 * MARGIN) / all_h).max(1e-4);
    (k, (w - all_w * k) / 2.0 - f64::from(left) * k, (h - all_h * k) / 2.0 - f64::from(top) * k)
}

/// What a monitor is called: its connector, and what the desktop calls it.
fn name(s: &Screen) -> String {
    match (s.name.as_str(), s.model.as_str()) {
        ("", "") => format!("Monitor {}", s.id),
        (n, "") | ("", n) => n.to_string(),
        (n, m) => format!("{n} ({m})"),
    }
}

/// The question's heading and text.
fn words(places: bool, choose: bool, remember: bool) -> (&'static str, String) {
    let (heading, mut body) = match (places, choose) {
        (true, true) => ("Arrange your monitors", "This desktop doesn't say where your monitors are. Drag them to where they stand or type their positions, and choose the primary one: the remote computer's taskbar goes there.".to_string()),
        (true, false) => ("Arrange your monitors", "This desktop doesn't say where your monitors are. Drag them to where they stand, or type their positions.".to_string()),
        (false, _) => ("Which is your primary monitor?", "This desktop doesn't say. The remote computer's taskbar goes there.".to_string()),
    };
    if remember {
        body += " Your answer is kept for these monitors.";
    }
    (heading, body)
}

/// The question. `places`: the monitors can be moved; `choose`: the primary one can be
/// chosen. `reply` gets the answer, none for "Not Now" or a closed dialog.
pub fn ask(id: u32, places: bool, choose: bool, remember: bool, primary: u32, screens: Vec<Screen>, reply: impl Fn(ToSession) + 'static) -> adw::AlertDialog {
    let (heading, body) = words(places, choose, remember);
    let d = adw::AlertDialog::new(Some(heading), Some(&body));
    d.set_body_use_markup(false);
    d.add_responses(&[("later", "_Not Now"), ("use", "_Use This")]);
    d.set_response_appearance("use", adw::ResponseAppearance::Suggested);
    d.set_default_response(Some("use"));
    d.set_close_response("later");
    let first = screens.iter().position(|s| s.id == primary).unwrap_or(0);
    let at = screens.iter().map(|s| Place { x: s.x, y: s.y, width: s.width.max(1), height: s.height.max(1) }).collect();
    let state = Rc::new(RefCell::new(Picture { screens, places: at, primary: first, current: first, dragged: None, held: None, lines: (None, None) }));

    let area = gtk::DrawingArea::builder().content_width(WIDTH).content_height(HEIGHT).focusable(places).build();
    area.add_css_class("card");
    let shown = state.clone();
    area.set_draw_func(move |a, cr, w, h| {
        let _ = draw(&shown.borrow(), a, cr, f64::from(w), f64::from(h));
    });

    // The list: a row for each monitor, its button choosing the primary one.
    let list = gtk::ListBox::builder().selection_mode(gtk::SelectionMode::None).build();
    list.add_css_class("boxed-list");
    let mut checks: Vec<gtk::CheckButton> = Vec::new();
    let mut fields: Vec<[gtk::SpinButton; 2]> = Vec::new();
    for (i, s) in state.borrow().screens.iter().enumerate() {
        let title = format!("{}: {}", s.id, name(s));
        let row = adw::ActionRow::builder().use_markup(false).title(&title).subtitle(format!("{} × {}", s.pixels.0, s.pixels.1)).build();
        list.append(&row);
        if choose {
            let check = gtk::CheckButton::builder().active(i == first).valign(gtk::Align::Center).build();
            check.set_group(checks.first());
            row.add_prefix(&check);
            row.set_activatable_widget(Some(&check));
            checks.push(check);
        }
        if places {
            let (line, xy) = position(&title, s);
            list.append(&line);
            fields.push(xy);
        }
    }
    if choose {
        for (i, c) in checks.iter().enumerate() {
            let (state, area) = (state.clone(), area.downgrade());
            c.connect_toggled(move |c| {
                if c.is_active() {
                    // (Not while a click on the picture sets it: it has done so already.)
                    if let Ok(mut s) = state.try_borrow_mut() {
                        s.primary = i;
                    }
                    if let Some(a) = area.upgrade() {
                        a.queue_draw();
                    }
                }
            });
        }
    }
    let described = match (places, choose) {
        (true, _) => "Your monitors. Drag one to move it, or press its number and then the arrow keys.",
        (false, _) => "Your monitors. Click the primary one.",
    };
    area.set_tooltip_text(Some(described));
    area.update_property(&[gtk::accessible::Property::Label(described)]);
    let over = gtk::Label::builder().label("Two monitors can't be in the same place.").wrap(true).xalign(0.0).visible(false).build();
    over.add_css_class("error");
    let moved = follow(&state, &area, fields, &d, &over);
    drag(&area, &state, places, checks, moved.clone());
    if places {
        keys(&area, &state, moved);
    }

    let bx = gtk::Box::new(gtk::Orientation::Vertical, 12);
    bx.append(&area);
    if choose || places {
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).propagate_natural_height(true).max_content_height(260).child(&list).build();
        bx.append(&scroll);
    }
    bx.append(&over);
    d.set_extra_child(Some(&bx));
    d.connect_response(None, move |_, r| {
        let answer = (r == "use").then(|| state.borrow().answer());
        reply(ToSession::Screens { id, answer });
    });
    d
}

/// The line under a monitor's row to type its place in: its left and top edge, in the
/// pixels the desktop counts in.
fn position(title: &str, s: &Screen) -> (gtk::ListBoxRow, [gtk::SpinButton; 2]) {
    let line = gtk::Box::builder().spacing(8).margin_start(12).margin_end(12).margin_top(6).margin_bottom(6).halign(gtk::Align::End).build();
    let field = |label: &str, what: &str, value: i32| {
        let l = gtk::Label::new(Some(label));
        l.add_css_class("dim-label");
        let f = gtk::SpinButton::with_range(-FURTHEST, FURTHEST, 1.0);
        f.set_width_chars(6);
        f.set_value(f64::from(value));
        f.set_tooltip_text(Some(what));
        f.update_property(&[gtk::accessible::Property::Label(&format!("{title}, {what}"))]);
        line.append(&l);
        line.append(&f);
        f
    };
    let xy = [field("X", "Left edge", s.x), field("Y", "Top edge", s.y)];
    (gtk::ListBoxRow::builder().activatable(false).focusable(false).child(&line).build(), xy)
}

/// Keep the `fields`, the picture and the places the same: what is typed moves the
/// monitor, and the function returned, called once one was moved otherwise, fills the
/// fields. Monitors `over` each other can't be used.
fn follow(state: &Rc<RefCell<Picture>>, area: &gtk::DrawingArea, fields: Vec<[gtk::SpinButton; 2]>, d: &adw::AlertDialog, over: &gtk::Label) -> Rc<dyn Fn()> {
    let filling = Rc::new(Cell::new(false));
    let check = {
        let (state, d, over) = (state.clone(), d.downgrade(), over.downgrade());
        Rc::new(move || {
            let (Some(d), Some(over)) = (d.upgrade(), over.upgrade()) else { return };
            let bad = state.borrow().over();
            d.set_response_enabled("use", !bad);
            over.set_visible(bad);
        })
    };
    for (i, xy) in fields.iter().enumerate() {
        for (axis, f) in xy.iter().enumerate() {
            let (state, area, filling, check) = (state.clone(), area.downgrade(), filling.clone(), check.clone());
            // (Each character typed counts, not only a value left by Tab or Enter: "Use
            // This" may be pressed from the field.)
            f.connect_changed(move |f| {
                let typed = f.text().trim().parse::<i32>().ok().filter(|v| f64::from(*v).abs() <= FURTHEST);
                let (Some(v), false) = (typed, filling.get()) else { return };
                {
                    let mut s = state.borrow_mut();
                    *(if axis == 0 { &mut s.places[i].x } else { &mut s.places[i].y }) = v;
                    s.current = i;
                }
                check();
                if let Some(a) = area.upgrade() {
                    a.queue_draw();
                }
            });
        }
    }
    // (Held weakly by none of them: the fields' own handlers don't hold this function.)
    let state = state.clone();
    Rc::new(move || {
        let places = state.borrow().places.clone();
        filling.set(true);
        for (xy, p) in fields.iter().zip(&places) {
            xy[0].set_value(f64::from(p.x));
            xy[1].set_value(f64::from(p.y));
        }
        filling.set(false);
        // (One in the hand may pass over another.)
        if !fields.is_empty() && state.borrow().dragged.is_none() {
            check();
        }
    })
}

/// The pointer: a click on a monitor makes it the primary one (its `checks` button), a
/// drag moves it (`places`).
fn drag(area: &gtk::DrawingArea, state: &Rc<RefCell<Picture>>, places: bool, checks: Vec<gtk::CheckButton>, moved: Rc<dyn Fn()>) {
    let drag = gtk::GestureDrag::new();
    let size = |g: &gtk::GestureDrag| g.widget().map_or((1.0, 1.0), |w| (f64::from(w.width()), f64::from(w.height())));
    let redraw = |g: &gtk::GestureDrag| {
        if let Some(w) = g.widget() {
            w.queue_draw();
        }
    };
    let s = state.clone();
    drag.connect_drag_begin(move |g, x, y| {
        let (w, h) = size(g);
        let Some(i) = s.borrow().at(x, y, w, h) else { return };
        // (Else the window takes it: a dialog in a window of its own moves by dragging it.)
        g.set_state(gtk::EventSequenceState::Claimed);
        // Not borrowed meanwhile, and first: a field that loses the focus sets what is
        // typed in it right, which may move a monitor.
        if let Some(w) = g.widget().filter(|_| places) {
            w.grab_focus();
        }
        let mut s = s.borrow_mut();
        s.held = Some(s.view(w, h));
        s.dragged = Some((i, s.places[i]));
        s.current = i;
        redraw(g);
    });
    if places {
        let (s, moved) = (state.clone(), moved.clone());
        drag.connect_drag_update(move |g, dx, dy| {
            let mut s = s.borrow_mut();
            let (Some((i, from)), Some((k, _, _))) = (s.dragged, s.held) else { return };
            let hand = Place { x: from.x + (dx / k) as i32, y: from.y + (dy / k) as i32, ..from };
            let to = layout::snap(&s.others(i), hand, (CLOSE / k) as i32);
            s.places[i] = Place { x: to.x, y: to.y, ..from };
            s.lines = (to.upright, to.level);
            drop(s);
            moved();
            redraw(g);
        });
    }
    let s = state.clone();
    drag.connect_drag_end(move |g, dx, dy| {
        let click = {
            let mut s = s.borrow_mut();
            let Some((i, from)) = s.dragged.take() else { return };
            s.held = None;
            s.lines = (None, None);
            // A few pixels are a click with an unsteady hand.
            if dx.abs().max(dy.abs()) < 4.0 {
                s.places[i] = from;
                Some(i)
            } else {
                if places {
                    let to = layout::settle(&s.others(i), s.places[i]);
                    s.put(i, to);
                }
                None
            }
        };
        if let Some(c) = click.and_then(|i| checks.get(i)) {
            c.set_active(true);
        }
        moved();
        redraw(g);
    });
    area.add_controller(drag);
}

/// The keyboard: a number takes that monitor, the arrow keys move it.
fn keys(area: &gtk::DrawingArea, state: &Rc<RefCell<Picture>>, moved: Rc<dyn Fn()>) {
    let keys = gtk::EventControllerKey::new();
    let s = state.clone();
    keys.connect_key_pressed(move |c, key, _, _| {
        let mut s = s.borrow_mut();
        let way = match key {
            gdk::Key::Left => (-1, 0),
            gdk::Key::Right => (1, 0),
            gdk::Key::Up => (0, -1),
            gdk::Key::Down => (0, 1),
            _ => {
                let Some(i) = key.to_unicode().and_then(|c| c.to_digit(10)).and_then(|n| s.screens.iter().position(|x| x.id == n)) else { return glib::Propagation::Proceed };
                s.current = i;
                if let Some(w) = c.widget() {
                    w.queue_draw();
                }
                return glib::Propagation::Stop;
            }
        };
        let i = s.current;
        if let Some(to) = layout::step(&s.others(i), s.places[i], way) {
            s.put(i, to);
        }
        drop(s);
        moved();
        if let Some(w) = c.widget() {
            w.queue_draw();
        }
        glib::Propagation::Stop
    });
    area.add_controller(keys);
    area.connect_has_focus_notify(|a| a.queue_draw());
}

/// Draw the monitors: the primary one filled blue, each with its number and connector.
fn draw(s: &Picture, a: &gtk::DrawingArea, cr: &gtk::cairo::Context, w: f64, h: f64) -> Result<(), gtk::cairo::Error> {
    let (k, dx, dy) = s.view(w, h);
    let ink = a.color();
    let (r, g, b) = (f64::from(ink.red()), f64::from(ink.green()), f64::from(ink.blue()));
    // The one in hand last, over the others.
    let hand = s.dragged.map(|(i, _)| i);
    let order = (0..s.places.len()).filter(|i| Some(*i) != hand).chain(hand);
    for i in order {
        let p = s.places[i];
        let (x, y, pw, ph) = (f64::from(p.x) * k + dx + 1.0, f64::from(p.y) * k + dy + 1.0, f64::from(p.width) * k - 2.0, f64::from(p.height) * k - 2.0);
        cr.rectangle(x, y, pw.max(1.0), ph.max(1.0));
        let primary = i == s.primary;
        if primary {
            cr.set_source_rgb(0.11, 0.44, 0.85);
        } else {
            cr.set_source_rgba(r, g, b, 0.18);
        }
        cr.fill_preserve()?;
        let marked = a.has_focus() && i == s.current;
        cr.set_line_width(if marked { 3.0 } else { 1.0 });
        cr.set_source_rgba(r, g, b, if marked { 0.9 } else { 0.4 });
        cr.stroke()?;
        // The number, and the connector where there is room for it.
        let text = |t: &str| a.create_pango_layout(Some(t));
        let long = text(&format!("{}\n{}", s.screens[i].id, s.screens[i].name));
        long.set_alignment(gtk::pango::Alignment::Center);
        let (lw, lh) = long.pixel_size();
        let fits = f64::from(lw) + 4.0 <= pw && f64::from(lh) <= ph;
        let label = if fits && !s.screens[i].name.is_empty() { long } else { text(&s.screens[i].id.to_string()) };
        let (lw, lh) = label.pixel_size();
        if primary {
            cr.set_source_rgb(1.0, 1.0, 1.0);
        } else {
            cr.set_source_rgb(r, g, b);
        }
        cr.move_to(x + (pw - f64::from(lw)) / 2.0, y + (ph - f64::from(lh)) / 2.0);
        pangocairo::functions::show_layout(cr, &label);
    }
    // What the one in hand is lined up with.
    cr.set_source_rgb(0.96, 0.56, 0.1);
    cr.set_line_width(1.5);
    cr.set_dash(&[5.0, 3.0], 0.0);
    if let Some(x) = s.lines.0.map(|x| f64::from(x) * k + dx) {
        cr.move_to(x, 0.0);
        cr.line_to(x, h);
    }
    if let Some(y) = s.lines.1.map(|y| f64::from(y) * k + dy) {
        cr.move_to(0.0, y);
        cr.line_to(w, y);
    }
    cr.stroke()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two() -> Picture {
        let screen = |id, x| Screen { id, x, y: 0, width: 1920, height: 1080, pixels: (1920, 1080), name: format!("DP-{id}"), model: String::new() };
        let place = |x| Place { x, y: 0, width: 1920, height: 1080 };
        Picture { screens: vec![screen(0, 0), screen(1, 1920)], places: vec![place(0), place(1920)], primary: 1, current: 0, dragged: None, held: None, lines: (None, None) }
    }

    #[test]
    fn the_picture_finds_the_monitor_under_the_pointer() {
        let p = two();
        let (w, h) = (f64::from(WIDTH), f64::from(HEIGHT));
        assert_eq!(p.at(w / 4.0, h / 2.0, w, h), Some(0));
        assert_eq!(p.at(w * 3.0 / 4.0, h / 2.0, w, h), Some(1));
        assert_eq!(p.at(2.0, 2.0, w, h), None);
    }

    #[test]
    fn a_moved_monitor_keeps_the_corner_at_zero() {
        let mut p = two();
        p.put(1, (-1920, 100));
        assert_eq!(p.answer(), ScreensAnswer { primary: 1, places: vec![(0, 1920, 0), (1, 0, 100)] });
    }

    #[test]
    fn places_typed_over_each_other_are_seen() {
        let mut p = two();
        assert!(!p.over());
        p.places[1].x = 1000;
        assert!(p.over());
        // An offset, or a gap, is a place like another.
        (p.places[1].x, p.places[1].y) = (2400, -300);
        assert!(!p.over());
        assert_eq!(p.answer().places, [(0, 0, 0), (1, 2400, -300)]);
    }

    #[test]
    fn the_question_says_what_is_asked() {
        assert!(words(false, true, true).1.ends_with("kept for these monitors."));
        assert!(!words(false, true, false).1.contains("kept"));
        assert!(words(true, true, false).1.contains("primary") && !words(true, false, false).1.contains("primary"));
        let mut s = two().screens.remove(0);
        assert_eq!(name(&s), "DP-0");
        s.model = "AOC 27\"".into();
        assert_eq!(name(&s), "DP-0 (AOC 27\")");
        (s.name, s.model) = Default::default();
        assert_eq!(name(&s), "Monitor 0");
    }
}
