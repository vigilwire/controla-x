mod common;

use common::Fake;
use controla_core::pc::{
    plan, read, restore, restore_to, save, save_to, Action, Control, Driver, Edit, Part, Serial,
    Settings, Side, Value, KEPT,
};
use controla_core::profile::{Button, Input};
use controla_core::write::Failure;
use std::fs;
use std::os::unix::fs::PermissionsExt;

const SERIAL: &str = "SER1AL42";

fn line(settings: &Settings) -> String {
    format!("{settings}\n")
}

/// A controller without paddles at gip0.0, with input43, and a folder `etc`.
fn system(product: &str, serial: &[u8]) -> (Fake, String) {
    let fake = Fake::new();
    let dir = fake.gip(0, 0, "xone-dongle", "5.17.3202.0");
    fake.write(&format!("{dir}/settings"), line(&Settings::default()));
    fake.write(
        &format!("{dir}/input/input43/id/product"),
        format!("{product}\n"),
    );
    fake.write(&format!("{dir}/input/input43/uniq"), serial);
    fake.mkdir("etc");
    (fake, dir)
}

fn series() -> (Fake, String) {
    system("0b12", format!("{SERIAL}\n").as_bytes())
}

fn driver_text(fake: &Fake, dir: &str) -> String {
    fs::read_to_string(fake.path(&format!("{dir}/settings"))).unwrap()
}

fn kept_path(fake: &Fake) -> std::path::PathBuf {
    fake.path(&format!("{KEPT}/{SERIAL}"))
}

fn share_to_a() -> Edit {
    Edit::parse("Share:Share:A").unwrap()
}

fn settings(edits: &[&str]) -> Settings {
    let edits: Vec<Edit> = edits.iter().map(|e| Edit::parse(e).unwrap()).collect();
    plan(&Settings::default(), &edits).unwrap()
}

#[test]
fn the_defaults() {
    let d = Settings::default();
    assert_eq!(d.to_string(), "010405060708090a0b0c0d0e0f1064646464");
    assert!(d.is_default());
    assert_eq!(d.button(Control::Share), Action::Share);
    assert_eq!(
        d.button(Control::Button(Input::RightStickPress)),
        Action::Button(Button::RightStickPress)
    );
    assert_eq!((d.trigger(Side::Left), d.grip(Side::Right)), (100, 100));
}

#[test]
fn the_bytes_of_each_part() {
    let mut s = Settings::default();
    assert!(s.set_button(Control::Button(Input::A), Action::Share));
    assert!(s.set_button(Control::Share, Action::Button(Button::Nothing)));
    assert!(s.set_trigger(Side::Left, 1));
    assert!(s.set_trigger(Side::Right, 60));
    assert!(s.set_grip(Side::Left, 0));
    assert!(s.set_grip(Side::Right, 40));
    assert_eq!(s.to_string(), "011005060708090a0b0c0d0e0f00013c0028");
    assert!(!s.is_default());
    let before = s;
    assert!(!s.set_button(Control::Share, Action::Button(Button::Unknown(0x10))));
    assert!(!s.set_button(Control::Share, Action::Button(Button::Unknown(0x03))));
    assert!(!s.set_trigger(Side::Left, 0));
    assert!(!s.set_trigger(Side::Left, 101));
    assert!(!s.set_grip(Side::Right, 101));
    assert!(!s.set(Part::Grip(Side::Left), Value::Button(Action::Share)));
    assert!(!s.set(Part::Button(Control::Share), Value::Percent(4)));
    assert_eq!(s, before);
}

#[test]
fn parse_is_strict() {
    let good = Settings::default().to_string();
    assert_eq!(Settings::parse(good.as_bytes()), Some(Settings::default()));
    let with_newline = format!("{good}\n");
    assert_eq!(
        Settings::parse(with_newline.as_bytes()),
        Some(Settings::default())
    );
    let byte = |at: usize, value: &str| {
        let mut text = good.clone();
        text.replace_range(2 * at..2 * at + 2, value);
        text
    };
    for bad in [
        String::new(),
        "\n".into(),
        good[..34].to_string(),
        format!("{good}00"),
        format!("{good}0"),
        format!("{good}\n\n"),
        format!("{good}\r\n"),
        format!(" {good}"),
        good.to_uppercase(),
        byte(3, "0A"),
        byte(3, "0g"),
        byte(3, "+1"),
        byte(0, "02"),
        byte(0, "00"),
        byte(1, "01"),
        byte(1, "03"),
        byte(13, "11"),
        byte(12, "ff"),
        byte(14, "00"),
        byte(15, "65"),
        byte(16, "65"),
        byte(17, "ff"),
    ] {
        assert_eq!(Settings::parse(bad.as_bytes()), None, "{bad:?}");
    }
    for ok in [byte(1, "00"), byte(1, "10"), byte(14, "01"), byte(16, "00")] {
        assert!(Settings::parse(ok.as_bytes()).is_some(), "{ok}");
    }
}

