//! Controllers without paddles, such as the Series X|S. They store nothing
//! themselves: this PC keeps their settings and the driver applies them. Here
//! is what was read, what the user changed, how it is worded, and saving
//! through the helper. No Slint types.

use crate::real::Identity;
use crate::save::{ran, Ran};
use crate::state::{self, Mode};
use controla_core::live::connection;
use controla_core::pc::{self, Action, Control, Edit, Part, Settings, Side, Value};
use controla_core::profile::{Button, Input};
use controla_core::write::{Failure, HELPER};
use controla_core::Root;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

/// The columns of the pages. Share sits below View on the picture.
pub const LEFT: [&str; 9] = [
    "LT", "LB", "View", "Share", "LS", "Up", "Left", "Right", "Down",
];
pub const RIGHT: [&str; 8] = state::RIGHT;

/// The parts that can send something else, and which control each one is.
const CONTROLS: [(&str, Control); 13] = [
    ("A", Control::Button(Input::A)),
    ("B", Control::Button(Input::B)),
    ("X", Control::Button(Input::X)),
    ("Y", Control::Button(Input::Y)),
    ("Up", Control::Button(Input::Up)),
    ("Down", Control::Button(Input::Down)),
    ("Left", Control::Button(Input::Left)),
    ("Right", Control::Button(Input::Right)),
    ("LB", Control::Button(Input::LeftBumper)),
    ("RB", Control::Button(Input::RightBumper)),
    ("LS", Control::Button(Input::LeftStickPress)),
    ("RS", Control::Button(Input::RightStickPress)),
    ("Share", Control::Share),
];

/// What a control can send, in the order of the choices.
pub const TARGETS: [(&str, Action); 14] = [
    ("A", Action::Button(Button::A)),
    ("B", Action::Button(Button::B)),
    ("X", Action::Button(Button::X)),
    ("Y", Action::Button(Button::Y)),
    ("LB", Action::Button(Button::LeftBumper)),
    ("RB", Action::Button(Button::RightBumper)),
    ("LS", Action::Button(Button::LeftStickPress)),
    ("RS", Action::Button(Button::RightStickPress)),
    ("Up", Action::Button(Button::Up)),
    ("Down", Action::Button(Button::Down)),
    ("Left", Action::Button(Button::Left)),
    ("Right", Action::Button(Button::Right)),
    ("Share", Action::Share),
    ("None", Action::Button(Button::Nothing)),
];

/// The sliders of the Triggers and the Vibration page.
const TRIGGERS: [(Part, &str); 2] = [
    (Part::Trigger(Side::Left), "Left trigger"),
    (Part::Trigger(Side::Right), "Right trigger"),
];
const GRIPS: [(Part, &str); 2] = [
    (Part::Grip(Side::Left), "Left grip"),
    (Part::Grip(Side::Right), "Right grip"),
];

/// Where the settings are kept, in plain words. Shown once on each page.
pub const KEPT: &str = "Kept on this PC. Works in every game.";
/// Instead of [`KEPT`] on Bluetooth, always: the adapter and the cable have
/// their own. As short as the other one, so that nothing below it moves.
pub const KEPT_BLUETOOTH: &str = "Kept on this PC, for Bluetooth only.";
pub const OLD_DRIVER: &str = "Changing this needs a newer controller driver.";
pub const TEST_HINT: &str = "Buttons show as what they are set to.";
const TRAVEL: &str = "How far you pull before a trigger counts as fully pressed. 100% is smooth \
                      over the whole way, good for driving. 1% works like an on/off button, good \
                      for shooting.";

/// The pages a controller without paddles has, as in [`state::MODES`].
/// The Sticks page has only the stick test for them.
pub const MODES: [Mode; 5] = [
    Mode::Buttons,
    Mode::Sticks,
    Mode::Triggers,
    Mode::Light,
    Mode::Test,
];

pub fn control(part: &str) -> Option<Control> {
    CONTROLS.iter().find(|c| c.0 == part).map(|c| c.1)
}

/// The id of a choice, as in [`TARGETS`].
fn target_id(action: Action) -> &'static str {
    TARGETS
        .iter()
        .find(|t| t.1 == action)
        .map_or("None", |t| t.0)
}

/// "A", "LB", "Share" or "Nothing".
pub fn word(action: Action) -> &'static str {
    match target_id(action) {
        "None" => "Nothing",
        id => id,
    }
}

fn value_word(value: Value) -> String {
    match value {
        Value::Button(action) => word(action).into(),
        Value::Percent(percent) => format!("{percent}%"),
    }
}

/// The sliders of a page, with their names.
pub fn sliders(mode: Mode) -> &'static [(Part, &'static str)] {
    match mode {
        Mode::Triggers => &TRIGGERS,
        Mode::Light => &GRIPS,
        _ => &[],
    }
}

/// The lowest and highest value of a slider.
pub fn range(part: Part) -> (u8, u8) {
    match part {
        Part::Trigger(_) => (1, 100),
        _ => (0, 100),
    }
}

