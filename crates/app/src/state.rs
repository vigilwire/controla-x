//! What the user has selected and changed. Plain Rust, no Slint types.
//! Everything lives in memory; nothing here writes anywhere.

use std::collections::BTreeMap;

pub const LEFT: [&str; 8] = ["LT", "LB", "View", "LS", "Up", "Left", "Right", "Down"];
pub const RIGHT: [&str; 8] = ["RT", "RB", "Menu", "RS", "Y", "X", "B", "A"];
/// Seen from behind, the right paddles are on the left.
pub const PADDLES_LEFT: [&str; 2] = ["P1", "P2"];
pub const PADDLES_RIGHT: [&str; 2] = ["P3", "P4"];
/// What a button can be set to send.
pub const TARGETS: [&str; 13] = [
    "A", "B", "X", "Y", "LB", "RB", "LS", "RS", "Up", "Down", "Left", "Right", "None",
];
/// Light colors: word and RGB.
pub const COLORS: [(&str, u32); 6] = [
    ("White", 0xffffff),
    ("Amber", 0xffc44d),
    ("Blue", 0x5aa9ff),
    ("Green", 0x58dd72),
    ("Red", 0xff6b60),
    ("Violet", 0xb79bff),
];

/// Stick presets: word and speed.
pub const CURVES: [(&str, u8); 3] = [("Precise", 25), ("Standard", 50), ("Quick", 75)];

/// The response curve as a path on a 220 by 220 square, output upward.
pub fn curve_path(curve: u8, dead: u8) -> String {
    let dead = f32::from(dead) / 100.0;
    let power = 4f32.powf(0.5 - f32::from(curve) / 100.0);
    let mut path = String::new();
    for i in 0..=40u8 {
        let x = f32::from(i) / 40.0;
        let travel = ((x - dead) / (1.0 - dead)).max(0.0);
        let command = if i == 0 { 'M' } else { 'L' };
        let y = 220.0 - 220.0 * travel.powf(power);
        path.push_str(&format!("{command}{:.1} {y:.1}", x * 220.0));
    }
    path
}

/// The long name of a part.
pub fn name(key: &str) -> &'static str {
    match key {
        "LT" => "Left trigger",
        "LB" => "Left bumper",
        "View" => "View",
        "LS" => "Left stick press",
        "Up" => "D-pad up",
        "Left" => "D-pad left",
        "Right" => "D-pad right",
        "Down" => "D-pad down",
        "RT" => "Right trigger",
        "RB" => "Right bumper",
        "Menu" => "Menu",
        "Y" => "Y",
        "X" => "X",
        "B" => "B",
        "A" => "A",
        "RS" => "Right stick press",
        "Share" => "Share",
        "P1" => "Upper right paddle",
        "P2" => "Lower right paddle",
        "P3" => "Upper left paddle",
        "P4" => "Lower left paddle",
        "Guide" => "Guide",
        "None" => "Nothing",
        _ => "",
    }
}

fn key(name: &str) -> Option<&'static str> {
    crate::pack::PARTS
        .into_iter()
        .chain(["None"])
        .find(|k| *k == name)
}

/// What a part sends on an untouched controller.
pub fn default_for(part: &str) -> &'static str {
    match part {
        "P1" => "A",
        "P2" => "B",
        "P3" => "X",
        "P4" => "Y",
        other => key(other).unwrap_or("None"),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub name: &'static str,
    /// Only parts that differ from the default.
    map: BTreeMap<&'static str, &'static str>,
    pub curve: u8,
    pub dead: u8,
    pub lt: u8,
    pub rt: u8,
    /// Left grip, right grip, left trigger, right trigger.
    pub vib: [u8; 4],
    /// Index into [`COLORS`].
    pub color: usize,
    pub bright: u8,
}

impl Profile {
    pub fn new(name: &'static str, map: &[(&'static str, &'static str)], color: usize) -> Self {
        Profile {
            name,
            map: map.iter().copied().collect(),
            curve: 50,
            dead: 4,
            lt: 100,
            rt: 100,
            vib: [100, 100, 60, 60],
            color,
            bright: 80,
        }
    }

