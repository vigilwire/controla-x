//! The stick correction of our driver (`xone-sticks.patch`): center, low and
//! high of each axis and a round still zone per stick, 27 bytes that the PC
//! keeps per controller and puts back through udev each time it connects.
//! For every gamepad, the Elite too. Nothing is stored inside the controller.
//!
//! The limits and the correction are those of the driver's `sticks.h`, bit
//! for bit, so that the app can show the corrected stick before saving.

use crate::kept::{self, Device, Kept, Line};
use crate::pc::{self, Driver, Serial, Side};
use crate::sticks::{Measured, Meter};
use crate::write::Failure;
use crate::Root;
use std::fmt;

/// Where the correction of each controller is kept, below the root folder.
pub const KEPT: &str = "etc/controla-x/sticks";

/// Number of bytes in the driver's file.
pub const LEN: usize = 27;
/// The driver's files.
const FILE: &str = "sticks";
const RAW_FILE: &str = "sticks_raw";

const FORMAT: u8 = 0x01;
const ZONES_AT: usize = 25;

/// Lowest and highest value of an axis.
pub const MIN: i32 = -32768;
pub const MAX: i32 = 32767;
/// The center lies at most this far from 0.
pub const CENTER_LIMIT: i32 = 8192;
/// Each side reaches at least this far from the center: 60 %.
pub const REACH_MIN: i32 = 19660;
/// Largest still zone in percent.
pub const ZONE_MAX: u8 = 30;

/// Five resting places are needed.
const RESTS: usize = 5;

/// One axis as the input device reports it without a correction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Axis {
    pub center: i16,
    pub low: i16,
    pub high: i16,
}

impl Default for Axis {
    fn default() -> Self {
        Axis {
            center: 0,
            low: i16::MIN,
            high: i16::MAX,
        }
    }
}

impl Axis {
    fn valid(&self) -> bool {
        let (center, low, high) = (
            i32::from(self.center),
            i32::from(self.low),
            i32::from(self.high),
        );
        (-CENTER_LIMIT..=CENTER_LIMIT).contains(&center)
            && high - center >= REACH_MIN
            && center - low >= REACH_MIN
    }

    /// Each side of the center scaled by itself: the center gives 0, low
    /// -32768 and high 32767. As `sticks_axis`.
    pub fn correct(&self, v: i32) -> i32 {
        let (center, low, high) = (
            i64::from(self.center),
            i64::from(self.low),
            i64::from(self.high),
        );
        let d = i64::from(v) - center;
        if d > 0 {
            clamp(d * i64::from(MAX) / (high - center))
        } else if d < 0 {
            clamp(d * -i64::from(MIN) / (center - low))
        } else {
            0
        }
    }
}

fn clamp(v: i64) -> i32 {
    v.clamp(i64::from(MIN), i64::from(MAX)) as i32
}

/// The correction of one stick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stick {
    pub x: Axis,
    pub y: Axis,
    /// Still zone in percent, 0 to 30.
    pub zone: u8,
}

impl Stick {
    pub fn valid(&self) -> bool {
        self.x.valid() && self.y.valid() && self.zone <= ZONE_MAX
    }

    pub fn is_default(&self) -> bool {
        *self == Stick::default()
    }

    /// What the driver reports for these raw values, as `sticks_apply` does
    /// for one stick. Values outside -32768..32767 are held at the ends.
    pub fn correct(&self, [x, y]: [i32; 2]) -> [i32; 2] {
        let hold = |v: i32| v.clamp(MIN, MAX);
        let (x, y) = (self.x.correct(hold(x)), self.y.correct(hold(y)));
        zone(x, y, self.zone)
    }

    /// A correction from what the stick test measured, or why it cannot be
    /// made. The meter must be fed with the uncorrected values: our driver's
    /// `sticks_raw`, not the input events, which are already corrected.
    pub fn from_meter(meter: &Meter) -> Result<Stick, String> {
        Stick::from_measured(&meter.measured())
    }

