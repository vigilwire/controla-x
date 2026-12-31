//! The profiles of real controllers: which were read, what the user changed in
//! them, and how their values are worded. No Slint types; reading and saving
//! happen elsewhere.

use crate::save::Report;
use crate::state::NO_PROFILE;
use controla_core::profile::{Button, Curve, Input, LightColor, Motor, Paddle, Profile};
use controla_core::stored::{Profiles, Stored};
use controla_core::write::{self, Edit, Part, Value};
use std::collections::BTreeMap;

/// Which stored paddle each paddle of the picture is: the inner ones are the
/// upper ones. All four were confirmed by hand on a real controller.
const PADDLE_TABLE: [(&str, Paddle); 4] = [
    ("P1", Paddle::RightInner),
    ("P2", Paddle::RightOuter),
    ("P3", Paddle::LeftInner),
    ("P4", Paddle::LeftOuter),
];

/// Remappable controls, and what each one sends on its own.
const BUTTON_TABLE: [(&str, Input, Button); 12] = [
    ("A", Input::A, Button::A),
    ("B", Input::B, Button::B),
    ("X", Input::X, Button::X),
    ("Y", Input::Y, Button::Y),
    ("Up", Input::Up, Button::Up),
    ("Down", Input::Down, Button::Down),
    ("Left", Input::Left, Button::Left),
    ("Right", Input::Right, Button::Right),
    ("LB", Input::LeftBumper, Button::LeftBumper),
    ("RB", Input::RightBumper, Button::RightBumper),
    ("LS", Input::LeftStickPress, Button::LeftStickPress),
    ("RS", Input::RightStickPress, Button::RightStickPress),
];

/// Names of the settings that are not a part of the picture.
const SETTING_TABLE: [(&str, Part); 7] = [
    ("Bright", Part::Brightness),
    ("Color", Part::Color),
    ("VibL", Part::Vibration(Motor::LeftGrip)),
    ("VibR", Part::Vibration(Motor::RightGrip)),
    ("VibLT", Part::Vibration(Motor::LeftTrigger)),
    ("VibRT", Part::Vibration(Motor::RightTrigger)),
    ("Range", Part::TriggerRange),
];

/// Sliders of the light page: name and label. The three colors are parts of
/// one setting, "Color".
pub const LIGHT_SLIDERS: [(&str, &str); 8] = [
    ("Bright", "Brightness"),
    ("Red", "Red"),
    ("Green", "Green"),
    ("Blue", "Blue"),
    ("VibL", "Left grip"),
    ("VibR", "Right grip"),
    ("VibLT", "Left trigger"),
    ("VibRT", "Right trigger"),
];
pub const TRIGGER_SLIDERS: [(&str, &str); 1] = [("Range", "Both triggers")];

/// Full colors, as a small lamp shows pale ones as white.
pub const COLORS: [(&str, u32); 8] = [
    ("White", 0xffffff),
    ("Red", 0xff0000),
    ("Orange", 0xff6000),
    ("Yellow", 0xffd000),
    ("Green", 0x00ff00),
    ("Cyan", 0x00ffff),
    ("Blue", 0x0040ff),
    ("Violet", 0x9000ff),
];

pub const NOT_UNDERSTOOD: &str =
    "The app does not understand this profile's setting, so it can't change it.";

fn word(button: Button) -> String {
    let word = match button {
        Button::Nothing => "Nothing",
        Button::A => "A",
        Button::B => "B",
        Button::X => "X",
        Button::Y => "Y",
        Button::Up => "Up",
        Button::Down => "Down",
        Button::Left => "Left",
        Button::Right => "Right",
        Button::LeftBumper => "LB",
        Button::RightBumper => "RB",
        Button::LeftStickPress => "LS",
        Button::RightStickPress => "RS",
        Button::Unknown(code) => return format!("Unknown (0x{code:02x})"),
    };
    word.into()
}

