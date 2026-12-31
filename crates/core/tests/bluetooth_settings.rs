//! The settings of a controller without paddles over Bluetooth, with our
//! Bluetooth driver's file `settings`.

mod common;

use common::{Fake, ADDRESS, GAMEPAD_KEYS, XPADNEO_KEYBOARD};
use controla_core::pc::{self, Edit, Settings, KEPT};
use controla_core::stickfix::{self, Change, Request, StickFix};
use controla_core::write::Failure;
use controla_core::{AllBackends, Backend, Kind, Link};
use std::fs;

const NAME: &str = "0005:045E:0B13.0012";
/// What the address becomes as a file name.
const KEY: &str = "bt-a0b1c2d3e4f5";
/// What xpadneo says for every controller before 0.10.6, an Elite too.
const XPADNEO_ID: &str = "0005:0000045E:0000028E";
const ELITES: [&str; 2] = ["0005:045E:0B05.0013", "0005:045E:0B22.0014"];

/// A controller on Bluetooth with input31 (gamepad, product 028e as older
/// xpadneo writes it) and input32 (keyboard), and the driver's files `settings`,
/// `sticks` and `sticks_raw`.
fn bluetooth(fake: &Fake, name: &str) -> String {
    let d = fake.hid(
        name,
        Some("xpadneo"),
        XPADNEO_ID,
        "Xbox Wireless Controller",
    );
    fake.hid_input(&d, 31, GAMEPAD_KEYS, None);
    fake.hid_input(&d, 32, XPADNEO_KEYBOARD, None);
    fake.write(&format!("{d}/settings"), line(&Settings::default()));
    fake.write(&format!("{d}/sticks"), format!("{}\n", StickFix::default()));
    fake.write(&format!("{d}/sticks_raw"), "0 -1 0 -1\n");
    fake.mkdir("etc");
    d
}

fn line(settings: &Settings) -> String {
    format!("{settings}\n")
}

fn share_to_a() -> Edit {
    Edit::parse("Share:Share:A").unwrap()
}

fn changed() -> Settings {
    pc::plan(&Settings::default(), &[share_to_a()]).unwrap()
}

fn settings_text(fake: &Fake, dir: &str) -> String {
    fs::read_to_string(fake.path(&format!("{dir}/settings"))).unwrap()
}

fn kept(fake: &Fake, key: &str) -> Option<String> {
    fs::read_to_string(fake.path(&format!("{KEPT}/{key}"))).ok()
}

fn put_kept(fake: &Fake, key: &str, text: &str) {
    fake.write(&format!("{KEPT}/{key}"), text);
}

#[test]
fn an_elite_gets_no_settings_even_with_the_file() {
    for name in ELITES {
        let fake = Fake::new();
        let d = bluetooth(&fake, name);
        match pc::save(&fake.root(), name, "input31", &[share_to_a()]) {
            Err(Failure::Refused(why)) => {
                assert!(why.contains("not a controller without paddles"), "{why}")
            }
            other => panic!("{name}: {other:?}"),
        }
        assert_eq!(settings_text(&fake, &d), line(&Settings::default()));
        assert!(!fake.path(KEPT).exists(), "{name}");

        // Something kept by its address is never given to it.
        put_kept(&fake, KEY, &line(&changed()));
        assert_eq!(pc::restore(&fake.root(), name), Ok(()), "{name}");
        assert_eq!(settings_text(&fake, &d), line(&Settings::default()));
    }
}

#[test]
fn the_stick_correction_still_works_for_an_elite() {
    for name in ELITES {
        let fake = Fake::new();
        let d = bluetooth(&fake, name);
        let root = fake.root();
        let request = Request {
            was: StickFix::default(),
            change: Change::Set {
                left: Some(stickfix::Stick {
                    x: stickfix::Axis {
                        center: 1200,
                        low: -29000,
                        high: 30500,
                    },
                    y: stickfix::Axis {
                        center: -900,
                        low: -31000,
                        high: 28000,
                    },
                    zone: 6,
                }),
                right: None,
            },
        };
        assert_eq!(stickfix::save(&root, name, "input31", &request), Ok(()));
        let fixed = request.plan(&StickFix::default()).unwrap();
        let sticks = |fake: &Fake| fs::read_to_string(fake.path(&format!("{d}/sticks"))).unwrap();
        assert_eq!(sticks(&fake), format!("{fixed}\n"));
        let kept = fs::read_to_string(fake.path(&format!("{}/{KEY}", stickfix::KEPT))).unwrap();
        assert_eq!(kept, format!("{fixed}\n"));
        // Restored, and the settings left alone.
        fake.write(&format!("{d}/sticks"), format!("{}\n", StickFix::default()));
        assert_eq!(stickfix::restore_both(&root, name), Ok(()));
        assert_eq!(sticks(&fake), format!("{fixed}\n"));
        assert_eq!(settings_text(&fake, &d), line(&Settings::default()));
    }
}

