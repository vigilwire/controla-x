mod common;

use common::Fake;
use controla_core::pc::{self, Driver, Serial, Settings, Side};
use controla_core::stickfix::{
    read, read_raw, restore_both, save, save_to, Axis, Change, Request, Stick, StickFix, KEPT,
};
use controla_core::sticks::{Measured, Meter};
use controla_core::write::Failure;
use std::fs;
use std::time::Duration;

const SERIAL: &str = "SER1AL42";
const DEFAULT: &str = "01000080007fff000080007fff000080007fff000080007fff0000";

/// Printed by the driver's own `sticks.h`, see `driver/test/run.sh`.
const CASES: &str = include_str!("data/stickfix-cases.txt");

fn numbers(words: &[&str]) -> Vec<i32> {
    words.iter().map(|w| w.parse().unwrap()).collect()
}

#[test]
fn equal_to_the_driver_in_every_fixed_case() {
    let (mut applied, mut parsed) = (0, 0);
    for line in CASES.lines() {
        let words: Vec<&str> = line.split(' ').collect();
        match words[0] {
            "apply" => {
                let fix = StickFix::parse(words[1].as_bytes()).expect(line);
                let v = numbers(&words[2..6]);
                let want = numbers(&words[6..10]);
                let got = fix.correct([v[0], v[1], v[2], v[3]]);
                assert_eq!(got.to_vec(), want, "{line}");
                assert_eq!(fix.to_string(), words[1]);
                applied += 1;
            }
            "parse" => {
                let taken = StickFix::parse(words[1].as_bytes()).is_some();
                assert_eq!(taken, words[2] == "1", "{line}");
                parsed += 1;
            }
            _ => panic!("unknown case {line}"),
        }
    }
    assert!(applied >= 2000, "{applied} cases");
    assert!(parsed >= 100, "{parsed} cases");
}

