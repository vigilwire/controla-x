mod common;

use common::{
    Fake, FakeCommands, ADDRESS, GAMEPAD_KEYS, KEYBOARD_KEYS, MOUSE_KEYS, XPADNEO_KEYBOARD,
};
use controla_core::live::share_node;
use controla_core::live::{connection, event_node, unrecognized};
use controla_core::stored::{self, Stored};
use controla_core::{asks_battery, bluez_battery, Commands};
use controla_core::{
    doctor, is_bluetooth, AllBackends, Backend, BatteryLevel, BluetoothBackend, Charging,
    Controller, Kind, Link, Status,
};
use std::cell::RefCell;
use std::fs;

const SERIES_X: &str = "0005:045E:0B13.0012";
/// What BlueZ gives right after pairing: no ids yet.
const PAIRING: &str = "0005:0000:0000.0011";
/// What xpadneo makes of every controller before 0.10.6, and of all but the
/// Elite since.
const XPADNEO_ID: &str = "0005:0000045E:0000028E";

/// A controller as xpadneo shows it: gamepad, keyboard, media keys, mouse.
fn xpadneo(f: &Fake, name: &str, gamepad: u32) -> String {
    let d = f.hid(
        name,
        Some("xpadneo"),
        XPADNEO_ID,
        "Xbox Wireless Controller",
    );
    f.hid_input(&d, gamepad, GAMEPAD_KEYS, Some(gamepad - 10));
    f.hid_input(&d, gamepad + 1, XPADNEO_KEYBOARD, Some(gamepad - 9));
    f.hid_input(&d, gamepad + 2, "8000 0 0 0 0 0 0", Some(gamepad - 8));
    f.hid_input(&d, gamepad + 3, MOUSE_KEYS, Some(gamepad - 7));
    d
}

fn pairing(f: &Fake) -> String {
    let d = f.hid(
        PAIRING,
        Some("hid-generic"),
        "0005:00000000:00000000",
        "Xbox Wireless Controller",
    );
    f.hid_input(&d, 20, GAMEPAD_KEYS, Some(15));
    d
}

/// Nothing a controller gives out may hold its address.
fn no_address(controllers: &[Controller]) {
    let text = format!(
        "{controllers:?}{}",
        serde_json::to_string(controllers).unwrap()
    );
    let upper = ADDRESS.to_uppercase();
    assert!(!text.contains(ADDRESS) && !text.contains(&upper), "{text}");
}

#[test]
fn a_series_x_with_xpadneo() {
    let f = Fake::new();
    let d = xpadneo(&f, SERIES_X, 31);
    f.hid_battery(&d, "High", "Discharging");
    let c = BluetoothBackend.controllers(&f.root());
    assert_eq!(c.len(), 1);
    let c = &c[0];
    assert_eq!(c.name, SERIES_X);
    assert_eq!(c.model, "Series X|S");
    assert_eq!(c.kind, Kind::Standard);
    assert_eq!(c.link, Link::Bluetooth);
    assert!(c.recognized);
    assert_eq!(c.battery_level, BatteryLevel::High);
    assert_eq!(c.charging, Charging::No);
    assert_eq!(c.firmware, "unknown");
    no_address(std::slice::from_ref(c));
    // The gamepad, not the keyboard, media keys or mouse.
    assert_eq!(event_node(&f.root(), SERIES_X).as_deref(), Some("event21"));
    assert_eq!(connection(&f.root(), SERIES_X), "input31");
    assert!(!unrecognized(&f.root(), SERIES_X) && !unrecognized(&f.root(), "gip0.0"));
    assert!(is_bluetooth(SERIES_X) && !is_bluetooth("gip0.0"));
}

#[test]
fn charging_over_bluetooth() {
    let f = Fake::new();
    let d = xpadneo(&f, SERIES_X, 31);
    f.hid_battery(&d, "Low", "Charging");
    let c = BluetoothBackend.controllers(&f.root());
    assert_eq!(
        (c[0].battery_level, c[0].charging),
        (BatteryLevel::Low, Charging::Yes)
    );
}