/// What a part is set to, and whether that differs from its own function.
/// `None` for parts the pages do not describe. A paddle has no function of
/// its own, so it never counts as changed.
pub fn setting(profile: &Profile, part: &str) -> Option<(String, bool)> {
    if let Some(&(_, paddle)) = PADDLE_TABLE.iter().find(|p| p.0 == part) {
        return Some((word(profile.paddle(paddle)), false));
    }
    let &(_, input, own) = BUTTON_TABLE.iter().find(|b| b.0 == part)?;
    let button = profile.button(input);
    Some((word(button), button != own))
}

/// The part of the controller a name of the picture stands for, and that name
/// itself. `None` if it cannot be changed.
fn part_of(name: &str) -> Option<(&'static str, Part)> {
    let paddle = PADDLE_TABLE.iter().find(|p| p.0 == name);
    let button = BUTTON_TABLE.iter().find(|b| b.0 == name);
    let setting = SETTING_TABLE.iter().find(|s| s.0 == name);
    paddle
        .map(|&(name, paddle)| (name, Part::Paddle(paddle)))
        .or(button.map(|&(name, input, _)| (name, Part::Button(input))))
        .or(setting.copied())
}

/// The setting a slider belongs to, and which of the three colors it is.
fn slider(name: &str) -> (&str, Option<usize>) {
    match ["Red", "Green", "Blue"].iter().position(|n| *n == name) {
        Some(i) => ("Color", Some(i)),
        None => (name, None),
    }
}

/// Whether the app understands what this profile holds for a name.
pub fn understood(profile: &Profile, name: &str) -> bool {
    part_of(slider(name).0).is_some_and(|(_, part)| write::editable(profile, part))
}

/// The stored light color. The default one shows as white.
pub fn light(profile: &Profile) -> Option<[u8; 3]> {
    match profile.color() {
        LightColor::Default => Some([255; 3]),
        LightColor::Custom(rgb) => Some(rgb),
        LightColor::Unknown(_) => None,
    }
}

/// Where a slider stands, in percent.
pub fn level(profile: &Profile, name: &str) -> Option<u8> {
    let (name, color) = slider(name);
    if let Some(i) = color {
        return Some(((u32::from(light(profile)?[i]) * 100 + 127) / 255) as u8);
    }
    match write::get(profile, part_of(name)?.1)? {
        Value::Percent(percent) => Some(percent),
        _ => None,
    }
}

pub fn changeable(name: &str) -> bool {
    part_of(name).is_some()
}

/// A choice on screen as a stored button.
fn target(id: &str) -> Option<Button> {
    if id == "None" {
        return Some(Button::Nothing);
    }
    BUTTON_TABLE.iter().find(|b| b.0 == id).map(|b| b.2)
}

/// Whether a part sends what this choice stands for.
pub fn sends(profile: &Profile, part: &str, id: &str) -> bool {
    part_of(part)
        .is_some_and(|(_, part)| target(id).map(Value::Button) == write::get(profile, part))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Graph {
    pub label: &'static str,
    /// Paths on a 255 by 255 square, output upward.
    pub line: String,
    pub marks: String,
}

fn graph(label: &'static str, curve: Curve) -> Graph {
    let mut line = String::new();
    let mut marks = String::new();
    for (i, (x, y)) in curve.into_iter().enumerate() {
        let (x, y) = (i32::from(x), 255 - i32::from(y));
        let command = if i == 0 { 'M' } else { 'L' };
        line.push_str(&format!("{command}{x} {y}"));
        marks.push_str(&format!("M{} {y}a6 6 0 1 0 12 0a6 6 0 1 0 -12 0Z", x - 6));
    }
    Graph { label, line, marks }
}

/// The stored stick points: one graph if all four are the same.
pub fn graphs(profile: &Profile) -> Vec<Graph> {
    let curves = profile.curves();
    if curves.iter().all(|c| *c == curves[0]) {
        return vec![graph("Both sticks, X and Y", curves[0])];
    }
    [
        "Left stick X",
        "Left stick Y",
        "Right stick X",
        "Right stick Y",
    ]
    .into_iter()
    .zip(curves)
    .map(|(label, curve)| graph(label, curve))
    .collect()
}

/// What tells one connected controller from the next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub id: String,
    pub elite: bool,
    pub connection: String,
}

