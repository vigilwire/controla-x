mod common;

use common::Fake;
use controla_core::profile::{Button, Input, LightColor, Motor, Paddle};
use controla_core::stored::Profiles;
use controla_core::write::{
    blocked, restore, save, Blocked, Device, Edit, Failure, Pages, Part, Value, HELPER,
};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;

/// A controller in memory. `fail` says which calls go wrong.
struct Pad {
    pages: BTreeMap<u8, Vec<u8>>,
    /// Pages in the order written.
    written: Vec<u8>,
    /// Numbers of the writes that fail, and whether they are stored all the
    /// same.
    fail: Vec<(usize, bool)>,
    /// From this write on nothing works any more.
    dead: usize,
    /// This write stores a wrong byte.
    garble: Option<usize>,
}

impl Pages for Pad {
    fn read(&mut self, page: u8) -> Result<Vec<u8>, String> {
        if self.written.len() >= self.dead {
            return Err("gone".into());
        }
        Ok(self.pages[&page].clone())
    }

    fn write(&mut self, page: u8, data: &[u8]) -> Result<(), String> {
        self.written.push(page);
        let number = self.written.len();
        if number >= self.dead {
            return Err("gone".into());
        }
        let failed = self.fail.iter().find(|f| f.0 == number);
        if failed.is_none_or(|f| f.1) {
            let mut data = data.to_vec();
            if self.garble == Some(number) {
                data[30] ^= 1;
            }
            self.pages.insert(page, data);
        }
        failed.map_or(Ok(()), |_| Err("no answer".into()))
    }
}

fn mapping() -> Vec<u8> {
    let mut page = vec![0; 56];
    page[0] = 0x10;
    page[1..5].copy_from_slice(&[0x00, 0x04, 0x00, 0x05]);
    for i in 0..12 {
        page[5 + i] = 4 + i as u8;
    }
    page[28] = 20;
    for at in [32, 34, 38, 40] {
        page[at] = 2;
    }
    page[44] = 60;
    page[46..49].copy_from_slice(&[1, 2, 3]);
    page
}

fn pad() -> Pad {
    let page = |n: u8| if n % 2 == 0 { mapping() } else { vec![7; 43] };
    Pad {
        pages: (0x20..=0x2b).map(|n| (n, page(n))).collect(),
        written: Vec::new(),
        fail: Vec::new(),
        dead: usize::MAX,
        garble: None,
    }
}

fn edit(slot: usize, part: Part, from: Button, to: Button) -> Edit {
    Edit {
        slot,
        part,
        from: Value::Button(from),
        to: Value::Button(to),
    }
}

fn other(part: Part, from: Value, to: Value) -> Edit {
    Edit {
        slot: 0,
        part,
        from,
        to,
    }
}

/// Light, vibration and triggers of profile 1.
fn looks() -> [Edit; 4] {
    let percent = |part, from, to| other(part, Value::Percent(from), Value::Percent(to));
    let color = |rgb| Value::Color(LightColor::Custom(rgb));
    [
        percent(Part::Brightness, 60, 100),
        other(Part::Color, color([1, 2, 3]), color([0xff, 0x80, 0])),
        percent(Part::Vibration(Motor::LeftTrigger), 0, 35),
        percent(Part::TriggerRange, 1, 67),
    ]
}

/// The upper right paddle of profile 1, and B of profile 3.
fn two() -> [Edit; 2] {
    [
        edit(
            0,
            Part::Paddle(Paddle::RightInner),
            Button::Nothing,
            Button::Y,
        ),
        edit(2, Part::Button(Input::B), Button::B, Button::LeftStickPress),
    ]
}

#[test]
fn only_the_named_bytes_change() {
    let mut pad = pad();
    let mut expected = pad.pages.clone();
    expected.get_mut(&0x20).unwrap()[1] = 0x07;
    expected.get_mut(&0x24).unwrap()[6] = 0x0e;
    assert_eq!(save(&mut pad, &two()), Ok(()));
    assert_eq!(pad.pages, expected);
    assert_eq!(pad.written, [0x20, 0x24]);
}

#[test]
fn light_vibration_and_triggers() {
    let mut pad = pad();
    let mut expected = pad.pages.clone();
    let page = expected.get_mut(&0x20).unwrap();
    page[44] = 100;
    page[46..49].copy_from_slice(&[0xff, 0x80, 0]);
    page[31] = 35;
    for at in [32, 34, 38, 40] {
        page[at] = 0xab; // what the maker's app writes for 67 percent
    }
    assert_eq!(save(&mut pad, &looks()), Ok(()));
    assert_eq!(pad.pages, expected);
    assert_eq!(pad.written, [0x20]);
}