#[test]
fn a_series_x_without_a_product_is_known_by_its_name() {
    let fake = Fake::new();
    let d = bluetooth(&fake, NAME);
    fs::remove_file(fake.path(&format!("{d}/input/input31/id/product"))).unwrap();
    assert_eq!(
        pc::save(&fake.root(), NAME, "input31", &[share_to_a()]),
        Ok(())
    );
    assert_eq!(settings_text(&fake, &d), line(&changed()));
    assert_eq!(kept(&fake, KEY), Some(line(&changed())));
}

#[test]
fn an_elite_product_on_the_input_does_not_count() {
    // Only the name tells: a Series X whose input says 0b00 is still one.
    let fake = Fake::new();
    let d = bluetooth(&fake, NAME);
    fake.write(&format!("{d}/input/input31/id/product"), "0b00\n");
    assert_eq!(
        pc::save(&fake.root(), NAME, "input31", &[share_to_a()]),
        Ok(())
    );
    assert_eq!(settings_text(&fake, &d), line(&changed()));
}

/// xpadneo 0.10.6 says 0b00 on the input devices of an Elite, older ones
/// 028e: either way it is one Elite on Bluetooth, view-only, and its sticks
/// can be calibrated.
#[test]
fn an_elite_with_either_product_on_its_inputs() {
    const ELITE: &str = "0005:045E:0B22.0014";
    for product in ["0b00", "028e"] {
        let fake = Fake::new();
        let d = bluetooth(&fake, ELITE);
        for input in ["input31", "input32"] {
            fake.write(
                &format!("{d}/input/{input}/id/product"),
                format!("{product}\n"),
            );
        }
        let root = fake.root();
        let found = AllBackends.controllers(&root);
        assert_eq!(found.len(), 1, "{product}");
        let c = &found[0];
        assert_eq!(
            (c.name.as_str(), c.kind, c.link, c.model.as_str()),
            (ELITE, Kind::Elite2, Link::Bluetooth, "Elite Series 2"),
            "{product}"
        );
        assert!(c.recognized, "{product}");
        // View-only: no settings, even with the file.
        match pc::save(&root, ELITE, "input31", &[share_to_a()]) {
            Err(Failure::Refused(why)) => {
                assert!(why.contains("not a controller without paddles"), "{why}")
            }
            other => panic!("{product}: {other:?}"),
        }
        assert_eq!(settings_text(&fake, &d), line(&Settings::default()));
        // The stick correction works.
        let request = Request {
            was: StickFix::default(),
            change: Change::Set {
                left: None,
                right: Some(stickfix::Stick {
                    x: stickfix::Axis {
                        center: 800,
                        low: -30000,
                        high: 31000,
                    },
                    y: stickfix::Axis {
                        center: -400,
                        low: -30500,
                        high: 29000,
                    },
                    zone: 5,
                }),
            },
        };
        assert_eq!(stickfix::save(&root, ELITE, "input31", &request), Ok(()));
        let fixed = request.plan(&StickFix::default()).unwrap();
        let sticks = fs::read_to_string(fake.path(&format!("{d}/sticks"))).unwrap();
        assert_eq!(sticks, format!("{fixed}\n"), "{product}");
    }
}

/// The same controller after the next connection.
const AGAIN: &str = "0005:045E:0B13.0016";

/// The save is refused, and neither the driver's file nor the kept folder
/// changed; the reason never holds the address.
fn refused(fake: &Fake, name: &str, connection: &str, edits: &[Edit]) -> String {
    let dir = format!("sys/bus/hid/devices/{name}/settings");
    let before = fs::read(fake.path(&dir)).ok();
    let result = pc::save(&fake.root(), name, connection, edits);
    let Err(Failure::Refused(why)) = result else {
        panic!("{name} {connection}: {result:?}");
    };
    assert_eq!(fs::read(fake.path(&dir)).ok(), before, "{name}");
    assert!(!fake.path(KEPT).exists(), "{name}");
    no_address(&why);
    why
}