#[derive(Debug)]
pub enum Progress {
    Queued,
    /// The ticket of the running read.
    Running(u64),
    Done(Stored),
}

#[derive(Debug)]
pub struct Entry {
    identity: Identity,
    pub progress: Progress,
    /// The profile the window followed last; `None` before the first time.
    opened: Option<Option<usize>>,
    /// What the last backup did.
    pub note: String,
    /// Changes not on the controller yet, by profile and part.
    edits: BTreeMap<(usize, &'static str), Value>,
    /// A save is running, and the ticket of the last one.
    pub saving: bool,
    saved_by: u64,
    /// How the last save ended.
    pub outcome: String,
}

impl Entry {
    fn new(identity: Identity) -> Self {
        let progress = if identity.elite {
            Progress::Queued
        } else {
            Progress::Done(Stored::NotSupported)
        };
        Entry {
            identity,
            progress,
            opened: None,
            note: String::new(),
            edits: BTreeMap::new(),
            saving: false,
            saved_by: 0,
            outcome: String::new(),
        }
    }

    /// The stored profiles with the user's changes in them.
    pub fn shown(&self) -> Option<Profiles> {
        Some(write::edited(self.profiles()?, &self.edits()))
    }

    /// The changes, each with what is stored now.
    pub fn edits(&self) -> Vec<Edit> {
        let Some(profiles) = self.profiles() else {
            return Vec::new();
        };
        self.edits
            .iter()
            .filter_map(|(&(slot, name), &to)| {
                let (_, part) = part_of(name)?;
                let from = write::get(&profiles.slots.get(slot)?.profile, part)?;
                Some(Edit {
                    slot,
                    part,
                    from,
                    to,
                })
            })
            .collect()
    }

    /// What the controller holds for a changed part.
    pub fn before(&self, slot: usize, name: &str) -> Option<String> {
        let edit = self.edits.keys().find(|k| **k == (slot, name))?;
        let profile = &self.profiles()?.slots.get(edit.0)?.profile;
        setting(profile, name).map(|s| s.0)
    }

    pub fn choose(&mut self, slot: usize, name: &str, id: &str) {
        if let Some(button) = target(id) {
            self.put(slot, name, Value::Button(button));
        }
    }

    pub fn paint(&mut self, slot: usize, rgb: [u8; 3]) {
        self.put(slot, "Color", Value::Color(LightColor::Custom(rgb)));
    }

    /// Moves a slider to a percentage.
    pub fn slide(&mut self, slot: usize, name: &str, percent: i32) {
        let percent = percent.clamp(0, 100) as u8;
        let (name, color) = slider(name);
        let Some(i) = color else {
            let lowest = if name == "Range" { 1 } else { 0 };
            self.put(slot, name, Value::Percent(percent.max(lowest)));
            return;
        };
        let shown = self.shown();
        let layers = shown.as_ref().and_then(|p| p.slots.get(slot));
        if let Some(mut rgb) = layers.and_then(|l| light(&l.profile)) {
            rgb[i] = ((u32::from(percent) * 255 + 50) / 100) as u8;
            self.paint(slot, rgb);
        }
    }

    fn put(&mut self, slot: usize, name: &str, value: Value) {
        let Some((name, _)) = part_of(name) else {
            return;
        };
        if self.saving || self.profiles().is_none_or(|p| slot >= p.slots.len()) {
            return;
        }
        self.edits.insert((slot, name), value);
        self.settle();
    }

