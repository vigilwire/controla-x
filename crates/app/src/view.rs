//! Turns core data into what the window shows. Plain Rust, no Slint types.

use controla_core::{BatteryLevel, Charging, Check, Controller, Kind, Link, Setup, Status};

/// Instead of what needs our driver's files, over Bluetooth.
pub const BLUETOOTH: &str =
    "Over Bluetooth the app can only show this. To change it, use the wireless adapter or the cable.";
/// Instead of the profiles of an Elite, over Bluetooth.
pub const NO_PROFILES: &str =
    "The app can't read the profiles over Bluetooth. To see them, use the wireless adapter or the cable.";
/// A controller on Bluetooth that the generic driver still has.
pub const NOT_RECOGNIZED: &str =
    "Switch the controller off and on once: Linux has not recognized the model yet.";

/// The one line for a controller on Bluetooth; `None` for the others.
pub fn bluetooth_line(controller: &Controller) -> Option<&'static str> {
    match (controller.link, controller.recognized) {
        (Link::Bluetooth, true) => Some(BLUETOOTH),
        (Link::Bluetooth, false) => Some(NOT_RECOGNIZED),
        _ => None,
    }
}

/// Instead of the settings of a controller without paddles, on Bluetooth
/// with a driver that has no `settings` file.
pub const NEWEST_DRIVER: &str = "Changing this over Bluetooth needs the newest Controla-X \
                                 Bluetooth driver. The wireless adapter and the cable work too.";

/// The line for the settings of a controller without paddles on Bluetooth:
/// only one not recognized yet, or an Elite, is held back here. Whether our
/// driver offers the file decides the rest. `None` for the others.
pub fn bluetooth_pc_line(controller: &Controller) -> Option<&'static str> {
    match bluetooth_line(controller)? {
        NOT_RECOGNIZED => Some(NOT_RECOGNIZED),
        _ if controller.kind == Kind::Elite2 => Some(BLUETOOTH),
        _ => None,
    }
}

/// What a tab says under the name: the battery, and Bluetooth if so.
pub fn tab_status(controller: &Controller, card: &Card) -> String {
    let battery = match (card.percent, card.level, card.charging) {
        // The word says it too: the filling lines stand still for less motion.
        (Some(percent), _, true) => format!("{percent} %, charging"),
        (Some(percent), ..) => format!("{percent} %"),
        (None, "Unknown", false) => "Battery unknown".into(),
        (None, level, false) => level.to_string(),
        (None, level, true) => format!("{level}, charging"),
    };
    match controller.link {
        Link::Bluetooth => format!("{battery}, Bluetooth"),
        _ => battery,
    }
}

/// The battery drawing has this many lines.
pub const LINES: u8 = 5;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub model: String,
    /// Lines the battery level fills.
    pub lines: u8,
    pub level: &'static str,
    /// From BlueZ, instead of the level's word.
    pub percent: Option<u8>,
    pub charging: bool,
    /// Pictures in the charging animation; 1 means it stands still.
    pub frames: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub word: &'static str,
    pub reason: String,
    /// Notes above the fix, so the fix itself stays only the command.
    pub before: String,
    /// Empty when there is nothing to suggest.
    pub fix: String,
    /// What comes after the fix.
    pub after: String,
    /// The fix is a command, so it gets a Copy button.
    pub command: bool,
}

pub fn card(controller: &Controller) -> Card {
    let (lines, level) = match controller.battery_level {
        BatteryLevel::Low => (1, "Low"),
        BatteryLevel::Ok => (3, "OK"),
        BatteryLevel::High => (4, "High"),
        BatteryLevel::Full => (5, "Full"),
        BatteryLevel::Unknown => (0, "Unknown"),
    };
    let charging = controller.charging == Charging::Yes;
    Card {
        model: controller.model.clone(),
        lines,
        level,
        percent: controller.battery_percent,
        charging,
        frames: if charging { LINES - lines + 1 } else { 1 },
    }
}

pub fn cards(controllers: &[Controller]) -> Vec<Card> {
    controllers.iter().map(card).collect()
}

/// True if some card has lines to fill one by one.
pub fn animating(cards: &[Card]) -> bool {
    cards.iter().any(|c| c.frames > 1)
}

/// The charging lines fill one by one, unless the desktop asks for less
/// motion: then the battery shows its level and stands still.
pub fn battery_moves(animating: bool, calm: bool) -> bool {
    animating && !calm
}

