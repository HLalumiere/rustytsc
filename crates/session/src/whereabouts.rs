//! Where this computer is, as the system knows it: for location redirection with no
//! position given (`--location`). Asked of the desktop portal
//! (org.freedesktop.portal.Location), which gets it from GeoClue: the same on every
//! desktop and in a Flatpak, and the desktop's own location switch counts. It goes on
//! telling positions as they change, until let go of. No coordinates go in the log.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use freerdp::{Position, TellPosition};
use gio::glib::{self, variant::ObjectPath, Variant, VariantDict, VariantTy};

const PORTAL: &str = "org.freedesktop.portal.Desktop";
const DESKTOP: &str = "/org/freedesktop/portal/desktop";
const LOCATION: &str = "org.freedesktop.portal.Location";
const REQUEST: &str = "org.freedesktop.portal.Request";
const SESSION: &str = "org.freedesktop.portal.Session";

/// The portal tells no change smaller than this (metres), nor sooner than this (seconds):
/// a position from Wi-Fi wanders by itself.
const EVERY_METRES: u32 = 10;
const EVERY_SECONDS: u32 = 5;
/// No position by then is said in the log: a computer without Wi-Fi may never have one.
const PATIENCE: Duration = Duration::from_secs(30);

/// Telling positions, until dropped.
struct Following {
    context: glib::MainContext,
    ends: glib::MainLoop,
}

impl Drop for Following {
    fn drop(&mut self) {
        // From its own context: before it runs, a quit would be lost.
        let ends = self.ends.clone();
        glib::idle_source_new(None, glib::Priority::DEFAULT, move || {
            ends.quit();
            glib::ControlFlow::Break
        })
        .attach(Some(&self.context));
    }
}

/// Give `tell` this computer's position, now and as it changes, until what this returns is
/// dropped. Doesn't wait: what goes wrong is said in the log.
pub fn follow(tell: TellPosition) -> Option<Box<dyn Send>> {
    let context = glib::MainContext::new();
    let ends = glib::MainLoop::new(Some(&context), false);
    let following = Following { context: context.clone(), ends: ends.clone() };
    std::thread::Builder::new()
        .name("whereabouts".into())
        .spawn(move || {
            let run = context.with_thread_default(|| run(&ends, tell));
            if let Ok(Err(why)) = run {
                eprintln!("location: no position from this computer's location service: {} (--location sets one)", crate::prompt::clean(&why, false));
            }
        })
        .map_err(|e| eprintln!("location: couldn't start following the position: {e}"))
        .ok()?;
    Some(Box::new(following))
}

/// A name for the portal's objects, new each time.
fn token() -> String {
    static N: AtomicU32 = AtomicU32::new(0);
    format!("rustytsc{}", N.fetch_add(1, Ordering::Relaxed))
}

fn options(of: &[(&str, Variant)]) -> Variant {
    let d = VariantDict::new(None);
    for (k, v) in of {
        d.insert_value(k, v);
    }
    d.end()
}

fn call(bus: &gio::DBusConnection, path: &str, interface: &str, method: &str, args: Option<&Variant>, answer: Option<&str>) -> Result<Variant, String> {
    let answer = answer.map(|t| VariantTy::new(t).expect("a valid type"));
    bus.call_sync(Some(PORTAL), path, interface, method, args, answer, gio::DBusCallFlags::NONE, -1, gio::Cancellable::NONE).map_err(|mut e| {
        gio::DBusError::strip_remote_error(&mut e);
        e.message().to_string()
    })
}