    /// Puts the settings of a backup in place of the unsaved changes. Nothing
    /// is written before the user saves.
    pub fn restore(&mut self, old: &Profiles) {
        let Some(now) = self.profiles().filter(|_| !self.saving) else {
            return;
        };
        let (edits, whole) = write::restore(now, old);
        let names = SETTING_TABLE.iter().map(|s| s.0);
        let names = names.chain(PADDLE_TABLE.iter().map(|p| p.0));
        let names: Vec<_> = names
            .chain(BUTTON_TABLE.iter().map(|b| b.0))
            .filter_map(part_of)
            .collect();
        self.edits = edits
            .iter()
            .filter_map(|edit| {
                let name = names.iter().find(|n| n.1 == edit.part)?.0;
                Some(((edit.slot, name), edit.to))
            })
            .collect();
        self.outcome.clear();
        self.note = match (edits.is_empty(), whole) {
            (true, true) => "The controller already holds everything in this backup.",
            (false, true) => "The backup is loaded. Look at the profiles, then save.",
            (true, false) => "This backup differs only in settings the app can't change yet.",
            (false, false) => {
                "The backup is loaded, apart from settings the app can't change yet. \
                 Look at the profiles, then save."
            }
        }
        .into();
    }

    pub fn undo(&mut self) {
        if !self.saving {
            self.edits.clear();
        }
    }

    /// Forgets changes that the controller holds already, or that no longer
    /// fit what was read.
    fn settle(&mut self) {
        let Progress::Done(Stored::Read(profiles)) = &self.progress else {
            return;
        };
        self.edits.retain(|(slot, name), to| {
            let stored = part_of(name)
                .zip(profiles.slots.get(*slot))
                .and_then(|((_, part), layers)| write::get(&layers.profile, part));
            stored.is_some_and(|from| from != *to)
        });
    }

    /// The line of the save bar; empty when there is nothing to say.
    pub fn save_text(&self) -> String {
        if self.saving {
            return "Enter your password in the window that opens. The changes are then \
                    saved and checked."
                .into();
        }
        let edits = self.edits();
        let mut places = Vec::new();
        for slot in 0..3 {
            match edits.iter().filter(|e| e.slot == slot).count() {
                0 => {}
                1 => places.push(format!("1 change in Profile {}", slot + 1)),
                n => places.push(format!("{n} changes in Profile {}", slot + 1)),
            }
        }
        let mut text = self.outcome.clone();
        if !places.is_empty() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&format!("Not saved yet: {}.", places.join(", ")));
        }
        text
    }

    pub fn profiles(&self) -> Option<&Profiles> {
        match &self.progress {
            Progress::Done(Stored::Read(profiles)) => Some(profiles),
            _ => None,
        }
    }

    /// Why there are no profiles to show; `None` when there are.
    pub fn status(&self) -> Option<String> {
        let words = match &self.progress {
            _ if !self.identity.elite => {
                "This controller has no stored profiles the app can read.".into()
            }
            Progress::Queued | Progress::Running(_) => {
                "Reading the profiles from the controller...".into()
            }
            Progress::Done(Stored::NotSupported) => {
                "This driver version can't read profiles.".into()
            }
            Progress::Done(Stored::Failed(why)) => format!("Could not read the profiles: {why}"),
            Progress::Done(Stored::Read(_)) => return None,
        };
        Some(words)
    }

    pub fn can_read_again(&self) -> bool {
        self.identity.elite && !self.saving && matches!(self.progress, Progress::Done(_))
    }
}

/// The reads of all connected controllers: one runs at a time.
#[derive(Debug, Default)]
pub struct Reads {
    entries: Vec<Entry>,
    tickets: u64,
    running: Option<u64>,
}