    /// The part of [`Stick::from_meter`] after the meter.
    pub fn from_measured(m: &Measured) -> Result<Stick, String> {
        if m.range != [(MIN, MAX); 2] {
            return Err("the stick does not report the range of our driver".into());
        }
        if m.rests.len() < RESTS {
            return Err("push the stick and let it go five times first".into());
        }
        let Some(seen) = m.seen.filter(|_| m.around) else {
            return Err("roll the stick around the edge in every direction first".into());
        };
        let center = [0, 1].map(|axis| {
            let mut values: Vec<f64> = m.rests.iter().map(|r| r[axis]).collect();
            values.sort_by(f64::total_cmp);
            values[values.len() / 2].round() as i32
        });
        if center.iter().any(|c| c.abs() > CENTER_LIMIT) {
            return Err("the stick rests more than 25 % off the middle: it is worn".into());
        }
        let mut axes = [Axis::default(); 2];
        let mut shortest = MAX;
        for axis in 0..2 {
            let (lowest, highest) = seen[axis];
            let (below, above) = (center[axis] - lowest, highest - center[axis]);
            if below.min(above) < REACH_MIN {
                return Err("the stick reaches less than 60 % to one side: it is worn".into());
            }
            // 1 % inside what was measured, so that full is always reached.
            let inside = |far: i32| REACH_MIN.max(far * 99 / 100);
            let (below, above) = (inside(below), inside(above));
            shortest = shortest.min(below).min(above);
            axes[axis] = Axis {
                center: center[axis] as i16,
                low: (center[axis] - below) as i16,
                high: (center[axis] + above) as i16,
            };
        }
        let mut stick = Stick {
            x: axes[0],
            y: axes[1],
            zone: 0,
        };
        // How far the resting places lie from the center once corrected, and
        // the trembling grown as much as the shortest side grows.
        let full = f64::from(MAX);
        let farthest = m.rests.iter().map(|r| {
            let [x, y] = stick.correct([r[0].round() as i32, r[1].round() as i32]);
            f64::from(x).hypot(f64::from(y)) / full * 100.0
        });
        let farthest = farthest.fold(0.0, f64::max);
        let tremble = m.tremble / f64::from(shortest) * 100.0;
        let zone = (farthest + tremble + 1.0).ceil();
        stick.zone = zone.min(f64::from(ZONE_MAX)) as u8;
        Ok(stick)
    }

    /// Seven numbers written exactly as [`Stick`] prints them; the limits are
    /// not checked here.
    pub fn parse(text: &str) -> Option<Stick> {
        let numbers: Vec<i16> = text
            .split(',')
            .map(|n| n.parse().ok())
            .collect::<Option<_>>()?;
        let [cx, lx, hx, cy, ly, hy, zone] = numbers[..] else {
            return None;
        };
        let axis = |center, low, high| Axis { center, low, high };
        let stick = Stick {
            x: axis(cx, lx, hx),
            y: axis(cy, ly, hy),
            zone: u8::try_from(zone).ok()?,
        };
        (stick.to_string() == text).then_some(stick)
    }
}

/// Round still zone of `percent`, as `sticks_zone`.
fn zone(x: i32, y: i32, percent: u8) -> [i32; 2] {
    if percent == 0 {
        return [x, y];
    }
    let z = i64::from(MAX) * i64::from(percent) / 100;
    // At most 2 * 32768^2 = 2^31.
    let square = (i64::from(x) * i64::from(x) + i64::from(y) * i64::from(y)) as u32;
    let r = i64::from(square.isqrt());
    if r <= z {
        return [0, 0];
    }
    let den = (i64::from(MAX) - z) * r;
    [x, y].map(|v| clamp(i64::from(v) * (r - z) * i64::from(MAX) / den))
}

/// `center x, low x, high x, center y, low y, high y, still zone` with commas,
/// as the password window shows it.
impl fmt::Display for Stick {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (x, y) = (self.x, self.y);
        write!(
            f,
            "{},{},{},{},{},{},{}",
            x.center, x.low, x.high, y.center, y.low, y.high, self.zone
        )
    }
}

/// The 27 bytes, always valid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StickFix([u8; LEN]);

/// Changes nothing.
impl Default for StickFix {
    fn default() -> Self {
        let mut fix = StickFix([0; LEN]);
        fix.0[0] = FORMAT;
        fix.put(Side::Left, &Stick::default());
        fix.put(Side::Right, &Stick::default());
        fix
    }
}

/// Lower-case hex, without the newline.
impl fmt::Display for StickFix {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

/// Where the axes and the still zone of a stick lie.
fn side_at(side: Side) -> (usize, usize) {
    match side {
        Side::Left => (1, ZONES_AT),
        Side::Right => (13, ZONES_AT + 1),
    }
}

impl StickFix {
    /// Exactly what the driver gives and takes: 54 lower-case hex digits and
    /// at most one newline, within the limits.
    pub fn parse(text: &[u8]) -> Option<StickFix> {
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
        let fix = StickFix(bytes);
        let sides = [Side::Left, Side::Right];
        let valid = bytes[0] == FORMAT && sides.iter().all(|&s| fix.get(s).valid());
        valid.then_some(fix)
    }

    pub fn is_default(&self) -> bool {
        *self == StickFix::default()
    }

