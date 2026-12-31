//! Controllers over Bluetooth, as BlueZ and the kernel's HID drivers show
//! them. Only plain sysfs text is read: never a device, never the address.

use crate::root::{driver_name, list, read_text};
use crate::{Backend, BatteryLevel, Charging, Commands, Controller, Kind, Link, Root};
use std::path::Path;

pub(crate) const DEVICES: &str = "sys/bus/hid/devices";

/// Bus number of Bluetooth in a HID folder name.
const BUS: &str = "0005";
const MICROSOFT: u16 = 0x045e;
/// The driver that knows these controllers. Its input device says 045e:028e,
/// or 045e:0b00 for an Elite since 0.10.6, so the model comes from the folder
/// name.
const DRIVER: &str = "xpadneo";
/// The first gamepad button: an input device that has it is the gamepad.
const BTN_GAMEPAD: usize = 0x130;
const KEY_F12: usize = crate::live::KEY_F12 as usize;

/// The products xpadneo knows, with the model the app calls them.
const MODELS: [(u16, &str, Kind); 6] = [
    (0x02e0, "Xbox One S", Kind::Standard),
    (0x02fd, "Xbox One S", Kind::Standard),
    (0x0b20, "Xbox One S", Kind::Standard),
    (0x0b05, "Elite Series 2", Kind::Elite2),
    (0x0b22, "Elite Series 2", Kind::Elite2),
    (0x0b13, "Series X|S", Kind::Standard),
];

/// A controller Linux has not given its own driver yet.
const UNKNOWN_MODEL: &str = "Xbox controller";

pub struct BluetoothBackend;

impl Backend for BluetoothBackend {
    fn controllers(&self, root: &Root) -> Vec<Controller> {
        let mut found: Vec<(u32, Controller)> = root
            .list(DEVICES)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|name| {
                let id = parse(&name)?;
                Some((
                    id.number,
                    read_controller(&root.path(DEVICES).join(&name), &id, name)?,
                ))
            })
            .collect();
        found.sort_by_key(|f| f.0);
        found.into_iter().map(|f| f.1).collect()
    }
}

/// The parts of `0005:<vendor>:<product>.<number>`.
struct Id {
    vendor: u16,
    product: u16,
    number: u32,
}

fn hex(text: &str, digits: usize) -> Option<u32> {
    let plain = text.len() >= digits && text.bytes().all(|b| b.is_ascii_hexdigit());
    plain.then(|| u32::from_str_radix(text, 16).ok())?
}

fn parse(name: &str) -> Option<Id> {
    let rest = name.strip_prefix(BUS)?.strip_prefix(':')?;
    let (vendor, rest) = rest.split_once(':')?;
    let (product, number) = rest.split_once('.')?;
    let four = |t: &str| (t.len() == 4).then(|| hex(t, 4))?;
    Some(Id {
        vendor: u16::try_from(four(vendor)?).ok()?,
        product: u16::try_from(four(product)?).ok()?,
        number: (number.len() <= 8).then(|| hex(number, 1))??,
    })
}

/// True for the name of a controller on Bluetooth, as this backend lists it.
pub fn is_bluetooth(name: &str) -> bool {
    parse(name).is_some()
}

/// What the uevent file says, one `KEY=value` line.
fn uevent(dir: &Path, key: &str) -> Option<String> {
    let text = read_text(&dir.join("uevent"))?;
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        .map(str::to_string)
}

/// Whether the hex words of a kernel bitmap, the highest first, have `bit`.
fn has_bit(words: &str, bit: usize) -> bool {
    let width = usize::BITS as usize;
    let words: Vec<&str> = words.split_whitespace().collect();
    let Some(word) = words.len().checked_sub(1 + bit / width).map(|i| words[i]) else {
        return false;
    };
    usize::from_str_radix(word, 16).is_ok_and(|w| w >> (bit % width) & 1 == 1)
}

/// The number of `input<N>`.
fn input_number(name: &str) -> Option<u32> {
    let n = name.strip_prefix("input")?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .then(|| n.parse().ok())
        .flatten()
}

