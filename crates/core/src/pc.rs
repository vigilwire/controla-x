//! Settings of a controller without paddles, such as the Series X|S. Such a
//! controller stores nothing itself: the patched driver applies 18 bytes that
//! this PC keeps, one file per controller, and puts them back through udev
//! each time the controller connects. All writing runs in the helper program.
//! Over Bluetooth the same, with our Bluetooth driver: kept apart by the
//! address, which is never printed.

pub use crate::kept::Serial;
use crate::kept::{self, Device, Kept, Line};
use crate::profile::{Button, Input};
use crate::write::{Failure, BUTTONS};
use crate::Root;
use std::fmt;

/// Where the settings of each controller are kept, below the root folder.
pub const KEPT: &str = "etc/controla-x/controllers";

/// Number of bytes in the driver's file.
pub const LEN: usize = 18;

/// The only format there is so far.
const FORMAT: u8 = 0x01;
/// Bytes 1 to 12: the controls in the order of [`Input`].
const BUTTONS_AT: usize = 1;
const SHARE_AT: usize = 13;
const TRIGGERS_AT: usize = 14;
const GRIPS_AT: usize = 16;
/// Code of the Share button as a target.
const SHARE: u8 = 0x10;

/// The driver's file.
const FILE: &str = "settings";

/// A control whose action can be changed. View, Menu and Guide cannot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Button(Input),
    Share,
}

/// What a control sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Button(Button),
    Share,
}

impl Action {
    fn from_code(code: u8) -> Action {
        match code {
            SHARE => Action::Share,
            code => Action::Button(Button::from_code(code)),
        }
    }

    fn code(self) -> u8 {
        match self {
            Action::Share => SHARE,
            Action::Button(button) => button.code(),
        }
    }

    /// Whether the driver takes it. `Unknown(0x10)` is no second Share.
    fn known(self) -> bool {
        !matches!(self, Action::Button(Button::Unknown(_)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    fn offset(self) -> usize {
        match self {
            Side::Left => 0,
            Side::Right => 1,
        }
    }
}

const INPUTS: [Input; 12] = [
    Input::A,
    Input::B,
    Input::X,
    Input::Y,
    Input::Up,
    Input::Down,
    Input::Left,
    Input::Right,
    Input::LeftBumper,
    Input::RightBumper,
    Input::LeftStickPress,
    Input::RightStickPress,
];

/// The 18 bytes, always valid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings([u8; LEN]);

/// Every control sends itself, full trigger way, full vibration.
impl Default for Settings {
    fn default() -> Self {
        let mut bytes = [0; LEN];
        bytes[0] = FORMAT;
        for input in INPUTS {
            bytes[BUTTONS_AT + input as usize] = button_of(input).code();
        }
        bytes[SHARE_AT] = SHARE;
        bytes[TRIGGERS_AT..TRIGGERS_AT + 2].fill(100);
        bytes[GRIPS_AT..GRIPS_AT + 2].fill(100);
        Settings(bytes)
    }
}

/// The button that a control sends by default.
fn button_of(input: Input) -> Button {
    Button::from_code(0x04 + input as u8)
}

/// Lower-case hex, without the newline.
impl fmt::Display for Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl Settings {
    /// Exactly what the driver gives: 36 lower-case hex digits and at most one
    /// newline, with every byte allowed.
    pub fn parse(text: &[u8]) -> Option<Settings> {
        let text = text.strip_suffix(b"\n").unwrap_or(text);
        if text.len() != 2 * LEN {
            return None;
        }
        let digit = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        };
        let mut bytes = [0; LEN];
        for (byte, pair) in bytes.iter_mut().zip(text.chunks(2)) {
            *byte = digit(pair[0])? << 4 | digit(pair[1])?;
        }
        let settings = Settings(bytes);
        settings.valid().then_some(settings)
    }

    fn valid(&self) -> bool {
        let actions = self.0[BUTTONS_AT..=SHARE_AT].iter();
        self.0[0] == FORMAT
            && actions.copied().all(|code| Action::from_code(code).known())
            && self.0[TRIGGERS_AT..TRIGGERS_AT + 2]
                .iter()
                .all(|p| (1..=100).contains(p))
            && self.0[GRIPS_AT..GRIPS_AT + 2].iter().all(|p| *p <= 100)
    }

    pub fn is_default(&self) -> bool {
        *self == Settings::default()
    }

    pub fn button(&self, control: Control) -> Action {
        Action::from_code(self.0[action_at(control)])
    }

    /// False, and nothing changed, for an action the driver does not know.
    pub fn set_button(&mut self, control: Control, action: Action) -> bool {
        if !action.known() {
            return false;
        }
        self.0[action_at(control)] = action.code();
        true
    }

    /// How far a trigger is pulled for full power, 1 to 100 percent.
    pub fn trigger(&self, side: Side) -> u8 {
        self.0[TRIGGERS_AT + side.offset()]
    }

    pub fn set_trigger(&mut self, side: Side, percent: u8) -> bool {
        let fits = (1..=100).contains(&percent);
        if fits {
            self.0[TRIGGERS_AT + side.offset()] = percent;
        }
        fits
    }

    /// Strength of a grip motor, 0 to 100 percent.
    pub fn grip(&self, side: Side) -> u8 {
        self.0[GRIPS_AT + side.offset()]
    }

    pub fn set_grip(&mut self, side: Side, percent: u8) -> bool {
        let fits = percent <= 100;
        if fits {
            self.0[GRIPS_AT + side.offset()] = percent;
        }
        fits
    }

    pub fn get(&self, part: Part) -> Value {
        match part {
            Part::Button(control) => Value::Button(self.button(control)),
            Part::Trigger(side) => Value::Percent(self.trigger(side)),
            Part::Grip(side) => Value::Percent(self.grip(side)),
        }
    }

    /// False, and nothing changed, if the value is not one for this part.
    pub fn set(&mut self, part: Part, value: Value) -> bool {
        match (part, value) {
            (Part::Button(control), Value::Button(action)) => self.set_button(control, action),
            (Part::Trigger(side), Value::Percent(n)) => self.set_trigger(side, n),
            (Part::Grip(side), Value::Percent(n)) => self.set_grip(side, n),
            _ => false,
        }
    }
}

fn action_at(control: Control) -> usize {
    match control {
        Control::Button(input) => BUTTONS_AT + input as usize,
        Control::Share => SHARE_AT,
    }
}

/// Something that can be changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Button(Control),
    Trigger(Side),
    Grip(Side),
}

/// What a part is set to: an action for buttons, a percentage otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value {
    Button(Action),
    Percent(u8),
}