#[test]
fn edits_as_text() {
    for text in [
        "Share:Share:A",
        "A:A:Share",
        "RS:RS:nothing",
        "left:left:right",
        "left-trigger:100:60",
        "right-trigger:1:100",
        "left-grip:100:40",
        "right-grip:0:100",
    ] {
        let edit = Edit::parse(text).unwrap();
        assert_eq!(edit.to_string(), text);
    }
    assert_eq!(
        Edit::parse("left-grip:100:40"),
        Some(Edit {
            part: Part::Grip(Side::Left),
            from: Value::Percent(100),
            to: Value::Percent(40),
        })
    );
    for bad in [
        "",
        "Share",
        "Share:Share",
        "Share:Share:A:B",
        "share:Share:A",
        "Share:share:A",
        "View:View:A",
        "Menu:Menu:A",
        "Guide:Guide:A",
        "upper-right-paddle:nothing:A",
        "profile-1:A:A:B",
        "A:A:unknown",
        "A:A:60",
        "left-trigger:100:A",
        "left-trigger:100:60%",
        "left-trigger:100:060",
        "left-trigger:100:+60",
        "left-trigger:100: 60",
        "left-trigger:100:300",
        "left-trigger:100:-1",
        "trigger-range:100:60",
        "../x:A:B",
    ] {
        assert_eq!(Edit::parse(bad), None, "{bad}");
    }
}

#[test]
fn plans_are_checked() {
    let d = Settings::default();
    let edit = |t: &str| Edit::parse(t).unwrap();
    assert!(plan(&d, &[]).unwrap_err().contains("nothing to change"));
    assert!(plan(&d, &[edit("A:A:A")])
        .unwrap_err()
        .contains("nothing to change"));
    assert!(plan(&d, &[edit("A:B:X")])
        .unwrap_err()
        .contains("other settings"));
    let twice = [edit("A:A:B"), edit("A:B:X")];
    assert!(plan(&d, &twice).unwrap_err().contains("twice"));
    assert!(plan(&d, &[edit("left-trigger:100:0")])
        .unwrap_err()
        .contains("not known"));
    assert!(plan(&d, &[edit("left-grip:100:101")])
        .unwrap_err()
        .contains("not known"));
    let both = [edit("A:A:B"), edit("B:B:A"), edit("left-grip:100:40")];
    assert_eq!(
        plan(&d, &both).unwrap().to_string(),
        "010504060708090a0b0c0d0e0f1064642864"
    );
}

#[test]
fn reads_the_driver() {
    let (fake, dir) = series();
    let root = fake.root();
    assert_eq!(read(&root, "gip0.0"), Some(Ok(Settings::default())));
    for bad in ["gip0.1", "gip0", "../gip0.0", "gip1.0", ""] {
        assert_eq!(read(&root, bad), None, "{bad}");
    }
    fake.write(&format!("{dir}/settings"), "zz\n");
    assert!(matches!(read(&root, "gip0.0"), Some(Err(_))));
    fs::remove_file(fake.path(&format!("{dir}/settings"))).unwrap();
    assert_eq!(read(&root, "gip0.0"), None);
}