/// The gamepad among the input devices of a HID folder: the lowest numbered
/// one that has gamepad buttons. Keyboard, mouse and media keys have none.
pub(crate) fn gamepad(dir: &Path) -> Option<String> {
    input_with(dir, |key| has_bit(key, BTN_GAMEPAD))
}

/// The input device xpadneo sends Share on: its keyboard, which has F12 and
/// no gamepad buttons.
pub(crate) fn share_keys(dir: &Path) -> Option<String> {
    input_with(dir, |key| {
        has_bit(key, KEY_F12) && !has_bit(key, BTN_GAMEPAD)
    })
}

/// The lowest numbered input device whose keys pass `keys`.
fn input_with(dir: &Path, keys: impl Fn(&str) -> bool) -> Option<String> {
    let inputs = dir.join("input");
    let mut found: Vec<(u32, String)> = list(&inputs)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|name| Some((input_number(&name)?, name)))
        .filter(|(_, name)| {
            read_text(&inputs.join(name).join("capabilities/key")).is_some_and(|key| keys(&key))
        })
        .collect();
    found.sort();
    found.into_iter().next().map(|f| f.1)
}

/// Whether its own driver handles it, so its buttons and axes are known.
pub(crate) fn recognized(root: &Root, name: &str) -> bool {
    let dir = root.path(DEVICES).join(name);
    parse(name).is_some_and(|id| model(&id).is_some() && xpadneo(&dir))
}

/// The name of a controller on Bluetooth that our driver's files may be
/// looked for at, built anew from the parsed numbers: bus 0005, the maker,
/// a known product, and xpadneo bound to it. `None` for anything else, also
/// for a name written in any other way than the kernel writes it.
pub(crate) fn checked_name(root: &Root, name: &str) -> Option<String> {
    let id = parse(name)?;
    model(&id)?;
    let built = format!(
        "{BUS}:{:04X}:{:04X}.{:04X}",
        id.vendor, id.product, id.number
    );
    if built != name {
        return None;
    }
    xpadneo(&root.path(DEVICES).join(&built)).then_some(built)
}

/// The kind of a controller on Bluetooth, from its folder name alone: what
/// xpadneo writes on its input device depends on its version.
pub(crate) fn kind(name: &str) -> Option<Kind> {
    Some(model(&parse(name)?)?.1)
}

/// The model and kind of a product xpadneo knows, whichever driver has it.
fn model(id: &Id) -> Option<(&'static str, Kind)> {
    let &(_, model, kind) = MODELS
        .iter()
        .find(|m| id.vendor == MICROSOFT && m.0 == id.product)?;
    Some((model, kind))
}

fn xpadneo(dir: &Path) -> bool {
    driver_name(dir).as_deref() == Some(DRIVER)
}

/// The battery folder of xpadneo. Its name holds the address: only two of
/// its files are ever read.
fn xpadneo_battery(dir: &Path) -> Option<std::path::PathBuf> {
    let supplies = dir.join("power_supply");
    list(&supplies)
        .unwrap_or_default()
        .into_iter()
        .filter(|n| n.starts_with("xpadneo_battery_"))
        .map(|n| supplies.join(n))
        .find(|p| p.is_dir())
}

/// Whether BlueZ is asked for the battery: a recognized controller for
/// which xpadneo gives none (it does only for the older firmware).
pub fn asks_battery(root: &Root, name: &str) -> bool {
    let dir = root.path(DEVICES).join(name);
    recognized(root, name) && xpadneo_battery(&dir).is_none()
}

const BUSCTL: &str = "/usr/bin/busctl";