#[test]
fn both_elite_products() {
    for (product, name) in [
        ("0B05", "0005:045E:0B05.0003"),
        ("0B22", "0005:045E:0B22.0004"),
    ] {
        let f = Fake::new();
        xpadneo(&f, name, 40);
        let c = BluetoothBackend.controllers(&f.root());
        assert_eq!(c.len(), 1, "{product}");
        assert_eq!(
            (c[0].kind, c[0].model.as_str()),
            (Kind::Elite2, "Elite Series 2")
        );
        assert!(c[0].recognized);
    }
    let f = Fake::new();
    xpadneo(&f, "0005:045E:02FD.0005", 40);
    let c = BluetoothBackend.controllers(&f.root());
    assert_eq!(
        (c[0].kind, c[0].model.as_str()),
        (Kind::Standard, "Xbox One S")
    );
}

#[test]
fn no_battery() {
    let f = Fake::new();
    xpadneo(&f, SERIES_X, 31);
    let c = BluetoothBackend.controllers(&f.root());
    assert_eq!(
        (c[0].battery_level, c[0].charging),
        (BatteryLevel::Unknown, Charging::NotReported)
    );
    // An empty folder or another battery is no battery of the controller.
    f.mkdir(&format!(
        "sys/bus/hid/devices/{SERIES_X}/power_supply/xpadneo_battery_1"
    ));
    f.write(
        &format!(
            "sys/bus/hid/devices/{SERIES_X}/power_supply/hid-{ADDRESS}-battery/capacity_level"
        ),
        "Full\n",
    );
    let c = BluetoothBackend.controllers(&f.root());
    assert_eq!(c[0].battery_level, BatteryLevel::Unknown);
}

#[test]
fn at_pairing_and_then_under_another_name() {
    let f = Fake::new();
    let d = pairing(&f);
    let c = BluetoothBackend.controllers(&f.root());
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].name, PAIRING);
    assert_eq!(
        (c[0].model.as_str(), c[0].kind),
        ("Xbox controller", Kind::Standard)
    );
    assert!(!c[0].recognized);
    no_address(&c);
    // Its buttons and axes are not known: the test does not read it.
    assert_eq!(event_node(&f.root(), PAIRING), None);
    assert_eq!(connection(&f.root(), PAIRING), "input20");
    assert!(unrecognized(&f.root(), PAIRING));

    // Off and on: the kernel makes a new device, under another name.
    fs::remove_dir_all(f.path(&d)).unwrap();
    fs::remove_file(f.path(&format!("sys/bus/hid/devices/{PAIRING}"))).unwrap();
    xpadneo(&f, SERIES_X, 31);
    let c = BluetoothBackend.controllers(&f.root());
    let names: Vec<_> = c.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, [SERIES_X]);
    assert!(c[0].recognized);
}

#[test]
fn other_drivers_of_the_maker() {
    // The kernel's own Microsoft driver claims these ids too.
    let f = Fake::new();
    let d = f.hid(
        "0005:045E:0B13.0008",
        Some("microsoft"),
        "0005:0000045E:00000B13",
        "Xbox Wireless Controller",
    );
    f.hid_input(&d, 9, GAMEPAD_KEYS, Some(4));
    let d = f.hid(
        "0005:045E:0B05.0009",
        Some("hid-generic"),
        "0005:0000045E:00000B05",
        "Xbox Wireless Controller",
    );
    f.hid_input(&d, 10, GAMEPAD_KEYS, Some(5));
    let c = BluetoothBackend.controllers(&f.root());
    let seen: Vec<_> = c
        .iter()
        .map(|c| (c.model.as_str(), c.kind, c.recognized))
        .collect();
    assert_eq!(
        seen,
        [
            ("Series X|S", Kind::Standard, false),
            ("Elite Series 2", Kind::Elite2, false),
        ]
    );
    assert_eq!(event_node(&f.root(), "0005:045E:0B13.0008"), None);
}