#[test]
fn a_save_writes_the_driver_and_keeps_the_settings() {
    let (fake, dir) = series();
    let root = fake.root();
    let edits = [share_to_a(), Edit::parse("left-trigger:100:60").unwrap()];
    assert_eq!(save(&root, "gip0.0", "input43", &edits), Ok(()));
    let expected = line(&settings(&["Share:Share:A", "left-trigger:100:60"]));
    assert_eq!(driver_text(&fake, &dir), expected);
    assert_eq!(fs::read_to_string(kept_path(&fake)).unwrap(), expected);
    let mode = |p: std::path::PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode(kept_path(&fake)), 0o644);
    assert_eq!(mode(fake.path(KEPT)), 0o755);
    assert_eq!(mode(fake.path("etc/controla-x")), 0o755);
    assert_eq!(fs::read_dir(fake.path(KEPT)).unwrap().count(), 1);

    // Back to the defaults: the kept file goes.
    let back = [
        Edit::parse("Share:A:Share").unwrap(),
        Edit::parse("left-trigger:60:100").unwrap(),
    ];
    assert_eq!(save(&root, "gip0.0", "input43", &back), Ok(()));
    assert_eq!(driver_text(&fake, &dir), line(&Settings::default()));
    assert!(!kept_path(&fake).exists());
    assert_eq!(fs::read_dir(fake.path(KEPT)).unwrap().count(), 0);
}

#[test]
fn a_stale_temporary_file_does_not_stop_a_save() {
    let (fake, _) = series();
    fake.write(&format!("{KEPT}/.{SERIAL}.new"), "old");
    assert_eq!(
        save(&fake.root(), "gip0.0", "input43", &[share_to_a()]),
        Ok(())
    );
    assert_eq!(fs::read_dir(fake.path(KEPT)).unwrap().count(), 1);
}

/// The save is refused, and neither the driver nor the kept folder changed.
fn refused(fake: &Fake, dir: &str, connection: &str, edits: &[Edit]) -> String {
    let before = fs::read(fake.path(&format!("{dir}/settings"))).ok();
    let result = save(&fake.root(), "gip0.0", connection, edits);
    let Err(Failure::Refused(why)) = result else {
        panic!("{result:?}");
    };
    assert_eq!(fs::read(fake.path(&format!("{dir}/settings"))).ok(), before);
    assert!(!why.contains(SERIAL) && !why.contains("etc/"), "{why}");
    why
}

#[test]
fn refusals() {
    let edits = [share_to_a()];
    let (fake, dir) = series();
    // Another controller at the same name, or no clear connection.
    for connection in [
        "input44",
        "",
        "input",
        "input43 input44",
        "../input43",
        "event4",
    ] {
        refused(&fake, &dir, connection, &edits);
    }
    fake.mkdir(&format!("{dir}/input/input44"));
    assert!(refused(&fake, &dir, "input43", &edits).contains("another controller"));
    assert!(refused(&fake, &dir, "input43 input44", &edits).contains("not the name"));
    fs::remove_dir(fake.path(&format!("{dir}/input/input44"))).unwrap();
    // What the driver holds differs, a part is named twice, nothing changes.
    let edit = |t: &str| Edit::parse(t).unwrap();
    assert!(refused(&fake, &dir, "input43", &[edit("Share:A:B")]).contains("other settings"));
    let twice = [edit("A:A:B"), edit("A:B:X")];
    assert!(refused(&fake, &dir, "input43", &twice).contains("twice"));
    assert!(refused(&fake, &dir, "input43", &[]).contains("nothing to change"));
    let all: Vec<Edit> = (0..18).map(|_| share_to_a()).collect();
    assert!(refused(&fake, &dir, "input43", &all).contains("too many"));
    // A damaged or missing settings file.
    fake.write(&format!("{dir}/settings"), "01\n");
    assert!(refused(&fake, &dir, "input43", &edits).contains("not understood"));
    fs::remove_file(fake.path(&format!("{dir}/settings"))).unwrap();
    assert!(refused(&fake, &dir, "input43", &edits).contains("offers no settings"));
    assert!(!fake.path(&format!("{dir}/settings")).exists());
    assert!(!fake.path(KEPT).exists());
}

#[test]
fn unknown_names_are_refused() {
    let (fake, _) = series();
    for name in [
        "gip0.1",
        "gip0",
        "../gip0.0",
        "gip0.0/..",
        "gipx.0",
        "",
        "gip1.0",
    ] {
        let result = save(&fake.root(), name, "input43", &[share_to_a()]);
        assert!(matches!(result, Err(Failure::Refused(_))), "{name}");
    }
}

#[test]
fn an_elite_is_refused() {
    let (fake, dir) = system("0b00", b"ELITE1\n");
    assert!(refused(&fake, &dir, "input43", &[share_to_a()]).contains("without paddles"));
    // A product that cannot be read counts as not known.
    fs::remove_file(fake.path(&format!("{dir}/input/input43/id/product"))).unwrap();
    assert!(refused(&fake, &dir, "input43", &[share_to_a()]).contains("without paddles"));
}