#[test]
fn looks_that_are_not_understood_are_refused() {
    let [bright, color, vibration, range] = looks();
    let refuses = |at: usize, value: u8, edit: Edit| {
        let why = refused(|p| p.pages.get_mut(&0x20).unwrap()[at] = value, &[edit]);
        assert!(why.contains("profile 1 has settings"), "{at}: {why}");
    };
    refuses(44, 101, bright);
    refuses(45, 0x01, color);
    refuses(34, 0x03, range);
    refuses(36, 0x01, range);
    refuses(0, 0x05, vibration);
    let to = |edit: Edit, to| refused(|_| (), &[Edit { to, ..edit }]);
    for bad in [
        to(bright, Value::Percent(101)),
        to(range, Value::Percent(0)),
        to(vibration, Value::Button(Button::A)),
        to(color, Value::Color(LightColor::Unknown(1))),
        to(color, Value::Percent(1)),
    ] {
        assert!(bad.contains("not known"), "{bad}");
    }
    // A keyboard key nobody understands does not stop a change of the light.
    let mut pad = pad();
    pad.pages.get_mut(&0x20).unwrap()[17] = 1;
    assert_eq!(save(&mut pad, &[bright]), Ok(()));
}

#[test]
fn a_restore_names_only_what_it_can_bring_back() {
    let profiles = |pad: &Pad| {
        let mut backup = controla_core::backup::Backup::new("Test", "1");
        for (page, data) in &pad.pages {
            backup.insert_page(*page, data).unwrap();
        }
        Profiles::from_backup(&backup).unwrap()
    };
    let old = pad();
    let mut now = pad();
    save(&mut now, &looks()).unwrap();
    let (edits, whole) = restore(&profiles(&now), &profiles(&old));
    let back = looks().map(|e| Edit {
        from: e.to,
        to: e.from,
        ..e
    });
    assert!(whole && edits.len() == 4 && back.iter().all(|e| edits.contains(e)));
    assert_eq!(
        restore(&profiles(&old), &profiles(&old)),
        (Vec::new(), true)
    );
    // Stick curves, shift layers and odd bytes stay, and that is said.
    for (page, at) in [(0x21, 5), (0x26, 1), (0x22, 50), (0x22, 0)] {
        let mut other = pad();
        other.pages.get_mut(&page).unwrap()[at] ^= 0x40;
        let result = restore(&profiles(&old), &profiles(&other));
        assert_eq!(result, (Vec::new(), false), "{page:x} {at}");
    }
    let half = controla_core::backup::Backup::new("Test", "1");
    assert!(Profiles::from_backup(&half).is_none());
}

#[test]
fn two_changes_of_one_profile_are_one_write() {
    let mut pad = pad();
    let edits = [
        edit(1, Part::Button(Input::A), Button::A, Button::B),
        edit(1, Part::Button(Input::B), Button::B, Button::A),
    ];
    assert_eq!(save(&mut pad, &edits), Ok(()));
    assert_eq!(pad.written, [0x22]);
    assert_eq!(pad.pages[&0x22][5..7], [0x05, 0x04]);
}

