//! Changes to the profiles of an Elite Series 2: what may be changed,
//! and how it is written, checked and put back. Only root may write, so all
//! of [`save`] runs in the small helper program, never in the window.

use crate::profile::{
    page_numbers, Button, Input, LightColor, Motor, Paddle, Profile, Slot, CURVES_LEN, MAPPING_LEN,
};
use crate::stored::{read_page, Profiles, SLOTS};
use crate::xone::{controller_number, DEVICES};
use crate::Root;
use std::collections::BTreeMap;
use std::fmt;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

/// Where the package puts the helper, below the root folder.
pub const HELPER: &str = "usr/lib/controla-x/controla-x-save";

/// First bytes of mapping pages whose paddles are known to work as stored.
const KNOWN_FLAGS: [u8; 2] = [0x10, 0x11];

/// Something that can be changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Paddle(Paddle),
    Button(Input),
    Brightness,
    Color,
    Vibration(Motor),
    /// Both triggers together.
    TriggerRange,
}

/// What a part is set to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value {
    /// For paddles and buttons.
    Button(Button),
    /// For brightness, vibration and the trigger range.
    Percent(u8),
    Color(LightColor),
}

/// Names as they appear on the helper's command line.
const PARTS: [(&str, Part); 23] = [
    ("upper-right-paddle", Part::Paddle(Paddle::RightInner)),
    ("lower-right-paddle", Part::Paddle(Paddle::RightOuter)),
    ("upper-left-paddle", Part::Paddle(Paddle::LeftInner)),
    ("lower-left-paddle", Part::Paddle(Paddle::LeftOuter)),
    ("A", Part::Button(Input::A)),
    ("B", Part::Button(Input::B)),
    ("X", Part::Button(Input::X)),
    ("Y", Part::Button(Input::Y)),
    ("up", Part::Button(Input::Up)),
    ("down", Part::Button(Input::Down)),
    ("left", Part::Button(Input::Left)),
    ("right", Part::Button(Input::Right)),
    ("LB", Part::Button(Input::LeftBumper)),
    ("RB", Part::Button(Input::RightBumper)),
    ("LS", Part::Button(Input::LeftStickPress)),
    ("RS", Part::Button(Input::RightStickPress)),
    ("light-brightness", Part::Brightness),
    ("light-color", Part::Color),
    ("left-grip-vibration", Part::Vibration(Motor::LeftGrip)),
    ("right-grip-vibration", Part::Vibration(Motor::RightGrip)),
    (
        "left-trigger-vibration",
        Part::Vibration(Motor::LeftTrigger),
    ),
    (
        "right-trigger-vibration",
        Part::Vibration(Motor::RightTrigger),
    ),
    ("trigger-range", Part::TriggerRange),
];

pub(crate) const BUTTONS: [(&str, Button); 13] = [
    ("nothing", Button::Nothing),
    ("A", Button::A),
    ("B", Button::B),
    ("X", Button::X),
    ("Y", Button::Y),
    ("up", Button::Up),
    ("down", Button::Down),
    ("left", Button::Left),
    ("right", Button::Right),
    ("LB", Button::LeftBumper),
    ("RB", Button::RightBumper),
    ("LS", Button::LeftStickPress),
    ("RS", Button::RightStickPress),
];

/// `B`, `60%`, `#20c0a0` or `default`.
impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Button(button) => {
                let found = BUTTONS.iter().find(|b| b.1 == *button);
                f.write_str(found.map_or("unknown", |b| b.0))
            }
            Value::Percent(percent) => write!(f, "{percent}%"),
            Value::Color(LightColor::Default) => f.write_str("default"),
            Value::Color(LightColor::Custom([r, g, b])) => write!(f, "#{r:02x}{g:02x}{b:02x}"),
            Value::Color(LightColor::Unknown(_)) => f.write_str("unknown"),
        }
    }
}

impl Value {
    /// The value of this kind of part. `None` for anything not written exactly
    /// as [`Value`] prints it.
    fn parse(part: Part, text: &str) -> Option<Value> {
        let value = match part {
            Part::Paddle(_) | Part::Button(_) => {
                Value::Button(BUTTONS.iter().find(|b| b.0 == text)?.1)
            }
            Part::Color if text == "default" => Value::Color(LightColor::Default),
            Part::Color => {
                let number = u32::from_str_radix(text.strip_prefix('#')?, 16).ok()?;
                let [_, r, g, b] = number.to_be_bytes();
                Value::Color(LightColor::Custom([r, g, b]))
            }
            _ => Value::Percent(text.strip_suffix('%')?.parse().ok()?),
        };
        (value.to_string() == text).then_some(value)
    }