/// The name of a part in sentences.
fn part_name(part: Part) -> String {
    match part {
        Part::Button(c) => {
            let id = CONTROLS.iter().find(|p| p.1 == c).map_or("", |p| p.0);
            state::name(id).into()
        }
        Part::Trigger(Side::Left) => "Left trigger".into(),
        Part::Trigger(Side::Right) => "Right trigger".into(),
        Part::Grip(Side::Left) => "Left grip".into(),
        Part::Grip(Side::Right) => "Right grip".into(),
    }
}

/// Every part, for "Reset to normal".
fn all_parts() -> impl Iterator<Item = Part> {
    let controls = CONTROLS.iter().map(|c| Part::Button(c.1));
    controls.chain(TRIGGERS.iter().chain(&GRIPS).map(|s| s.0))
}

/// What the driver gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// Not read yet.
    Waiting,
    /// The driver offers no settings file.
    OldDriver,
    /// On Bluetooth: not recognized yet, or a driver without the file; the
    /// line says so.
    Bluetooth(&'static str),
    Failed(String),
    Settings(Settings),
}

#[derive(Debug)]
pub struct Entry {
    pub identity: Identity,
    pub read: Read,
    /// What `live::connection` gave when the settings were read: the helper
    /// gets this one, so that it refuses a controller put there since.
    connection: String,
    /// Changes not saved yet, each part once.
    edits: Vec<(Part, Value)>,
    pub saving: bool,
    saved_by: u64,
    /// How the last save ended.
    pub outcome: String,
}

impl Entry {
    fn new(identity: Identity) -> Self {
        Entry {
            identity,
            read: Read::Waiting,
            connection: String::new(),
            edits: Vec::new(),
            saving: false,
            saved_by: 0,
            outcome: String::new(),
        }
    }

    /// What the driver holds, if it was read.
    pub fn base(&self) -> Option<&Settings> {
        match &self.read {
            Read::Settings(settings) => Some(settings),
            _ => None,
        }
    }

    /// With the user's changes. An older driver works as if untouched.
    pub fn shown(&self) -> Option<Settings> {
        let mut shown = match &self.read {
            Read::Settings(settings) => *settings,
            Read::OldDriver | Read::Bluetooth(_) => Settings::default(),
            Read::Waiting | Read::Failed(_) => return None,
        };
        for &(part, value) in &self.edits {
            shown.set(part, value);
        }
        Some(shown)
    }

    /// The changes, each with what the driver holds now.
    pub fn edits(&self) -> Vec<Edit> {
        let Some(base) = self.base() else {
            return Vec::new();
        };
        let edits = self.edits.iter().map(|&(part, to)| Edit {
            part,
            from: base.get(part),
            to,
        });
        edits.filter(|e| e.from != e.to).collect()
    }

    /// What the driver holds for a changed part.
    pub fn before(&self, part: Part) -> Option<Value> {
        self.edits().iter().find(|e| e.part == part).map(|e| e.from)
    }

    /// Changes one part in memory. Nothing while saving or without settings.
    pub fn put(&mut self, part: Part, value: Value) {
        let Some(mut check) = self.base().copied().filter(|_| !self.saving) else {
            return;
        };
        if !check.set(part, value) {
            return;
        }
        self.edits.retain(|e| e.0 != part);
        self.edits.push((part, value));
        self.settle();
    }

    pub fn choose(&mut self, part: &str, id: &str) {
        let target = TARGETS.iter().find(|t| t.0 == id);
        if let (Some(control), Some(&(_, action))) = (control(part), target) {
            self.put(Part::Button(control), Value::Button(action));
        }
    }

    pub fn slide(&mut self, part: Part, value: i32) {
        let (low, high) = range(part);
        let value = value.clamp(low.into(), high.into()) as u8;
        self.put(part, Value::Percent(value));
    }

    /// The defaults as unsaved changes; saving them is a click of its own.
    pub fn reset(&mut self) {
        let normal = Settings::default();
        for part in all_parts() {
            self.put(part, normal.get(part));
        }
    }

    /// Whether "Reset to normal" would change anything.
    pub fn can_reset(&self) -> bool {
        self.base().is_some() && self.shown().is_some_and(|s| !s.is_default())
    }

    pub fn undo(&mut self) {
        if !self.saving {
            self.edits.clear();
        }
    }

    /// Forgets changes that the driver holds already.
    fn settle(&mut self) {
        let Some(base) = self.base().copied() else {
            self.edits.clear();
            return;
        };
        self.edits.retain(|&(part, to)| base.get(part) != to);
    }

    /// Why nothing can be changed, from what was read; empty if it can.
    pub fn status(&self) -> String {
        match &self.read {
            Read::Waiting => "Reading the settings...".into(),
            Read::OldDriver => OLD_DRIVER.into(),
            Read::Bluetooth(line) => (*line).into(),
            Read::Failed(why) => format!("Could not read the settings: {why}."),
            Read::Settings(_) => String::new(),
        }
    }