fn refused(change: impl FnOnce(&mut Pad), edits: &[Edit]) -> String {
    let mut pad = pad();
    change(&mut pad);
    match save(&mut pad, edits) {
        Err(Failure::Refused(why)) => {
            assert!(pad.written.is_empty());
            why
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn what_is_not_understood_is_refused() {
    for (at, value) in [
        (0, 0x05),
        (0, 0x00),
        (3, 0x20),
        (16, 0x10),
        (17, 1),
        (27, 1),
        (55, 0x80),
    ] {
        let why = refused(|p| p.pages.get_mut(&0x20).unwrap()[at] = value, &two());
        assert!(why.contains("profile 1 has settings"), "{at}: {why}");
    }
    // Another profile may hold anything.
    let mut pad = pad();
    pad.pages.get_mut(&0x22).unwrap()[0] = 0x05;
    assert_eq!(save(&mut pad, &two()), Ok(()));
}

#[test]
fn bad_edits_are_refused() {
    assert!(refused(|_| (), &[]).contains("nothing to change"));
    let a = |from, to| edit(0, Part::Button(Input::A), from, to);
    assert!(refused(|_| (), &[a(Button::A, Button::A)]).contains("nothing to change"));
    assert!(refused(|_| (), &[a(Button::X, Button::B)]).contains("other settings"));
    assert!(refused(|_| (), &[a(Button::A, Button::Unknown(0x20))]).contains("not known"));
    let twice = [a(Button::A, Button::B), a(Button::B, Button::X)];
    assert!(refused(|_| (), &twice).contains("twice"));
    let mut far = a(Button::A, Button::B);
    far.slot = 3;
    assert!(refused(|_| (), &[far]).contains("no such profile"));
    let short = |p: &mut Pad| p.pages.get_mut(&0x2b).unwrap().truncate(9);
    assert!(refused(short, &two()).contains("wrong length"));
    assert_eq!(refused(|p| p.dead = 0, &two()), "gone");
}

#[test]
fn a_failed_save_is_put_back() {
    // The second page fails, stored or not; or a page is stored wrong.
    for (fail, garble) in [
        (Some((1, false)), None),
        (Some((1, true)), None),
        (Some((2, false)), None),
        (Some((2, true)), None),
        (None, Some(1)),
        (None, Some(2)),
    ] {
        let mut pad = pad();
        let before = pad.pages.clone();
        (pad.fail, pad.garble) = (fail.into_iter().collect(), garble);
        let result = save(&mut pad, &two());
        assert!(matches!(result, Err(Failure::PutBack(_))), "{result:?}");
        assert_eq!(pad.pages, before);
    }
}

#[test]
fn an_unconfirmed_put_back_is_never_called_put_back() {
    // Write 2 fails, and so does putting back page 1 (write 3) or page 2
    // (write 4), although both read as before.
    for second in [3, 4] {
        let mut pad = pad();
        let before = pad.pages.clone();
        pad.fail = vec![(2, false), (second, true)];
        let result = save(&mut pad, &two());
        assert_eq!(pad.pages, before);
        assert!(matches!(result, Err(Failure::Damaged(_))), "{result:?}");
    }
}

#[test]
fn a_lost_controller_is_never_called_put_back() {
    for dead in 1..=3 {
        let mut pad = pad();
        pad.dead = dead;
        pad.garble = Some(1);
        let result = save(&mut pad, &two());
        assert!(matches!(result, Err(Failure::Damaged(_))), "{result:?}");
    }
}

#[test]
fn edits_as_text() {
    for edit in two().into_iter().chain(looks()) {
        assert_eq!(Edit::parse(&edit.to_string()), Some(edit));
    }
    assert_eq!(
        two()[0].to_string(),
        "profile-1:upper-right-paddle:nothing:Y"
    );
    assert_eq!(
        looks().map(|e| e.to_string()),
        [
            "profile-1:light-brightness:60%:100%",
            "profile-1:light-color:#010203:#ff8000",
            "profile-1:left-trigger-vibration:0%:35%",
            "profile-1:trigger-range:1%:67%"
        ]
    );
    for bad in [
        "profile-1:light-brightness:60:100",
        "profile-1:light-brightness:60%:+99%",
        "profile-1:light-brightness:60%:300%",
        "profile-1:light-color:#010203:#ff80",
        "profile-1:light-color:#010203:#1ff8000",
        "profile-1:light-color:#010203:A",
        "profile-1:A:A:60%",
        "",
        "profile-4:A:A:B",
        "profile-1:A:A",
        "profile-1:A:A:B:X",
        "profile-1:Guide:A:B",
        "profile-1:A:unknown:B",
        "profile-1:A:A:0x20",
        "../x:A:A:B",
    ] {
        assert_eq!(Edit::parse(bad), None, "{bad}");
    }
}

#[test]
fn failures_through_the_exit_status() {
    for failure in [
        Failure::Refused("a".into()),
        Failure::PutBack("b".into()),
        Failure::Damaged("c".into()),
    ] {
        let status = failure.status().into();
        assert_eq!(
            Failure::from_status(status, failure.why().into()),
            Some(failure)
        );
    }
    for status in [0, 1, 126, 127] {
        assert_eq!(Failure::from_status(status, String::new()), None);
    }
}

#[test]
fn the_files_of_the_driver() {
    let fake = Fake::new();
    let root = fake.root();
    for bad in ["gip0.1", "gip0", "../gip0.0", "gip0.0/..", "gipx.0", ""] {
        assert!(Device::new(&root, bad).is_none(), "{bad}");
    }
    assert_eq!(blocked(&root, "gip0.0"), Some(Blocked::Driver));
    let page = "sys/bus/xone-gip/devices/gip0.0/profiles/page_20";
    fake.write(page, format!("002038{}\n", "10".repeat(56)));
    let mode = |path: &str, mode| {
        let path = fake.path(path);
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(page, 0o444);
    assert_eq!(blocked(&root, "gip0.0"), Some(Blocked::Driver));
    mode(page, 0o644);
    assert_eq!(blocked(&root, "gip0.0"), Some(Blocked::Helper));
    fake.write(HELPER, String::new());
    mode(HELPER, 0o755);
    assert_eq!(blocked(&root, "gip0.0"), None);

    let mut device = Device::new(&root, "gip0.0").unwrap();
    assert_eq!(device.read(0x20), Ok(vec![0x10; 56]));
    // The data alone, without the head that reading gives.
    device.write(0x20, &[0xab; 56]).unwrap();
    let text = fs::read_to_string(fake.path(page)).unwrap();
    assert!(text.starts_with(&"ab".repeat(56)), "{text}");
    assert!(device.write(0x22, &[0; 56]).is_err());
    assert!(!fake
        .path("sys/bus/xone-gip/devices/gip0.0/profiles/page_22")
        .exists());
}