/// Neither the address nor its digits are in a message.
fn no_address(why: &str) {
    assert!(
        !why.contains(ADDRESS) && !why.contains("a0b1c2") && !why.contains("A0:B1"),
        "{why}"
    );
}

fn gone(fake: &Fake, dir: &str, name: &str) {
    fs::remove_dir_all(fake.path(dir)).unwrap();
    fs::remove_file(fake.path(&format!("sys/bus/hid/devices/{name}"))).unwrap();
}

#[test]
fn the_whole_way_over_bluetooth() {
    let fake = Fake::new();
    let d = bluetooth(&fake, NAME);
    let root = fake.root();
    assert_eq!(pc::read(&root, NAME), Some(Ok(Settings::default())));
    let edits = [share_to_a(), Edit::parse("left-trigger:100:60").unwrap()];
    assert_eq!(pc::save(&root, NAME, "input31", &edits), Ok(()));
    let after = pc::plan(&Settings::default(), &edits).unwrap();
    assert_eq!(settings_text(&fake, &d), line(&after));
    assert_eq!(pc::read(&root, NAME), Some(Ok(after)));
    assert_eq!(kept(&fake, KEY), Some(line(&after)));
    let names: Vec<_> = fs::read_dir(fake.path(KEPT)).unwrap().collect();
    assert_eq!(names.len(), 1);

    // Off and on: another number, the driver starts from the defaults.
    gone(&fake, &d, NAME);
    let d = bluetooth(&fake, AGAIN);
    assert_eq!(stickfix::restore_both(&root, AGAIN), Ok(()));
    assert_eq!(settings_text(&fake, &d), line(&after));
    // The old name is no controller any more.
    let failure = pc::save(&root, NAME, "input31", &edits).unwrap_err();
    assert_eq!(failure.why(), "this is not the name of a controller");
    assert_eq!(kept(&fake, KEY), Some(line(&after)));
    let failure = stickfix::restore_both(&root, NAME).unwrap_err();
    assert_eq!(failure.why(), "this is not the name of a controller");

    // Back to the defaults: the kept file goes.
    let back = [
        Edit::parse("Share:A:Share").unwrap(),
        Edit::parse("left-trigger:60:100").unwrap(),
    ];
    assert_eq!(pc::save(&root, AGAIN, "input31", &back), Ok(()));
    assert_eq!(kept(&fake, KEY), None);
    assert_eq!(settings_text(&fake, &d), line(&Settings::default()));
    assert_eq!(stickfix::restore_both(&root, AGAIN), Ok(()));
    assert_eq!(settings_text(&fake, &d), line(&Settings::default()));
}

#[test]
fn the_same_controller_on_both_keeps_two() {
    let fake = Fake::new();
    let d = bluetooth(&fake, NAME);
    // On the adapter, with a serial number made of the same digits.
    let gip = fake.gip(0, 0, "xone-dongle", "5.23.6.0");
    fake.write(&format!("{gip}/settings"), line(&Settings::default()));
    fake.write(&format!("{gip}/input/input43/id/product"), "0b12\n");
    fake.write(&format!("{gip}/input/input43/uniq"), "a0b1c2d3e4f5\n");
    let root = fake.root();
    assert_eq!(pc::save(&root, NAME, "input31", &[share_to_a()]), Ok(()));
    assert_eq!(kept(&fake, "a0b1c2d3e4f5"), None);
    let grip = Edit::parse("left-grip:100:40").unwrap();
    assert_eq!(pc::save(&root, "gip0.0", "input43", &[grip]), Ok(()));
    let xone = pc::plan(&Settings::default(), &[grip]).unwrap();
    assert_eq!(kept(&fake, KEY), Some(line(&changed())));
    assert_eq!(kept(&fake, "a0b1c2d3e4f5"), Some(line(&xone)));
    // Each restore gives its own.
    fake.write(&format!("{d}/settings"), line(&Settings::default()));
    fake.write(&format!("{gip}/settings"), line(&Settings::default()));
    assert_eq!(stickfix::restore_both(&root, NAME), Ok(()));
    assert_eq!(stickfix::restore_both(&root, "gip0.0"), Ok(()));
    assert_eq!(settings_text(&fake, &d), line(&changed()));
    assert_eq!(settings_text(&fake, &gip), line(&xone));
}