    pub fn get(&self, side: Side) -> Stick {
        let (at, zone) = side_at(side);
        let word = |i: usize| i16::from_be_bytes([self.0[at + 2 * i], self.0[at + 2 * i + 1]]);
        let axis = |first: usize| Axis {
            center: word(first),
            low: word(first + 1),
            high: word(first + 2),
        };
        Stick {
            x: axis(0),
            y: axis(3),
            zone: self.0[zone],
        }
    }

    /// False, and nothing changed, for a stick outside the limits.
    pub fn set(&mut self, side: Side, stick: &Stick) -> bool {
        let fits = stick.valid();
        if fits {
            self.put(side, stick);
        }
        fits
    }

    fn put(&mut self, side: Side, stick: &Stick) {
        let (at, zone) = side_at(side);
        let (x, y) = (stick.x, stick.y);
        let words = [x.center, x.low, x.high, y.center, y.low, y.high];
        for (i, word) in words.iter().enumerate() {
            self.0[at + 2 * i..at + 2 * i + 2].copy_from_slice(&word.to_be_bytes());
        }
        self.0[zone] = stick.zone;
    }

    /// What the driver reports for raw X, Y, RX, RY.
    pub fn correct(&self, [x, y, rx, ry]: [i32; 4]) -> [i32; 4] {
        let [x, y] = self.get(Side::Left).correct([x, y]);
        let [rx, ry] = self.get(Side::Right).correct([rx, ry]);
        [x, y, rx, ry]
    }
}

impl Line for StickFix {
    const NAME: &'static str = "stick settings";

    fn parse(text: &[u8]) -> Option<StickFix> {
        StickFix::parse(text)
    }
}

/// The correction the driver holds. `None` if it offers none: an older
/// driver, Bluetooth, another driver or no such controller.
pub fn read(root: &Root, controller: &str) -> Option<Result<StickFix, String>> {
    kept::read_line(root, controller, FILE)
}

/// The last uncorrected X, Y, RX, RY, as the driver prints them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Raw([i32; 4]);

impl fmt::Display for Raw {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [x, y, rx, ry] = self.0;
        write!(f, "{x} {y} {rx} {ry}")
    }
}

impl Line for Raw {
    const NAME: &'static str = "raw stick values";

    /// Four numbers as the driver prints them, and at most one newline.
    fn parse(text: &[u8]) -> Option<Raw> {
        let text = std::str::from_utf8(text.strip_suffix(b"\n").unwrap_or(text)).ok()?;
        let numbers: Vec<i16> = text
            .split(' ')
            .map(|n| n.parse().ok())
            .collect::<Option<_>>()?;
        let [x, y, rx, ry] = numbers[..] else {
            return None;
        };
        let raw = Raw([x, y, rx, ry].map(i32::from));
        (raw.to_string() == text).then_some(raw)
    }
}

/// The last uncorrected X, Y, RX, RY; `None` without our driver.
pub fn read_raw(root: &Root, controller: &str) -> Option<Result<[i32; 4], String>> {
    let raw: Option<Result<Raw, String>> = kept::read_line(root, controller, RAW_FILE);
    raw.map(|r| r.map(|r| r.0))
}

/// What the helper is asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// Back to the defaults.
    Normal,
    /// These sticks; one left out stays as it is.
    Set {
        left: Option<Stick>,
        right: Option<Stick>,
    },
}

/// One save: what the driver held when the change was made, and the change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Request {
    pub was: StickFix,
    pub change: Change,
}

impl Request {
    /// The words after the connection on the helper's command line:
    /// `was:<hex>`, then `normal`, or `left:<7 numbers>` and/or `right:...`.
    pub fn words(&self) -> Vec<String> {
        let mut words = vec![format!("was:{}", self.was)];
        match self.change {
            Change::Normal => words.push("normal".into()),
            Change::Set { left, right } => {
                words.extend(left.map(|s| format!("left:{s}")));
                words.extend(right.map(|s| format!("right:{s}")));
            }
        }
        words
    }