impl Reads {
    /// The controllers connected now. True if something changed.
    pub fn update(&mut self, present: Vec<Identity>) -> bool {
        let same = present.len() == self.entries.len()
            && present
                .iter()
                .zip(&self.entries)
                .all(|(p, e)| *p == e.identity);
        if same {
            return false;
        }
        let mut old = std::mem::take(&mut self.entries);
        self.entries = present
            .into_iter()
            .map(
                |identity| match old.iter().position(|e| e.identity == identity) {
                    Some(i) => old.swap_remove(i),
                    None => Entry::new(identity),
                },
            )
            .collect();
        true
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.identity.id == id)
    }

    /// A save runs, with its password window.
    pub fn saving(&self) -> bool {
        self.entries.iter().any(|e| e.saving)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.identity.id == id)
    }

    pub fn again(&mut self, id: &str) {
        if let Some(entry) = self.get_mut(id).filter(|e| e.can_read_again()) {
            entry.progress = Progress::Queued;
            entry.note.clear();
            entry.outcome.clear();
        }
    }

    /// The user went on; what the last save did has been seen.
    pub fn seen(&mut self) {
        for entry in &mut self.entries {
            entry.outcome.clear();
        }
    }

    /// Starts a save, which counts as the running read: its ticket, what is
    /// stored and what shall change.
    pub fn start_save(&mut self, id: &str) -> Option<(u64, Profiles, Vec<Edit>)> {
        let busy = self.running.is_some();
        let ticket = self.tickets + 1;
        let entry = self.get_mut(id)?;
        let edits = entry.edits();
        let profiles = entry.profiles().filter(|_| !edits.is_empty())?.clone();
        if busy {
            entry.outcome = "Another controller is being read. Try again in a moment.".into();
            return None;
        }
        entry.saving = true;
        entry.outcome.clear();
        entry.saved_by = ticket;
        self.tickets = ticket;
        self.running = Some(ticket);
        Some((ticket, profiles, edits))
    }

    /// A save ended. Dropped like a read if its controller has left.
    pub fn finish_save(&mut self, ticket: u64, report: Report) -> bool {
        if self.running == Some(ticket) {
            self.running = None;
        }
        let waiting = |e: &&mut Entry| e.saving && e.saved_by == ticket;
        let Some(entry) = self.entries.iter_mut().find(waiting) else {
            return false;
        };
        entry.saving = false;
        entry.outcome = report.text;
        if let Some(note) = report.backup {
            entry.note = note;
        }
        if let Some(profiles) = report.profiles {
            entry.progress = Progress::Done(Stored::Read(Box::new(profiles)));
            entry.settle();
        }
        true
    }

    /// The next read to start: its ticket and controller. `None` while one
    /// runs or nothing waits.
    pub fn start(&mut self) -> Option<(u64, String)> {
        if self.running.is_some() {
            return None;
        }
        let entry = self
            .entries
            .iter_mut()
            .find(|e| matches!(e.progress, Progress::Queued))?;
        self.tickets += 1;
        entry.progress = Progress::Running(self.tickets);
        self.running = Some(self.tickets);
        Some((self.tickets, entry.identity.id.clone()))
    }

    /// A read ended. False if its controller has left or was replaced: then
    /// the answer is dropped.
    pub fn finish(&mut self, ticket: u64, stored: Stored) -> bool {
        if self.running == Some(ticket) {
            self.running = None;
        }
        let waiting = self
            .entries
            .iter_mut()
            .find(|e| matches!(e.progress, Progress::Running(t) if t == ticket));
        match waiting {
            Some(entry) => {
                entry.progress = Progress::Done(stored);
                entry.settle();
                true
            }
            None => false,
        }
    }

    /// The profile to show, when the controller's own choice is new. Between
    /// two of those the user may look at any other.
    pub fn follow(&mut self, id: &str) -> Option<usize> {
        let entry = self.get_mut(id)?;
        let now = entry.profiles()?.selected;
        let before = entry.opened.replace(now);
        (before != Some(now)).then(|| now.unwrap_or(NO_PROFILE))
    }

    /// Whom to ask for the profile in use: not while a page is read or saved.
    pub fn askable(&self, id: &str) -> Option<(Identity, Option<usize>)> {
        let entry = self.get(id).filter(|_| self.running.is_none())?;
        Some((entry.identity.clone(), entry.profiles()?.selected))
    }

    /// The answer. True if something changed; dropped if this controller has
    /// left meanwhile.
    pub fn answered(&mut self, from: &Identity, now: Option<usize>) -> bool {
        let entry = self.entries.iter_mut().find(|e| e.identity == *from);
        match entry.map(|e| &mut e.progress) {
            Some(Progress::Done(Stored::Read(profiles))) if profiles.selected != now => {
                profiles.selected = now;
                true
            }
            _ => false,
        }
    }
}