    pub fn sends(&self, part: &str) -> &'static str {
        match self.map.get(part) {
            Some(target) => target,
            None => default_for(part),
        }
    }

    pub fn changed(&self, part: &str) -> bool {
        self.sends(part) != default_for(part)
    }

    fn map_to(&mut self, part: &'static str, target: &'static str) {
        if target == default_for(part) {
            self.map.remove(part);
        } else {
            self.map.insert(part, target);
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pad {
    /// Stays the same while the controller is connected.
    pub id: String,
    pub elite: bool,
    /// The demo's made-up profiles. Empty for a real controller, so that
    /// nothing about it can be changed.
    pub profiles: Vec<Profile>,
}

/// Stands for "no profile" on a real Elite, whose profile button also leads to
/// a place without any light. Comes after its three profiles.
pub const NO_PROFILE: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Buttons,
    Sticks,
    Triggers,
    Light,
    Test,
}

pub const MODES: [(Mode, &str); 5] = [
    (Mode::Buttons, "Buttons"),
    (Mode::Sticks, "Sticks"),
    (Mode::Triggers, "Triggers"),
    (Mode::Light, "Light and vibration"),
    (Mode::Test, "Test"),
];

/// A slider of the current profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Curve,
    Dead,
    Lt,
    Rt,
    Bright,
    Vib(usize),
}

impl Setting {
    pub fn range(self) -> (u8, u8) {
        match self {
            Setting::Dead => (0, 30),
            Setting::Lt | Setting::Rt => (10, 100),
            _ => (0, 100),
        }
    }

    pub fn get(self, profile: &Profile) -> u8 {
        match self {
            Setting::Curve => profile.curve,
            Setting::Dead => profile.dead,
            Setting::Lt => profile.lt,
            Setting::Rt => profile.rt,
            Setting::Bright => profile.bright,
            Setting::Vib(i) => profile.vib[i],
        }
    }
}

#[derive(Debug)]
pub struct State {
    pads: Vec<Pad>,
    /// The pads as they are "on the controller".
    saved: Vec<Pad>,
    pub pad: usize,
    pub slot: usize,
    pub mode: Mode,
    pub selected: &'static str,
    /// Showing the paddles.
    pub back: bool,
}

impl State {
    /// Starts on the first controller, its second profile if it has one.
    pub fn new(pads: Vec<Pad>) -> Self {
        let slot = pads
            .first()
            .map_or(0, |p| usize::from(p.profiles.len() > 1));
        State {
            saved: pads.clone(),
            pads,
            pad: 0,
            slot,
            mode: Mode::Buttons,
            selected: "A",
            back: false,
        }
    }

    pub fn pads(&self) -> &[Pad] {
        &self.pads
    }

    pub fn current(&self) -> Option<&Pad> {
        self.pads.get(self.pad)
    }

    pub fn profile(&self) -> Option<&Profile> {
        self.current()?.profiles.get(self.slot)
    }

    fn profile_mut(&mut self) -> Option<&mut Profile> {
        self.pads.get_mut(self.pad)?.profiles.get_mut(self.slot)
    }

    fn start_over(&mut self) {
        self.slot = 0;
        self.back = false;
        self.selected = "A";
    }

    pub fn select_pad(&mut self, pad: usize) {
        if pad < self.pads.len() && pad != self.pad {
            self.pad = pad;
            self.start_over();
        }
    }

    pub fn select_slot(&mut self, slot: usize) {
        // A real Elite has no profiles here, but three and "no profile" to
        // look at.
        let count = |p: &Pad| match p.profiles.len() {
            0 if p.elite => NO_PROFILE + 1,
            n => n,
        };
        if self.current().is_some_and(|p| slot < count(p)) {
            self.slot = slot;
        }
    }

    /// The Test and Sticks pages always show the front.
    pub fn shows_back(&self) -> bool {
        self.back && !matches!(self.mode, Mode::Test | Mode::Sticks)
    }

    /// From the picture or a list: always leads to the Buttons page.
    pub fn select_part(&mut self, part: &str) {
        if let Some(part) = key(part).filter(|p| *p != "None") {
            self.selected = part;
            self.mode = Mode::Buttons;
            // The side follows the part: the Test page may have covered the back.
            self.back = PADDLES_LEFT.contains(&part) || PADDLES_RIGHT.contains(&part);
        }
    }