    /// Only words written exactly as [`Request::words`] gives them, in any
    /// order; the limits are checked by [`Request::plan`].
    pub fn parse(words: &[String]) -> Result<Request, String> {
        let not_understood = || "a change is not understood".to_string();
        let twice = || "a word is given twice".to_string();
        let mut was = None;
        let mut normal = false;
        let (mut left, mut right) = (None, None);
        for word in words {
            if word == "normal" {
                if normal {
                    return Err(twice());
                }
                normal = true;
                continue;
            }
            let (key, value) = word.split_once(':').ok_or_else(not_understood)?;
            match key {
                "was" => {
                    // The hex alone: no newline from the command line.
                    let fix = (value.len() == 2 * LEN)
                        .then(|| StickFix::parse(value.as_bytes()))
                        .flatten()
                        .ok_or_else(not_understood)?;
                    if was.replace(fix).is_some() {
                        return Err(twice());
                    }
                }
                "left" | "right" => {
                    let stick = Stick::parse(value).ok_or_else(not_understood)?;
                    let slot = if key == "left" { &mut left } else { &mut right };
                    if slot.replace(stick).is_some() {
                        return Err(twice());
                    }
                }
                _ => return Err(not_understood()),
            }
        }
        let was = was.ok_or("what the driver holds now is not given")?;
        let change = match (normal, left, right) {
            (true, None, None) => Change::Normal,
            (true, _, _) => return Err("back to normal goes with no stick".into()),
            (false, None, None) => return Err("there is nothing to change".into()),
            (false, left, right) => Change::Set { left, right },
        };
        Ok(Request { was, change })
    }

    /// The correction with the change in it, or why it is refused. Back to
    /// normal is always taken: it also removes a kept file.
    pub fn plan(&self, before: &StickFix) -> Result<StickFix, String> {
        if *before != self.was {
            return Err("the driver holds another stick correction than expected".into());
        }
        let Change::Set { left, right } = self.change else {
            return Ok(StickFix::default());
        };
        let mut after = *before;
        for (side, stick) in [(Side::Left, left), (Side::Right, right)] {
            if let Some(stick) = stick {
                if !after.set(side, &stick) {
                    return Err("a value is outside the limits".into());
                }
            }
        }
        if after == *before {
            return Err("there is nothing to change".into());
        }
        Ok(after)
    }
}

/// Saves a stick correction for any gamepad of our driver, the Elite too, and
/// keeps it for the next connection. `connection` is what
/// [`crate::live::connection`] gave when the change was made; another
/// controller at that name by now is refused.
pub fn save(
    root: &Root,
    controller: &str,
    connection: &str,
    request: &Request,
) -> Result<(), Failure> {
    let (mut device, serial) = kept::open_for_save::<StickFix>(
        root,
        controller,
        connection,
        FILE,
        "the driver offers no stick correction for this controller",
        true,
    )?;
    save_to(&mut device, root, &serial, request)
}

/// The part of [`save`] after the checks of the controller.
pub fn save_to(
    driver: &mut impl Driver<StickFix>,
    root: &Root,
    serial: &Serial,
    request: &Request,
) -> Result<(), Failure> {
    let before = driver.read().map_err(Failure::Refused)?;
    let after = request.plan(&before).map_err(Failure::Refused)?;
    let kept = Kept::new(root, KEPT, serial);
    kept::save_kept(driver, &kept, &before, &after, !after.is_default())
}

/// Gives a controller the correction kept for it, as udev asks when it
/// connects. Nothing kept, no serial number or no file in the driver is no
/// failure.
pub fn restore(root: &Root, controller: &str) -> Result<(), Failure> {
    let device = Device::open(root, controller, FILE, StickFix::NAME);
    let Some(mut device) = device.map_err(Failure::Refused)? else {
        return Ok(());
    };
    let Some(pad) = kept::pad(root, controller) else {
        return Ok(());
    };
    let Some(serial) = pad.serial().map_err(Failure::Refused)? else {
        return Ok(());
    };
    restore_to(&mut device, root, &serial)
}

/// The part of [`restore`] after the checks of the controller.
pub fn restore_to(
    driver: &mut impl Driver<StickFix>,
    root: &Root,
    serial: &Serial,
) -> Result<(), Failure> {
    let kept = Kept::new(root, KEPT, serial);
    kept::restore_kept(driver, &kept, "the kept stick settings are damaged")
}

/// Both restores, each by itself: one that fails does not stop the other.
/// The worse failure is given, with the reasons of both.
pub fn restore_both(root: &Root, controller: &str) -> Result<(), Failure> {
    if !kept::is_controller(root, controller) {
        return Err(Failure::Refused(
            "this is not the name of a controller".into(),
        ));
    }
    let settings = pc::restore(root, controller);
    let sticks = restore(root, controller);
    match (settings, sticks) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(one), Ok(())) | (Ok(()), Err(one)) => Err(one),
        (Err(a), Err(b)) => {
            let why = if a.why() == b.why() {
                a.why().to_string()
            } else {
                format!("{}; {}", a.why(), b.why())
            };
            Err(match a.status().max(b.status()) {
                12 => Failure::Damaged(why),
                11 => Failure::PutBack(why),
                _ => Failure::Refused(why),
            })
        }
    }
}
