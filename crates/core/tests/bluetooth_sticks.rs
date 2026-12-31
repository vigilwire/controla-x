//! The stick correction over Bluetooth, with our Bluetooth driver's files.

mod common;

use common::{Fake, ADDRESS, GAMEPAD_KEYS, XPADNEO_KEYBOARD};
use controla_core::pc;
use controla_core::stickfix::{
    read, read_raw, restore_both, save, Axis, Change, Request, Stick, StickFix, KEPT,
};
use controla_core::write::Failure;
use std::fs;

const NAME: &str = "0005:045E:0B13.0012";
/// The same controller after the next connection.
const AGAIN: &str = "0005:045E:0B13.0014";
/// What the address becomes as a file name.
const KEY: &str = "bt-a0b1c2d3e4f5";
const XPADNEO_ID: &str = "0005:0000045E:0000028E";

/// A controller on Bluetooth with input31 (gamepad) and input32 (keyboard),
/// with our driver's files unless `ours` is false.
fn bluetooth(fake: &Fake, name: &str, driver: &str, ours: bool) -> String {
    let d = fake.hid(name, Some(driver), XPADNEO_ID, "Xbox Wireless Controller");
    fake.hid_input(&d, 31, GAMEPAD_KEYS, None);
    fake.hid_input(&d, 32, XPADNEO_KEYBOARD, None);
    if ours {
        fake.write(&format!("{d}/sticks"), format!("{}\n", StickFix::default()));
        fake.write(&format!("{d}/sticks_raw"), "0 -1 0 -1\n");
    }
    fake.mkdir("etc");
    d
}

fn worn() -> Stick {
    Stick {
        x: Axis {
            center: 1200,
            low: -29000,
            high: 30500,
        },
        y: Axis {
            center: -900,
            low: -31000,
            high: 28000,
        },
        zone: 6,
    }
}

fn left_worn() -> Request {
    Request {
        was: StickFix::default(),
        change: Change::Set {
            left: Some(worn()),
            right: None,
        },
    }
}

fn fixed() -> StickFix {
    left_worn().plan(&StickFix::default()).unwrap()
}

fn driver_text(fake: &Fake, dir: &str) -> String {
    fs::read_to_string(fake.path(&format!("{dir}/sticks"))).unwrap()
}

fn kept(fake: &Fake, key: &str) -> Option<String> {
    fs::read_to_string(fake.path(&format!("{KEPT}/{key}"))).ok()
}

fn refused(fake: &Fake, name: &str, connection: &str) -> String {
    match save(&fake.root(), name, connection, &left_worn()) {
        Err(Failure::Refused(why)) => why,
        other => panic!("not refused: {other:?}"),
    }
}

/// Neither the address nor its digits are in a message.
fn no_address(why: &str) {
    assert!(!why.contains(ADDRESS) && !why.contains("a0b1c2"), "{why}");
}

#[test]
fn the_whole_way_over_bluetooth() {
    let fake = Fake::new();
    let d = bluetooth(&fake, NAME, "xpadneo", true);
    let root = fake.root();
    assert_eq!(read(&root, NAME), Some(Ok(StickFix::default())));
    assert_eq!(read_raw(&root, NAME), Some(Ok([0, -1, 0, -1])));
    assert_eq!(save(&root, NAME, "input31", &left_worn()), Ok(()));
    let line = format!("{}\n", fixed());
    assert_eq!(driver_text(&fake, &d), line);
    assert_eq!(kept(&fake, KEY).as_deref(), Some(line.as_str()));
    let names: Vec<_> = fs::read_dir(fake.path(KEPT)).unwrap().collect();
    assert_eq!(names.len(), 1);
    // No PC settings over Bluetooth.
    assert_eq!(pc::read(&root, NAME), None);

    // Off and on: another number, the same controller.
    fs::remove_dir_all(fake.path(&d)).unwrap();
    fs::remove_file(fake.path(&format!("sys/bus/hid/devices/{NAME}"))).unwrap();
    let d = bluetooth(&fake, AGAIN, "xpadneo", true);
    assert_eq!(restore_both(&root, AGAIN), Ok(()));
    assert_eq!(driver_text(&fake, &d), line);
    // The old name is no controller any more.
    let failure = restore_both(&root, NAME).unwrap_err();
    assert_eq!(failure.why(), "this is not the name of a controller");

    // Back to normal: the kept file goes.
    let normal = Request {
        was: fixed(),
        change: Change::Normal,
    };
    assert_eq!(save(&root, AGAIN, "input31", &normal), Ok(()));
    assert_eq!(kept(&fake, KEY), None);
    assert_eq!(restore_both(&root, AGAIN), Ok(()));
    assert_eq!(driver_text(&fake, &d), format!("{}\n", StickFix::default()));
}