    /// Between the front and the paddles; only the Elite has them.
    pub fn flip(&mut self) {
        if self.current().is_some_and(|p| p.elite) {
            self.back = !self.back;
            self.select_part(if self.back { "P1" } else { "A" });
        }
    }

    /// False for parts the controller always sends as themselves.
    pub fn remappable(part: &str) -> bool {
        !["LT", "RT", "View", "Menu", "Share"].contains(&part)
    }

    pub fn map_selected(&mut self, target: &str) {
        let part = self.selected;
        let target = TARGETS.into_iter().find(|t| *t == target);
        if let (Some(target), true) = (target, Self::remappable(part)) {
            if let Some(profile) = self.profile_mut() {
                profile.map_to(part, target);
            }
        }
    }

    pub fn set(&mut self, setting: Setting, value: i32) {
        let (low, high) = setting.range();
        let value = value.clamp(low.into(), high.into()) as u8;
        if let Some(profile) = self.profile_mut() {
            let field = match setting {
                Setting::Curve => &mut profile.curve,
                Setting::Dead => &mut profile.dead,
                Setting::Lt => &mut profile.lt,
                Setting::Rt => &mut profile.rt,
                Setting::Bright => &mut profile.bright,
                Setting::Vib(i) => &mut profile.vib[i],
            };
            *field = value;
        }
    }

    pub fn set_color(&mut self, color: usize) {
        if let (true, Some(profile)) = (color < COLORS.len(), self.profile_mut()) {
            profile.color = color;
        }
    }