/// Short enough for a tab: the driver calls every pad "Microsoft Xbox Controller".
pub fn short_name(controller: &Controller) -> &str {
    match controller.kind {
        Kind::Elite2 => "Elite Series 2",
        Kind::Standard => {
            let model = controller.model.as_str();
            model.strip_prefix("Microsoft ").unwrap_or(model)
        }
    }
}

/// Problems first; checks of the same status keep the doctor's order.
pub fn rows(checks: &[Check]) -> Vec<Row> {
    let mut sorted: Vec<&Check> = checks.iter().collect();
    sorted.sort_by_key(|c| match c.status {
        Status::Fail => 0,
        Status::Warn => 1,
        Status::Skip => 2,
        Status::Ok => 3,
    });
    sorted
        .into_iter()
        .map(|c| Row {
            word: match c.status {
                Status::Ok => "OK",
                Status::Warn => "WARN",
                Status::Fail => "FAIL",
                Status::Skip => "SKIP",
            },
            reason: c.reason.clone(),
            before: c.before.clone().unwrap_or_default(),
            fix: c.fix.clone().unwrap_or_default(),
            after: c.after.clone().unwrap_or_default(),
            command: c.command().is_some(),
        })
        .collect()
}

/// The first screen: what a system without a working driver needs, shown
/// instead of "No controller connected".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct First {
    pub setup: Setup,
    pub title: &'static str,
    pub text: String,
    pub before: String,
    /// Empty for a restart.
    pub command: String,
    pub after: String,
}

pub const INSTALL_TITLE: &str = "Your controller needs a driver";
pub const INSTALL_TEXT: &str =
    "Linux's own drivers can't change these settings, so Controla-X brings its own.";
pub const REPAIR_TITLE: &str = "The driver has to be built again";
pub const REPAIR_TEXT: &str = "It is installed, but not ready for this kernel.";
pub const RESTART_TITLE: &str = "Restart your computer to finish";

/// Only with no controller listed, never in the demo, and only when the
/// driver line says what to set up.
pub fn first(checks: &[Check], listed: bool, demo: bool) -> Option<First> {
    if listed || demo {
        return None;
    }
    let driver = checks.iter().find(|c| c.id == "driver")?;
    let setup = driver.setup?;
    let command = driver.fix.clone().unwrap_or_default();
    let (title, text, command) = match setup {
        Setup::Install => (INSTALL_TITLE, INSTALL_TEXT.to_string(), command),
        Setup::Repair => (REPAIR_TITLE, REPAIR_TEXT.to_string(), command),
        Setup::Restart => (RESTART_TITLE, driver.reason.clone(), String::new()),
    };
    // A command is what these two are for.
    if setup != Setup::Restart && command.is_empty() {
        return None;
    }
    let restart = setup == Setup::Restart;
    let note = |n: &Option<String>| {
        if restart {
            String::new()
        } else {
            n.clone().unwrap_or_default()
        }
    };
    Some(First {
        setup,
        title,
        text,
        before: note(&driver.before),
        command,
        after: note(&driver.after),
    })
}

/// The health pill: how many things need fixing, and whether none does.
pub fn health(checks: &[Check]) -> (String, bool) {
    let problems = checks
        .iter()
        .filter(|c| matches!(c.status, Status::Fail | Status::Warn))
        .count();
    let words = match problems {
        0 => "Everything works".into(),
        1 => "1 thing to fix".into(),
        n => format!("{n} things to fix"),
    };
    (words, problems == 0)
}

/// Remembers what is on screen, so the window is only touched on a change.
#[derive(Default)]
pub struct Shown(Option<Vec<Controller>>);