#[test]
fn serials_that_cannot_be_file_names() {
    let long = "A".repeat(33);
    for serial in [
        "..", ".", "a/b", "/", "../x", "a b", "ab\0", "ab\n\n", "\u{e9}", "ab.", "-a", &long,
    ] {
        let (fake, dir) = system("0b12", serial.as_bytes());
        let why = refused(&fake, &dir, "input43", &[share_to_a()]);
        assert!(why.contains("cannot be used"), "{serial:?}: {why}");
        assert!(!fake.path(KEPT).exists());
    }
    for none in ["", "\n"] {
        let (fake, dir) = system("0b12", none.as_bytes());
        assert!(refused(&fake, &dir, "input43", &[share_to_a()]).contains("no serial"));
    }
    let (fake, dir) = series();
    fs::remove_file(fake.path(&format!("{dir}/input/input43/uniq"))).unwrap();
    assert!(refused(&fake, &dir, "input43", &[share_to_a()]).contains("no serial"));
    // The longest and shortest that are fine.
    assert!(Serial::new("A".repeat(32).as_bytes()).is_some());
    assert!(Serial::new(b"7\n").is_some());
    assert_eq!(
        format!("{:?}", Serial::new(SERIAL.as_bytes()).unwrap()),
        "Serial(..)"
    );
}

#[test]
fn symlinks_are_never_followed() {
    // The kept file is a symlink.
    let (fake, dir) = series();
    fake.write("elsewhere/target", "keep me");
    fake.link(&format!("{KEPT}/{SERIAL}"), "../../../elsewhere/target");
    assert!(refused(&fake, &dir, "input43", &[share_to_a()]).contains("plain file"));
    assert_eq!(
        fs::read_to_string(fake.path("elsewhere/target")).unwrap(),
        "keep me"
    );
    // The folder is one.
    let (fake, dir) = series();
    fake.mkdir("elsewhere");
    fake.link(KEPT, "../../elsewhere");
    assert!(refused(&fake, &dir, "input43", &[share_to_a()]).contains("plain folder"));
    assert_eq!(fs::read_dir(fake.path("elsewhere")).unwrap().count(), 0);
    // Its parent is one.
    let (fake, dir) = series();
    fake.mkdir("elsewhere/controllers");
    fake.link("etc/controla-x", "../elsewhere");
    assert!(refused(&fake, &dir, "input43", &[share_to_a()]).contains("plain folder"));
    assert_eq!(
        fs::read_dir(fake.path("elsewhere/controllers"))
            .unwrap()
            .count(),
        0
    );
    // The kept file is a folder.
    let (fake, dir) = series();
    fake.mkdir(&format!("{KEPT}/{SERIAL}"));
    assert!(refused(&fake, &dir, "input43", &[share_to_a()]).contains("plain file"));
}

/// The driver in memory. `fail` says which calls go wrong.
struct Pad {
    now: Settings,
    writes: usize,
    /// Numbers of the writes that fail, and whether they are stored all the
    /// same.
    fail: Vec<(usize, bool)>,
    /// This write stores something else.
    garble: Option<usize>,
    /// From this write on nothing works any more.
    dead: usize,
    reads: usize,
    /// This read fails.
    bad_read: Option<usize>,
}

fn pad() -> Pad {
    Pad {
        now: Settings::default(),
        writes: 0,
        fail: Vec::new(),
        garble: None,
        dead: usize::MAX,
        reads: 0,
        bad_read: None,
    }
}

impl Driver for Pad {
    fn read(&mut self) -> Result<Settings, String> {
        self.reads += 1;
        if self.writes >= self.dead || self.bad_read == Some(self.reads) {
            return Err("gone".into());
        }
        Ok(self.now)
    }

    fn write(&mut self, settings: &Settings) -> Result<(), String> {
        self.writes += 1;
        if self.writes >= self.dead {
            return Err("gone".into());
        }
        let failed = self.fail.iter().find(|f| f.0 == self.writes);
        if failed.is_none_or(|f| f.1) {
            self.now = *settings;
            if self.garble == Some(self.writes) {
                self.now.set_grip(Side::Right, 7);
            }
        }
        failed.map_or(Ok(()), |_| Err("no answer".into()))
    }
}

fn serial() -> Serial {
    Serial::new(SERIAL.as_bytes()).unwrap()
}