    /// The line of the save bar; empty when there is nothing to say.
    pub fn save_text(&self) -> String {
        if self.saving {
            return "Enter your password in the window that opens. The changes are then \
                    saved and checked."
                .into();
        }
        let mut text = self.outcome.clone();
        let count = self.edits().len();
        if count > 0 {
            if !text.is_empty() {
                text.push(' ');
            }
            match count {
                1 => text.push_str("Not saved yet: 1 change."),
                n => text.push_str(&format!("Not saved yet: {n} changes.")),
            }
        }
        text
    }

    /// Where the settings are kept. The same line before and after a change.
    pub fn kept_line(&self) -> &'static str {
        if controla_core::is_bluetooth(&self.identity.id) {
            KEPT_BLUETOOTH
        } else {
            KEPT
        }
    }

    /// On the Test page: the driver sends some buttons as something else.
    pub fn test_hint(&self) -> &'static str {
        let changed = self.base().is_some_and(|s| {
            CONTROLS.iter().any(|&(_, c)| {
                let itself = match c {
                    Control::Share => Action::Share,
                    Control::Button(_) => Settings::default().button(c),
                };
                s.button(c) != itself
            })
        });
        if changed {
            TEST_HINT
        } else {
            ""
        }
    }
}

/// The controllers without paddles that are connected.
#[derive(Debug, Default)]
pub struct Pcs {
    entries: Vec<Entry>,
    tickets: u64,
}

impl Pcs {
    /// The connected controllers; Elites are left out. True if something
    /// changed. A controller that comes back is read anew.
    pub fn update(&mut self, present: &[Identity]) -> bool {
        let present: Vec<&Identity> = present.iter().filter(|i| !i.elite).collect();
        let same = present.len() == self.entries.len()
            && present
                .iter()
                .zip(&self.entries)
                .all(|(p, e)| **p == e.identity);
        if same {
            return false;
        }
        let mut old = std::mem::take(&mut self.entries);
        self.entries = present
            .into_iter()
            .map(
                |identity| match old.iter().position(|e| e.identity == *identity) {
                    Some(i) => old.swap_remove(i),
                    None => Entry::new(identity.clone()),
                },
            )
            .collect();
        true
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.identity.id == id)
    }

    pub fn ids(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.identity.id.clone()).collect()
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.identity.id == id)
    }

    /// A save runs, with its password window.
    pub fn saving(&self) -> bool {
        self.entries.iter().any(|e| e.saving)
    }

    /// What was read, between two looks at the connection. Taken only if both
    /// are the connection of the entry: otherwise another controller may have
    /// answered, and the next poll reads again. True if something changed.
    pub fn take(&mut self, id: &str, before: &str, read: Read, after: &str) -> bool {
        let Some(entry) = self.get_mut(id).filter(|e| !e.saving) else {
            return false;
        };
        if before != after || before != entry.identity.connection {
            return false;
        }
        if entry.read == read && entry.connection == before {
            return false;
        }
        entry.read = read;
        entry.connection = before.into();
        entry.settle();
        true
    }

    /// Starts a save of the changes: its ticket and job.
    pub fn start_save(&mut self, id: &str, root: &Root) -> Option<(u64, Job)> {
        let ticket = self.tickets + 1;
        let entry = self.get_mut(id)?;
        let edits = entry.edits();
        let stored = *entry
            .base()
            .filter(|_| !edits.is_empty() && !entry.saving)?;
        entry.saving = true;
        entry.outcome.clear();
        entry.saved_by = ticket;
        let job = Job {
            root: root.clone(),
            controller: entry.identity.id.clone(),
            connection: entry.connection.clone(),
            stored,
            edits,
        };
        self.tickets = ticket;
        Some((ticket, job))
    }

    /// A save ended. Dropped if its controller has left.
    pub fn finish_save(&mut self, ticket: u64, report: Report) -> bool {
        let waiting = |e: &&mut Entry| e.saving && e.saved_by == ticket;
        let Some(entry) = self.entries.iter_mut().find(waiting) else {
            return false;
        };
        entry.saving = false;
        entry.outcome = report.text;
        if let Some(settings) = report.settings {
            entry.read = Read::Settings(settings);
            entry.settle();
        }
        true
    }

    /// The user went on; what the last save did has been seen.
    pub fn seen(&mut self) {
        for entry in &mut self.entries {
            entry.outcome.clear();
        }
    }
}

/// A slider on a page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slider {
    pub label: &'static str,
    pub value: u8,
    pub minimum: u8,
    pub maximum: u8,
    /// 1 for the grips, 2 for the triggers.
    pub group: i32,
}

/// A page apart from the Test page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Page {
    pub mode: Mode,
    pub heading: &'static str,
    pub lines: Vec<String>,
    /// Below the choices: what to do, or why nothing can be changed.
    pub note: String,
    /// Something can be changed here.
    pub choose: bool,
    /// The choices, and which one is set.
    pub keys: Vec<(&'static str, bool)>,
    pub sliders: Vec<Slider>,
}