/// Names as they appear on the helper's command line.
const PARTS: [(&str, Part); 17] = [
    ("A", Part::Button(Control::Button(Input::A))),
    ("B", Part::Button(Control::Button(Input::B))),
    ("X", Part::Button(Control::Button(Input::X))),
    ("Y", Part::Button(Control::Button(Input::Y))),
    ("up", Part::Button(Control::Button(Input::Up))),
    ("down", Part::Button(Control::Button(Input::Down))),
    ("left", Part::Button(Control::Button(Input::Left))),
    ("right", Part::Button(Control::Button(Input::Right))),
    ("LB", Part::Button(Control::Button(Input::LeftBumper))),
    ("RB", Part::Button(Control::Button(Input::RightBumper))),
    ("LS", Part::Button(Control::Button(Input::LeftStickPress))),
    ("RS", Part::Button(Control::Button(Input::RightStickPress))),
    ("Share", Part::Button(Control::Share)),
    ("left-trigger", Part::Trigger(Side::Left)),
    ("right-trigger", Part::Trigger(Side::Right)),
    ("left-grip", Part::Grip(Side::Left)),
    ("right-grip", Part::Grip(Side::Right)),
];

/// The most edits one save can hold: one per part.
pub const MOST: usize = PARTS.len();

/// `B`, `Share` or `60`.
impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Button(Action::Share) => f.write_str("Share"),
            Value::Button(Action::Button(button)) => {
                let found = BUTTONS.iter().find(|b| b.1 == *button);
                f.write_str(found.map_or("unknown", |b| b.0))
            }
            Value::Percent(percent) => write!(f, "{percent}"),
        }
    }
}

impl Value {
    /// `None` for anything not written exactly as [`Value`] prints it.
    fn parse(part: Part, text: &str) -> Option<Value> {
        let value = match part {
            Part::Button(_) if text == "Share" => Value::Button(Action::Share),
            Part::Button(_) => {
                Value::Button(Action::Button(BUTTONS.iter().find(|b| b.0 == text)?.1))
            }
            Part::Trigger(_) | Part::Grip(_) => Value::Percent(text.parse().ok()?),
        };
        (value.to_string() == text).then_some(value)
    }
}

/// One change: a part, what it is set to now and what it shall be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edit {
    pub part: Part,
    pub from: Value,
    pub to: Value,
}

