mod common;

use common::Fake;
use controla_core::live::connection;
use controla_core::profile::{Button, Paddle};
use controla_core::stored::{read, selected, Stored};

const DEVICE: &str = "gip0.0";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The made-up pages of the profile tests.
fn data(page: u8) -> Vec<u8> {
    let text = if page % 2 == 0 {
        format!(
            "10 00040005 04050607 08090a0b0c0d0e0f {} 14141414 ff00ff000000ff00ff000000 \
             64 00 c0f050 3030 00000000 00",
            "00".repeat(11)
        )
    } else {
        format!("10 {}", "2b2b7f7fbfbf".repeat(4))
    };
    let digits: Vec<u8> = text.bytes().filter(u8::is_ascii_hexdigit).collect();
    let mut bytes: Vec<u8> = digits
        .chunks(2)
        .map(|c| u8::from_str_radix(std::str::from_utf8(c).unwrap(), 16).unwrap())
        .collect();
    bytes.resize(if page % 2 == 0 { 56 } else { 43 }, 0);
    bytes
}

fn line(flags: u8, page: u8, data: &[u8]) -> String {
    format!("{flags:02x}{page:02x}{:02x}{}\n", data.len(), hex(data))
}

fn path(page: u8) -> String {
    format!("sys/bus/xone-gip/devices/{DEVICE}/profiles/page_{page:02x}")
}

/// A controller whose profile at `marked` carries the mark.
fn fake(marked: &[usize]) -> Fake {
    let fake = Fake::new();
    fake.gip(0, 0, "xone-dongle", "5.23.6.0");
    for page in 0x20..=0x2b_u8 {
        let slot = usize::from((page - 0x20) / 2);
        let flags = if marked.contains(&slot) { 0x80 } else { 0 };
        fake.write(&path(page), line(flags, page, &data(page)));
    }
    fake
}

fn failure(fake: &Fake) -> String {
    match read(&fake.root(), DEVICE) {
        Stored::Failed(why) => why,
        other => panic!("{other:?}"),
    }
}

#[test]
fn reads_three_profiles_and_their_shift_layers() {
    let fake = fake(&[1]);
    let mut shifted = data(0x28);
    shifted[1] = 0x07;
    fake.write(&path(0x28), line(0, 0x28, &shifted));
    let Stored::Read(all) = read(&fake.root(), DEVICE) else {
        panic!("not read");
    };
    assert_eq!(all.selected, Some(1));
    for layers in &all.slots {
        assert_eq!(layers.profile.to_pages(), (data(0x20), data(0x21)));
    }
    assert_eq!(all.slots[1].shift.paddle(Paddle::RightInner), Button::Y);
    assert_eq!(
        all.slots[0].shift.paddle(Paddle::RightInner),
        Button::Nothing
    );

    let backup = all.backup("Pad", "5.23.6.0").unwrap();
    assert_eq!(backup.pages.len(), 12);
    for page in 0x20..=0x2b {
        let expected = if page == 0x28 {
            shifted.clone()
        } else {
            data(page)
        };
        assert_eq!(backup.page(page), Some(expected), "{page:x}");
    }
}

#[test]
fn the_mark_must_name_one_profile() {
    for (marked, selected) in [
        (&[][..], None),
        (&[2][..], Some(2)),
        (&[0, 2][..], None),
        // A mark on a shift layer alone says nothing.
        (&[4][..], None),
    ] {
        let Stored::Read(all) = read(&fake(marked).root(), DEVICE) else {
            panic!("not read");
        };
        assert_eq!(all.selected, selected, "{marked:?}");
    }
    // Only one of the two pages marked.
    let fake = fake(&[]);
    fake.write(&path(0x20), line(0x80, 0x20, &data(0x20)));
    let Stored::Read(all) = read(&fake.root(), DEVICE) else {
        panic!("not read");
    };
    assert_eq!(all.selected, None);
}

#[test]
fn no_files_means_not_supported() {
    let fake = Fake::new();
    fake.gip(0, 0, "xone-dongle", "5.11.0.0");
    assert_eq!(read(&fake.root(), DEVICE), Stored::NotSupported);
    fake.mkdir(&format!("sys/bus/xone-gip/devices/{DEVICE}/profiles"));
    assert_eq!(read(&fake.root(), DEVICE), Stored::NotSupported);
}

#[test]
fn a_controller_that_is_gone_fails() {
    assert_eq!(failure(&Fake::new()), "the controller is gone");
}

#[test]
fn one_bad_page_fails_the_whole_read() {
    for page in [0x20, 0x25, 0x2b] {
        let good = data(page);
        let other = page ^ 2;
        let text = line(0, page, &good);
        for bad in [
            String::new(),
            "\n".into(),
            line(0x01, page, &good),
            line(0, other, &good),
            line(0, page, &good[1..]),
            line(0, page, &[good.clone(), vec![0]].concat()),
            // The length byte disagrees with the data.
            format!("00{page:02x}05{}\n", hex(&good)),
            text.trim().to_string() + "0\n",
            text.trim().to_string() + "\n\n",
            text.replacen("10", "+1", 1),
            format!(" {text}"),
        ] {
            let fake = fake(&[0]);
            fake.write(&path(page), &bad);
            assert_eq!(
                failure(&fake),
                format!("page_{page:02x} is not the page expected"),
                "{bad:?}"
            );
        }
    }
}

#[test]
fn a_missing_or_unreadable_page_fails() {
    for page in [0x20, 0x2b] {
        let fake = fake(&[0]);
        std::fs::remove_file(fake.path(&path(page))).unwrap();
        assert_eq!(failure(&fake), format!("page_{page:02x} is missing"));
        fake.mkdir(&path(page));
        assert!(failure(&fake).starts_with(&format!("page_{page:02x}: ")));
    }
}

#[test]
fn upper_case_and_no_newline_are_fine() {
    let fake = fake(&[]);
    let text = line(0, 0x20, &data(0x20)).to_uppercase();
    fake.write(&path(0x20), text.trim());
    assert!(matches!(read(&fake.root(), DEVICE), Stored::Read(_)));
}

#[test]
fn a_new_input_number_is_a_new_connection() {
    let fake = Fake::new();
    let device = fake.gip(0, 0, "xone-dongle", "5.23.6.0");
    assert_eq!(connection(&fake.root(), DEVICE), "");
    fake.mkdir(&format!("{device}/input/input41/event7"));
    assert_eq!(connection(&fake.root(), DEVICE), "input41");
}

#[test]
fn the_profile_in_use() {
    let root = |marked: &[usize]| fake(marked);
    for slot in 0..3 {
        let fake = root(&[slot]);
        for last in [None, Some(0), Some(1), Some(2), Some(9)] {
            assert_eq!(selected(&fake.root(), DEVICE, last), Ok(Some(slot)));
        }
    }
    assert_eq!(selected(&root(&[]).root(), DEVICE, Some(1)), Ok(None));
    let gone = Fake::new();
    assert!(selected(&gone.root(), DEVICE, None).is_err());
}
