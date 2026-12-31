//! Elite 2 profiles: bytes in, data out.
//!
//! A [`Profile`] is the raw bytes of one mapping page and one curves page.
//! Known fields are read from and written into those bytes, so everything
//! else stays exactly as it was.

use std::fmt;

pub const MAPPING_LEN: usize = 56;
pub const CURVES_LEN: usize = 43;

// Offsets in the mapping page.
const PADDLES: usize = 1;
const BUTTONS: usize = 5;
const VIBRATION: usize = 28;
/// Four values, always the same in one profile, and what lies between them.
const RANGE: [usize; 4] = [32, 34, 38, 40];
const RANGE_GAPS: [usize; 8] = [33, 35, 36, 37, 39, 41, 42, 43];
const BRIGHTNESS: usize = 44;
const COLOR_MODE: usize = 45;
const RGB: usize = 46;
/// Offset in the curves page.
const CURVES: usize = 1;

const DEFAULT_COLOR: u8 = 0xff;
const CUSTOM_COLOR: u8 = 0x00;

/// One of the three profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    One,
    Two,
    Three,
}

/// Page numbers `(mapping, curves)` of a profile or of its shift layer.
pub fn page_numbers(slot: Slot, shift: bool) -> (u8, u8) {
    let mapping = 0x20 + 2 * slot as u8 + if shift { 6 } else { 0 };
    (mapping, mapping + 1)
}

/// In page order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Paddle {
    RightInner,
    RightOuter,
    LeftInner,
    LeftOuter,
}

/// A physical control that can be remapped, in page order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    A,
    B,
    X,
    Y,
    Up,
    Down,
    Left,
    Right,
    LeftBumper,
    RightBumper,
    LeftStickPress,
    RightStickPress,
}

/// What a paddle or control does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Nothing,
    A,
    B,
    X,
    Y,
    Up,
    Down,
    Left,
    Right,
    LeftBumper,
    RightBumper,
    LeftStickPress,
    RightStickPress,
    Unknown(u8),
}

impl Button {
    pub fn from_code(code: u8) -> Self {
        match code {
            0x00 => Button::Nothing,
            0x04 => Button::A,
            0x05 => Button::B,
            0x06 => Button::X,
            0x07 => Button::Y,
            0x08 => Button::Up,
            0x09 => Button::Down,
            0x0a => Button::Left,
            0x0b => Button::Right,
            0x0c => Button::LeftBumper,
            0x0d => Button::RightBumper,
            0x0e => Button::LeftStickPress,
            0x0f => Button::RightStickPress,
            other => Button::Unknown(other),
        }
    }

    pub fn code(self) -> u8 {
        match self {
            Button::Nothing => 0x00,
            Button::A => 0x04,
            Button::B => 0x05,
            Button::X => 0x06,
            Button::Y => 0x07,
            Button::Up => 0x08,
            Button::Down => 0x09,
            Button::Left => 0x0a,
            Button::Right => 0x0b,
            Button::LeftBumper => 0x0c,
            Button::RightBumper => 0x0d,
            Button::LeftStickPress => 0x0e,
            Button::RightStickPress => 0x0f,
            Button::Unknown(code) => code,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightColor {
    Default,
    /// Red, green, blue.
    Custom([u8; 3]),
    /// A color mode byte we do not know.
    Unknown(u8),
}

/// A vibration motor, in page order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motor {
    RightGrip,
    LeftGrip,
    RightTrigger,
    LeftTrigger,
}

/// Three points `(x, y)`.
pub type Curve = [(u8, u8); 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileError {
    MappingLength(usize),
    CurvesLength(usize),
    Brightness(u8),
}

impl fmt::Display for ProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ProfileError::MappingLength(n) => {
                write!(f, "mapping page has {n} bytes, expected {MAPPING_LEN}")
            }
            ProfileError::CurvesLength(n) => {
                write!(f, "curves page has {n} bytes, expected {CURVES_LEN}")
            }
            ProfileError::Brightness(n) => write!(f, "brightness {n} is above 100"),
        }
    }
}

impl std::error::Error for ProfileError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    mapping: [u8; MAPPING_LEN],
    curves: [u8; CURVES_LEN],
}