/// `Share:Share:A` or `left-trigger:100:60`, readable in the password window.
impl fmt::Display for Edit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let part = PARTS.iter().find(|p| p.1 == self.part);
        let part = part.map_or("unknown", |p| p.0);
        write!(f, "{part}:{}:{}", self.from, self.to)
    }
}

impl Edit {
    pub fn parse(text: &str) -> Option<Edit> {
        let mut words = text.split(':');
        let part = words.next()?;
        let part = PARTS.iter().find(|p| p.0 == part)?.1;
        let from = Value::parse(part, words.next()?)?;
        let to = Value::parse(part, words.next()?)?;
        words.next().is_none().then_some(Edit { part, from, to })
    }
}

/// The settings with the edits in them, or why they are refused.
pub fn plan(before: &Settings, edits: &[Edit]) -> Result<Settings, String> {
    if edits.is_empty() {
        return Err("there is nothing to change".into());
    }
    let mut after = *before;
    for (i, edit) in edits.iter().enumerate() {
        if edits[..i].iter().any(|e| e.part == edit.part) {
            return Err("a setting is named twice".into());
        }
        if after.get(edit.part) != edit.from {
            return Err("the controller holds other settings than expected".into());
        }
        if !after.set(edit.part, edit.to) {
            return Err("a new setting is not known".into());
        }
    }
    if after == *before {
        return Err("there is nothing to change".into());
    }
    Ok(after)
}

impl Line for Settings {
    const NAME: &'static str = "settings";

    fn parse(text: &[u8]) -> Option<Settings> {
        Settings::parse(text)
    }
}

/// The settings the driver holds. `None` if it offers none for this
/// controller: an Elite, an older driver or no such controller. Over
/// Bluetooth too, with our Bluetooth driver.
pub fn read(root: &Root, controller: &str) -> Option<Result<Settings, String>> {
    kept::read_line(root, controller, FILE)
}

/// What the driver holds for a controller: the settings, or with
/// [`crate::stickfix::StickFix`] the stick correction.
pub trait Driver<T = Settings> {
    fn read(&mut self) -> Result<T, String>;
    fn write(&mut self, value: &T) -> Result<(), String>;
}

/// Saves edits to a controller without paddles and keeps them for the next
/// connection. `connection` is what [`connection`] gave when the edits were
/// made; another controller at that name by now is refused.
pub fn save(
    root: &Root,
    controller: &str,
    connection: &str,
    edits: &[Edit],
) -> Result<(), Failure> {
    let refused = |why: &str| Failure::Refused(why.into());
    if edits.is_empty() {
        return Err(refused("there is nothing to change"));
    }
    if edits.len() > MOST {
        return Err(refused("too many changes"));
    }
    let (mut device, serial) = kept::open_for_save::<Settings>(
        root,
        controller,
        connection,
        FILE,
        "the driver offers no settings for this controller",
        false,
    )?;
    save_to(&mut device, root, &serial, edits)
}

/// The part of [`save`] after the checks of the controller.
pub fn save_to(
    driver: &mut impl Driver,
    root: &Root,
    serial: &Serial,
    edits: &[Edit],
) -> Result<(), Failure> {
    let before = driver.read().map_err(Failure::Refused)?;
    let after = plan(&before, edits).map_err(Failure::Refused)?;
    let kept = Kept::new(root, KEPT, serial);
    kept::save_kept(driver, &kept, &before, &after, !after.is_default())
}

/// Gives a controller the settings kept for it, as udev asks when it
/// connects. Nothing kept, no serial number or no settings in the driver is
/// no failure: there is nothing to do.
pub fn restore(root: &Root, controller: &str) -> Result<(), Failure> {
    let device = Device::open(root, controller, FILE, Settings::NAME);
    let Some(mut device) = device.map_err(Failure::Refused)? else {
        return Ok(());
    };
    let Some(pad) = kept::pad(root, controller) else {
        return Ok(());
    };
    if pad.is_elite() {
        return Ok(());
    }
    let Some(serial) = pad.serial().map_err(Failure::Refused)? else {
        return Ok(());
    };
    restore_to(&mut device, root, &serial)
}

/// The part of [`restore`] after the checks of the controller.
pub fn restore_to(driver: &mut impl Driver, root: &Root, serial: &Serial) -> Result<(), Failure> {
    let kept = Kept::new(root, KEPT, serial);
    kept::restore_kept(driver, &kept, "the kept settings are damaged")
}
