//! Made-up data for `--demo`, the same as in the design mockup. Nothing here
//! looks at the system.

use crate::state::{Pad, Profile};
use controla_core::{BatteryLevel, Charging, Check, Controller, Kind, Link, Status};
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

static SERIES_X_FIRST: AtomicBool = AtomicBool::new(false);
static ROLLING: AtomicBool = AtomicBool::new(false);
static STICKS_FIRST: AtomicBool = AtomicBool::new(false);
static STILL: AtomicBool = AtomicBool::new(false);
static CALIBRATE: AtomicBool = AtomicBool::new(false);

/// The Series X comes first, and is shown at the start.
pub fn series_x_first() {
    SERIES_X_FIRST.store(true, Ordering::Relaxed);
}

/// For measuring: the left stick rolls around the edge without end; the
/// right one rests.
pub fn rolling() {
    ROLLING.store(true, Ordering::Relaxed);
}

/// For measuring: the sticks never move.
pub fn still() {
    STILL.store(true, Ordering::Relaxed);
}

/// For measuring: it opens on the Sticks page.
pub fn sticks_first() {
    STICKS_FIRST.store(true, Ordering::Relaxed);
}

pub fn opens_on_sticks() -> bool {
    STICKS_FIRST.load(Ordering::Relaxed) || calibrates()
}

/// For pictures and measuring: it opens on the Sticks page, calibrating.
pub fn calibrate() {
    CALIBRATE.store(true, Ordering::Relaxed);
}

pub fn calibrates() -> bool {
    CALIBRATE.load(Ordering::Relaxed)
}

/// One round of the stick test, the same each time: at rest, twice around
/// the edge, four pushes each let go, and at rest again.
const ROUND: f32 = 14.0;
const ROLL: (f32, f32) = (0.8, 4.8);
const PUSHES: (f32, f32) = (4.8, 8.8);
/// The right stick comes a little later.
const LATER: f32 = 0.4;

/// What is wrong with a demo stick: where it rests, and how far it reaches
/// each way.
struct Fault {
    rest: [f32; 2],
    /// How much shorter it is at the left.
    short_left: f32,
}

/// The Elite's left stick is good, its right one drifts by 8 %; the Series X
/// reaches 85 % at the left with its left stick, its right one is good.
fn fault(elite: bool, stick: usize) -> Fault {
    match (elite, stick) {
        (true, 1) => Fault {
            rest: [0.064, -0.048],
            short_left: 0.0,
        },
        (false, 0) => Fault {
            rest: [0.006, 0.004],
            short_left: 0.15,
        },
        _ => Fault {
            rest: [-0.004, 0.006],
            short_left: 0.0,
        },
    }
}

/// Where a demo stick is, -1 to 1 from the middle, down positive, `time`
/// after the page opened.
pub fn stick(elite: bool, stick: usize, time: Duration) -> [f32; 2] {
    let fault = fault(elite, stick);
    let rolling = ROLLING.load(Ordering::Relaxed);
    if STILL.load(Ordering::Relaxed) || rolling && stick == 1 {
        return fault.rest;
    }
    let t = time.as_secs_f32() - LATER * stick as f32;
    let t = if rolling {
        ROLL.0 + 0.3 + t.max(0.0) % 2.0
    } else {
        t.max(0.0) % ROUND
    };
    let way = if stick == 0 { 1.0 } else { -1.0 };
    let edge = |angle: f32| 1.0 - fault.short_left * angle.cos().min(0.0).abs().powi(4);
    let at_edge = |angle: f32, far: f32| {
        let far = far * edge(angle);
        [angle.cos() * far, angle.sin() * far]
    };
    let between = |a: [f32; 2], b: [f32; 2], share: f32| {
        let share = share.clamp(0.0, 1.0);
        let share = share * share * (3.0 - 2.0 * share);
        [0, 1].map(|i| a[i] + (b[i] - a[i]) * share)
    };
    if (ROLL.0..ROLL.1).contains(&t) {
        let s = t - ROLL.0;
        let long = ROLL.1 - ROLL.0;
        let angle = way * (s / 2.0 * TAU - TAU / 4.0);
        let out = (s / 0.3).min((long - s) / 0.3).min(1.0);
        return between(fault.rest, at_edge(angle, 1.0), out);
    }
    if (PUSHES.0..PUSHES.1).contains(&t) {
        let s = t - PUSHES.0;
        let push = s.floor();
        let s = s - push;
        let angle = push * 2.3 + 0.6 * stick as f32;
        // A little elsewhere each time it comes back.
        let back = [0, 1].map(|i| fault.rest[i] + 0.002 * ((push + i as f32) * 1.7).sin());
        let tip = at_edge(angle, 0.95);
        if s < 0.25 {
            return between(fault.rest, tip, s / 0.25);
        }
        return between(tip, back, (s - 0.25) / 0.15);
    }
    fault.rest
}

/// It moves now, or comes to rest within the next second: `None` while it
/// rests, with the time its next movement begins.
pub fn next_move(time: Duration) -> Option<Duration> {
    if ROLLING.load(Ordering::Relaxed) {
        return None;
    }
    if STILL.load(Ordering::Relaxed) {
        return Some(time + Duration::from_secs(86_400));
    }
    let t = time.as_secs_f32();
    let round = (t / ROUND).floor() * ROUND;
    let begins = round + ROLL.0;
    // Both sticks and the second after them.
    let ends = round + PUSHES.1 + LATER + 1.0;
    if t < begins {
        Some(Duration::from_secs_f32(begins))
    } else if t >= ends {
        Some(Duration::from_secs_f32(round + ROUND + ROLL.0))
    } else {
        None
    }
}