#[test]
fn a_failed_save_is_put_back() {
    let old_kept: [Option<&[u8]>; 3] = [None, Some(b"01\n"), Some(b"not hex at all")];
    for old in old_kept {
        for (fail, garble) in [
            (Some((1, false)), None),
            (Some((1, true)), None),
            (None, Some(1)),
        ] {
            let (fake, _) = series();
            if let Some(old) = old {
                fake.write(&format!("{KEPT}/{SERIAL}"), old);
            }
            let mut pad = pad();
            (pad.fail, pad.garble) = (fail.into_iter().collect(), garble);
            let result = save_to(&mut pad, &fake.root(), &serial(), &[share_to_a()]);
            assert!(matches!(result, Err(Failure::PutBack(_))), "{result:?}");
            assert_eq!(pad.now, Settings::default());
            assert_eq!(fs::read(kept_path(&fake)).ok().as_deref(), old);
            let left = fs::read_dir(fake.path(KEPT)).unwrap().count();
            assert_eq!(left, usize::from(old.is_some()));
        }
    }
}

#[test]
fn a_failed_read_back_is_put_back() {
    let (fake, _) = series();
    let old = line(&settings(&["B:B:A"]));
    fake.write(&format!("{KEPT}/{SERIAL}"), &old);
    let mut first = pad();
    first.bad_read = Some(2);
    let result = save_to(&mut first, &fake.root(), &serial(), &[share_to_a()]);
    assert!(matches!(result, Err(Failure::PutBack(_))), "{result:?}");
    assert_eq!((first.writes, first.now), (2, Settings::default()));
    assert_eq!(fs::read_to_string(kept_path(&fake)).unwrap(), old);
    // A read that fails while putting back is no confirmation.
    let mut other = pad();
    other.bad_read = Some(3);
    other.garble = Some(1);
    let result = save_to(&mut other, &fake.root(), &serial(), &[share_to_a()]);
    assert!(matches!(result, Err(Failure::Damaged(_))), "{result:?}");
}

#[test]
fn an_unconfirmed_put_back_is_never_called_put_back() {
    for (fail, dead) in [
        (vec![(1, false), (2, true)], usize::MAX),
        (vec![(1, false), (2, false)], usize::MAX),
        (vec![], 1),
        (vec![], 2),
    ] {
        let (fake, _) = series();
        let mut pad = pad();
        (pad.fail, pad.dead, pad.garble) = (fail, dead, Some(1));
        let result = save_to(&mut pad, &fake.root(), &serial(), &[share_to_a()]);
        assert!(matches!(result, Err(Failure::Damaged(_))), "{result:?}");
        // The kept file is put back all the same.
        assert!(!kept_path(&fake).exists());
    }
}

#[test]
fn a_kept_file_that_cannot_be_written_changes_nothing() {
    let (fake, _) = series();
    fs::remove_dir(fake.path("etc")).unwrap();
    let mut pad = pad();
    let result = save_to(&mut pad, &fake.root(), &serial(), &[share_to_a()]);
    assert!(matches!(result, Err(Failure::Refused(_))), "{result:?}");
    assert_eq!((pad.writes, pad.now), (0, Settings::default()));
}

#[test]
fn restores() {
    let changed = settings(&["Share:Share:A", "right-grip:100:0"]);
    let restored = |fake: &Fake| save_result(restore(&fake.root(), "gip0.0"));
    // Nothing kept: nothing to do.
    let (fake, dir) = series();
    assert_eq!(restored(&fake), Ok(()));
    assert_eq!(driver_text(&fake, &dir), line(&Settings::default()));
    // Kept settings are given to the driver.
    fake.write(&format!("{KEPT}/{SERIAL}"), line(&changed));
    assert_eq!(restored(&fake), Ok(()));
    assert_eq!(driver_text(&fake, &dir), line(&changed));
    assert_eq!(restored(&fake), Ok(()));
    // A damaged kept file changes nothing and says so.
    fake.write(&format!("{dir}/settings"), line(&Settings::default()));
    for damaged in [
        b"01\n".to_vec(),
        Vec::new(),
        line(&changed).to_uppercase().into_bytes(),
    ] {
        fake.write(&format!("{KEPT}/{SERIAL}"), damaged);
        let why = restored(&fake).unwrap_err();
        assert!(why.contains("damaged") && !why.contains(SERIAL), "{why}");
        assert_eq!(driver_text(&fake, &dir), line(&Settings::default()));
    }
    // A symlinked kept file is not read.
    fs::remove_file(kept_path(&fake)).unwrap();
    fake.write("elsewhere", line(&changed));
    fake.link(&format!("{KEPT}/{SERIAL}"), "../../../elsewhere");
    assert!(restored(&fake).unwrap_err().contains("plain file"));
    assert_eq!(driver_text(&fake, &dir), line(&Settings::default()));
}