#[test]
fn the_generic_driver_with_the_vendor_only() {
    let f = Fake::new();
    let d = f.hid(
        "0005:045E:0B13.0007",
        Some("hid-generic"),
        "0005:0000045E:00000B13",
        "Wireless Controller",
    );
    f.hid_input(&d, 9, GAMEPAD_KEYS, Some(4));
    let c = BluetoothBackend.controllers(&f.root());
    assert_eq!(c.len(), 1);
    assert!(!c[0].recognized, "only xpadneo is trusted");
    assert_eq!(event_node(&f.root(), "0005:045E:0B13.0007"), None);
}

#[test]
fn with_a_controller_on_xone() {
    let f = Fake::new();
    xpadneo(&f, SERIES_X, 31);
    pairing(&f);
    let d = f.gip(0, 0, "xone-dongle", "5.23.6.0");
    f.battery(&d, "Normal", "Discharging", "Elite Pad");
    let c = AllBackends.controllers(&f.root());
    let names: Vec<_> = c.iter().map(|c| c.name.as_str()).collect();
    // xone first, then Bluetooth by the kernel's number.
    assert_eq!(names, ["gip0.0", PAIRING, SERIES_X]);
    assert_eq!(c[0].link, Link::Dongle);
    assert!(c[0].recognized);
    no_address(&c);
}

#[test]
fn keyboards_and_other_brands_are_not_listed() {
    let f = Fake::new();
    // A keyboard of the same maker, on the generic driver.
    let d = f.hid(
        "0005:045E:0B26.0001",
        Some("hid-generic"),
        "0005:0000045E:00000B26",
        "Microsoft Bluetooth Keyboard",
    );
    f.hid_input(&d, 3, KEYBOARD_KEYS, Some(1));
    // Another brand's gamepad, on its own driver and on the generic one.
    let d = f.hid(
        "0005:054C:0CE6.0002",
        Some("playstation"),
        "0005:0000054C:00000CE6",
        "Wireless Controller",
    );
    f.hid_input(&d, 4, GAMEPAD_KEYS, Some(2));
    let d = f.hid(
        "0005:2DC8:6012.0003",
        Some("hid-generic"),
        "0005:00002DC8:00006012",
        "8BitDo Ultimate",
    );
    f.hid_input(&d, 5, GAMEPAD_KEYS, Some(3));
    // A mouse, and a USB device on the same bus folder.
    let d = f.hid("0005:046D:B023.0004", Some("hid-generic"), "", "MX Master");
    f.hid_input(&d, 6, MOUSE_KEYS, Some(5));
    let d = f.hid(
        "0003:045E:0B12.0005",
        Some("hid-generic"),
        "0003:0000045E:00000B12",
        "Xbox Wireless Controller",
    );
    f.hid_input(&d, 7, GAMEPAD_KEYS, Some(6));
    assert!(BluetoothBackend.controllers(&f.root()).is_empty());
}

#[test]
fn the_gamepad_by_number_not_by_name() {
    let f = Fake::new();
    let d = f.hid(
        SERIES_X,
        Some("xpadneo"),
        XPADNEO_ID,
        "Xbox Wireless Controller",
    );
    // `input10` sorts before `input9` as text.
    f.hid_input(&d, 9, KEYBOARD_KEYS, Some(3));
    f.hid_input(&d, 10, GAMEPAD_KEYS, Some(4));
    f.hid_input(&d, 100, GAMEPAD_KEYS, Some(5));
    assert_eq!(event_node(&f.root(), SERIES_X).as_deref(), Some("event4"));
    assert_eq!(connection(&f.root(), SERIES_X), "input10");
    // Without any gamepad yet, it is not listed.
    let f = Fake::new();
    let d = f.hid(
        SERIES_X,
        Some("xpadneo"),
        XPADNEO_ID,
        "Xbox Wireless Controller",
    );
    f.hid_input(&d, 9, KEYBOARD_KEYS, Some(3));
    assert!(BluetoothBackend.controllers(&f.root()).is_empty());
    assert_eq!(event_node(&f.root(), SERIES_X), None);
}