    /// Whether this may be stored for a part.
    fn fits(self, part: Part) -> bool {
        match (part, self) {
            (Part::Paddle(_) | Part::Button(_), Value::Button(button)) => {
                !matches!(button, Button::Unknown(_))
            }
            (Part::Color, Value::Color(color)) => !matches!(color, LightColor::Unknown(_)),
            // Nothing at all is not known to be safe for a trigger.
            (Part::TriggerRange, Value::Percent(percent)) => (1..=100).contains(&percent),
            (Part::Brightness | Part::Vibration(_), Value::Percent(percent)) => percent <= 100,
            _ => false,
        }
    }
}

/// One change: a part of a profile, what it is set to now and what it shall be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edit {
    /// Position in [`SLOTS`].
    pub slot: usize,
    pub part: Part,
    pub from: Value,
    pub to: Value,
}

/// `profile-1:upper-right-paddle:B:A`, readable in the password window.
impl fmt::Display for Edit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let part = PARTS.iter().find(|p| p.1 == self.part);
        let part = part.map_or("unknown", |p| p.0);
        let slot = self.slot + 1;
        write!(f, "profile-{slot}:{part}:{}:{}", self.from, self.to)
    }
}

impl Edit {
    pub fn parse(text: &str) -> Option<Edit> {
        let mut words = text.split(':');
        let slot = match words.next()? {
            "profile-1" => 0,
            "profile-2" => 1,
            "profile-3" => 2,
            _ => return None,
        };
        let part = words.next()?;
        let part = PARTS.iter().find(|p| p.0 == part)?.1;
        let from = Value::parse(part, words.next()?)?;
        let to = Value::parse(part, words.next()?)?;
        words.next().is_none().then_some(Edit {
            slot,
            part,
            from,
            to,
        })
    }
}

/// What a part is set to; `None` if the stored bytes are not understood.
pub fn get(profile: &Profile, part: Part) -> Option<Value> {
    Some(match part {
        Part::Paddle(paddle) => Value::Button(profile.paddle(paddle)),
        Part::Button(input) => Value::Button(profile.button(input)),
        Part::Brightness => Value::Percent(Some(profile.brightness()).filter(|b| *b <= 100)?),
        Part::Color => match profile.color() {
            LightColor::Unknown(_) => return None,
            color => Value::Color(color),
        },
        Part::Vibration(motor) => Value::Percent(profile.vibration(motor)),
        Part::TriggerRange => {
            let range = u32::from(profile.trigger_range()?);
            Value::Percent(((range * 100 + 127) / 255) as u8)
        }
    })
}

/// False, and nothing changed, if the value is not one for this part. A part
/// that is set to it already keeps its exact bytes.
pub fn set(profile: &mut Profile, part: Part, value: Value) -> bool {
    if !value.fits(part) {
        return false;
    }
    if get(profile, part) == Some(value) {
        return true;
    }
    match (part, value) {
        (Part::Paddle(paddle), Value::Button(button)) => profile.set_paddle(paddle, button),
        (Part::Button(input), Value::Button(button)) => profile.set_button(input, button),
        (Part::Brightness, Value::Percent(n)) => return profile.set_brightness(n).is_ok(),
        (Part::Color, Value::Color(LightColor::Custom(rgb))) => profile.set_custom_color(rgb),
        (Part::Color, Value::Color(LightColor::Default)) => profile.set_default_color(),
        (Part::Vibration(motor), Value::Percent(n)) => profile.set_vibration(motor, n),
        (Part::TriggerRange, Value::Percent(n)) => {
            profile.set_trigger_range(((u32::from(n) * 255 + 50) / 100) as u8);
        }
        _ => return false,
    }
    true
}