impl Profile {
    pub fn from_pages(mapping: &[u8], curves: &[u8]) -> Result<Self, ProfileError> {
        Ok(Profile {
            mapping: mapping
                .try_into()
                .map_err(|_| ProfileError::MappingLength(mapping.len()))?,
            curves: curves
                .try_into()
                .map_err(|_| ProfileError::CurvesLength(curves.len()))?,
        })
    }

    /// `(mapping, curves)`: the original bytes plus whatever the setters changed.
    pub fn to_pages(&self) -> (Vec<u8>, Vec<u8>) {
        (self.mapping.to_vec(), self.curves.to_vec())
    }

    pub fn paddle(&self, paddle: Paddle) -> Button {
        Button::from_code(self.mapping[PADDLES + paddle as usize])
    }

    pub fn set_paddle(&mut self, paddle: Paddle, button: Button) {
        self.mapping[PADDLES + paddle as usize] = button.code();
    }

    pub fn button(&self, input: Input) -> Button {
        Button::from_code(self.mapping[BUTTONS + input as usize])
    }

    pub fn set_button(&mut self, input: Input, button: Button) {
        self.mapping[BUTTONS + input as usize] = button.code();
    }

    /// 0 to 100, as stored.
    pub fn brightness(&self) -> u8 {
        self.mapping[BRIGHTNESS]
    }

    pub fn set_brightness(&mut self, percent: u8) -> Result<(), ProfileError> {
        if percent > 100 {
            return Err(ProfileError::Brightness(percent));
        }
        self.mapping[BRIGHTNESS] = percent;
        Ok(())
    }

    pub fn color(&self) -> LightColor {
        match self.mapping[COLOR_MODE] {
            DEFAULT_COLOR => LightColor::Default,
            CUSTOM_COLOR => LightColor::Custom([
                self.mapping[RGB],
                self.mapping[RGB + 1],
                self.mapping[RGB + 2],
            ]),
            other => LightColor::Unknown(other),
        }
    }

    /// The stored red, green and blue bytes are left as they are.
    pub fn set_default_color(&mut self) {
        self.mapping[COLOR_MODE] = DEFAULT_COLOR;
    }

    pub fn set_custom_color(&mut self, rgb: [u8; 3]) {
        self.mapping[COLOR_MODE] = CUSTOM_COLOR;
        self.mapping[RGB..RGB + 3].copy_from_slice(&rgb);
    }

    /// Strength of a motor, 0 to 100. A profile never saved by an app can hold
    /// 255, which counts as full.
    pub fn vibration(&self, motor: Motor) -> u8 {
        self.mapping[VIBRATION + motor as usize].min(100)
    }

    pub fn set_vibration(&mut self, motor: Motor, percent: u8) {
        self.mapping[VIBRATION + motor as usize] = percent.min(100);
    }

    /// How much of a trigger's way counts, 255 for all of it. `None` if the
    /// four stored values differ, which no profile seen so far does.
    pub fn trigger_range(&self) -> Option<u8> {
        let first = self.mapping[RANGE[0]];
        let same = RANGE.iter().all(|at| self.mapping[*at] == first);
        let empty = RANGE_GAPS.iter().all(|at| self.mapping[*at] == 0);
        (same && empty).then_some(first)
    }

    /// All four at once, as the maker's app does.
    pub fn set_trigger_range(&mut self, range: u8) {
        for at in RANGE {
            self.mapping[at] = range;
        }
    }

    /// Whether everything that has no setter here is the same, byte by byte.
    pub fn same_rest(&self, other: &Profile) -> bool {
        let known = |at: usize| {
            (PADDLES..BUTTONS + 12).contains(&at)
                || (VIBRATION..VIBRATION + 4).contains(&at)
                || RANGE.contains(&at)
                || (BRIGHTNESS..RGB + 3).contains(&at)
        };
        let same = |at: usize| self.mapping[at] == other.mapping[at];
        self.curves == other.curves && (0..MAPPING_LEN).all(|at| known(at) || same(at))
    }

    /// Left X, left Y, right X, right Y.
    pub fn curves(&self) -> [Curve; 4] {
        std::array::from_fn(|curve| {
            std::array::from_fn(|point| {
                let at = CURVES + curve * 6 + point * 2;
                (self.curves[at], self.curves[at + 1])
            })
        })
    }
}