#[test]
fn gone_in_the_middle() {
    let f = Fake::new();
    let d = xpadneo(&f, SERIES_X, 31);
    assert_eq!(connection(&f.root(), SERIES_X), "input31");
    fs::remove_dir_all(f.path(&d)).unwrap();
    assert!(BluetoothBackend.controllers(&f.root()).is_empty());
    assert_eq!(event_node(&f.root(), SERIES_X), None);
    assert_eq!(connection(&f.root(), SERIES_X), "");
}

#[test]
fn nothing_of_our_driver_over_bluetooth() {
    let f = Fake::new();
    xpadneo(&f, "0005:045E:0B05.0003", 40);
    let root = f.root();
    assert!(matches!(
        stored::read(&root, "0005:045E:0B05.0003"),
        Stored::NotSupported
    ));
    assert!(controla_core::pc::read(&root, SERIES_X).is_none());
    assert!(controla_core::stickfix::read(&root, SERIES_X).is_none());
    assert!(controla_core::stickfix::read_raw(&root, SERIES_X).is_none());
}

#[test]
fn no_dongle_warning_with_a_controller_on_bluetooth() {
    let f = Fake::healthy();
    fs::remove_dir_all(f.path("sys/bus/usb/devices")).unwrap();
    f.mkdir("sys/bus/usb/devices");
    f.write("proc/modules", "xone_gip 1 0 - Live 0x0\n");
    let status = |id: &str| {
        let checks = doctor(&f.root(), &FakeCommands::quiet());
        checks.into_iter().find(|c| c.id == id).unwrap().status
    };
    // No dongle is nothing to fix.
    assert_eq!(status("dongle"), Status::Skip);
    assert_eq!(status("modules"), Status::Ok);
    // A keyboard is no reason.
    let d = f.hid(
        "0005:045E:0B26.0001",
        Some("hid-generic"),
        "0005:0000045E:00000B26",
        "Microsoft Bluetooth Keyboard",
    );
    f.hid_input(&d, 3, KEYBOARD_KEYS, Some(1));
    assert_eq!(status("dongle"), Status::Skip);
    xpadneo(&f, SERIES_X, 31);
    assert_eq!(status("dongle"), Status::Ok);
    assert_eq!(status("modules"), Status::Ok);
    // Without an adapter or cable neither xone module may be loaded.
    f.write("proc/modules", "");
    assert_eq!(status("modules"), Status::Ok);
    let checks = doctor(&f.root(), &FakeCommands::quiet());
    let text = format!("{checks:?}");
    assert!(!text.contains(ADDRESS), "{text}");
    // Even at pairing.
    fs::remove_dir_all(f.path("sys/devices/virtual/misc/uhid")).unwrap();
    fs::remove_dir_all(f.path("sys/bus/hid")).unwrap();
    pairing(&f);
    assert_eq!(status("dongle"), Status::Ok);
}

/// busctl as BlueZ would answer; every call is kept.
struct Busctl {
    answer: Option<&'static str>,
    calls: RefCell<Vec<Vec<String>>>,
}

impl Busctl {
    fn new(answer: Option<&'static str>) -> Busctl {
        Busctl {
            answer,
            calls: RefCell::default(),
        }
    }
}

impl Commands for Busctl {
    fn lines(&self, program: &str, args: &[&str], each: &mut dyn FnMut(&str)) -> bool {
        let mut call = vec![program.to_string()];
        call.extend(args.iter().map(|a| a.to_string()));
        self.calls.borrow_mut().push(call);
        let Some(answer) = self.answer else {
            return false;
        };
        answer.lines().for_each(each);
        true
    }
}

fn with_adapter(f: &Fake) {
    f.mkdir("sys/class/bluetooth/hci0");
    // A connection, not an adapter.
    f.mkdir("sys/class/bluetooth/hci0:256");
}