#[test]
fn the_same_controller_on_both_keeps_two() {
    let fake = Fake::new();
    bluetooth(&fake, NAME, "xpadneo", true);
    // On the adapter, with a serial number made of the same digits.
    let gip = fake.gip(0, 0, "xone-dongle", "5.23.6.0");
    fake.write(
        &format!("{gip}/sticks"),
        format!("{}\n", StickFix::default()),
    );
    fake.write(&format!("{gip}/input/input43/id/product"), "0b12\n");
    fake.write(&format!("{gip}/input/input43/uniq"), "a0b1c2d3e4f5\n");
    let root = fake.root();
    assert_eq!(save(&root, NAME, "input31", &left_worn()), Ok(()));
    assert_eq!(kept(&fake, "a0b1c2d3e4f5"), None);
    let mut other = worn();
    other.zone = 12;
    let request = Request {
        was: StickFix::default(),
        change: Change::Set {
            left: None,
            right: Some(other),
        },
    };
    assert_eq!(save(&root, "gip0.0", "input43", &request), Ok(()));
    let bt = StickFix::parse(kept(&fake, KEY).unwrap().as_bytes()).unwrap();
    let xone = StickFix::parse(kept(&fake, "a0b1c2d3e4f5").unwrap().as_bytes()).unwrap();
    assert_ne!(bt, xone);
    assert_eq!(bt, fixed());
}

#[test]
fn two_controllers_on_bluetooth() {
    let fake = Fake::new();
    let one = bluetooth(&fake, NAME, "xpadneo", true);
    let two = bluetooth(&fake, "0005:045E:0B05.0015", "xpadneo", true);
    fake.write(&format!("{two}/input/input31/uniq"), "0c:0d:0e:0f:10:11\n");
    let root = fake.root();
    assert_eq!(save(&root, NAME, "input31", &left_worn()), Ok(()));
    assert_eq!(
        driver_text(&fake, &two),
        format!("{}\n", StickFix::default())
    );
    assert_eq!(
        save(&root, "0005:045E:0B05.0015", "input31", &left_worn()),
        Ok(())
    );
    assert!(kept(&fake, KEY).is_some() && kept(&fake, "bt-0c0d0e0f1011").is_some());
    assert_eq!(driver_text(&fake, &one), driver_text(&fake, &two));
}

#[test]
fn omarchys_driver_has_no_files() {
    let fake = Fake::new();
    let d = bluetooth(&fake, NAME, "xpadneo", false);
    let root = fake.root();
    assert_eq!(read(&root, NAME), None);
    assert_eq!(read_raw(&root, NAME), None);
    assert!(refused(&fake, NAME, "input31").contains("offers no stick correction"));
    fake.mkdir(KEPT);
    fs::write(
        fake.path(&format!("{KEPT}/{KEY}")),
        format!("{}\n", fixed()),
    )
    .unwrap();
    assert_eq!(restore_both(&root, NAME), Ok(()));
    assert!(!fake.path(&format!("{d}/sticks")).exists());
}

