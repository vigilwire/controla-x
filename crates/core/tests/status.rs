mod common;

use common::Fake;
use controla_core::{Backend, BatteryLevel, Charging, Kind, Link, XoneBackend};

#[test]
fn no_controller() {
    assert!(XoneBackend.controllers(&Fake::new().root()).is_empty());
    let f = Fake::new();
    f.mkdir("sys/bus/xone-gip/devices");
    assert!(XoneBackend.controllers(&f.root()).is_empty());
}

#[test]
fn one_controller_over_dongle() {
    let f = Fake::new();
    let d = f.gip(0, 0, "xone-dongle", "5.23.6.0");
    f.battery(&d, "Normal", "Discharging", "Elite Pad");
    let c = XoneBackend.controllers(&f.root());
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].name, "gip0.0");
    assert_eq!(c[0].model, "Elite Pad");
    assert_eq!(c[0].link, Link::Dongle);
    assert_eq!(c[0].battery_level, BatteryLevel::Ok);
    assert_eq!(c[0].charging, Charging::NotReported);
    assert_eq!(c[0].firmware, "5.23.6.0");
}

#[test]
fn addons_and_adapters_are_skipped() {
    let f = Fake::new();
    f.gip(0, 0, "xone-wired", "1.0.0.0");
    f.gip(0, 1, "xone-wired", "1.0.0.0");
    f.gip(0, 2, "xone-wired", "1.0.0.0");
    f.mkdir("sys/bus/xone-gip/devices/gip0");
    let c = XoneBackend.controllers(&f.root());
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].link, Link::Usb);
}

#[test]
fn two_controllers_sorted_by_number() {
    let f = Fake::new();
    f.gip(10, 0, "xone-dongle", "2");
    f.gip(2, 0, "xone-wired", "1");
    let names: Vec<_> = XoneBackend
        .controllers(&f.root())
        .into_iter()
        .map(|c| c.name)
        .collect();
    assert_eq!(names, ["gip2.0", "gip10.0"]);
}

#[test]
fn battery_levels_and_unknowns() {
    for (text, level) in [
        ("Low", BatteryLevel::Low),
        ("Normal", BatteryLevel::Ok),
        ("High", BatteryLevel::High),
        ("Full", BatteryLevel::Full),
        ("Unknown", BatteryLevel::Unknown),
        ("42%", BatteryLevel::Unknown),
    ] {
        let f = Fake::new();
        let d = f.gip(0, 0, "xone-dongle", "1");
        f.battery(&d, text, "Discharging", "Pad");
        let c = XoneBackend.controllers(&f.root());
        assert_eq!(c[0].battery_level, level, "{text}");
        assert_eq!(c[0].charging, Charging::NotReported);
    }
}

#[test]
fn missing_and_malformed_files_do_not_panic() {
    let f = Fake::new();
    f.mkdir("sys/bus/xone-gip/devices/gip0.0");
    f.mkdir("sys/bus/xone-gip/devices/gip.x");
    f.mkdir("sys/bus/xone-gip/devices/gip1.0.0");
    f.write(
        "sys/bus/xone-gip/devices/gip3.0/firmware_version",
        [0xff, 0x1b, b'1', b'\n'],
    );
    f.write("sys/bus/xone-gip/devices/gip3.0/power_supply/junk", "x");
    let c = XoneBackend.controllers(&f.root());
    assert_eq!(c.len(), 2);
    assert_eq!(c[0].battery_level, BatteryLevel::Unknown);
    assert_eq!(c[0].link, Link::Unknown);
    assert_eq!(c[0].model, "Unknown model");
    assert_eq!(c[0].firmware, "unknown");
    assert!(!c[1].firmware.contains('\u{1b}'));
}

#[test]
fn only_the_charging_status_means_charging() {
    for (status, charging) in [
        ("Charging", Charging::Yes),
        // Older drivers say `Discharging` even while charging.
        ("Discharging", Charging::NotReported),
        ("Not charging", Charging::NotReported),
        ("Full", Charging::NotReported),
        ("Unknown", Charging::NotReported),
    ] {
        let f = Fake::new();
        let d = f.gip(0, 0, "xone-dongle", "1");
        f.battery(&d, "Normal", status, "Pad");
        let c = XoneBackend.controllers(&f.root());
        assert_eq!(c[0].charging, charging, "{status}");
    }
}

#[test]
fn no_status_file_is_not_reported() {
    let f = Fake::new();
    let d = f.gip(0, 0, "xone-dongle", "1");
    f.write(
        &format!("{d}/power_supply/gip-bat/capacity_level"),
        "Normal",
    );
    let c = XoneBackend.controllers(&f.root());
    assert_eq!(c[0].charging, Charging::NotReported);
}

#[test]
fn kind_comes_from_the_input_product_id() {
    for (product, kind) in [
        (Some("0b00"), Kind::Elite2),
        (Some("0b12"), Kind::Standard),
        (Some("junk"), Kind::Standard),
        (None, Kind::Standard),
    ] {
        let f = Fake::new();
        let d = f.gip(0, 0, "xone-dongle", "1");
        // Another input folder without an id must not matter.
        f.mkdir(&format!("{d}/input/input3"));
        if let Some(p) = product {
            f.write(&format!("{d}/input/input7/id/product"), format!("{p}\n"));
        }
        let c = XoneBackend.controllers(&f.root());
        assert_eq!(c[0].kind, kind, "{product:?}");
    }
}

#[test]
fn firmware_zero_is_unknown() {
    let f = Fake::new();
    f.gip(0, 0, "xone-dongle", "0.0.0.0");
    f.gip(1, 0, "xone-dongle", "0.0.0.1");
    let c = XoneBackend.controllers(&f.root());
    assert_eq!(c[0].firmware, "unknown");
    assert_eq!(c[1].firmware, "0.0.0.1");
}

#[test]
fn the_series_x_is_named_by_its_product_id() {
    for (product, model) in [
        (Some("0b12"), "Series X|S"),
        (Some("02ea"), "Pad"),
        (None, "Pad"),
    ] {
        let f = Fake::new();
        let d = f.gip(0, 0, "xone-wired", "1");
        f.battery(&d, "Normal", "Discharging", "Pad");
        if let Some(p) = product {
            f.write(&format!("{d}/input/input7/id/product"), format!("{p}\n"));
        }
        let c = XoneBackend.controllers(&f.root());
        assert_eq!((c[0].model.as_str(), c[0].kind), (model, Kind::Standard));
    }
}