/// The page of a mode. `unwritable` says why nothing can be saved, if so.
pub fn page(entry: &Entry, mode: Mode, selected: &'static str, unwritable: Option<&str>) -> Page {
    let shown = entry.shown();
    let status = entry.status();
    let writable = entry.base().is_some() && unwritable.is_none();
    let why = match unwritable {
        Some(why) if status.is_empty() => why.to_string(),
        _ => status,
    };
    let mut page = Page {
        mode,
        heading: state::name(selected),
        lines: Vec::new(),
        note: why.clone(),
        choose: false,
        keys: Vec::new(),
        sliders: Vec::new(),
    };
    let changed = |part: Part| entry.before(part).map(|before| (part, value_word(before)));
    match mode {
        Mode::Triggers | Mode::Light => {
            page.heading = if mode == Mode::Triggers {
                "Triggers"
            } else {
                "Vibration"
            };
            if mode == Mode::Triggers {
                page.lines.push(TRAVEL.into());
            }
            let group = if mode == Mode::Triggers { 2 } else { 1 };
            for &(part, label) in sliders(mode) {
                if let Some((part, before)) = changed(part) {
                    page.lines.push(format!(
                        "{} is not saved yet. Until you save it stays at {before}.",
                        part_name(part)
                    ));
                }
                let (minimum, maximum) = range(part);
                if let Some(Value::Percent(value)) = shown.map(|s| s.get(part)) {
                    page.sliders.push(Slider {
                        label,
                        value,
                        minimum,
                        maximum,
                        group,
                    });
                }
            }
            page.choose = writable;
        }
        _ => {
            let Some(control) = control(selected) else {
                page.lines.push(match selected {
                    "LT" | "RT" => "Triggers can't send another button.".into(),
                    _ => "The controller always sends this button as itself.".into(),
                });
                page.note.clear();
                return page;
            };
            let sends = shown.map(|s| s.button(control));
            if let Some(sends) = sends {
                page.lines.push(format!("Sends: {}", word(sends)));
            }
            if let Some((_, before)) = changed(Part::Button(control)) {
                page.lines
                    .push(format!("Not saved yet. It sends {before} until you save."));
            }
            page.choose = writable;
            if writable {
                page.note = "Choose what it sends in games.".into();
                page.keys = TARGETS
                    .iter()
                    .map(|&(id, action)| (id, sends == Some(action)))
                    .collect();
            }
        }
    }
    page
}

/// The value of each part on the picture's columns, and whether it differs
/// from what the part sends by itself.
pub fn entry_value(entry: &Entry, part: &str) -> Option<(String, bool)> {
    let shown = entry.shown()?;
    let control = control(part)?;
    let sends = shown.button(control);
    Some((
        word(sends).into(),
        sends != Settings::default().button(control),
    ))
}

/// What the driver holds for a controller; `None` for an older driver.
pub fn read_settings(root: &Root, controller: &str) -> Option<Result<Settings, String>> {
    pc::read(root, controller)
}

/// Made-up settings for `--demo`.
pub fn demo() -> Settings {
    let mut settings = Settings::default();
    settings.set_button(Control::Share, Action::Button(Button::Y));
    settings.set_trigger(Side::Left, 60);
    settings.set_grip(Side::Right, 70);
    settings
}

/// Runs the helper. Tests put their own in its place.
pub type Runner = Arc<dyn Fn(&str, &str, &[Edit]) -> Ran + Send + Sync>;

/// Asks for the password, every time, and waits for the save to end.
pub fn run_helper(controller: &str, connection: &str, edits: &[Edit]) -> Ran {
    let output = Command::new("/usr/bin/pkexec")
        .arg("--disable-internal-agent")
        .arg(Path::new("/").join(HELPER))
        .arg("--pc")
        .arg(controller)
        .arg(connection)
        .args(edits.iter().map(Edit::to_string))
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) => ran(output.status.code(), &output.stderr),
        Err(error) => Ran::Broken(format!("the password window cannot be opened: {error}")),
    }
}

/// One save.
pub struct Job {
    pub root: Root,
    pub controller: String,
    /// The connection the settings were read with.
    pub connection: String,
    /// What the window shows as held by the driver.
    pub stored: Settings,
    pub edits: Vec<Edit>,
}

/// What the window shows afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub text: String,
    /// What the driver holds now, if it was read again.
    pub settings: Option<Settings>,
}