#[test]
fn refusals_over_bluetooth() {
    let fake = Fake::new();
    let d = bluetooth(&fake, NAME, "xpadneo", true);
    // The keyboard input, or a connection that is gone.
    assert!(refused(&fake, NAME, "input32").contains("another controller"));
    assert!(refused(&fake, NAME, "input30").contains("another controller"));
    assert!(refused(&fake, NAME, "event3").contains("not the name of a connection"));
    // Another controller at that name by now: a new gamepad input.
    fs::rename(
        fake.path(&format!("{d}/input/input31")),
        fake.path(&format!("{d}/input/input40")),
    )
    .unwrap();
    assert!(refused(&fake, NAME, "input31").contains("another controller"));
    assert_eq!(driver_text(&fake, &d), format!("{}\n", StickFix::default()));
    assert!(!fake.path(KEPT).exists());

    // The profiles stay refused.
    assert!(controla_core::write::Device::new(&fake.root(), NAME).is_none());
}

#[test]
fn names_that_are_no_controller_of_ours() {
    let fake = Fake::new();
    bluetooth(&fake, NAME, "xpadneo", true);
    // Other brands, other products and other drivers, even with the files.
    for (name, driver) in [
        ("0005:054C:0CE6.0002", "xpadneo"),
        ("0005:045E:0B26.0003", "xpadneo"),
        ("0005:045E:0B13.0004", "hid-generic"),
        ("0005:045E:0B13.0005", "microsoft"),
        ("0003:045E:0B13.0006", "xpadneo"),
    ] {
        bluetooth(&fake, name, driver, true);
        let why = refused(&fake, name, "input31");
        assert!(
            why.contains("not the name of a controller"),
            "{name}: {why}"
        );
        assert_eq!(read(&fake.root(), name), None, "{name}");
    }
    for name in [
        "0005:045e:0b13.0012",
        "0005:045E:0B13.12",
        "0005:045E:0B13.00012",
        "0005:045E:0B13.0012/",
        "0005:045E:0B13.0012/../0005:045E:0B13.0012",
        "../0005:045E:0B13.0012",
        "0005:045E:0B13.0012\n",
        " 0005:045E:0B13.0012",
        "0005:045E:0B13.0013",
    ] {
        let why = refused(&fake, name, "input31");
        assert!(
            why.contains("not the name of a controller"),
            "{name:?}: {why}"
        );
        assert!(restore_both(&fake.root(), name).is_err(), "{name:?}");
    }
}

#[test]
fn addresses_that_cannot_be_used() {
    for (uniq, text) in [
        (&b"../../etc/passwd\n"[..], "cannot be used"),
        (b"a0:b1:c2:d3:e4\n", "cannot be used"),
        (b"a0:b1:c2:d3:e4:f5:00\n", "cannot be used"),
        (b"a0:b1:c2:d3:e4:g5\n", "cannot be used"),
        (b"a0b1c2d3e4f5\n", "cannot be used"),
        (b"a0:b1:c2:d3:e4:f5\n\n", "cannot be used"),
        (b"a0:b1:c2:d3:e4:/f\n", "cannot be used"),
        (b"\n", "no serial number"),
    ] {
        let fake = Fake::new();
        let d = bluetooth(&fake, NAME, "xpadneo", true);
        fake.write(&format!("{d}/input/input31/uniq"), uniq);
        let why = refused(&fake, NAME, "input31");
        assert!(why.contains(text), "{uniq:?}: {why}");
        no_address(&why);
        assert!(!fake.path(KEPT).exists());
        assert_eq!(driver_text(&fake, &d), format!("{}\n", StickFix::default()));
    }
    // Missing: nothing to keep it by.
    let fake = Fake::new();
    let d = bluetooth(&fake, NAME, "xpadneo", true);
    fs::remove_file(fake.path(&format!("{d}/input/input31/uniq"))).unwrap();
    assert!(refused(&fake, NAME, "input31").contains("no serial number"));
    assert_eq!(restore_both(&fake.root(), NAME), Ok(()));
    // Capitals are the same address.
    let fake = Fake::new();
    let d = bluetooth(&fake, NAME, "xpadneo", true);
    fake.write(&format!("{d}/input/input31/uniq"), "A0:B1:C2:D3:E4:F5\n");
    assert_eq!(save(&fake.root(), NAME, "input31", &left_worn()), Ok(()));
    assert!(kept(&fake, KEY).is_some());
}