impl Shown {
    /// True if these controllers are not on screen yet.
    pub fn update(&mut self, controllers: &[Controller]) -> bool {
        if self.0.as_deref() == Some(controllers) {
            return false;
        }
        self.0 = Some(controllers.to_vec());
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pad(battery_level: BatteryLevel, charging: Charging) -> Controller {
        Controller {
            name: "gip0.0".into(),
            kind: controla_core::Kind::Standard,
            model: "Pad".into(),
            link: Link::Dongle,
            recognized: true,
            battery_percent: None,
            battery_level,
            charging,
            firmware: "1.2".into(),
        }
    }

    #[test]
    fn battery_lines_and_word() {
        for (level, lines, word) in [
            (BatteryLevel::Low, 1, "Low"),
            (BatteryLevel::Ok, 3, "OK"),
            (BatteryLevel::High, 4, "High"),
            (BatteryLevel::Full, 5, "Full"),
            (BatteryLevel::Unknown, 0, "Unknown"),
        ] {
            let c = card(&pad(level, Charging::No));
            assert_eq!((c.lines, c.level), (lines, word));
        }
    }

    #[test]
    fn only_charging_yes_animates() {
        for state in [Charging::No, Charging::NotReported] {
            let c = card(&pad(BatteryLevel::Low, state));
            assert!(!c.charging);
            assert!(!animating(&[c]));
        }
        let c = card(&pad(BatteryLevel::Low, Charging::Yes));
        // 1 line, then 2, 3, 4, 5.
        assert_eq!((c.charging, c.frames), (true, 5));
        assert!(animating(&[c]));
        // No empty lines left to fill.
        let full = card(&pad(BatteryLevel::Full, Charging::Yes));
        assert!(full.charging);
        assert!(!animating(&[full]));
        // Less motion: it stands still, whatever it shows.
        assert!(battery_moves(true, false));
        assert!(!battery_moves(true, true) && !battery_moves(false, false));
    }

    #[test]
    fn problems_first() {
        let check = |status, reason: &str, fix: Option<&str>| Check {
            id: "x",
            status,
            reason: reason.into(),
            fix: fix.map(String::from),
            before: None,
            after: None,
            setup: None,
        };
        let rows = rows(&[
            check(Status::Ok, "a", None),
            check(Status::Skip, "b", None),
            check(Status::Warn, "c", Some("do c")),
            check(Status::Fail, "d", Some("do d")),
            check(Status::Fail, "e", None),
        ]);
        let seen: Vec<_> = rows
            .iter()
            .map(|r| (r.word, r.reason.as_str(), r.fix.as_str()))
            .collect();
        assert_eq!(
            seen,
            [
                ("FAIL", "d", "do d"),
                ("FAIL", "e", ""),
                ("WARN", "c", "do c"),
                ("SKIP", "b", ""),
                ("OK", "a", ""),
            ]
        );
    }

    #[test]
    fn notes_stay_apart_from_the_command() {
        let check = Check {
            id: "driver",
            status: Status::Fail,
            reason: "why".into(),
            fix: Some("sudo pacman -U a b".into()),
            before: Some("first\nsecond".into()),
            after: Some("Then restart.".into()),
            setup: None,
        };
        let row = &rows(&[check])[0];
        assert_eq!(row.fix, "sudo pacman -U a b");
        assert_eq!(row.before, "first\nsecond");
        assert_eq!(row.after, "Then restart.");
    }

    fn driver(setup: Option<Setup>, fix: Option<&str>) -> Check {
        Check {
            id: "driver",
            status: Status::Warn,
            reason: "The Controla-X driver was updated. Restart to use the new version.".into(),
            fix: fix.map(String::from),
            before: Some("first".into()),
            after: Some("Then restart.".into()),
            setup,
        }
    }

    #[test]
    fn the_first_screen_for_each_state() {
        let other = Check {
            id: "headers",
            ..driver(None, Some("sudo pacman -S x"))
        };
        let command = "sudo pacman -U /a && yay -S b";
        let install = [other.clone(), driver(Some(Setup::Install), Some(command))];
        let f = first(&install, false, false).unwrap();
        assert_eq!(
            (f.setup, f.title, f.text.as_str()),
            (Setup::Install, INSTALL_TITLE, INSTALL_TEXT)
        );
        assert_eq!(
            (f.before.as_str(), f.command.as_str(), f.after.as_str()),
            ("first", command, "Then restart.")
        );
        let repair = [driver(Some(Setup::Repair), Some("sudo dkms autoinstall"))];
        let f = first(&repair, false, false).unwrap();
        assert_eq!((f.title, f.text.as_str()), (REPAIR_TITLE, REPAIR_TEXT));
        assert_eq!(f.command, "sudo dkms autoinstall");
        let restart = [driver(Some(Setup::Restart), None)];
        let f = first(&restart, false, false).unwrap();
        assert_eq!(f.title, RESTART_TITLE);
        assert_eq!(f.text, restart[0].reason);
        assert!(f.command.is_empty() && f.before.is_empty() && f.after.is_empty());
        // A controller listed, the demo, nothing to set up: none.
        for checks in [&install[..], &repair, &restart] {
            assert!(first(checks, true, false).is_none());
            assert!(first(checks, false, true).is_none());
        }
        assert!(first(&[driver(None, Some("words"))], false, false).is_none());
        assert!(first(&[other], false, false).is_none());
        assert!(first(&[], false, false).is_none());
        // No command, no install screen.
        assert!(first(&[driver(Some(Setup::Install), None)], false, false).is_none());
    }

    #[test]
    fn only_commands_get_copy() {
        let mut c = driver(None, Some("sudo pacman -U a"));
        assert!(rows(std::slice::from_ref(&c))[0].command);
        c.fix = Some("Install the kernel headers first".into());
        assert!(!rows(&[c])[0].command);
    }

    #[test]
    fn counts_problems() {
        let check = |status| Check {
            id: "x",
            status,
            reason: String::new(),
            fix: None,
            before: None,
            after: None,
            setup: None,
        };
        let ok = [check(Status::Ok), check(Status::Skip)];
        assert_eq!(health(&ok), ("Everything works".into(), true));
        let one = [check(Status::Warn)];
        assert_eq!(health(&one), ("1 thing to fix".into(), false));
        let two = [check(Status::Warn), check(Status::Fail), check(Status::Ok)];
        assert_eq!(health(&two), ("2 things to fix".into(), false));
    }

    #[test]
    fn updates_only_on_change() {
        let mut shown = Shown::default();
        // The first reading counts, even when it is empty.
        assert!(shown.update(&[]));
        assert!(!shown.update(&[]));
        let ok = [pad(BatteryLevel::Ok, Charging::No)];
        assert!(shown.update(&ok));
        assert!(!shown.update(&ok));
        assert!(shown.update(&[pad(BatteryLevel::Low, Charging::No)]));
    }

    #[test]
    fn tab_names_are_short() {
        let mut c = pad(BatteryLevel::Ok, Charging::No);
        c.model = "Microsoft Xbox Controller".into();
        c.kind = Kind::Standard;
        assert_eq!(short_name(&c), "Xbox Controller");
        c.kind = Kind::Elite2;
        assert_eq!(short_name(&c), "Elite Series 2");
    }

    #[test]
    fn bluetooth_says_so() {
        let mut c = pad(BatteryLevel::High, Charging::No);
        assert_eq!(tab_status(&c, &card(&c)), "High");
        assert_eq!(bluetooth_line(&c), None);
        c.link = Link::Bluetooth;
        assert_eq!(tab_status(&c, &card(&c)), "High, Bluetooth");
        assert_eq!(bluetooth_line(&c), Some(BLUETOOTH));
        c.recognized = false;
        c.battery_level = BatteryLevel::Unknown;
        assert_eq!(tab_status(&c, &card(&c)), "Battery unknown, Bluetooth");
        assert_eq!(bluetooth_line(&c), Some(NOT_RECOGNIZED));
        c.charging = Charging::Yes;
        c.battery_level = BatteryLevel::Low;
        assert_eq!(tab_status(&c, &card(&c)), "Low, charging, Bluetooth");
        c.charging = Charging::NotReported;
        c.battery_percent = Some(95);
        c.battery_level = crate::battery::level(95);
        assert_eq!(tab_status(&c, &card(&c)), "95 %, Bluetooth");
        assert_eq!(card(&c).lines, 5);
        c.battery_percent = Some(12);
        c.battery_level = crate::battery::level(12);
        assert_eq!(tab_status(&c, &card(&c)), "12 %, Bluetooth");
        assert_eq!(card(&c).lines, 1);
        c.charging = Charging::Yes;
        assert_eq!(tab_status(&c, &card(&c)), "12 %, charging, Bluetooth");
    }

    #[test]
    fn bluetooth_holds_back_only_an_elite_or_an_unknown_model() {
        let mut c = pad(BatteryLevel::High, Charging::No);
        assert_eq!(bluetooth_pc_line(&c), None);
        c.link = Link::Bluetooth;
        assert_eq!(bluetooth_pc_line(&c), None);
        c.kind = Kind::Elite2;
        assert_eq!(bluetooth_pc_line(&c), Some(BLUETOOTH));
        for kind in [Kind::Elite2, Kind::Standard] {
            c.kind = kind;
            c.recognized = false;
            assert_eq!(bluetooth_pc_line(&c), Some(NOT_RECOGNIZED));
        }
        c.link = Link::Dongle;
        assert_eq!(bluetooth_pc_line(&c), None);
    }
}