/// Ask the portal, and hand its positions on until `ends` is ended.
fn run(ends: &glib::MainLoop, tell: TellPosition) -> Result<(), String> {
    let bus = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE).map_err(|e| e.message().to_string())?;
    let created = call(
        &bus,
        DESKTOP,
        LOCATION,
        "CreateSession",
        Some(&Variant::tuple_from_iter([options(&[
            ("session_handle_token", token().into()),
            ("distance-threshold", EVERY_METRES.into()),
            ("time-threshold", EVERY_SECONDS.into()),
        ])])),
        Some("(o)"),
    )?;
    let session = created.child_value(0).str().unwrap_or_default().to_string();

    let told = Arc::new(AtomicBool::new(false));
    let (ours, first) = (session.clone(), told.clone());
    let positions = bus.subscribe_to_signal(Some(PORTAL), Some(LOCATION), Some("LocationUpdated"), Some(DESKTOP), None, gio::DBusSignalFlags::NONE, move |s| {
        let args = s.parameters;
        if args.n_children() == 2 && args.child_value(0).str() == Some(&ours) {
            if let Some(p) = position(&args.child_value(1)) {
                first.store(true, Ordering::Relaxed);
                tell(p);
            }
        }
    });
    // The answer to Start comes as a signal of the request, whose path we know beforehand.
    let request = token();
    let sender = bus.unique_name().map(|n| n.trim_start_matches(':').replace('.', "_")).unwrap_or_default();
    let refused = std::rc::Rc::new(std::cell::Cell::new(None));
    let (no, end) = (refused.clone(), ends.clone());
    let answers = bus.subscribe_to_signal(Some(PORTAL), Some(REQUEST), Some("Response"), Some(&format!("{DESKTOP}/request/{sender}/{request}")), None, gio::DBusSignalFlags::NONE, move |s| {
        let code = s.parameters.try_child_value(0).and_then(|v| v.get::<u32>());
        if code != Some(0) {
            no.set(Some(code.unwrap_or(2)));
            end.quit();
        }
    });
    let handle = ObjectPath::try_from(session.as_str()).map_err(|e| e.to_string())?;
    let start = Variant::tuple_from_iter([handle.into(), "".into(), options(&[("handle_token", request.into())])]);
    let started = call(&bus, DESKTOP, LOCATION, "Start", Some(&start), Some("(o)"));
    if started.is_ok() {
        let slow = told.clone();
        let waiting = glib::timeout_source_new(PATIENCE, None, glib::Priority::DEFAULT, move || {
            if !slow.load(Ordering::Relaxed) {
                eprintln!("location: still no position from this computer's location service (--location sets one)");
            }
            glib::ControlFlow::Break
        });
        waiting.attach(glib::MainContext::thread_default().as_ref());
        ends.run();
        waiting.destroy();
    }
    drop((positions, answers));
    // (Closed already if it was refused.)
    let _ = call(&bus, &session, SESSION, "Close", None, None);
    started?;
    match refused.get() {
        None => Ok(()),
        Some(1) => Err("the desktop didn't allow it".into()),
        Some(_) => Err("it didn't start (is location on in this computer's settings?)".into()),
    }
}

/// The position in what the portal tells. GeoClue's altitude is hugely negative when it
/// isn't known, and the protocol needs one: sea level then.
fn position(told: &Variant) -> Option<Position> {
    let told = VariantDict::new(Some(told));
    let number = |key: &str| told.lookup::<f64>(key).ok().flatten();
    let altitude = number("Altitude").map(f64::round).filter(|a| a.abs() <= f64::from(Position::MAX_ALTITUDE)).unwrap_or(0.0) as i32;
    Some(Position { latitude: number("Latitude")?, longitude: number("Longitude")?, altitude }).filter(Position::is_valid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(latitude: f64, longitude: f64, altitude: f64) -> Option<Position> {
        position(&options(&[("Latitude", latitude.into()), ("Longitude", longitude.into()), ("Altitude", altitude.into()), ("Accuracy", 25.0.into())]))
    }

    #[test]
    fn the_portals_positions_are_read() {
        assert_eq!(told(48.8584, 2.2945, 34.6), Some(Position { latitude: 48.8584, longitude: 2.2945, altitude: 35 }));
        assert_eq!(told(-33.9, 151.2, -f64::MAX).map(|p| p.altitude), Some(0), "not known");
        assert_eq!(told(0.0, 0.0, f64::NAN).map(|p| p.altitude), Some(0));
        assert_eq!(told(91.0, 0.0, 0.0), None);
        assert_eq!(position(&options(&[("Latitude", 1.0.into())])), None);
        assert_eq!(position(&options(&[("Latitude", 1u32.into()), ("Longitude", 1.0.into())])), None);
    }
}
