//! Text and JSON output. Every state is written as a word, never only a color.

use controla_core::{Charging, Check, Controller, Link, Status};
use serde::Serialize;

const HEADINGS: [&str; 6] = ["NAME", "MODEL", "LINK", "BATTERY", "CHARGING", "FIRMWARE"];

pub fn status(controllers: &[Controller]) -> String {
    if controllers.is_empty() {
        return "No controller found. Turn it on, or run `controla doctor` to see why.\n".into();
    }
    let mut rows = vec![HEADINGS.map(String::from)];
    rows.extend(controllers.iter().map(|c| {
        [
            c.name.clone(),
            c.model.clone(),
            match c.link {
                Link::Dongle => "dongle",
                Link::Usb => "cable",
                Link::Bluetooth => "bluetooth",
                Link::Unknown => "unknown",
            }
            .into(),
            format!("{:?}", c.battery_level),
            match c.charging {
                Charging::Yes => "yes",
                Charging::No => "no",
                Charging::NotReported => "not reported",
            }
            .into(),
            c.firmware.clone(),
        ]
    }));
    let widths: Vec<usize> = (0..HEADINGS.len())
        .map(|i| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0))
        .collect();
    rows.iter()
        .map(|row| {
            let line: String = row
                .iter()
                .zip(&widths)
                .map(|(cell, w)| format!("{cell:<w$}  "))
                .collect();
            format!("{}\n", line.trim_end())
        })
        .collect()
}

pub fn doctor(checks: &[Check]) -> String {
    checks
        .iter()
        .map(|c| {
            let word = match c.status {
                Status::Ok => "OK",
                Status::Warn => "WARN",
                Status::Fail => "FAIL",
                Status::Skip => "SKIP",
            };
            let note = |n: &Option<String>| {
                n.as_ref()
                    .map(|n| format!(" | {}", n.replace('\n', " ")))
                    .unwrap_or_default()
            };
            let fix = c.fix.as_ref().map(|f| format!(" | fix: {f}"));
            format!(
                "{word:<4}  {}{}{}{}\n",
                c.reason,
                note(&c.before),
                fix.unwrap_or_default(),
                note(&c.after)
            )
        })
        .collect()
}

fn json<T: Serialize>(value: &T) -> String {
    // These types have only strings and enums, so this cannot fail.
    let mut text = serde_json::to_string_pretty(value).unwrap_or_default();
    text.push('\n');
    text
}

pub fn status_json(controllers: &[Controller]) -> String {
    #[derive(Serialize)]
    struct Report<'a> {
        controllers: &'a [Controller],
    }
    json(&Report { controllers })
}

pub fn doctor_json(checks: &[Check]) -> String {
    #[derive(Serialize)]
    struct Report<'a> {
        checks: &'a [Check],
    }
    json(&Report { checks })
}

#[cfg(test)]
mod tests {
    use super::*;
    use controla_core::BatteryLevel;
    use controla_core::Kind;

    fn pad() -> Controller {
        Controller {
            kind: Kind::Standard,
            name: "gip0.0".into(),
            model: "Pad".into(),
            link: Link::Dongle,
            recognized: true,
            battery_percent: None,
            battery_level: BatteryLevel::Unknown,
            charging: Charging::NotReported,
            firmware: "1.2".into(),
        }
    }

    #[test]
    fn no_controller_suggests_doctor() {
        assert!(status(&[]).contains("controla doctor"));
        assert_eq!(status_json(&[]), "{\n  \"controllers\": []\n}\n");
    }

    #[test]
    fn table_uses_words() {
        let text = status(&[pad()]);
        assert_eq!(text.lines().count(), 2);
        for word in ["gip0.0", "dongle", "Unknown", "not reported", "1.2"] {
            assert!(text.contains(word), "{word}");
        }
        assert!(!text.contains('%') && !text.contains('\u{1b}'));
    }

    #[test]
    fn doctor_lines() {
        let check = |status, fix: Option<&str>| Check {
            id: "x",
            status,
            reason: "why".into(),
            fix: fix.map(String::from),
            before: None,
            after: None,
            setup: None,
        };
        let checks = [
            check(Status::Ok, None),
            check(Status::Fail, Some("do this")),
        ];
        assert_eq!(doctor(&checks), "OK    why\nFAIL  why | fix: do this\n");
        assert!(doctor_json(&checks).contains("\"FAIL\""));
        assert!(!doctor_json(&checks).contains("before"));
        let noted = Check {
            id: "driver",
            status: Status::Warn,
            reason: "why".into(),
            fix: Some("sudo x".into()),
            before: Some("one.\ntwo.".into()),
            after: Some("Then restart.".into()),
            setup: None,
        };
        assert_eq!(
            doctor(&[noted]),
            "WARN  why | one. two. | fix: sudo x | Then restart.\n"
        );
    }
}