/// Whether the settings a part belongs to are understood. If not, a change
/// might not do what it says.
pub fn editable(profile: &Profile, part: Part) -> bool {
    let page = profile.to_pages().0;
    let buttons = || {
        let known = |code: &u8| !matches!(Button::from_code(*code), Button::Unknown(_));
        page[1..17].iter().all(known) && page[17..28].iter().all(|b| *b == 0) && page[55] == 0
    };
    KNOWN_FLAGS.contains(&page[0])
        && match part {
            Part::Paddle(_) | Part::Button(_) => buttons(),
            _ => get(profile, part).is_some(),
        }
}

/// The stored bytes of the parts that [`get`] may not understand.
fn raw(profile: &Profile, part: Part) -> Vec<u8> {
    let page = profile.to_pages().0;
    match part {
        Part::Brightness => page[44..45].to_vec(),
        Part::Color => page[45..49].to_vec(),
        Part::TriggerRange => page[32..44].to_vec(),
        _ => Vec::new(),
    }
}

/// The changes that bring the settings of `old` back, and whether they bring
/// back everything `old` holds.
pub fn restore(now: &Profiles, old: &Profiles) -> (Vec<Edit>, bool) {
    let mut edits = Vec::new();
    let mut whole = true;
    for (slot, (now, old)) in now.slots.iter().zip(&old.slots).enumerate() {
        whole &= now.shift == old.shift && now.profile.same_rest(&old.profile);
        for (_, part) in PARTS {
            let (from, to) = (get(&now.profile, part), get(&old.profile, part));
            if from == to {
                // Two settings that are not understood may still differ.
                whole &= from.is_some() || raw(&now.profile, part) == raw(&old.profile, part);
                continue;
            }
            match (from, to) {
                (Some(from), Some(to))
                    if editable(&now.profile, part)
                        && editable(&old.profile, part)
                        && to.fits(part) =>
                {
                    edits.push(Edit {
                        slot,
                        part,
                        from,
                        to,
                    });
                }
                _ => whole = false,
            }
        }
    }
    (edits, whole)
}

/// The profiles as they will be after a save.
pub fn edited(profiles: &Profiles, edits: &[Edit]) -> Profiles {
    let mut result = profiles.clone();
    for edit in edits {
        if let Some(layers) = result.slots.get_mut(edit.slot) {
            set(&mut layers.profile, edit.part, edit.to);
        }
    }
    result
}

/// Why the profiles of a controller cannot be saved on this system.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Blocked {
    Driver,
    Helper,
}

/// Looks at the files only; nothing is asked of the controller.
pub fn blocked(root: &Root, controller: &str) -> Option<Blocked> {
    let mode = |path: PathBuf| std::fs::metadata(path).map(|m| m.permissions().mode());
    let page = root.path(DEVICES).join(controller).join("profiles/page_20");
    if !mode(page).is_ok_and(|m| m & 0o200 != 0) {
        return Some(Blocked::Driver);
    }
    if !helper_installed(root) {
        return Some(Blocked::Helper);
    }
    None
}

/// The helper program is there and may be run.
pub fn helper_installed(root: &Root) -> bool {
    let mode = std::fs::metadata(root.path(HELPER)).map(|m| m.permissions().mode());
    mode.is_ok_and(|m| m & 0o111 != 0)
}

/// How a save failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Nothing was written.
    Refused(String),
    /// Something went wrong; every page is as it was before.
    PutBack(String),
    /// Something went wrong and the old settings could not be put back.
    Damaged(String),
}

impl Failure {
    /// Exit status of the helper; pkexec itself uses 126 and 127.
    pub fn status(&self) -> u8 {
        match self {
            Failure::Refused(_) => 10,
            Failure::PutBack(_) => 11,
            Failure::Damaged(_) => 12,
        }
    }

    pub fn from_status(status: i32, why: String) -> Option<Failure> {
        match status {
            10 => Some(Failure::Refused(why)),
            11 => Some(Failure::PutBack(why)),
            12 => Some(Failure::Damaged(why)),
            _ => None,
        }
    }

    pub fn why(&self) -> &str {
        match self {
            Failure::Refused(why) | Failure::PutBack(why) | Failure::Damaged(why) => why,
        }
    }
}

/// The stored pages of one controller.
pub trait Pages {
    fn read(&mut self, page: u8) -> Result<Vec<u8>, String>;
    fn write(&mut self, page: u8, data: &[u8]) -> Result<(), String>;
}

/// The files of the patched driver.
pub struct Device(PathBuf);