/// The battery in percent, as BlueZ knows it; `None` if anything fails.
/// The only place that reads the address: it goes into the object path for
/// busctl and nowhere else.
pub fn bluez_battery(root: &Root, name: &str, commands: &dyn Commands) -> Option<u8> {
    parse(name)?;
    let uniq = uevent(&root.path(DEVICES).join(name), "HID_UNIQ")?;
    let pairs: Vec<&str> = uniq.split(':').collect();
    let plain = pairs.len() == 6
        && pairs
            .iter()
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()));
    if !plain {
        return None;
    }
    let device = format!("dev_{}", pairs.join("_").to_ascii_uppercase());
    let adapters = root.list("sys/class/bluetooth").unwrap_or_default();
    adapters
        .iter()
        .filter(|a| {
            a.strip_prefix("hci")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .find_map(|adapter| {
            let path = format!("/org/bluez/{adapter}/{device}");
            let mut lines = Vec::new();
            let args = [
                "--system",
                "--timeout=2",
                "get-property",
                "org.bluez",
                &path,
                "org.bluez.Battery1",
                "Percentage",
            ];
            if !commands.lines(BUSCTL, &args, &mut |l| lines.push(l.to_string())) {
                return None;
            }
            let [line] = &lines[..] else {
                return None;
            };
            let percent: u8 = line.strip_prefix("y ")?.parse().ok()?;
            (percent <= 100).then_some(percent)
        })
}

/// `None` for anything but an Xbox controller: a keyboard, another brand.
fn read_controller(dir: &Path, id: &Id, name: String) -> Option<Controller> {
    gamepad(dir)?;
    // Any driver may have one of the maker's (the kernel's own Microsoft
    // driver claims them too); right after pairing BlueZ gives no ids yet,
    // and only its name tells it, on the generic driver.
    let generic = matches!(driver_name(dir).as_deref(), None | Some("hid-generic"));
    let xbox = uevent(dir, "HID_NAME").is_some_and(|n| n.contains("Xbox"));
    if id.vendor != MICROSOFT && !(generic && xbox) {
        return None;
    }
    let known = model(id);
    let recognized = known.is_some() && xpadneo(dir);
    let (model, kind) = known.unwrap_or((UNKNOWN_MODEL, Kind::Standard));
    let battery = xpadneo_battery(dir);
    let battery_file = |file: &str| battery.as_ref().and_then(|b| read_text(&b.join(file)));
    Some(Controller {
        name,
        model: model.into(),
        kind,
        link: Link::Bluetooth,
        recognized,
        battery_level: match battery_file("capacity_level").as_deref() {
            Some("Low") => BatteryLevel::Low,
            Some("Normal") => BatteryLevel::Ok,
            Some("High") => BatteryLevel::High,
            Some("Full") => BatteryLevel::Full,
            _ => BatteryLevel::Unknown,
        },
        charging: match battery_file("status").as_deref() {
            Some("Charging") => Charging::Yes,
            Some("Discharging" | "Not charging") => Charging::No,
            _ => Charging::NotReported,
        },
        battery_percent: None,
        firmware: "unknown".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let id = parse("0005:045E:0B13.0011").unwrap();
        assert_eq!((id.vendor, id.product, id.number), (0x045e, 0x0b13, 0x11));
        assert_eq!(parse("0005:045e:0b13.1A2B").unwrap().number, 0x1a2b);
        for bad in [
            "0003:045E:0B13.0011",
            "0005:045E:0B13",
            "0005:45E:0B13.0011",
            "0005:045E:0B13.",
            "0005:045E:0B13.00x1",
            "0005:045E:+B13.0011",
            "gip0.0",
            "../0005:045E:0B13.0011",
        ] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn bitmaps() {
        let width = usize::BITS as usize;
        let word = |bits: &[usize], words: usize| {
            let mut all = vec![0usize; words];
            for &b in bits {
                all[words - 1 - b / width] |= 1 << (b % width);
            }
            let all: Vec<String> = all.iter().map(|w| format!("{w:x}")).collect();
            all.join(" ")
        };
        assert!(has_bit(&word(&[0x130], 6), 0x130));
        assert!(!has_bit(&word(&[0x131], 6), 0x130));
        assert!(has_bit(&word(&[0], 1), 0));
        assert!(!has_bit("0", 0x130));
        assert!(!has_bit("", 0x130));
        assert!(!has_bit("zz 0 0 0 0 0", 0x130));
    }
}