pub fn controllers() -> Vec<Controller> {
    let pad = |name: &str, model: &str, kind, link, battery_level, charging| Controller {
        name: name.into(),
        model: model.into(),
        kind,
        link,
        recognized: true,
        battery_percent: None,
        battery_level,
        charging,
        firmware: "1.0.0".into(),
    };
    let mut all = vec![
        pad(
            "demo0",
            "Elite Series 2",
            Kind::Elite2,
            Link::Usb,
            BatteryLevel::Ok,
            Charging::Yes,
        ),
        pad(
            "demo1",
            "Series X|S",
            Kind::Standard,
            Link::Dongle,
            BatteryLevel::Low,
            Charging::NotReported,
        ),
    ];
    if SERIES_X_FIRST.load(Ordering::Relaxed) {
        all.reverse();
    }
    all
}

/// The profiles of a demo controller.
pub fn profiles(id: &str) -> Vec<Profile> {
    // Numbers are positions in `state::COLORS`.
    if id == "demo0" {
        vec![
            Profile::new("Racing", &[], 0),
            Profile::new("Souls", &[("P1", "B"), ("P3", "A"), ("LS", "RS")], 1),
            Profile::new("Shooter", &[("P2", "RS"), ("P4", "LS")], 2),
        ]
    } else {
        vec![Profile::new("Standard", &[], 0)]
    }
}

pub fn pads() -> Vec<Pad> {
    controllers()
        .into_iter()
        .map(|c| Pad {
            profiles: profiles(&c.name),
            elite: c.kind == Kind::Elite2,
            id: c.name,
        })
        .collect()
}

pub fn checks() -> Vec<Check> {
    let check = |status, reason: &str, fix: Option<&str>| Check {
        id: "demo",
        status,
        reason: reason.into(),
        fix: fix.map(String::from),
        before: None,
        after: None,
        setup: None,
    };
    vec![
        check(Status::Ok, "wireless dongle plugged in", None),
        check(Status::Ok, "The Controla-X driver is in use", None),
        check(
            Status::Fail,
            "Example only, not your computer: kernel headers are missing",
            Some("install the headers for your kernel, then run dkms autoinstall as root"),
        ),
        check(
            Status::Warn,
            "Example only, not your computer: Secure Boot is on, modules must be signed",
            Some("sign the modules or turn Secure Boot off in the firmware setup"),
        ),
        check(Status::Ok, "dongle firmware file is present", None),
        check(Status::Skip, "cannot read the kernel log", None),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view;

    #[test]
    fn shows_charging_low_and_mixed_checks() {
        let cards = view::cards(&controllers());
        assert_eq!(cards.len(), 2);
        assert!(view::animating(&cards));
        assert!(cards.iter().any(|c| c.level == "Low" && !c.charging));
        let words: Vec<_> = view::rows(&checks()).iter().map(|r| r.word).collect();
        for word in ["OK", "WARN", "FAIL", "SKIP"] {
            assert!(words.contains(&word), "{word}");
        }
        assert_eq!(view::health(&checks()).0, "2 things to fix");
    }

    #[test]
    fn the_sticks_move_by_themselves() {
        let at =
            |elite, stick, secs: f32| super::stick(elite, stick, Duration::from_secs_f32(secs));
        // At rest where its fault is.
        let [x, y] = at(true, 1, 0.5);
        assert!((x.hypot(y) - 0.08).abs() < 0.001);
        assert!(at(true, 0, 0.5)[0].hypot(at(true, 0, 0.5)[1]) < 0.01);
        // Around the edge; the short one reaches 85 % at the left.
        let far = |elite, stick| {
            (0..400)
                .map(|i| at(elite, stick, 1.4 + i as f32 * 0.005))
                .filter(|p| p[0] < -0.5)
                .map(|p| p[0].hypot(p[1]))
                .fold(9.0, f32::min)
        };
        assert!((far(false, 0) - 0.85).abs() < 0.01, "{}", far(false, 0));
        assert!(far(true, 0) > 0.99);
        // The same every time.
        let [a, b] = [at(false, 0, 3.3), at(false, 0, 3.3 + ROUND)];
        assert!((a[0] - b[0]).hypot(a[1] - b[1]) < 0.001, "{a:?} {b:?}");
        // Rests: when it moves again.
        let secs = |t: f32| next_move(Duration::from_secs_f32(t)).map(|d| d.as_secs_f32());
        assert_eq!(secs(0.2), Some(0.8));
        assert_eq!(secs(3.0), None);
        assert_eq!(secs(12.0), Some(14.8));
    }

    #[test]
    fn only_the_elite_has_paddle_profiles() {
        let pads = pads();
        assert_eq!((pads[0].elite, pads[0].profiles.len()), (true, 3));
        assert_eq!((pads[1].elite, pads[1].profiles.len()), (false, 1));
        assert_eq!(pads[0].profiles[1].sends("P1"), "B");
    }
}
