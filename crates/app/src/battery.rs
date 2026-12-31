//! The battery of a controller on Bluetooth whose driver gives none: BlueZ
//! is asked, on a thread of its own, once when it connects and then at most
//! once a minute.

use controla_core::{BatteryLevel, Controller, Link, Root};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// How often one controller is asked.
pub const EVERY: Duration = Duration::from_secs(60);

/// Asks for the battery of a controller, in percent; `None` if unknown.
/// Replaceable, so that tests never run the real busctl.
pub type Ask = Arc<dyn Fn(&Root, &str) -> Option<u8> + Send + Sync>;

/// Asks BlueZ through busctl.
pub fn bluez() -> Ask {
    Arc::new(|root, name| controla_core::bluez_battery(root, name, &controla_core::SystemCommands))
}

/// What became of the asks of one controller, by its name.
#[derive(Default)]
struct Known {
    asked: Option<Instant>,
    /// A thread is asking now.
    running: bool,
    percent: Option<u8>,
}

type Shared = Arc<Mutex<HashMap<String, Known>>>;

pub struct Batteries {
    root: Root,
    ask: Ask,
    known: Shared,
}

/// The battery picture of a percentage.
pub fn level(percent: u8) -> BatteryLevel {
    match percent {
        0..=20 => BatteryLevel::Low,
        21..=50 => BatteryLevel::Ok,
        51..=80 => BatteryLevel::High,
        _ => BatteryLevel::Full,
    }
}

impl Batteries {
    pub fn new(root: Root, ask: Ask) -> Batteries {
        Batteries {
            root,
            ask,
            known: Shared::default(),
        }
    }

    /// Gives the controllers what is known, and asks where it is due. Called
    /// on each poll, on the window's thread: the asking itself never is.
    pub fn fill(&self, controllers: &mut [Controller], now: Instant) {
        let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        // A controller that left is forgotten, and a late answer for it too.
        known.retain(|name, _| controllers.iter().any(|c| &c.name == name));
        for controller in controllers.iter_mut() {
            if controller.link != Link::Bluetooth
                || !controla_core::asks_battery(&self.root, &controller.name)
            {
                continue;
            }
            let entry = known.entry(controller.name.clone()).or_default();
            if let Some(percent) = entry.percent {
                controller.battery_percent = Some(percent);
                controller.battery_level = level(percent);
            }
            let due = entry.asked.is_none_or(|at| now.duration_since(at) >= EVERY);
            if due && !entry.running {
                entry.asked = Some(now);
                entry.running = true;
                self.start(controller.name.clone());
            }
        }
    }

    fn start(&self, name: String) {
        let (root, ask, known) = (self.root.clone(), self.ask.clone(), self.known.clone());
        let asked = name.clone();
        let thread = std::thread::Builder::new().name("battery".into());
        let spawned = thread.spawn(move || {
            let percent = ask(&root, &asked);
            let mut known = known.lock().unwrap_or_else(PoisonError::into_inner);
            // Gone while it was asked: nothing is kept.
            if let Some(entry) = known.get_mut(&asked) {
                entry.running = false;
                entry.percent = percent;
            }
        });
        if spawned.is_err() {
            let mut known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(entry) = known.get_mut(&name) {
                entry.running = false;
            }
        }
    }

