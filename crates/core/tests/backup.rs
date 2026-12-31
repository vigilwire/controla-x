use controla_core::backup::{Backup, BackupError};

fn full() -> Backup {
    let mut b = Backup::new("Elite Pad", "5.23.6.0");
    for page in 0x20..=0x2b {
        let len = if page % 2 == 0 { 56 } else { 43 };
        b.insert_page(page, &vec![page; len]).unwrap();
    }
    b
}

fn json(format: &str, pages: &str) -> String {
    format!(r#"{{"format":{format},"controller_model":"m","firmware":"f","pages":{{{pages}}}}}"#)
}

fn read(pages: &str) -> Result<Backup, BackupError> {
    Backup::from_json(&json("1", pages))
}

#[test]
fn round_trip() {
    let b = full();
    let text = b.to_json().unwrap();
    let back = Backup::from_json(&text).unwrap();
    assert_eq!(back, b);
    assert_eq!(back.page(0x20), Some(vec![0x20; 56]));
    assert_eq!(back.page(0x2b), Some(vec![0x2b; 43]));
}

#[test]
fn page_keys_and_bytes_are_written_in_hex() {
    let text = full().to_json().unwrap();
    assert!(text.contains(&format!(r#""2a": "{}""#, "2a".repeat(56))));
    assert!(text.contains(r#""20": "#));
    assert!(!text.contains(r#""32": "#));
}

#[test]
fn a_partial_backup_is_accepted() {
    let b = read(&format!(r#""21":"{}""#, "AB".repeat(43))).unwrap();
    assert_eq!(b.page(0x21), Some(vec![0xab; 43]));
    assert_eq!(b.page(0x20), None);
}

#[test]
fn unknown_format() {
    assert_eq!(
        Backup::from_json(&json("2", "")),
        Err(BackupError::Format(2))
    );
    // A newer file may have other fields: still name the real problem.
    assert_eq!(
        Backup::from_json(r#"{"format":2,"new":true}"#),
        Err(BackupError::Format(2))
    );
    let mut b = full();
    b.format = 0;
    assert_eq!(b.to_json(), Err(BackupError::Format(0)));
}

#[test]
fn only_known_page_numbers() {
    for key in ["1f", "2c", "00", "32", "2A", "020", "+20", "xx", ""] {
        assert_eq!(
            read(&format!(r#""{key}":"00""#)),
            Err(BackupError::Page(key.into())),
            "{key}"
        );
    }
    assert_eq!(
        Backup::new("m", "f").insert_page(0x1f, &[0; 56]),
        Err(BackupError::Page("1f".into()))
    );
}

#[test]
fn wrong_length_or_bad_hex() {
    for data in [
        "0".repeat(111),
        "00".repeat(55),
        "00".repeat(57),
        "00".repeat(43),
        "+f".repeat(56),
        "é".repeat(56),
        String::new(),
    ] {
        assert_eq!(
            read(&format!(r#""20":"{data}""#)),
            Err(BackupError::Data("20".into())),
            "{data}"
        );
    }
    assert_eq!(
        Backup::new("m", "f").insert_page(0x21, &[0; 56]),
        Err(BackupError::Data("21".into()))
    );
}

#[test]
fn not_a_backup() {
    for text in [
        "",
        "{",
        "[]",
        "{}",
        r#"{"format":"1"}"#,
        r#"{"format":1,"controller_model":"m","firmware":"f","pages":{},"serial":"x"}"#,
    ] {
        assert!(
            matches!(Backup::from_json(text), Err(BackupError::Json(_))),
            "{text}"
        );
    }
}
