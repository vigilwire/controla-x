//! The profiles stored on an Elite Series 2, read from the files the patched
//! driver offers. Each read asks the controller and can take seconds, so call
//! [`read`] away from the window's thread.

use crate::backup::{Backup, BackupError};
use crate::profile::{page_numbers, Profile, Slot, CURVES_LEN, MAPPING_LEN};
use crate::xone::DEVICES;
use crate::Root;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// The three profiles, in order.
pub const SLOTS: [Slot; 3] = [Slot::One, Slot::Two, Slot::Three];

/// Flag bytes seen on a real controller.
const PLAIN: u8 = 0x00;
/// Marks the profile in use: it followed the controller's profile button in
/// every test, over the cable and wirelessly.
const MARKED: u8 = 0x80;

/// "No such device", which the driver gives once the controller has left.
const ENODEV: i32 = 19;

/// A profile and its shift layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layers {
    pub profile: Profile,
    pub shift: Profile,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profiles {
    /// In the order of [`SLOTS`].
    pub slots: [Layers; 3],
    /// Position of the one profile whose two pages carry the mark, if any.
    pub selected: Option<usize>,
}

impl Profiles {
    /// The profiles in a backup; `None` unless all twelve pages are there.
    pub fn from_backup(backup: &Backup) -> Option<Profiles> {
        let one = |slot, shift| {
            let (mapping, curves) = page_numbers(slot, shift);
            Profile::from_pages(&backup.page(mapping)?, &backup.page(curves)?).ok()
        };
        let layers = |slot| {
            Some(Layers {
                profile: one(slot, false)?,
                shift: one(slot, true)?,
            })
        };
        Some(Profiles {
            slots: [layers(Slot::One)?, layers(Slot::Two)?, layers(Slot::Three)?],
            selected: None,
        })
    }