#[test]
fn the_battery_from_bluez() {
    let f = Fake::new();
    with_adapter(&f);
    xpadneo(&f, SERIES_X, 31);
    assert!(asks_battery(&f.root(), SERIES_X));
    let busctl = Busctl::new(Some("y 95\n"));
    assert_eq!(bluez_battery(&f.root(), SERIES_X, &busctl), Some(95));
    let calls = busctl.calls.borrow();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0],
        [
            "/usr/bin/busctl",
            "--system",
            "--timeout=2",
            "get-property",
            "org.bluez",
            "/org/bluez/hci0/dev_A0_B1_C2_D3_E4_F5",
            "org.bluez.Battery1",
            "Percentage"
        ]
    );
    for (answer, percent) in [
        (Some("y 0"), Some(0)),
        (Some("y 100"), Some(100)),
        (Some("y 101"), None),
        (Some("y 255"), None),
        (Some("y -1"), None),
        (Some("y"), None),
        (Some("u 95"), None),
        (Some("y 95\ny 96"), None),
        (Some(""), None),
        (None, None),
    ] {
        let busctl = Busctl::new(answer);
        assert_eq!(
            bluez_battery(&f.root(), SERIES_X, &busctl),
            percent,
            "{answer:?}"
        );
    }
}

#[test]
fn a_malformed_address_is_never_used() {
    for uniq in [
        "a0:b1:c2:d3:e4",
        "a0:b1:c2:d3:e4:f5:06",
        "a0:b1:c2:d3:e4:g5",
        "a0:b1:c2:d3:e4:f",
        "a0-b1-c2-d3-e4-f5",
        "a0:b1:c2:d3:e4:/5",
        "",
    ] {
        let f = Fake::new();
        with_adapter(&f);
        let d = xpadneo(&f, SERIES_X, 31);
        f.write(
            &format!("{d}/uevent"),
            format!("DRIVER=xpadneo\nHID_NAME=Xbox Wireless Controller\nHID_UNIQ={uniq}\n"),
        );
        let busctl = Busctl::new(Some("y 95"));
        assert_eq!(bluez_battery(&f.root(), SERIES_X, &busctl), None, "{uniq}");
        assert!(busctl.calls.borrow().is_empty(), "{uniq}");
    }
}

#[test]
fn bluez_is_not_asked_without_need() {
    let f = Fake::new();
    with_adapter(&f);
    let d = xpadneo(&f, SERIES_X, 31);
    // xpadneo gives the battery itself with the older firmware.
    f.hid_battery(&d, "High", "Discharging");
    assert!(!asks_battery(&f.root(), SERIES_X));
    pairing(&f);
    assert!(!asks_battery(&f.root(), PAIRING));
    assert!(!asks_battery(&f.root(), "gip0.0"));
    // No adapter, or the controller gone: nothing is run.
    let f = Fake::new();
    xpadneo(&f, SERIES_X, 31);
    let busctl = Busctl::new(Some("y 95"));
    assert_eq!(bluez_battery(&f.root(), SERIES_X, &busctl), None);
    with_adapter(&f);
    assert_eq!(
        bluez_battery(&f.root(), "0005:045E:0B13.0099", &busctl),
        None
    );
    assert_eq!(bluez_battery(&f.root(), "gip0.0", &busctl), None);
    assert!(busctl.calls.borrow().is_empty());
}

#[test]
fn share_comes_on_the_keyboard_input() {
    let f = Fake::new();
    let d = xpadneo(&f, SERIES_X, 31);
    assert_eq!(share_node(&f.root(), SERIES_X).as_deref(), Some("event22"));
    // Not at pairing, and not over xone.
    pairing(&f);
    assert_eq!(share_node(&f.root(), PAIRING), None);
    assert_eq!(share_node(&f.root(), "gip0.0"), None);
    // The keyboard input goes away: no node, the gamepad stays.
    fs::remove_dir_all(f.path(&format!("{d}/input/input32"))).unwrap();
    assert_eq!(share_node(&f.root(), SERIES_X), None);
    assert_eq!(event_node(&f.root(), SERIES_X).as_deref(), Some("event21"));
}