/// Checks, saves and reads again. Takes as long as the user needs for the
/// password.
pub fn perform(job: &Job, run: &Runner) -> Report {
    let report = |text: String, settings| Report { text, settings };
    let now = match pc::read(&job.root, &job.controller) {
        None => {
            let text = "Nothing was saved: the driver no longer offers these settings.";
            return report(text.into(), None);
        }
        Some(Err(why)) => return report(format!("Nothing was saved: {why}."), None),
        Some(Ok(now)) => now,
    };
    if connection(&job.root, &job.controller) != job.connection {
        let text = "Nothing was saved: another controller is connected by now.";
        return report(text.into(), None);
    }
    if now != job.stored {
        let text = "Nothing was saved: the settings have changed since they were read. The \
                    window now shows the new ones.";
        return report(text.into(), Some(now));
    }
    let ran = run(&job.controller, &job.connection, &job.edits);
    let after = pc::read(&job.root, &job.controller).and_then(Result::ok);
    let expected = pc::plan(&job.stored, &job.edits).ok();
    let right = after.is_some() && after == expected;
    let same = after == Some(job.stored);
    let text = match ran {
        Ran::Cancelled => crate::save::CANCELLED.into(),
        Ran::NotAllowed => "Nothing was saved: the password was not accepted.".into(),
        Ran::Saved if right => crate::save::SAVED.into(),
        Ran::Saved => "The save was reported as done, but the check in this window failed. \
                       Look at the settings again."
            .into(),
        Ran::Failed(Failure::Refused(why)) => format!("Nothing was saved: {why}."),
        Ran::Failed(Failure::PutBack(why)) if same => {
            format!("Not saved: {why}. Your old settings are back.")
        }
        Ran::Failed(failure) => format!(
            "Saving failed: {}. Some settings may have changed.",
            failure.why()
        ),
        Ran::Broken(why) if same => format!("Nothing was saved: {why}."),
        Ran::Broken(why) => format!("Saving failed: {why}. Some settings may have changed."),
    };
    report(text, after)
}