impl Device {
    /// `None` unless this is the plain name of a controller.
    pub fn new(root: &Root, controller: &str) -> Option<Device> {
        let number = controller_number(controller)?;
        // Built anew, so that only a number comes from outside.
        let dir = root.path(DEVICES).join(format!("gip{number}.0/profiles"));
        Some(Device(dir))
    }
}

impl Pages for Device {
    fn read(&mut self, page: u8) -> Result<Vec<u8>, String> {
        read_page(&self.0, page).map(|(_, data)| data)
    }

    fn write(&mut self, page: u8, data: &[u8]) -> Result<(), String> {
        let name = format!("page_{page:02x}");
        let text: String = data.iter().map(|b| format!("{b:02x}")).collect();
        // Never creates a file, and hands over the page in one piece.
        let mut file = OpenOptions::new()
            .write(true)
            .open(self.0.join(&name))
            .map_err(|e| format!("cannot open {name}: {e}"))?;
        match file.write(text.as_bytes()) {
            Ok(n) if n == text.len() => Ok(()),
            Ok(_) => Err(format!("{name} was not taken whole")),
            Err(e) => Err(format!("{name} was not taken: {e}")),
        }
    }
}

type All = BTreeMap<u8, Vec<u8>>;

fn read_all(pages: &mut impl Pages) -> Result<All, String> {
    (0x20..=0x2b_u8)
        .map(|page| {
            let data = pages.read(page)?;
            let expected = if page % 2 == 0 {
                MAPPING_LEN
            } else {
                CURVES_LEN
            };
            if data.len() != expected {
                return Err(format!("page {page:02x} has a wrong length"));
            }
            Ok((page, data))
        })
        .collect()
}

/// All pages with the edits in them, or why they are refused.
fn plan(before: &All, edits: &[Edit]) -> Result<All, String> {
    if edits.is_empty() {
        return Err("there is nothing to change".into());
    }
    let mut after = before.clone();
    for (i, edit) in edits.iter().enumerate() {
        let slot: Slot = *SLOTS.get(edit.slot).ok_or("there is no such profile")?;
        let same = |e: &Edit| (e.slot, e.part) == (edit.slot, edit.part);
        if edits[..i].iter().any(same) {
            return Err("a setting is named twice".into());
        }
        let (mapping, curves) = page_numbers(slot, false);
        let mut profile =
            Profile::from_pages(&after[&mapping], &after[&curves]).map_err(|e| e.to_string())?;
        if !editable(&profile, edit.part) {
            return Err(format!(
                "profile {} has settings the app does not understand",
                edit.slot + 1
            ));
        }
        if get(&profile, edit.part) != Some(edit.from) {
            return Err("the controller holds other settings than expected".into());
        }
        if !set(&mut profile, edit.part, edit.to) {
            return Err("a new setting is not known".into());
        }
        after.insert(mapping, profile.to_pages().0);
    }
    Ok(after)
}

/// Writes the edits and compares all twelve pages afterwards. If anything is
/// not as planned, the pages it wrote are put back.
pub fn save(pages: &mut impl Pages, edits: &[Edit]) -> Result<(), Failure> {
    let before = read_all(pages).map_err(Failure::Refused)?;
    let after = plan(&before, edits).map_err(Failure::Refused)?;
    let changed: Vec<u8> = (0x20..=0x2b)
        .filter(|page| before[page] != after[page])
        .collect();
    if changed.is_empty() {
        return Err(Failure::Refused("there is nothing to change".into()));
    }
    let mut why = String::new();
    for page in &changed {
        if let Err(error) = pages.write(*page, &after[page]) {
            why = error;
            break;
        }
    }
    if why.is_empty() {
        match read_all(pages) {
            Ok(now) if now == after => return Ok(()),
            Ok(_) => why = "the controller holds something else than was written".into(),
            Err(error) => why = error,
        }
    }
    // An error does not say whether a page was stored, so all are put back,
    // even those that read as before: a page that was not confirmed reads
    // fine until the controller is switched off.
    let mut confirmed = true;
    for page in &changed {
        confirmed &= pages.write(*page, &before[page]).is_ok();
    }
    match read_all(pages) {
        Ok(now) if confirmed && now == before => Err(Failure::PutBack(why)),
        _ => Err(Failure::Damaged(why)),
    }
}
