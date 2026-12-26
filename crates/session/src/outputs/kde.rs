//! KDE Plasma's order of the monitors, the primary one first (its display settings'
//! "Primary"): `kde_output_order_v1`, which KWin shows every program.

use wayland_client::globals::{registry_queue_init, GlobalListContents};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::{Connection, Dispatch, QueueHandle};

use protocol::kde_output_order_v1::{Event, KdeOutputOrderV1};

#[allow(clippy::all, non_upper_case_globals, non_camel_case_types, dead_code, unused)]
mod protocol {
    use wayland_client;

    pub mod __interfaces {
        wayland_scanner::generate_interfaces!("./protocols/kde-output-order-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("./protocols/kde-output-order-v1.xml");
}

/// The order as it comes in.
#[derive(Default)]
struct Order {
    first: Option<String>,
    done: bool,
}

impl Order {
    fn event(&mut self, event: Event) {
        match event {
            Event::Output { output_name } if !self.done => {
                self.first.get_or_insert(output_name);
            }
            Event::Done => self.done = true,
            _ => {}
        }
    }
}

/// The primary monitor's connector (such as `DP-1`, `wl_output`'s name for it too). `None`
/// where the compositor isn't KWin. Asked on a connection of its own, so that it can be
/// asked at any time.
pub fn primary() -> Option<String> {
    if !std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.split(':').any(|d| d == "KDE")) {
        return None;
    }
    let conn = Connection::connect_to_env().ok()?;
    let (globals, mut queue) = registry_queue_init::<Order>(&conn).ok()?;
    let bound: KdeOutputOrderV1 = globals.bind(&queue.handle(), 1..=1, ()).ok()?;
    let mut order = Order::default();
    queue.roundtrip(&mut order).ok()?;
    bound.destroy();
    order.first.filter(|_| order.done)
}

impl Dispatch<KdeOutputOrderV1, ()> for Order {
    fn event(order: &mut Self, _: &KdeOutputOrderV1, event: Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        order.event(event);
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Order {
    fn event(_: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_of_a_whole_list() {
        let mut order = Order::default();
        for name in ["DP-1", "HDMI-A-1"] {
            order.event(Event::Output { output_name: name.into() });
        }
        assert!(!order.done);
        order.event(Event::Done);
        // A later list (the order changed meanwhile) is for the next time.
        order.event(Event::Output { output_name: "DP-3".into() });
        assert_eq!((order.first.as_deref(), order.done), (Some("DP-1"), true));
    }
}