    /// Name of a profile with unsaved changes, the shown one first.
    pub fn unsaved(&self) -> Option<&'static str> {
        if self.pads == self.saved {
            return None;
        }
        let differs = |pad: usize, slot: usize| {
            self.pads[pad].profiles.get(slot) != self.saved[pad].profiles.get(slot)
        };
        if differs(self.pad, self.slot) {
            return Some(self.pads[self.pad].profiles[self.slot].name);
        }
        self.pads.iter().enumerate().find_map(|(p, pad)| {
            (0..pad.profiles.len())
                .find(|&s| differs(p, s))
                .map(|s| pad.profiles[s].name)
        })
    }

    pub fn undo(&mut self) {
        self.pads.clone_from(&self.saved);
    }

    /// New list of connected controllers. The selection follows its id.
    pub fn set_pads(&mut self, pads: Vec<Pad>) {
        let id = self.current().map(|p| p.id.clone());
        let found = pads.iter().position(|p| Some(&p.id) == id.as_ref());
        let was_elite = self.current().is_some_and(|p| p.elite);
        self.saved.clone_from(&pads);
        self.pads = pads;
        match found {
            Some(pad) if self.pads[pad].elite == was_elite => self.pad = pad,
            _ => {
                self.pad = found.unwrap_or(0);
                self.start_over();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pads() -> Vec<Pad> {
        vec![
            Pad {
                id: "one".into(),
                elite: true,
                profiles: vec![
                    Profile::new("Racing", &[], 0),
                    Profile::new("Souls", &[("P1", "B"), ("LS", "RS")], 1),
                ],
            },
            Pad {
                id: "two".into(),
                elite: false,
                profiles: vec![Profile::new("Standard", &[], 0)],
            },
        ]
    }

    fn unreadable(id: &str, elite: bool) -> Pad {
        Pad {
            id: id.into(),
            elite,
            profiles: Vec::new(),
        }
    }

    #[test]
    fn the_test_page_shows_the_front() {
        let mut s = State::new(pads());
        s.flip();
        assert!(s.shows_back());
        s.mode = Mode::Test;
        assert!(!s.shows_back() && s.back);
        // A click on the front leaves the Test page on the front.
        s.select_part("A");
        assert_eq!((s.back, s.mode, s.selected), (false, Mode::Buttons, "A"));
    }

    #[test]
    fn curve_ends_and_middle() {
        let standard = curve_path(50, 0);
        assert!(standard.starts_with("M0.0 220.0"));
        assert!(standard.contains("L110.0 110.0"));
        assert!(standard.ends_with("L220.0 0.0"));
        // Small moves are ignored.
        assert!(curve_path(50, 10).contains("L22.0 220.0"));
        // Quick is above the straight line, precise below.
        assert!(curve_path(100, 0).contains("L110.0 64.4"));
        assert!(curve_path(0, 0).contains("L110.0 165.0"));
    }

    #[test]
    fn starts_on_the_second_profile() {
        let s = State::new(pads());
        assert_eq!((s.pad, s.slot, s.selected, s.back), (0, 1, "A", false));
        assert_eq!(s.profile().unwrap().name, "Souls");
        assert_eq!(s.unsaved(), None);
    }

    #[test]
    fn changed_means_not_the_default() {
        let s = State::new(pads());
        let souls = s.profile().unwrap();
        assert_eq!((souls.sends("P1"), souls.changed("P1")), ("B", true));
        assert_eq!((souls.sends("P2"), souls.changed("P2")), ("B", false));
        assert_eq!((souls.sends("A"), souls.changed("A")), ("A", false));
    }

    #[test]
    fn select_change_and_undo() {
        let mut s = State::new(pads());
        s.mode = Mode::Sticks;
        s.select_part("Y");
        assert_eq!((s.selected, s.mode), ("Y", Mode::Buttons));
        s.select_part("junk");
        s.select_part("None");
        assert_eq!(s.selected, "Y");
        s.map_selected("None");
        assert_eq!(s.profile().unwrap().sends("Y"), "None");
        assert_eq!(s.unsaved(), Some("Souls"));
        // Back to what it was: no longer a change.
        s.map_selected("Y");
        assert_eq!(s.unsaved(), None);
        s.map_selected("A");
        s.undo();
        assert_eq!(s.profile().unwrap().sends("Y"), "Y");
        assert_eq!(s.unsaved(), None);
    }

    #[test]
    fn fixed_buttons_stay() {
        let mut s = State::new(pads());
        for part in ["LT", "RT", "View", "Menu", "Share"] {
            s.select_part(part);
            s.map_selected("A");
        }
        assert_eq!(s.unsaved(), None);
    }

    #[test]
    fn sliders_and_color() {
        let mut s = State::new(pads());
        s.set(Setting::Dead, 99);
        s.set(Setting::Lt, -1);
        s.set(Setting::Vib(3), 10);
        s.set_color(4);
        s.set_color(99);
        let p = s.profile().unwrap();
        assert_eq!((p.dead, p.lt, p.vib[3], p.color), (30, 10, 10, 4));
    }

    #[test]
    fn profiles_and_controllers_switch() {
        let mut s = State::new(pads());
        s.set(Setting::Curve, 75);
        s.select_slot(0);
        assert_eq!(s.profile().unwrap().curve, 50);
        // The change sits in the profile that is not shown.
        assert_eq!(s.unsaved(), Some("Souls"));
        s.select_slot(9);
        assert_eq!(s.slot, 0);
        s.select_slot(1);
        s.flip();
        assert_eq!((s.back, s.selected), (true, "P1"));
        s.select_pad(1);
        assert_eq!((s.pad, s.slot, s.back, s.selected), (1, 0, false, "A"));
        s.flip();
        assert!(!s.back, "no paddles without an Elite");
        s.select_pad(7);
        assert_eq!(s.pad, 1);
    }

    #[test]
    fn unreadable_controllers_have_no_settings() {
        let mut s = State::new(vec![unreadable("gip0.0", true)]);
        assert!(s.profile().is_none());
        s.map_selected("B");
        s.set(Setting::Curve, 1);
        s.set_color(1);
        assert_eq!(s.unsaved(), None);
    }

    #[test]
    fn selection_follows_the_controller() {
        let (a, b) = (unreadable("a", false), unreadable("b", true));
        let mut s = State::new(vec![a.clone(), b.clone()]);
        s.select_pad(1);
        s.flip();
        s.set_pads(vec![b.clone()]);
        assert_eq!((s.pad, s.back), (0, true));
        s.set_pads(vec![a]);
        assert_eq!((s.pad, s.back, s.selected), (0, false, "A"));
        s.set_pads(Vec::new());
        assert!(s.current().is_none());
        s.set_pads(vec![b]);
        assert!(s.current().is_some());
    }
}