/// The text of a failure, which is printed by udev.
fn save_result(result: Result<(), Failure>) -> Result<(), String> {
    result.map_err(|f| {
        assert_eq!(f.status(), 10, "{f:?}");
        f.why().to_string()
    })
}

#[test]
fn restores_with_nothing_to_do() {
    let changed = line(&settings(&["Share:Share:A"]));
    let keep = |fake: &Fake, serial: &str| fake.write(&format!("{KEPT}/{serial}"), &changed);
    // No serial, no input, no settings file, an Elite: silent.
    for uniq in ["", "\n"] {
        let (fake, dir) = system("0b12", uniq.as_bytes());
        assert_eq!(restore(&fake.root(), "gip0.0"), Ok(()));
        assert_eq!(driver_text(&fake, &dir), line(&Settings::default()));
    }
    let (fake, dir) = series();
    keep(&fake, SERIAL);
    fs::remove_file(fake.path(&format!("{dir}/input/input43/uniq"))).unwrap();
    assert_eq!(restore(&fake.root(), "gip0.0"), Ok(()));
    fs::remove_dir_all(fake.path(&format!("{dir}/input"))).unwrap();
    assert_eq!(restore(&fake.root(), "gip0.0"), Ok(()));
    assert_eq!(driver_text(&fake, &dir), line(&Settings::default()));
    let (fake, dir) = series();
    keep(&fake, SERIAL);
    fs::remove_file(fake.path(&format!("{dir}/settings"))).unwrap();
    assert_eq!(restore(&fake.root(), "gip0.0"), Ok(()));
    assert!(!fake.path(&format!("{dir}/settings")).exists());
    let (fake, dir) = system("0b00", format!("{SERIAL}\n").as_bytes());
    keep(&fake, SERIAL);
    assert_eq!(restore(&fake.root(), "gip0.0"), Ok(()));
    assert_eq!(driver_text(&fake, &dir), line(&Settings::default()));
    // A serial with path tricks is refused, and a bad name too.
    for serial in ["..", "a/b", &"A".repeat(33)] {
        let (fake, dir) = system("0b12", serial.as_bytes());
        let why = save_result(restore(&fake.root(), "gip0.0")).unwrap_err();
        assert!(why.contains("cannot be used"), "{why}");
        assert_eq!(driver_text(&fake, &dir), line(&Settings::default()));
    }
    let (fake, _) = series();
    for name in ["../gip0.0", "gip0", "gip0.1/x"] {
        assert!(matches!(
            restore(&fake.root(), name),
            Err(Failure::Refused(_))
        ));
    }
}

#[test]
fn a_failed_restore_is_put_back() {
    let (fake, _) = series();
    fake.write(&format!("{KEPT}/{SERIAL}"), line(&settings(&["A:A:B"])));
    let mut failing = pad();
    failing.garble = Some(1);
    let result = restore_to(&mut failing, &fake.root(), &serial());
    assert!(matches!(result, Err(Failure::PutBack(_))), "{result:?}");
    assert_eq!(failing.now, Settings::default());
    let mut dead = pad();
    dead.dead = 1;
    let result = restore_to(&mut dead, &fake.root(), &serial());
    assert!(matches!(result, Err(Failure::Damaged(_))), "{result:?}");
    // The kept file stays as it is.
    assert_eq!(
        fs::read_to_string(kept_path(&fake)).unwrap(),
        line(&settings(&["A:A:B"]))
    );
    let mut fine = pad();
    assert_eq!(restore_to(&mut fine, &fake.root(), &serial()), Ok(()));
    assert_eq!(fine.now, settings(&["A:A:B"]));
    // Already the same: nothing is written.
    let mut same = pad();
    same.now = settings(&["A:A:B"]);
    assert_eq!(restore_to(&mut same, &fake.root(), &serial()), Ok(()));
    assert_eq!(same.writes, 0);
}