#[test]
fn two_controllers_on_bluetooth() {
    let fake = Fake::new();
    let one = bluetooth(&fake, NAME);
    let other = "0005:045E:0B13.0017";
    let two = bluetooth(&fake, other);
    fake.write(&format!("{two}/input/input31/uniq"), "0c:0d:0e:0f:10:11\n");
    let root = fake.root();
    assert_eq!(pc::save(&root, NAME, "input31", &[share_to_a()]), Ok(()));
    assert_eq!(settings_text(&fake, &two), line(&Settings::default()));
    let grip = Edit::parse("right-grip:100:0").unwrap();
    assert_eq!(pc::save(&root, other, "input31", &[grip]), Ok(()));
    let second = pc::plan(&Settings::default(), &[grip]).unwrap();
    assert_eq!(settings_text(&fake, &one), line(&changed()));
    assert_eq!(settings_text(&fake, &two), line(&second));
    assert_eq!(kept(&fake, KEY), Some(line(&changed())));
    assert_eq!(kept(&fake, "bt-0c0d0e0f1011"), Some(line(&second)));
}

#[test]
fn our_older_driver_and_omarchys() {
    for older in [true, false] {
        let fake = Fake::new();
        let d = bluetooth(&fake, NAME);
        fs::remove_file(fake.path(&format!("{d}/settings"))).unwrap();
        if !older {
            fs::remove_file(fake.path(&format!("{d}/sticks"))).unwrap();
            fs::remove_file(fake.path(&format!("{d}/sticks_raw"))).unwrap();
        }
        let root = fake.root();
        assert_eq!(pc::read(&root, NAME), None);
        let why = refused(&fake, NAME, "input31", &[share_to_a()]);
        assert!(why.contains("offers no settings"), "{why}");
        // Something kept is no failure: there is nowhere to put it.
        put_kept(&fake, KEY, &line(&changed()));
        assert_eq!(pc::restore(&root, NAME), Ok(()));
        assert_eq!(stickfix::restore_both(&root, NAME), Ok(()));
        assert!(!fake.path(&format!("{d}/settings")).exists());
    }
}

#[test]
fn refusals_over_bluetooth() {
    let fake = Fake::new();
    let d = bluetooth(&fake, NAME);
    let edits = [share_to_a()];
    // The keyboard input, a connection that is gone, no connection at all.
    assert!(refused(&fake, NAME, "input32", &edits).contains("another controller"));
    assert!(refused(&fake, NAME, "input30", &edits).contains("another controller"));
    for connection in ["", "event3", "input", "../input31", "input31 input32"] {
        let why = refused(&fake, NAME, connection, &edits);
        assert!(why.contains("not the name of a connection"), "{why}");
    }
    // What the driver holds differs, a part twice, nothing, too many.
    let edit = |t: &str| Edit::parse(t).unwrap();
    assert!(refused(&fake, NAME, "input31", &[edit("Share:A:B")]).contains("other settings"));
    let twice = [edit("A:A:B"), edit("A:B:X")];
    assert!(refused(&fake, NAME, "input31", &twice).contains("twice"));
    assert!(refused(&fake, NAME, "input31", &[]).contains("nothing to change"));
    let all: Vec<Edit> = (0..18).map(|_| share_to_a()).collect();
    assert!(refused(&fake, NAME, "input31", &all).contains("too many"));
    // A damaged settings file.
    fake.write(&format!("{d}/settings"), "01\n");
    assert!(refused(&fake, NAME, "input31", &edits).contains("not understood"));
    fake.write(&format!("{d}/settings"), line(&Settings::default()));
    // Another controller at that name by now: a new gamepad input.
    fs::rename(
        fake.path(&format!("{d}/input/input31")),
        fake.path(&format!("{d}/input/input40")),
    )
    .unwrap();
    assert!(refused(&fake, NAME, "input31", &edits).contains("another controller"));
    // The profiles stay refused.
    assert!(controla_core::write::Device::new(&fake.root(), NAME).is_none());
}