/// A made-up controller without paddles: driver files like the patched
/// driver's, and a helper that does the root part without root.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    pub struct Pad {
        pub root: PathBuf,
        pub name: String,
    }

    impl Pad {
        /// `gip<adapter>.0` with `input<input>`, product 0b12 and a serial
        /// number. With `settings: false` it has an older driver. Never an
        /// `event` node: nothing may open a device.
        pub fn new(root: &Path, adapter: u32, input: u32, settings: bool) -> Pad {
            let name = format!("gip{adapter}.0");
            let pad = Pad {
                root: root.into(),
                name,
            };
            let input_dir = pad.dir().join(format!("input/input{input}"));
            fs::create_dir_all(input_dir.join("id")).unwrap();
            fs::write(input_dir.join("id/product"), "0b12\n").unwrap();
            fs::write(input_dir.join("uniq"), format!("SERIAL{adapter}{input}\n")).unwrap();
            if settings {
                pad.set(&Settings::default());
            }
            fs::create_dir_all(root.join("etc")).unwrap();
            let helper = root.join(HELPER);
            fs::create_dir_all(helper.parent().unwrap()).unwrap();
            fs::write(&helper, "").unwrap();
            fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
            pad
        }

        pub fn dir(&self) -> PathBuf {
            self.root.join("sys/bus/xone-gip/devices").join(&self.name)
        }

        /// Another controller takes the name: a new input number.
        pub fn reconnect(&self, input: u32) {
            let inputs = self.dir().join("input");
            fs::remove_dir_all(&inputs).unwrap();
            let dir = inputs.join(format!("input{input}"));
            fs::create_dir_all(dir.join("id")).unwrap();
            fs::write(dir.join("id/product"), "0b12\n").unwrap();
            fs::write(dir.join("uniq"), format!("OTHER{input}\n")).unwrap();
        }

        pub fn set(&self, settings: &Settings) {
            fs::write(self.dir().join("settings"), format!("{settings}\n")).unwrap();
        }

        pub fn settings(&self) -> Settings {
            let text = fs::read(self.dir().join("settings")).unwrap();
            Settings::parse(&text).unwrap()
        }
    }

    /// The helper, on the made-up folders, and what it was handed.
    pub fn helper(root: &Path, calls: Arc<std::sync::Mutex<Vec<String>>>) -> Runner {
        let root = Root::new(root);
        Arc::new(move |controller, connection, edits| {
            let words: Vec<String> = edits.iter().map(Edit::to_string).collect();
            let call = format!("{controller} {connection} {}", words.join(" "));
            calls.lock().unwrap().push(call);
            match pc::save(&root, controller, connection, edits) {
                Ok(()) => Ran::Saved,
                Err(failure) => Ran::Failed(failure),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{helper, Pad};
    use super::*;
    use crate::pack::tests::Temp;
    use std::sync::Mutex;

    fn identity(id: &str, connection: &str) -> Identity {
        Identity {
            id: id.into(),
            elite: false,
            connection: connection.into(),
        }
    }

    /// One entry, read from the made-up folders.
    fn read(root: &Root, name: &str) -> Pcs {
        let mut pcs = Pcs::default();
        let now = connection(root, name);
        pcs.update(&[identity(name, &now)]);
        let got = match pc::read(root, name) {
            None => Read::OldDriver,
            Some(Err(why)) => Read::Failed(why),
            Some(Ok(s)) => Read::Settings(s),
        };
        assert!(pcs.take(name, &now, got, &now));
        pcs
    }

    fn edit(text: &str) -> Edit {
        Edit::parse(text).unwrap()
    }

    #[test]
    fn names_and_choices() {
        assert_eq!(LEFT.len() + RIGHT.len(), 17);
        assert!(LEFT.contains(&"Share"));
        assert_eq!(word(Action::Share), "Share");
        assert_eq!(word(Action::Button(Button::Nothing)), "Nothing");
        assert_eq!(word(Action::Button(Button::LeftBumper)), "LB");
        // The twelve, Share and nothing.
        let ids: Vec<_> = TARGETS.iter().map(|t| t.0).collect();
        assert_eq!(&ids[..12], &state::TARGETS[..12]);
        assert_eq!(&ids[12..], ["Share", "None"]);
        for part in ["LT", "RT", "View", "Menu", "Guide", "P1"] {
            assert_eq!(control(part), None, "{part}");
        }
        assert_eq!(control("Share"), Some(Control::Share));
        assert_eq!(MODES.len(), 5);
    }

    #[test]
    fn changes_stay_in_memory_until_saved() {
        let mut entry = Entry::new(identity("gip0.0", "input4"));
        entry.choose("A", "B");
        assert!(entry.edits().is_empty(), "nothing read, nothing changed");
        entry.read = Read::Settings(Settings::default());
        entry.choose("A", "B");
        entry.choose("Share", "None");
        entry.choose("View", "A");
        entry.choose("A", "junk");
        entry.slide(Part::Trigger(Side::Left), -5);
        entry.slide(Part::Grip(Side::Right), 400);
        let words: Vec<String> = entry.edits().iter().map(Edit::to_string).collect();
        assert_eq!(
            words,
            ["A:A:B", "Share:Share:nothing", "left-trigger:100:1"],
            "the grip was at 100 already"
        );
        assert_eq!(
            entry.before(Part::Button(Control::Button(Input::A))),
            Some(Value::Button(Action::Button(Button::A)))
        );
        assert_eq!(entry.save_text(), "Not saved yet: 3 changes.");
        // Back to what the driver holds: no longer a change.
        entry.choose("A", "A");
        assert_eq!(entry.edits().len(), 2);
        entry.undo();
        assert!(entry.edits().is_empty() && entry.save_text().is_empty());
    }

    #[test]
    fn reset_fills_in_the_defaults_as_changes() {
        let mut entry = Entry::new(identity("gip0.0", "input4"));
        entry.read = Read::Settings(demo());
        assert!(entry.can_reset());
        entry.reset();
        assert_eq!(entry.shown(), Some(Settings::default()));
        assert_eq!(entry.edits().len(), 3);
        assert_eq!(entry.base(), Some(&demo()), "nothing is saved by it");
        assert!(!entry.can_reset());
        entry.undo();
        assert_eq!(entry.shown(), Some(demo()));
    }

    #[test]
    fn an_older_driver_shows_how_things_are() {
        let mut entry = Entry::new(identity("gip0.0", "input4"));
        entry.read = Read::OldDriver;
        assert_eq!(entry.shown(), Some(Settings::default()));
        entry.choose("A", "B");
        entry.reset();
        assert!(entry.edits().is_empty() && !entry.can_reset());
        for mode in MODES
            .into_iter()
            .filter(|m| !matches!(m, Mode::Test | Mode::Sticks))
        {
            let page = page(&entry, mode, "A", None);
            assert!(!page.choose && page.keys.is_empty(), "{mode:?}");
            assert_eq!(page.note, OLD_DRIVER);
        }
        let triggers = page(&entry, Mode::Triggers, "A", None);
        let values: Vec<_> = triggers.sliders.iter().map(|s| s.value).collect();
        assert_eq!(values, [100, 100]);
        assert_eq!(page(&entry, Mode::Buttons, "A", None).lines, ["Sends: A"]);
        assert_eq!(entry_value(&entry, "Share"), Some(("Share".into(), false)));
    }

    #[test]
    fn the_pages() {
        let mut entry = Entry::new(identity("gip0.0", "input4"));
        entry.read = Read::Settings(demo());
        let buttons = page(&entry, Mode::Buttons, "Share", None);
        assert_eq!(buttons.heading, "Share");
        assert_eq!(buttons.lines, ["Sends: Y"]);
        assert!(buttons.choose);
        assert_eq!(buttons.keys.len(), 14);
        let chosen: Vec<_> = buttons.keys.iter().filter(|k| k.1).collect();
        assert_eq!(chosen, [&("Y", true)]);
        assert_eq!(entry_value(&entry, "Share"), Some(("Y".into(), true)));
        assert_eq!(entry_value(&entry, "LT"), None);

        entry.choose("Share", "A");
        let buttons = page(&entry, Mode::Buttons, "Share", None);
        assert_eq!(
            buttons.lines,
            ["Sends: A", "Not saved yet. It sends Y until you save."]
        );

        for (part, line) in [
            ("LT", "Triggers can't send another button."),
            ("Menu", "The controller always sends this button as itself."),
        ] {
            let fixed = page(&entry, Mode::Buttons, part, None);
            assert_eq!((fixed.lines, fixed.choose), (vec![line.to_string()], false));
        }

        entry.slide(Part::Trigger(Side::Right), 30);
        let triggers = page(&entry, Mode::Triggers, "A", None);
        let values: Vec<_> = triggers
            .sliders
            .iter()
            .map(|s| (s.label, s.value))
            .collect();
        assert_eq!(values, [("Left trigger", 60), ("Right trigger", 30)]);
        assert!(triggers
            .sliders
            .iter()
            .all(|s| s.minimum == 1 && s.group == 2));
        assert_eq!(
            triggers.lines[1],
            "Right trigger is not saved yet. Until you save it stays at 100%."
        );
        let grips = page(&entry, Mode::Light, "A", None);
        assert_eq!(grips.heading, "Vibration");
        let values: Vec<_> = grips.sliders.iter().map(|s| (s.label, s.value)).collect();
        assert_eq!(values, [("Left grip", 100), ("Right grip", 70)]);
        assert!(grips.sliders.iter().all(|s| s.minimum == 0 && s.group == 1));

        let locked = page(&entry, Mode::Buttons, "A", Some("Viewing only."));
        assert!(!locked.choose && locked.keys.is_empty());
        assert_eq!(locked.note, "Viewing only.");
        assert!(!page(&entry, Mode::Light, "A", Some("Viewing only.")).choose);

        entry.read = Read::Failed("broken".into());
        let failed = page(&entry, Mode::Triggers, "A", None);
        assert!(failed.sliders.is_empty() && !failed.choose);
        assert_eq!(failed.note, "Could not read the settings: broken.");
    }

    #[test]
    fn the_test_page_says_when_buttons_send_others() {
        let mut entry = Entry::new(identity("gip0.0", "input4"));
        entry.read = Read::Settings(Settings::default());
        assert_eq!(entry.test_hint(), "");
        entry.choose("B", "A");
        assert_eq!(entry.test_hint(), "", "not saved yet");
        let mut trigger = Settings::default();
        trigger.set_trigger(Side::Left, 50);
        entry.read = Read::Settings(trigger);
        assert_eq!(entry.test_hint(), "");
        entry.read = Read::Settings(demo());
        assert_eq!(entry.test_hint(), TEST_HINT);
    }

    #[test]
    fn a_read_counts_only_between_two_equal_connections() {
        let mut pcs = Pcs::default();
        let elite = Identity {
            id: "gip1.0".into(),
            elite: true,
            connection: "input9".into(),
        };
        assert!(pcs.update(&[identity("gip0.0", "input4"), elite.clone()]));
        assert!(pcs.get("gip1.0").is_none(), "an Elite stores its own");
        let read = || Read::Settings(demo());
        assert!(!pcs.take("gip0.0", "input4", read(), "input5"));
        assert!(!pcs.take("gip0.0", "input5", read(), "input5"));
        assert_eq!(pcs.get("gip0.0").unwrap().read, Read::Waiting);
        assert!(pcs.take("gip0.0", "input4", read(), "input4"));
        assert!(!pcs.take("gip0.0", "input4", read(), "input4"), "no change");
        // A late restore by udev: read again on the next poll.
        assert!(pcs.take("gip0.0", "input4", Read::OldDriver, "input4"));
        // Another controller under the same name starts over.
        pcs.get_mut("gip0.0").unwrap().read = read();
        pcs.get_mut("gip0.0").unwrap().choose("A", "B");
        assert!(!pcs.update(&[identity("gip0.0", "input4"), elite.clone()]));
        assert!(pcs.update(&[identity("gip0.0", "input7")]));
        let entry = pcs.get("gip0.0").unwrap();
        assert!(entry.edits().is_empty() && entry.read == Read::Waiting);
    }

    #[test]
    fn a_late_restore_keeps_the_changes_of_other_parts() {
        let mut pcs = Pcs::default();
        pcs.update(&[identity("gip0.0", "input4")]);
        pcs.take(
            "gip0.0",
            "input4",
            Read::Settings(Settings::default()),
            "input4",
        );
        pcs.get_mut("gip0.0").unwrap().choose("B", "X");
        pcs.take("gip0.0", "input4", Read::Settings(demo()), "input4");
        let words: Vec<String> = pcs
            .get("gip0.0")
            .unwrap()
            .edits()
            .iter()
            .map(Edit::to_string)
            .collect();
        assert_eq!(words, ["B:B:X"]);
    }

    #[test]
    fn save_with_the_connection_of_the_read() {
        let temp = Temp::new("pc-save");
        let pad = Pad::new(&temp.0, 0, 43, true);
        let root = Root::new(&temp.0);
        let mut pcs = read(&root, "gip0.0");
        pcs.get_mut("gip0.0").unwrap().choose("Share", "A");
        pcs.get_mut("gip0.0")
            .unwrap()
            .slide(Part::Grip(Side::Left), 40);
        let (ticket, job) = pcs.start_save("gip0.0", &root).unwrap();
        assert!(pcs.saving());
        assert_eq!(
            pcs.get("gip0.0").unwrap().save_text().split('.').next(),
            Some("Enter your password in the window that opens")
        );
        // While it saves nothing changes.
        pcs.get_mut("gip0.0").unwrap().choose("A", "B");
        assert!(pcs.start_save("gip0.0", &root).is_none());
        let calls = Arc::new(Mutex::new(Vec::new()));
        let report = perform(&job, &helper(&temp.0, calls.clone()));
        assert_eq!(report.text, "Saved and checked.");
        assert_eq!(
            *calls.lock().unwrap(),
            ["gip0.0 input43 Share:Share:A left-grip:100:40"]
        );
        assert!(pcs.finish_save(ticket, report));
        let entry = pcs.get("gip0.0").unwrap();
        assert_eq!(entry.base(), Some(&pad.settings()));
        assert!(entry.edits().is_empty());
        assert_eq!(entry.save_text(), "Saved and checked.");
        let kept = temp.0.join(pc::KEPT).join("SERIAL043");
        assert_eq!(
            std::fs::read_to_string(kept).unwrap(),
            format!("{}\n", pad.settings())
        );
        assert!(!pcs.finish_save(ticket, report_of("late")));
    }

    fn report_of(text: &str) -> Report {
        Report {
            text: text.into(),
            settings: None,
        }
    }

    #[test]
    fn another_controller_at_the_name_is_refused_before_the_password() {
        let temp = Temp::new("pc-swapped");
        let pad = Pad::new(&temp.0, 0, 43, true);
        let root = Root::new(&temp.0);
        let mut pcs = read(&root, "gip0.0");
        pcs.get_mut("gip0.0").unwrap().choose("A", "B");
        let (_, job) = pcs.start_save("gip0.0", &root).unwrap();
        pad.reconnect(44);
        let never: Runner = Arc::new(|_, _, _| panic!("no password window"));
        let report = perform(&job, &never);
        assert_eq!(
            report.text,
            "Nothing was saved: another controller is connected by now."
        );
        assert_eq!(pad.settings(), Settings::default());
        // Even past this check, the helper refuses the old connection.
        let calls = Arc::new(Mutex::new(Vec::new()));
        let edits = [edit("A:A:B")];
        let ran = helper(&temp.0, calls)("gip0.0", "input43", &edits);
        assert!(matches!(ran, Ran::Failed(Failure::Refused(_))), "{ran:?}");
    }

    #[test]
    fn changed_settings_or_an_older_driver_are_not_saved() {
        let temp = Temp::new("pc-changed");
        let pad = Pad::new(&temp.0, 0, 43, true);
        let root = Root::new(&temp.0);
        let mut pcs = read(&root, "gip0.0");
        pcs.get_mut("gip0.0").unwrap().choose("A", "B");
        let (ticket, job) = pcs.start_save("gip0.0", &root).unwrap();
        pad.set(&demo());
        let never: Runner = Arc::new(|_, _, _| panic!("no password window"));
        let report = perform(&job, &never);
        assert!(report
            .text
            .starts_with("Nothing was saved: the settings have changed"));
        assert_eq!(report.settings, Some(demo()));
        pcs.finish_save(ticket, report);
        // The change stays, on top of what is there now.
        let entry = pcs.get("gip0.0").unwrap();
        assert_eq!(entry.base(), Some(&demo()));
        assert_eq!(entry.edits().len(), 1);

        std::fs::remove_file(pad.dir().join("settings")).unwrap();
        let report = perform(&job, &never);
        assert_eq!(
            report.text,
            "Nothing was saved: the driver no longer offers these settings."
        );
    }

    #[test]
    fn how_a_save_ends() {
        let temp = Temp::new("pc-ends");
        let pad = Pad::new(&temp.0, 0, 43, true);
        let root = Root::new(&temp.0);
        let job = Job {
            root: root.clone(),
            controller: "gip0.0".into(),
            connection: "input43".into(),
            stored: Settings::default(),
            edits: vec![edit("A:A:B")],
        };
        for (ran, text) in [
            (Ran::Cancelled, "Cancelled, nothing was saved."),
            (
                Ran::NotAllowed,
                "Nothing was saved: the password was not accepted.",
            ),
            (
                Ran::Saved,
                "The save was reported as done, but the check in this window failed. Look at \
                 the settings again.",
            ),
            (
                Ran::Failed(Failure::Refused("no".into())),
                "Nothing was saved: no.",
            ),
            (
                Ran::Failed(Failure::PutBack("the driver said no".into())),
                "Not saved: the driver said no. Your old settings are back.",
            ),
            (
                Ran::Broken("the helper was stopped".into()),
                "Nothing was saved: the helper was stopped.",
            ),
        ] {
            let ran = Arc::new(Mutex::new(Some(ran)));
            let run: Runner = Arc::new(move |_, _, _| ran.lock().unwrap().take().unwrap());
            assert_eq!(perform(&job, &run).text, text);
            assert_eq!(pad.settings(), Settings::default());
        }
        // Changed after all, though it failed.
        let changed = pad.dir();
        let run: Runner = Arc::new(move |_, _, _| {
            let mut s = Settings::default();
            s.set_grip(Side::Left, 3);
            std::fs::write(changed.join("settings"), format!("{s}\n")).unwrap();
            Ran::Broken("gone".into())
        });
        let report = perform(&job, &run);
        assert_eq!(
            report.text,
            "Saving failed: gone. Some settings may have changed."
        );
        assert_eq!(report.settings.map(|s| s.grip(Side::Left)), Some(3));
    }
}