/// Made-up profiles for tests, built from bytes like real ones.
#[cfg(test)]
pub mod sample {
    use super::*;
    use controla_core::stored::Layers;

    /// Paddles A, B, X, Y in page order; every button its own function.
    pub fn mapping() -> [u8; 56] {
        let mut page = [0; 56];
        page[1..5].copy_from_slice(&[0x04, 0x05, 0x06, 0x07]);
        for (i, code) in (0x04..=0x0f).enumerate() {
            page[5 + i] = code;
        }
        page[44] = 60;
        page[46..49].copy_from_slice(&[0x20, 0xc0, 0xa0]);
        page
    }

    pub fn curves() -> [u8; 43] {
        let mut page = [0; 43];
        for i in 0..4 {
            page[1 + i * 6..7 + i * 6].copy_from_slice(&[40, 20, 128, 90, 215, 200]);
        }
        page
    }

    pub fn profile(mapping: &[u8], curves: &[u8]) -> Profile {
        Profile::from_pages(mapping, curves).unwrap()
    }

    pub fn profiles(first: Profile, selected: Option<usize>) -> Stored {
        let plain = profile(&mapping(), &curves());
        let layers = |p: &Profile| Layers {
            profile: p.clone(),
            shift: plain.clone(),
        };
        Stored::Read(Box::new(Profiles {
            slots: [layers(&first), layers(&plain), layers(&plain)],
            selected,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::sample::{curves, mapping, profile, profiles};
    use super::*;

    fn identity(id: &str, elite: bool, connection: &str) -> Identity {
        Identity {
            id: id.into(),
            elite,
            connection: connection.into(),
        }
    }

    fn status(reads: &Reads, id: &str) -> String {
        reads.get(id).unwrap().status().unwrap_or_default()
    }

    #[test]
    fn paddles_and_buttons_from_bytes() {
        let p = profile(&mapping(), &curves());
        let sends = |part| setting(&p, part).unwrap();
        // Page order is right inner, right outer, left inner, left outer.
        for (part, value) in [("P1", "A"), ("P2", "B"), ("P3", "X"), ("P4", "Y")] {
            assert_eq!(sends(part), (value.into(), false));
        }
        for part in ["A", "B", "X", "Y", "Up", "Down", "Left", "Right"] {
            assert_eq!(sends(part), (part.into(), false));
        }
        for part in ["LB", "RB", "LS", "RS"] {
            assert_eq!(sends(part), (part.into(), false));
        }
        for part in ["LT", "RT", "View", "Menu", "Share"] {
            assert_eq!(setting(&p, part), None);
        }
    }

    #[test]
    fn changed_means_not_its_own_function() {
        let mut m = mapping();
        m[1] = 0x10;
        m[5] = 0x05;
        m[6] = 0x00;
        m[7] = 0x10;
        let p = profile(&m, &curves());
        assert_eq!(setting(&p, "A"), Some(("B".into(), true)));
        assert_eq!(setting(&p, "B"), Some(("Nothing".into(), true)));
        assert_eq!(setting(&p, "X"), Some(("Unknown (0x10)".into(), true)));
        assert_eq!(setting(&p, "P1"), Some(("Unknown (0x10)".into(), false)));
    }

    #[test]
    fn graphs_of_the_stored_points() {
        let same = graphs(&profile(&mapping(), &curves()));
        assert_eq!(same.len(), 1);
        assert_eq!(same[0].line, "M40 235L128 165L215 55");
        let mut c = curves();
        c[1 + 3 * 6 + 1] = 21;
        let four = graphs(&profile(&mapping(), &c));
        assert_eq!(four.len(), 4);
        assert_eq!(four[3].label, "Right stick Y");
        assert!(four[3].line.starts_with("M40 234"));
    }

    #[test]
    fn one_read_at_a_time() {
        let mut reads = Reads::default();
        let both = vec![identity("a", true, "1"), identity("b", true, "2")];
        assert!(reads.update(both.clone()));
        assert!(!reads.update(both));
        assert_eq!(
            status(&reads, "a"),
            "Reading the profiles from the controller..."
        );
        assert_eq!(reads.start(), Some((1, "a".into())));
        assert_eq!(reads.start(), None);
        assert!(reads.finish(1, Stored::Failed("why".into())));
        assert_eq!(status(&reads, "a"), "Could not read the profiles: why");
        assert_eq!(reads.start(), Some((2, "b".into())));
        assert!(reads.finish(2, Stored::NotSupported));
        assert_eq!(
            status(&reads, "b"),
            "This driver version can't read profiles."
        );
        assert_eq!(reads.start(), None);
    }

    #[test]
    fn late_answers_are_dropped() {
        let mut reads = Reads::default();
        reads.update(vec![identity("a", true, "1")]);
        reads.start();
        // Replaced under the same name while being read.
        reads.update(vec![identity("a", true, "2")]);
        assert_eq!(reads.start(), None, "the first thread still runs");
        assert!(!reads.finish(1, profiles(profile(&mapping(), &curves()), None)));
        assert!(reads.get("a").unwrap().profiles().is_none());
        assert_eq!(reads.start(), Some((2, "a".into())));
        // Gone altogether.
        reads.update(Vec::new());
        assert!(!reads.finish(2, Stored::NotSupported));
        assert!(reads.get("a").is_none());
    }

    #[test]
    fn read_again_and_the_first_profile() {
        let mut reads = Reads::default();
        let pad = identity("a", true, "1");
        reads.update(vec![pad.clone()]);
        assert!(!reads.get("a").unwrap().can_read_again());
        assert_eq!(reads.follow("a"), None);
        assert_eq!(reads.askable("a"), None);
        reads.start();
        reads.finish(1, profiles(profile(&mapping(), &curves()), Some(2)));
        assert_eq!(reads.follow("a"), Some(2));
        assert_eq!(reads.follow("a"), None);
        // The profile button.
        let (from, last) = reads.askable("a").unwrap();
        assert_eq!(last, Some(2));
        assert!(!reads.answered(&from, Some(2)));
        assert!(reads.answered(&from, Some(0)));
        assert_eq!(reads.follow("a"), Some(0));
        assert_eq!(reads.follow("a"), None);
        // After the third profile comes none.
        assert!(reads.answered(&from, None));
        assert_eq!(reads.follow("a"), Some(NO_PROFILE));
        assert_eq!(reads.follow("a"), None);
        assert!(reads.answered(&from, Some(1)));
        assert_eq!(reads.follow("a"), Some(1));
        assert!(!reads.answered(&identity("a", true, "2"), Some(0)));
        // Kept while connected.
        assert!(!reads.update(vec![pad]));
        assert!(reads.get("a").unwrap().profiles().is_some());
        reads.get_mut("a").unwrap().note = "old".into();
        reads.again("a");
        assert!(reads.get("a").unwrap().note.is_empty());
        assert_eq!(reads.start(), Some((2, "a".into())));
        reads.finish(2, profiles(profile(&mapping(), &curves()), Some(1)));
        // The user's choice stays.
        assert_eq!(reads.follow("a"), None);
    }

    #[test]
    fn other_controllers_are_never_read() {
        let mut reads = Reads::default();
        reads.update(vec![identity("a", false, "1")]);
        assert_eq!(reads.start(), None);
        assert_eq!(
            status(&reads, "a"),
            "This controller has no stored profiles the app can read."
        );
        assert!(!reads.get("a").unwrap().can_read_again());
    }
}