#[test]
fn names_that_are_no_controller_of_ours() {
    let fake = Fake::new();
    bluetooth(&fake, NAME);
    // Other brands, other products and other drivers, even with the file.
    for (name, driver) in [
        ("0005:054C:0CE6.0002", "xpadneo"),
        ("0005:045E:0B26.0003", "xpadneo"),
        ("0005:045E:0B13.0004", "hid-generic"),
        ("0005:045E:0B13.0005", "microsoft"),
        ("0003:045E:0B13.0006", "xpadneo"),
    ] {
        let d = fake.hid(name, Some(driver), XPADNEO_ID, "Xbox Wireless Controller");
        fake.hid_input(&d, 31, GAMEPAD_KEYS, None);
        fake.write(&format!("{d}/settings"), line(&Settings::default()));
        let why = refused(&fake, name, "input31", &[share_to_a()]);
        assert!(
            why.contains("not the name of a controller"),
            "{name}: {why}"
        );
        assert_eq!(pc::read(&fake.root(), name), None, "{name}");
        put_kept(&fake, KEY, &line(&changed()));
        assert!(pc::restore(&fake.root(), name).is_err(), "{name}");
        assert_eq!(settings_text(&fake, &d), line(&Settings::default()));
        fs::remove_dir_all(fake.path("etc/controla-x")).unwrap();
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
        let why = refused(&fake, name, "input31", &[share_to_a()]);
        assert!(
            why.contains("not the name of a controller"),
            "{name:?}: {why}"
        );
        assert!(
            stickfix::restore_both(&fake.root(), name).is_err(),
            "{name:?}"
        );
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
        let d = bluetooth(&fake, NAME);
        fake.write(&format!("{d}/input/input31/uniq"), uniq);
        let why = refused(&fake, NAME, "input31", &[share_to_a()]);
        assert!(why.contains(text), "{uniq:?}: {why}");
        // A restore says the same, still without the address.
        if text == "cannot be used" {
            let failure = pc::restore(&fake.root(), NAME).unwrap_err();
            no_address(failure.why());
        }
        assert_eq!(settings_text(&fake, &d), line(&Settings::default()));
    }
    // Missing: nothing to keep it by, and nothing to restore.
    let fake = Fake::new();
    let d = bluetooth(&fake, NAME);
    fs::remove_file(fake.path(&format!("{d}/input/input31/uniq"))).unwrap();
    assert!(refused(&fake, NAME, "input31", &[share_to_a()]).contains("no serial number"));
    assert_eq!(pc::restore(&fake.root(), NAME), Ok(()));
    // Capitals are the same address.
    let fake = Fake::new();
    let d = bluetooth(&fake, NAME);
    fake.write(&format!("{d}/input/input31/uniq"), "A0:B1:C2:D3:E4:F5\n");
    assert_eq!(
        pc::save(&fake.root(), NAME, "input31", &[share_to_a()]),
        Ok(())
    );
    assert_eq!(kept(&fake, KEY), Some(line(&changed())));
}

#[test]
fn a_damaged_kept_file_changes_nothing() {
    let fake = Fake::new();
    let d = bluetooth(&fake, NAME);
    put_kept(&fake, KEY, "01\n");
    let failure = pc::restore(&fake.root(), NAME).unwrap_err();
    assert_eq!(failure.why(), "the kept settings are damaged");
    assert_eq!(settings_text(&fake, &d), line(&Settings::default()));
}

/// The driver in memory: the first write fails, stored or not.
struct Flaky {
    now: Settings,
    writes: usize,
    stored: bool,
}

impl pc::Driver for Flaky {
    fn read(&mut self) -> Result<Settings, String> {
        Ok(self.now)
    }

    fn write(&mut self, settings: &Settings) -> Result<(), String> {
        self.writes += 1;
        if self.writes > 1 || self.stored {
            self.now = *settings;
        }
        match self.writes {
            1 => Err("no answer".into()),
            _ => Ok(()),
        }
    }
}

#[test]
fn a_failed_write_is_put_back() {
    let key = pc::Serial::address(ADDRESS.as_bytes()).unwrap();
    assert_eq!(format!("{key:?}"), "Serial(..)");
    for old in [None, Some(line(&changed()))] {
        for stored in [false, true] {
            let fake = Fake::new();
            bluetooth(&fake, NAME);
            if let Some(old) = &old {
                put_kept(&fake, KEY, old);
            }
            let mut driver = Flaky {
                now: Settings::default(),
                writes: 0,
                stored,
            };
            let grip = [Edit::parse("left-grip:100:10").unwrap()];
            let result = pc::save_to(&mut driver, &fake.root(), &key, &grip);
            let Err(Failure::PutBack(why)) = result else {
                panic!("{result:?}");
            };
            no_address(&why);
            assert_eq!(driver.now, Settings::default());
            assert_eq!(kept(&fake, KEY), old);
            let left = fs::read_dir(fake.path(KEPT)).unwrap().count();
            assert_eq!(left, usize::from(old.is_some()));
        }
    }
}