#[test]
fn the_defaults_change_nothing() {
    let d = StickFix::default();
    assert_eq!(d.to_string(), DEFAULT);
    assert!(d.is_default());
    assert!(d.get(Side::Left).is_default());
    for v in [-32768, -32767, -1, 0, 1, 12345, 32767] {
        assert_eq!(
            d.correct([v, -v.max(-32767), v / 2, 7]),
            [v, -v.max(-32767), v / 2, 7]
        );
    }
    for v in -32768..=32767 {
        assert_eq!(d.correct([v, v, v, v]), [v, v, v, v]);
    }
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

#[test]
fn each_stick_by_itself() {
    let mut fix = StickFix::default();
    assert!(fix.set(Side::Right, &worn()));
    assert_eq!(fix.get(Side::Right), worn());
    assert!(fix.get(Side::Left).is_default());
    assert_eq!(
        fix.to_string(),
        "01000080007fff000080007fff04b08eb87724fc7c86e86d600006"
    );
    assert_eq!(StickFix::parse(fix.to_string().as_bytes()), Some(fix));

    // Outside the limits: nothing changes.
    let before = fix;
    let mut bad = worn();
    bad.zone = 31;
    assert!(!fix.set(Side::Left, &bad));
    let mut bad = worn();
    bad.x.center = 8193;
    assert!(!fix.set(Side::Left, &bad));
    let mut bad = worn();
    bad.y.high = bad.y.center + 19659;
    assert!(!fix.set(Side::Right, &bad));
    let mut bad = worn();
    bad.y.low = bad.y.center - 19659;
    assert!(!fix.set(Side::Right, &bad));
    assert_eq!(fix, before);
}

#[test]
fn parse_is_strict() {
    let ok = |t: &str| StickFix::parse(t.as_bytes()).is_some();
    assert!(ok(DEFAULT));
    assert!(ok(&format!("{DEFAULT}\n")));
    assert!(!ok(&format!("{DEFAULT}\n\n")));
    assert!(!ok(&format!("{DEFAULT} ")));
    assert!(!ok(&DEFAULT[..53]));
    assert!(!ok(&format!("{DEFAULT}0")));
    assert!(!ok(&DEFAULT.replace("7fff", "7FFF")));
    assert!(!ok(""));
}

#[test]
fn sticks_as_text() {
    let text = "1200,-29000,30500,-900,-31000,28000,6";
    assert_eq!(worn().to_string(), text);
    assert_eq!(Stick::parse(text), Some(worn()));
    for bad in [
        "1200,-29000,30500,-900,-31000,28000",
        "1200,-29000,30500,-900,-31000,28000,6,0",
        "+1200,-29000,30500,-900,-31000,28000,6",
        "01200,-29000,30500,-900,-31000,28000,6",
        "1200,-29000,30500,-900,-31000,28000,-0",
        "1200,-29000,30500,-900,-31000,28000,256",
        "1200,-29000,30500,-900,-31000,28000,-1",
        "1200, -29000,30500,-900,-31000,28000,6",
        "1200,-29000,30500,-900,-31000,28000,6\n",
        "1200,-29000,40000,-900,-31000,28000,6",
        "",
    ] {
        assert_eq!(Stick::parse(bad), None, "{bad}");
    }
    // Read as written; the limits are checked when it is set.
    assert!(Stick::parse("0,0,0,0,0,0,99").is_some());
}

fn words(list: &[&str]) -> Vec<String> {
    list.iter().map(|w| w.to_string()).collect()
}

#[test]
fn requests_as_words() {
    let was = format!("was:{DEFAULT}");
    let left = format!("left:{}", worn());
    let request = Request::parse(&words(&[&was, &left])).unwrap();
    assert_eq!(
        request.change,
        Change::Set {
            left: Some(worn()),
            right: None
        }
    );
    assert_eq!(request.words(), words(&[&was, &left]));
    let normal = Request::parse(&words(&["normal", &was])).unwrap();
    assert_eq!(normal.change, Change::Normal);
    assert_eq!(normal.words(), words(&[&was, "normal"]));

    let right = format!("right:{}", worn());
    for (list, why) in [
        (vec![left.as_str()], "not given"),
        (vec![was.as_str()], "nothing to change"),
        (vec![], "not given"),
        (vec![&was, "normal", &left], "with no stick"),
        (vec![&was, &left, &left], "twice"),
        (vec![&was, &was, &left], "twice"),
        (vec![&was, "normal", "normal"], "twice"),
        (vec![&was, &right, &right], "twice"),
        (vec![&was, "up:1,2,3,4,5,6,7"], "not understood"),
        (vec![&was, "Normal"], "not understood"),
        (vec![&was, "left"], "not understood"),
        (vec![&was, "left:1,2,3"], "not understood"),
        (vec!["was:01", &left], "not understood"),
        (vec![&format!("{was}\n"), &left], "not understood"),
        (
            vec![&was.to_uppercase().replace("WAS", "was"), &left],
            "not understood",
        ),
    ] {
        let why_got = Request::parse(&words(&list)).unwrap_err();
        assert!(why_got.contains(why), "{list:?}: {why_got}");
    }
}

#[test]
fn plans_are_checked() {
    let d = StickFix::default();
    let set = |left, right| Request {
        was: d,
        change: Change::Set { left, right },
    };
    let after = set(Some(worn()), None).plan(&d).unwrap();
    assert_eq!(after.get(Side::Left), worn());
    assert!(after.get(Side::Right).is_default());

    // One stick left out stays as it is.
    let mut other = worn();
    other.zone = 9;
    let request = Request {
        was: after,
        change: Change::Set {
            left: None,
            right: Some(other),
        },
    };
    let both = request.plan(&after).unwrap();
    assert_eq!(
        (both.get(Side::Left), both.get(Side::Right)),
        (worn(), other)
    );

    let err = |r: Request, before: &StickFix| r.plan(before).unwrap_err();
    assert!(err(set(Some(worn()), None), &after).contains("another stick correction"));
    assert!(err(set(Some(Stick::default()), None), &d).contains("nothing to change"));
    let mut bad = worn();
    bad.zone = 31;
    assert!(err(set(None, Some(bad)), &d).contains("outside the limits"));
    let normal = Request {
        was: after,
        change: Change::Normal,
    };
    assert_eq!(normal.plan(&after), Ok(d));
    assert!(err(normal, &d).contains("another stick correction"));
}

fn measured() -> Measured {
    Measured {
        range: [(-32768, 32767); 2],
        rests: vec![
            [1000.0, -800.0],
            [1200.0, -900.0],
            [1300.0, -1000.0],
            [1100.0, -950.0],
            [1250.0, -850.0],
        ],
        tremble: 100.0,
        seen: Some([(-30000, 32000), (-32768, 30000)]),
        around: true,
    }
}

#[test]
fn a_fix_from_what_was_measured() {
    let stick = Stick::from_measured(&measured()).unwrap();
    // The middle of the five; 1 % inside what was measured.
    assert_eq!(stick.x.center, 1200);
    assert_eq!(stick.y.center, -900);
    assert_eq!(i32::from(stick.x.low), 1200 - 31200 * 99 / 100);
    assert_eq!(i32::from(stick.x.high), 1200 + 30800 * 99 / 100);
    assert_eq!(i32::from(stick.y.low), -900 - 31868 * 99 / 100);
    assert_eq!(i32::from(stick.y.high), -900 + 30900 * 99 / 100);
    // Farthest rest about 0.8 % from the center once corrected, trembling
    // about 0.3 %, plus 1, rounded up.
    assert_eq!(stick.zone, 3);
    assert!(stick.valid());
    // What was measured as the edge now gives full.
    assert_eq!(stick.correct([32000, -900]), [32767, 0]);
    assert_eq!(stick.correct([-30000, -900]), [-32768, 0]);
    assert_eq!(stick.correct([1200, 30000]), [0, 32767]);
    for rest in measured().rests {
        assert_eq!(stick.correct([rest[0] as i32, rest[1] as i32]), [0, 0]);
    }
}

#[test]
fn the_reach_never_goes_under_the_limit() {
    let mut m = measured();
    // 60 % measured: 1 % inside would be under the driver's limit.
    m.seen = Some([(1200 - 19700, 1200 + 19700), (-32768, 30000)]);
    let stick = Stick::from_measured(&m).unwrap();
    assert_eq!(stick.x.high - stick.x.center, 19660);
    assert_eq!(stick.x.center - stick.x.low, 19660);
}

#[test]
fn the_still_zone_is_at_most_30() {
    let mut m = measured();
    m.tremble = 9000.0;
    assert_eq!(Stick::from_measured(&m).unwrap().zone, 30);
}

#[test]
fn what_cannot_be_calibrated() {
    let refused = |m: Measured| Stick::from_measured(&m).unwrap_err();
    let mut m = measured();
    m.rests.pop();
    assert!(refused(m).contains("five times"));
    let mut m = measured();
    m.around = false;
    assert!(refused(m).contains("every direction"));
    let mut m = measured();
    m.seen = None;
    assert!(refused(m).contains("every direction"));
    let mut m = measured();
    m.rests = vec![[8300.0, 0.0]; 5];
    assert!(refused(m).contains("25 %"));
    let mut m = measured();
    m.rests = vec![[0.0, -8193.0]; 5];
    assert!(refused(m).contains("25 %"));
    // 8192 is still within.
    let mut m = measured();
    m.rests = vec![[8192.0, 0.0]; 5];
    m.seen = Some([(-32768, 32767), (-32768, 32767)]);
    assert!(Stick::from_measured(&m).is_ok());
    let mut m = measured();
    m.seen = Some([(-30000, 1200 + 19659), (-32768, 30000)]);
    assert!(refused(m).contains("60 %"));
    let mut m = measured();
    m.seen = Some([(-30000, 32000), (-900 - 19659, 30000)]);
    assert!(refused(m).contains("60 %"));
    let mut m = measured();
    m.range = [(0, 255); 2];
    assert!(refused(m).contains("range"));
}

/// Five times let go at nearly the same place, then once around.
#[test]
fn a_fix_from_the_meter() {
    let mut meter = Meter::new((-32768, 32767), (-32768, 32767));
    let mut now = Duration::ZERO;
    let mut step = |meter: &mut Meter, at: [i32; 2], ms: u64| {
        now += Duration::from_millis(ms);
        meter.feed(at, now);
    };
    for i in 0..5 {
        step(&mut meter, [30000, 0], 50);
        for _ in 0..12 {
            step(&mut meter, [900 + 20 * i, -600], 50);
        }
    }
    assert!(Stick::from_meter(&meter)
        .unwrap_err()
        .contains("every direction"));
    for n in 0..=64 {
        let turn = n as f64 / 64.0 * std::f64::consts::TAU;
        let at = [(31000.0 * turn.cos()) as i32, (31000.0 * turn.sin()) as i32];
        step(&mut meter, at, 20);
    }
    let stick = Stick::from_meter(&meter).unwrap();
    assert_eq!((stick.x.center, stick.y.center), (940, -600));
    assert_eq!(i32::from(stick.x.high), 940 + (31000 - 940) * 99 / 100);
    assert!(stick.valid() && (1..=3).contains(&stick.zone), "{stick:?}");
}

/// A controller at gip0.0 with input43, our driver's files, and `etc`.
fn system(product: &str, serial: &[u8], with_settings: bool) -> (Fake, String) {
    let fake = Fake::new();
    let dir = fake.gip(0, 0, "xone-dongle", "5.17.3202.0");
    fake.write(&format!("{dir}/sticks"), format!("{DEFAULT}\n"));
    fake.write(&format!("{dir}/sticks_raw"), "0 -1 0 -1\n");
    if with_settings {
        fake.write(
            &format!("{dir}/settings"),
            format!("{}\n", Settings::default()),
        );
    }
    fake.write(
        &format!("{dir}/input/input43/id/product"),
        format!("{product}\n"),
    );
    fake.write(&format!("{dir}/input/input43/uniq"), serial);
    fake.mkdir("etc");
    (fake, dir)
}

fn elite() -> (Fake, String) {
    system("0b00", format!("{SERIAL}\n").as_bytes(), false)
}

fn series() -> (Fake, String) {
    system("0b12", format!("{SERIAL}\n").as_bytes(), true)
}

fn driver_text(fake: &Fake, dir: &str) -> String {
    fs::read_to_string(fake.path(&format!("{dir}/sticks"))).unwrap()
}

fn kept_path(fake: &Fake) -> std::path::PathBuf {
    fake.path(&format!("{KEPT}/{SERIAL}"))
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

#[test]
fn reads_the_driver() {
    let (fake, dir) = elite();
    let root = fake.root();
    assert_eq!(read(&root, "gip0.0"), Some(Ok(StickFix::default())));
    assert_eq!(read_raw(&root, "gip0.0"), Some(Ok([0, -1, 0, -1])));
    assert_eq!(read(&root, "gip1.0"), None);
    assert_eq!(read(&root, "../gip0.0"), None);
    for bad in [
        "0 -1 0\n",
        "0 -1 0 -1 0\n",
        "0  -1 0 -1\n",
        "+0 -1 0 -1\n",
        "0 -1 0 40000\n",
    ] {
        fake.write(&format!("{dir}/sticks_raw"), bad);
        assert!(read_raw(&root, "gip0.0").unwrap().is_err(), "{bad:?}");
    }
    fake.write(&format!("{dir}/sticks"), "nonsense\n");
    assert!(read(&root, "gip0.0").unwrap().is_err());
    // An older driver, Bluetooth or another driver: no file.
    fs::remove_file(fake.path(&format!("{dir}/sticks"))).unwrap();
    fs::remove_file(fake.path(&format!("{dir}/sticks_raw"))).unwrap();
    assert_eq!(read(&root, "gip0.0"), None);
    assert_eq!(read_raw(&root, "gip0.0"), None);
}

#[test]
fn a_save_writes_the_driver_and_keeps_it_elite_and_series_alike() {
    for (fake, dir) in [elite(), series()] {
        let root = fake.root();
        assert_eq!(save(&root, "gip0.0", "input43", &left_worn()), Ok(()));
        let line = format!("{}\n", fixed());
        assert_eq!(driver_text(&fake, &dir), line);
        assert_eq!(fs::read_to_string(kept_path(&fake)).unwrap(), line);
        // The PC settings are not touched.
        if let Some(settings) = pc::read(&root, "gip0.0") {
            assert_eq!(settings, Ok(Settings::default()));
        }

        // The other stick only: the first one stays.
        let mut other = worn();
        other.zone = 12;
        let request = Request {
            was: fixed(),
            change: Change::Set {
                left: None,
                right: Some(other),
            },
        };
        assert_eq!(save(&root, "gip0.0", "input43", &request), Ok(()));
        let both = read(&root, "gip0.0").unwrap().unwrap();
        assert_eq!(
            (both.get(Side::Left), both.get(Side::Right)),
            (worn(), other)
        );

        // Back to normal: the kept file goes.
        let normal = Request {
            was: both,
            change: Change::Normal,
        };
        assert_eq!(save(&root, "gip0.0", "input43", &normal), Ok(()));
        assert_eq!(driver_text(&fake, &dir), format!("{DEFAULT}\n"));
        assert!(!kept_path(&fake).exists());
        assert!(fake.path(KEPT).is_dir());
    }
}

fn refused(fake: &Fake, connection: &str, request: &Request) -> String {
    match save(&fake.root(), "gip0.0", connection, request) {
        Err(Failure::Refused(why)) => why,
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn refusals() {
    let (fake, dir) = series();
    // Another controller at that name by now.
    assert!(refused(&fake, "input44", &left_worn()).contains("another controller"));
    assert!(refused(&fake, "event3", &left_worn()).contains("not the name of a connection"));
    assert!(refused(&fake, "input", &left_worn()).contains("not the name of a connection"));
    // What the driver holds is not what the change was made from.
    let stale = Request {
        was: fixed(),
        change: Change::Normal,
    };
    assert!(refused(&fake, "input43", &stale).contains("another stick correction"));
    let mut bad = worn();
    bad.x.center = -8193;
    let outside = Request {
        was: StickFix::default(),
        change: Change::Set {
            left: None,
            right: Some(bad),
        },
    };
    assert!(refused(&fake, "input43", &outside).contains("outside the limits"));
    assert_eq!(driver_text(&fake, &dir), format!("{DEFAULT}\n"));
    assert!(!fake.path(KEPT).exists());

    // Two input devices: which one is it?
    fake.mkdir(&format!("{dir}/input/input50"));
    assert!(refused(&fake, "input43", &left_worn()).contains("another controller"));
    fs::remove_dir(fake.path(&format!("{dir}/input/input50"))).unwrap();

    for name in ["gip0", "../gip0.0", "gip0.0/../gip1.0", ""] {
        let why = match save(&fake.root(), name, "input43", &left_worn()) {
            Err(Failure::Refused(why)) => why,
            other => panic!("{other:?}"),
        };
        assert!(
            why.contains("not the name of a controller"),
            "{name}: {why}"
        );
    }
    // No file: an older driver.
    fs::remove_file(fake.path(&format!("{dir}/sticks"))).unwrap();
    assert!(refused(&fake, "input43", &left_worn()).contains("offers no stick correction"));
}

#[test]
fn swapped_controllers_are_refused() {
    let (fake, dir) = series();
    // The controller the change was made on went, another one came.
    fs::rename(
        fake.path(&format!("{dir}/input/input43")),
        fake.path(&format!("{dir}/input/input51")),
    )
    .unwrap();
    assert!(refused(&fake, "input43", &left_worn()).contains("another controller"));
    assert_eq!(driver_text(&fake, &dir), format!("{DEFAULT}\n"));
}

#[test]
fn serials_that_cannot_be_file_names() {
    for serial in [
        &b"../../x"[..],
        b"a/b",
        b".",
        b"..",
        b"SER IAL",
        b"SER1AL\n\n",
        b"\xff\xfe",
        b"123456789012345678901234567890123",
    ] {
        let (fake, dir) = system("0b00", serial, false);
        let why = refused(&fake, "input43", &left_worn());
        assert!(why.contains("serial number"), "{serial:?}: {why}");
        assert_eq!(driver_text(&fake, &dir), format!("{DEFAULT}\n"));
        assert!(!fake.path(KEPT).exists());
        // A restore says so too, once, and writes nothing.
        let failure = restore_both(&fake.root(), "gip0.0").unwrap_err();
        assert_eq!(
            failure.why(),
            "the serial number of the controller cannot be used"
        );
        let (series, _) = system("0b12", serial, true);
        let failure = restore_both(&series.root(), "gip0.0").unwrap_err();
        assert_eq!(
            failure.why(),
            "the serial number of the controller cannot be used"
        );
        assert!(!fake.path(KEPT).exists());
    }
    for serial in [&b""[..], b"\n"] {
        let (fake, _) = system("0b00", serial, false);
        assert!(refused(&fake, "input43", &left_worn()).contains("no serial number"));
        assert_eq!(restore_both(&fake.root(), "gip0.0"), Ok(()));
    }
}

#[test]
fn symlinks_are_never_followed() {
    let (fake, dir) = series();
    let elsewhere = fake.path("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    fake.link(KEPT, elsewhere.to_str().unwrap());
    assert!(refused(&fake, "input43", &left_worn()).contains("not a plain folder"));
    assert_eq!(fs::read_dir(&elsewhere).unwrap().count(), 0);
    assert_eq!(driver_text(&fake, &dir), format!("{DEFAULT}\n"));
    fs::remove_file(fake.path(KEPT)).unwrap();

    // The kept file itself a symlink: refused at a restore.
    fake.mkdir(KEPT);
    let target = fake.path("target");
    fs::write(&target, format!("{}\n", fixed())).unwrap();
    fake.link(&format!("{KEPT}/{SERIAL}"), target.to_str().unwrap());
    let why = restore_both(&fake.root(), "gip0.0").unwrap_err();
    assert!(why.why().contains("not a plain file"), "{}", why.why());
    assert_eq!(driver_text(&fake, &dir), format!("{DEFAULT}\n"));
}

/// The driver in memory. `fail` says which writes go wrong.
struct Pad {
    now: StickFix,
    writes: usize,
    fail: Vec<usize>,
    /// This write stores something else.
    garble: Option<usize>,
    /// From this write on nothing works any more.
    dead: usize,
    reads: usize,
    bad_read: Option<usize>,
}

fn pad() -> Pad {
    Pad {
        now: StickFix::default(),
        writes: 0,
        fail: Vec::new(),
        garble: None,
        dead: usize::MAX,
        reads: 0,
        bad_read: None,
    }
}

impl Driver<StickFix> for Pad {
    fn read(&mut self) -> Result<StickFix, String> {
        self.reads += 1;
        if self.writes >= self.dead || self.bad_read == Some(self.reads) {
            return Err("gone".into());
        }
        Ok(self.now)
    }

    fn write(&mut self, fix: &StickFix) -> Result<(), String> {
        self.writes += 1;
        if self.writes >= self.dead {
            return Err("gone".into());
        }
        if self.fail.contains(&self.writes) {
            return Err("no answer".into());
        }
        self.now = *fix;
        if self.garble == Some(self.writes) {
            let mut stick = worn();
            stick.zone = 1;
            self.now.set(Side::Right, &stick);
        }
        Ok(())
    }
}

fn serial() -> Serial {
    Serial::new(SERIAL.as_bytes()).unwrap()
}

fn kept(fake: &Fake) -> Option<String> {
    fs::read_to_string(kept_path(fake)).ok()
}

#[test]
fn a_failed_write_is_put_back() {
    let (fake, _) = series();
    let mut driver = pad();
    driver.fail = vec![1];
    let result = save_to(&mut driver, &fake.root(), &serial(), &left_worn());
    assert!(matches!(result, Err(Failure::PutBack(_))), "{result:?}");
    assert_eq!(driver.now, StickFix::default());
    assert_eq!(kept(&fake), None);
}

#[test]
fn a_failed_read_back_is_put_back() {
    let (fake, _) = series();
    // Something kept from before stays.
    fake.mkdir(KEPT);
    let old = Request {
        was: StickFix::default(),
        change: Change::Set {
            left: None,
            right: Some(worn()),
        },
    }
    .plan(&StickFix::default())
    .unwrap();
    fs::write(kept_path(&fake), format!("{old}\n")).unwrap();
    let request = Request {
        was: old,
        change: Change::Set {
            left: Some(worn()),
            right: None,
        },
    };
    let mut driver = pad();
    driver.now = old;
    driver.bad_read = Some(2);
    let result = save_to(&mut driver, &fake.root(), &serial(), &request);
    assert!(matches!(result, Err(Failure::PutBack(_))), "{result:?}");
    assert_eq!(driver.now, old);
    assert_eq!(kept(&fake), Some(format!("{old}\n")));

    // It holds something else than was written.
    let mut driver = pad();
    driver.now = old;
    driver.garble = Some(1);
    let result = save_to(&mut driver, &fake.root(), &serial(), &request);
    assert!(matches!(result, Err(Failure::PutBack(_))), "{result:?}");
    assert_eq!(driver.now, old);
    assert_eq!(kept(&fake), Some(format!("{old}\n")));
}

#[test]
fn an_unconfirmed_put_back_is_damaged() {
    let (fake, _) = series();
    let mut driver = pad();
    driver.dead = 1;
    let result = save_to(&mut driver, &fake.root(), &serial(), &left_worn());
    assert!(matches!(result, Err(Failure::Damaged(_))), "{result:?}");
    // The kept file went back all the same.
    assert_eq!(kept(&fake), None);
}

fn keep(fake: &Fake, folder: &str, text: &str) {
    fake.mkdir(folder);
    fs::write(fake.path(&format!("{folder}/{SERIAL}")), text).unwrap();
}

#[test]
fn restores_both_each_by_itself() {
    let (fake, dir) = series();
    let settings = pc::plan(
        &Settings::default(),
        &[pc::Edit::parse("Share:Share:A").unwrap()],
    )
    .unwrap();
    keep(&fake, pc::KEPT, &format!("{settings}\n"));
    keep(&fake, KEPT, &format!("{}\n", fixed()));
    assert_eq!(restore_both(&fake.root(), "gip0.0"), Ok(()));
    assert_eq!(driver_text(&fake, &dir), format!("{}\n", fixed()));
    assert_eq!(pc::read(&fake.root(), "gip0.0"), Some(Ok(settings)));
    // Again: nothing to do.
    assert_eq!(restore_both(&fake.root(), "gip0.0"), Ok(()));
}

#[test]
fn a_damaged_one_does_not_stop_the_other() {
    // Damaged settings, good sticks.
    let (fake, dir) = series();
    keep(&fake, pc::KEPT, "nonsense\n");
    keep(&fake, KEPT, &format!("{}\n", fixed()));
    let failure = restore_both(&fake.root(), "gip0.0").unwrap_err();
    assert_eq!(failure.status(), 10);
    assert!(failure.why().contains("kept settings are damaged"));
    assert_eq!(driver_text(&fake, &dir), format!("{}\n", fixed()));

    // Good settings, damaged sticks.
    let (fake, dir) = series();
    let settings = pc::plan(
        &Settings::default(),
        &[pc::Edit::parse("left-trigger:100:60").unwrap()],
    )
    .unwrap();
    keep(&fake, pc::KEPT, &format!("{settings}\n"));
    keep(&fake, KEPT, &DEFAULT.replace("7fff", "0000"));
    let failure = restore_both(&fake.root(), "gip0.0").unwrap_err();
    assert!(failure.why().contains("kept stick settings are damaged"));
    assert_eq!(pc::read(&fake.root(), "gip0.0"), Some(Ok(settings)));
    assert_eq!(driver_text(&fake, &dir), format!("{DEFAULT}\n"));

    // Both damaged: both reasons.
    keep(&fake, pc::KEPT, "nonsense\n");
    let failure = restore_both(&fake.root(), "gip0.0").unwrap_err();
    assert!(failure.why().contains("kept settings are damaged; "));
    assert!(failure.why().contains("kept stick settings are damaged"));
}

#[test]
fn the_elite_has_something_to_bring_back_too() {
    let (fake, dir) = elite();
    keep(&fake, KEPT, &format!("{}\n", fixed()));
    // Kept PC settings for this serial are never given to an Elite.
    keep(&fake, pc::KEPT, &format!("{}\n", Settings::default()));
    assert_eq!(restore_both(&fake.root(), "gip0.0"), Ok(()));
    assert_eq!(driver_text(&fake, &dir), format!("{}\n", fixed()));
    assert!(!fake.path(&format!("{dir}/settings")).exists());
}

#[test]
fn restores_with_nothing_to_do() {
    // Nothing kept: silent.
    let (fake, dir) = series();
    assert_eq!(restore_both(&fake.root(), "gip0.0"), Ok(()));
    assert_eq!(driver_text(&fake, &dir), format!("{DEFAULT}\n"));
    assert!(!fake.path(KEPT).exists());
    // No such controller, an older driver.
    assert_eq!(restore_both(&fake.root(), "gip3.0"), Ok(()));
    fs::remove_file(fake.path(&format!("{dir}/sticks"))).unwrap();
    keep(&fake, KEPT, &format!("{}\n", fixed()));
    assert_eq!(restore_both(&fake.root(), "gip0.0"), Ok(()));
    // Not a controller name: one message.
    let failure = restore_both(&fake.root(), "../gip0.0").unwrap_err();
    assert_eq!(failure.why(), "this is not the name of a controller");
}

#[test]
fn a_failed_restore_is_put_back() {
    let (fake, _) = series();
    keep(&fake, KEPT, &format!("{}\n", fixed()));
    let mut driver = pad();
    driver.fail = vec![1];
    let result = controla_core::stickfix::restore_to(&mut driver, &fake.root(), &serial());
    assert!(matches!(result, Err(Failure::PutBack(_))), "{result:?}");
    assert_eq!(driver.now, StickFix::default());
}