    /// All twelve pages as they were read.
    pub fn backup(&self, model: &str, firmware: &str) -> Result<Backup, BackupError> {
        let mut backup = Backup::new(model, firmware);
        for (slot, layers) in SLOTS.into_iter().zip(&self.slots) {
            for (shift, profile) in [(false, &layers.profile), (true, &layers.shift)] {
                let (mapping, curves) = page_numbers(slot, shift);
                let pages = profile.to_pages();
                backup.insert_page(mapping, &pages.0)?;
                backup.insert_page(curves, &pages.1)?;
            }
        }
        Ok(backup)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stored {
    /// The driver offers no page files for this controller.
    NotSupported,
    /// Why, in plain words.
    Failed(String),
    Read(Box<Profiles>),
}

/// Reads all pages of one controller, or none: the first failure ends it.
pub fn read(root: &Root, controller: &str) -> Stored {
    // Over Bluetooth no driver of ours gives page files.
    if crate::is_bluetooth(controller) {
        return Stored::NotSupported;
    }
    let device = root.path(DEVICES).join(controller);
    if !device.is_dir() {
        return Stored::Failed(GONE.into());
    }
    let dir = device.join("profiles");
    let offered = (0x20..=0x2b_u8).any(|n| {
        // Only a plain "not there" counts as not offered.
        !matches!(dir.join(file_name(n)).try_exists(), Ok(false))
    });
    if !offered {
        return Stored::NotSupported;
    }
    match read_all(&dir) {
        Ok(profiles) => Stored::Read(Box::new(profiles)),
        Err(why) => Stored::Failed(why),
    }
}

/// Which profile carries the mark now. Asks for one page if it is still the
/// `last` one, for up to three otherwise.
pub fn selected(
    root: &Root,
    controller: &str,
    last: Option<usize>,
) -> Result<Option<usize>, String> {
    let dir = root.path(DEVICES).join(controller).join("profiles");
    let first = last.filter(|&i| i < SLOTS.len());
    let others = (0..SLOTS.len()).filter(|i| Some(*i) != first);
    for slot in first.into_iter().chain(others) {
        let (mapping, _) = page_numbers(SLOTS[slot], false);
        if read_page(&dir, mapping)?.0 == MARKED {
            return Ok(Some(slot));
        }
    }
    Ok(None)
}

const GONE: &str = "the controller is gone";

fn file_name(page: u8) -> String {
    format!("page_{page:02x}")
}

fn read_all(dir: &Path) -> Result<Profiles, String> {
    let mut marked = [false; 3];
    let mut slots = Vec::with_capacity(3);
    let mut shifts = Vec::with_capacity(3);
    // Page order: 20 to 25, then the shift layers 26 to 2b.
    for shift in [false, true] {
        for (i, slot) in SLOTS.into_iter().enumerate() {
            let (mapping, curves) = page_numbers(slot, shift);
            let (mapping_flags, mapping) = read_page(dir, mapping)?;
            let (curves_flags, curves) = read_page(dir, curves)?;
            let profile = Profile::from_pages(&mapping, &curves).map_err(|e| e.to_string())?;
            if shift {
                shifts.push(profile);
            } else {
                marked[i] = mapping_flags == MARKED && curves_flags == MARKED;
                slots.push(profile);
            }
        }
    }
    let mut layers = slots
        .into_iter()
        .zip(shifts)
        .map(|(profile, shift)| Layers { profile, shift });
    let mut next = || layers.next().ok_or("a profile is missing");
    let slots = [next()?, next()?, next()?];
    let mut found = (0..3).filter(|&i| marked[i]);
    let selected = match (found.next(), found.next()) {
        (Some(one), None) => Some(one),
        _ => None,
    };
    Ok(Profiles { slots, selected })
}

/// The flags and data of one page.
pub(crate) fn read_page(dir: &Path, page: u8) -> Result<(u8, Vec<u8>), String> {
    let name = file_name(page);
    let mut text = Vec::new();
    // Far longer than any page, so a wrong length is still noticed.
    File::open(dir.join(&name))
        .and_then(|file| file.take(1024).read_to_end(&mut text))
        .map_err(|e| why(&name, &e))?;
    parse(page, &text).ok_or_else(|| format!("{name} is not the page expected"))
}

fn why(name: &str, error: &io::Error) -> String {
    if error.raw_os_error() == Some(ENODEV) {
        return GONE.into();
    }
    match error.kind() {
        io::ErrorKind::TimedOut => "the controller did not answer in time".into(),
        io::ErrorKind::NotFound => format!("{name} is missing"),
        _ => format!("{name}: {error}"),
    }
}

/// One line of hex: flags, page number, length, data.
fn parse(page: u8, text: &[u8]) -> Option<(u8, Vec<u8>)> {
    let line = text.strip_suffix(b"\n").unwrap_or(text);
    if line.len() % 2 != 0 {
        return None;
    }
    let digit = |c: u8| char::from(c).to_digit(16).map(|d| d as u8);
    let bytes: Vec<u8> = line
        .chunks(2)
        .map(|pair| Some(digit(pair[0])? << 4 | digit(pair[1])?))
        .collect::<Option<_>>()?;
    let [flags, number, length, data @ ..] = bytes.as_slice() else {
        return None;
    };
    let expected = if page % 2 == 0 {
        MAPPING_LEN
    } else {
        CURVES_LEN
    };
    let right = matches!(*flags, PLAIN | MARKED)
        && *number == page
        && usize::from(*length) == expected
        && data.len() == expected;
    right.then(|| (*flags, data.to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_in_plain_words() {
        let timeout = io::Error::from_raw_os_error(110);
        assert_eq!(
            why("page_20", &timeout),
            "the controller did not answer in time"
        );
        assert_eq!(why("page_20", &io::Error::from_raw_os_error(ENODEV)), GONE);
        assert_eq!(
            why("page_2a", &io::ErrorKind::NotFound.into()),
            "page_2a is missing"
        );
        let other = why("page_20", &io::ErrorKind::PermissionDenied.into());
        assert!(other.starts_with("page_20: "), "{other}");
    }
}