    /// No thread is asking any more.
    #[cfg(test)]
    fn quiet(&self) -> bool {
        let known = self.known.lock().unwrap_or_else(PoisonError::into_inner);
        known.values().all(|k| !k.running)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::tests::Temp;
    use controla_core::{Backend, BluetoothBackend};
    use std::sync::mpsc;

    const NAME: &str = "0005:045E:0B13.0012";

    /// A recognized controller on Bluetooth without xpadneo's battery.
    fn controller(root: &std::path::Path, name: &str) {
        let dir = root.join("sys/bus/hid/devices").join(name);
        let caps = dir.join("input/input31/capabilities");
        std::fs::create_dir_all(&caps).unwrap();
        std::fs::write(caps.join("key"), "7cdb000000000000 0 0 0 0\n").unwrap();
        std::fs::write(dir.join("uevent"), "HID_NAME=Xbox Wireless Controller\n").unwrap();
        std::os::unix::fs::symlink("../../../../bus/hid/drivers/xpadneo", dir.join("driver"))
            .unwrap();
    }

    fn wait(batteries: &Batteries) {
        let began = Instant::now();
        while !batteries.quiet() {
            assert!(began.elapsed() < Duration::from_secs(2));
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Answers in turn; counts the asks.
    fn answers(list: Vec<Option<u8>>) -> (Ask, Arc<Mutex<Vec<String>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let list = Mutex::new(list.into_iter());
        let seen = asked.clone();
        let ask: Ask = Arc::new(move |_, name| {
            seen.lock().unwrap().push(name.to_string());
            list.lock().unwrap().next().flatten()
        });
        (ask, asked)
    }

    #[test]
    fn levels() {
        let seen: Vec<_> = [0, 12, 20, 21, 50, 51, 80, 81, 95, 100].map(level).into();
        use BatteryLevel::*;
        assert_eq!(seen, [Low, Low, Low, Ok, Ok, High, High, Full, Full, Full]);
    }

    #[test]
    fn once_at_the_start_then_once_a_minute() {
        let temp = Temp::new("battery-minute");
        controller(&temp.0, NAME);
        let root = Root::new(&temp.0);
        let (ask, asked) = answers(vec![Some(95), None, Some(12)]);
        let batteries = Batteries::new(root.clone(), ask);
        let start = Instant::now();
        let read = || BluetoothBackend.controllers(&root);
        let mut pads = read();
        batteries.fill(&mut pads, start);
        assert_eq!(pads[0].battery_percent, None);
        wait(&batteries);
        let mut pads = read();
        batteries.fill(&mut pads, start + Duration::from_secs(2));
        assert_eq!(pads[0].battery_percent, Some(95));
        assert_eq!(pads[0].battery_level, BatteryLevel::Full);
        assert_eq!(
            asked.lock().unwrap().len(),
            1,
            "not again within the minute"
        );
        // A minute later: asked again, and an error means unknown.
        batteries.fill(&mut read(), start + EVERY);
        wait(&batteries);
        let mut pads = read();
        batteries.fill(&mut pads, start + EVERY + Duration::from_secs(2));
        assert_eq!(
            (pads[0].battery_percent, pads[0].battery_level),
            (None, BatteryLevel::Unknown)
        );
        batteries.fill(&mut read(), start + EVERY * 2);
        wait(&batteries);
        let mut pads = read();
        batteries.fill(&mut pads, start + EVERY * 2);
        assert_eq!(
            (pads[0].battery_percent, pads[0].battery_level),
            (Some(12), BatteryLevel::Low)
        );
        assert_eq!(asked.lock().unwrap().len(), 3);
    }

    #[test]
    fn gone_while_it_is_asked() {
        let temp = Temp::new("battery-gone");
        controller(&temp.0, NAME);
        let root = Root::new(&temp.0);
        let (go, wait_for) = mpsc::channel::<()>();
        let wait_for = Mutex::new(wait_for);
        let ask: Ask = Arc::new(move |_, _| {
            wait_for.lock().unwrap().recv().unwrap();
            Some(77)
        });
        let batteries = Batteries::new(root.clone(), ask);
        let now = Instant::now();
        batteries.fill(&mut BluetoothBackend.controllers(&root), now);
        // It leaves; the answer comes after that.
        batteries.fill(&mut [], now);
        go.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        // Back under another name: a new connection, asked anew.
        let other = "0005:045E:0B13.0014";
        controller(&temp.0, other);
        std::fs::remove_dir_all(temp.0.join("sys/bus/hid/devices").join(NAME)).unwrap();
        let mut pads = BluetoothBackend.controllers(&root);
        batteries.fill(&mut pads, now);
        assert_eq!(pads[0].battery_percent, None);
        go.send(()).unwrap();
        wait(&batteries);
        let mut pads = BluetoothBackend.controllers(&root);
        batteries.fill(&mut pads, now);
        assert_eq!(pads[0].battery_percent, Some(77));
    }

    #[test]
    fn only_where_the_driver_gives_none() {
        let temp = Temp::new("battery-not-asked");
        controller(&temp.0, NAME);
        let battery = temp
            .0
            .join("sys/bus/hid/devices")
            .join(NAME)
            .join("power_supply/xpadneo_battery_0");
        std::fs::create_dir_all(&battery).unwrap();
        std::fs::write(battery.join("capacity_level"), "Normal\n").unwrap();
        let root = Root::new(&temp.0);
        let (ask, asked) = answers(vec![Some(95)]);
        let batteries = Batteries::new(root.clone(), ask);
        let mut pads = BluetoothBackend.controllers(&root);
        let mut xone = pads[0].clone();
        xone.name = "gip0.0".into();
        xone.link = Link::Dongle;
        pads.push(xone);
        batteries.fill(&mut pads, Instant::now());
        wait(&batteries);
        assert!(asked.lock().unwrap().is_empty());
        assert_eq!(pads[0].battery_level, BatteryLevel::Ok);
    }
}
