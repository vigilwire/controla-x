//! The live test: which input node a controller has, and what is pressed on
//! it. Plain numbers from the kernel's input interface; nothing is opened here.

use crate::bluetooth::{self, is_bluetooth};
use crate::xone::DEVICES;
use crate::{Kind, Root};
use std::collections::{BTreeMap, BTreeSet};

pub const EV_SYN: u16 = 0;
pub const EV_KEY: u16 = 1;
pub const EV_ABS: u16 = 3;
pub const SYN_REPORT: u16 = 0;
pub const SYN_DROPPED: u16 = 3;

pub(crate) const ABS_X: u16 = 0x00;
pub(crate) const ABS_Y: u16 = 0x01;
const ABS_Z: u16 = 0x02;
pub(crate) const ABS_RX: u16 = 0x03;
pub(crate) const ABS_RY: u16 = 0x04;
const ABS_RZ: u16 = 0x05;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;

/// What a controller sends for Share over xone.
pub const KEY_RECORD: u16 = 167;
/// What xpadneo sends for Share, on the controller's own keyboard input.
pub const KEY_F12: u16 = 88;

/// The middle button. It has no shape in the pictures.
pub const GUIDE: &str = "Guide";

/// Kernel key code to part name. A paddle sends these four codes only with a
/// driver option; by default it sends the button it is set to.
const KEYS: [(u16, &str); 16] = [
    (0x130, "A"),
    (0x131, "B"),
    (0x133, "X"),
    (0x134, "Y"),
    (0x136, "LB"),
    (0x137, "RB"),
    (0x13a, "View"),
    (0x13b, "Menu"),
    (0x13c, GUIDE),
    (0x13d, "LS"),
    (0x13e, "RS"),
    (KEY_RECORD, "Share"),
    (0x224, "P3"),
    (0x225, "P1"),
    (0x226, "P4"),
    (0x227, "P2"),
];

/// Event node name (`event<digits>`) of a controller, from its sysfs folder.
pub fn event_node(root: &Root, controller: &str) -> Option<String> {
    if is_bluetooth(controller) {
        // Only with its own driver: the generic one lays out buttons and axes
        // otherwise, so the test would show wrong things.
        if !bluetooth::recognized(root, controller) {
            return None;
        }
        let dir = root.path(bluetooth::DEVICES).join(controller);
        let input = bluetooth::gamepad(&dir)?;
        let input = format!("{}/{controller}/input/{input}", bluetooth::DEVICES);
        return root
            .list(&input)?
            .into_iter()
            .find(|name| numbered(name, "event"));
    }
    let inputs = format!("{DEVICES}/{controller}/input");
    root.list(&inputs)?
        .into_iter()
        .filter(|name| numbered(name, "input"))
        .find_map(|input| {
            root.list(&format!("{inputs}/{input}"))?
                .into_iter()
                .find(|name| numbered(name, "event"))
        })
}

/// The event node of the input device xpadneo sends Share on (as F12), of
/// the same HID folder; `None` for any other controller.
pub fn share_node(root: &Root, controller: &str) -> Option<String> {
    if !is_bluetooth(controller) || !bluetooth::recognized(root, controller) {
        return None;
    }
    let dir = root.path(bluetooth::DEVICES).join(controller);
    let input = bluetooth::share_keys(&dir)?;
    let input = format!("{}/{controller}/input/{input}", bluetooth::DEVICES);
    root.list(&input)?
        .into_iter()
        .find(|name| numbered(name, "event"))
}

/// A controller on Bluetooth that its own driver does not have yet, so its
/// buttons and axes are not known and it is not read.
pub fn unrecognized(root: &Root, controller: &str) -> bool {
    is_bluetooth(controller) && !bluetooth::recognized(root, controller)
}

/// Tells one connection of a controller from the next one with the same name:
/// the kernel never gives an input device number twice.
pub fn connection(root: &Root, controller: &str) -> String {
    // Only the gamepad: a keyboard or mouse input that comes late is no new
    // connection.
    if is_bluetooth(controller) {
        let dir = root.path(bluetooth::DEVICES).join(controller);
        return bluetooth::gamepad(&dir).unwrap_or_default();
    }
    let inputs = root.list(&format!("{DEVICES}/{controller}/input"));
    let mut inputs = inputs.unwrap_or_default();
    inputs.retain(|name| numbered(name, "input"));
    inputs.join(" ")
}

/// `prefix` followed by digits only.
fn numbered(name: &str, prefix: &str) -> bool {
    name.strip_prefix(prefix)
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// What the device says about itself, needed to read its events.
#[derive(Clone, Debug)]
pub struct Info {
    pub kind: Kind,
    /// Lowest and highest value of each axis code.
    pub ranges: BTreeMap<u16, (i32, i32)>,
}

impl Info {
    /// Where the value lies in the axis range, 0 to 1. `None` for an unknown
    /// axis; 0.5 is never made up for a range of zero width.
    fn share(&self, code: u16, value: i32) -> Option<f32> {
        let &(low, high) = self.ranges.get(&code)?;
        let width = i64::from(high) - i64::from(low);
        (width > 0).then(|| {
            let at = i64::from(value.clamp(low, high)) - i64::from(low);
            (at as f64 / width as f64) as f32
        })
    }
}

/// The controller as it is right now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LiveState {
    /// Part names, plus [`GUIDE`].
    pub pressed: BTreeSet<&'static str>,
    /// Left and right stick, x and y from -1 to 1. Up is negative.
    pub sticks: [[f32; 2]; 2],
    /// Left and right trigger, 0 to 1.
    pub triggers: [f32; 2],
}

impl LiveState {
    /// Applies one input event. Unknown events change nothing.
    pub fn apply(&mut self, info: &Info, kind: u16, code: u16, value: i32) {
        match kind {
            EV_KEY => {
                let Some(&(_, part)) = KEYS.iter().find(|k| k.0 == code) else {
                    return;
                };
                // The Elite 2 announces Share but has no such button.
                if part == "Share" && info.kind == Kind::Elite2 {
                    return;
                }
                self.hold(part, value != 0);
            }
            EV_ABS => match code {
                ABS_X => self.stick(info, code, value, 0, 0),
                ABS_Y => self.stick(info, code, value, 0, 1),
                ABS_RX => self.stick(info, code, value, 1, 0),
                ABS_RY => self.stick(info, code, value, 1, 1),
                ABS_Z => self.triggers[0] = info.share(code, value).unwrap_or(0.0),
                ABS_RZ => self.triggers[1] = info.share(code, value).unwrap_or(0.0),
                ABS_HAT0X => {
                    self.hold("Left", value < 0);
                    self.hold("Right", value > 0);
                }
                ABS_HAT0Y => {
                    self.hold("Up", value < 0);
                    self.hold("Down", value > 0);
                }
                _ => {}
            },
            _ => {}
        }
    }

    fn hold(&mut self, part: &'static str, down: bool) {
        if down {
            self.pressed.insert(part);
        } else {
            self.pressed.remove(part);
        }
    }

    fn stick(&mut self, info: &Info, code: u16, value: i32, stick: usize, axis: usize) {
        self.sticks[stick][axis] = info.share(code, value).map_or(0.0, |s| s * 2.0 - 1.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn info(kind: Kind) -> Info {
        let stick = (-32768, 32767);
        Info {
            kind,
            ranges: BTreeMap::from([
                (ABS_X, stick),
                (ABS_Y, stick),
                (ABS_RX, stick),
                (ABS_RY, stick),
                (ABS_Z, (0, 1023)),
                (ABS_RZ, (0, 1023)),
                (ABS_HAT0X, (-1, 1)),
                (ABS_HAT0Y, (-1, 1)),
            ]),
        }
    }

    fn names(state: &LiveState) -> Vec<&str> {
        state.pressed.iter().copied().collect()
    }

    #[test]
    fn every_button_presses_and_releases() {
        let info = info(Kind::Standard);
        for (code, part) in [
            (0x130, "A"),
            (0x131, "B"),
            (0x133, "X"),
            (0x134, "Y"),
            (0x136, "LB"),
            (0x137, "RB"),
            (0x13a, "View"),
            (0x13b, "Menu"),
            (0x13c, "Guide"),
            (0x13d, "LS"),
            (0x13e, "RS"),
            (167, "Share"),
            (0x224, "P3"),
            (0x225, "P1"),
            (0x226, "P4"),
            (0x227, "P2"),
        ] {
            let mut state = LiveState::default();
            state.apply(&info, EV_KEY, code, 1);
            assert_eq!(names(&state), [part]);
            // Key repeat keeps it held.
            state.apply(&info, EV_KEY, code, 2);
            assert_eq!(names(&state), [part]);
            state.apply(&info, EV_KEY, code, 0);
            assert_eq!(state, LiveState::default());
        }
    }

    #[test]
    fn the_elite_has_no_share_button() {
        let mut state = LiveState::default();
        state.apply(&info(Kind::Elite2), EV_KEY, 167, 1);
        assert_eq!(state, LiveState::default());
    }

    #[test]
    fn dpad_directions() {
        let info = info(Kind::Elite2);
        for (code, value, part) in [
            (ABS_HAT0X, -1, "Left"),
            (ABS_HAT0X, 1, "Right"),
            (ABS_HAT0Y, -1, "Up"),
            (ABS_HAT0Y, 1, "Down"),
        ] {
            let mut state = LiveState::default();
            state.apply(&info, EV_ABS, code, value);
            assert_eq!(names(&state), [part]);
            // Straight over to the other side, then let go.
            state.apply(&info, EV_ABS, code, -value);
            assert_eq!(state.pressed.len(), 1);
            assert!(!state.pressed.contains(part));
            state.apply(&info, EV_ABS, code, 0);
            assert!(state.pressed.is_empty());
        }
    }

    #[test]
    fn both_range_ends() {
        let info = info(Kind::Elite2);
        let mut state = LiveState::default();
        for (code, value) in [
            (ABS_X, -32768),
            (ABS_Y, 32767),
            (ABS_RX, 32767),
            (ABS_RY, -32768),
            (ABS_Z, 0),
            (ABS_RZ, 1023),
        ] {
            state.apply(&info, EV_ABS, code, value);
        }
        assert_eq!(state.sticks, [[-1.0, 1.0], [1.0, -1.0]]);
        assert_eq!(state.triggers, [0.0, 1.0]);
        state.apply(&info, EV_ABS, ABS_X, 0);
        assert!(state.sticks[0][0].abs() < 0.001);
        // Values outside the range stop at its ends.
        state.apply(&info, EV_ABS, ABS_Z, 5000);
        state.apply(&info, EV_ABS, ABS_X, i32::MIN);
        assert_eq!((state.triggers[0], state.sticks[0][0]), (1.0, -1.0));
    }

    /// xpadneo gives the sticks from 0 to 65535, the middle at 32768.
    #[test]
    fn sticks_from_zero_as_xpadneo_gives_them() {
        let mut info = info(Kind::Standard);
        for code in [ABS_X, ABS_Y, ABS_RX, ABS_RY] {
            info.ranges.insert(code, (0, 65535));
        }
        let mut state = LiveState::default();
        for (code, value) in [(ABS_X, 0), (ABS_Y, 65535), (ABS_RX, 32768), (ABS_RY, 32767)] {
            state.apply(&info, EV_ABS, code, value);
        }
        assert_eq!(state.sticks[0], [-1.0, 1.0]);
        assert!(state.sticks[1].iter().all(|v| v.abs() < 0.0001));
        state.apply(&info, EV_ABS, ABS_Z, 1023);
        assert_eq!(state.triggers[0], 1.0);
    }

    #[test]
    fn unknown_events_change_nothing() {
        let info = info(Kind::Elite2);
        let mut state = LiveState::default();
        state.apply(&info, EV_KEY, 30, 1);
        state.apply(&info, EV_ABS, 0x28, 100);
        state.apply(&info, EV_SYN, SYN_REPORT, 0);
        state.apply(&info, 4, 4, 0x130);
        assert_eq!(state, LiveState::default());
    }

    #[test]
    fn a_range_of_zero_width_reads_as_rest() {
        let mut info = info(Kind::Elite2);
        info.ranges.insert(ABS_X, (7, 7));
        info.ranges.insert(ABS_Z, (7, 7));
        info.ranges.remove(&ABS_RZ);
        let mut state = LiveState::default();
        for code in [ABS_X, ABS_Z, ABS_RZ] {
            state.apply(&info, EV_ABS, code, 7);
        }
        assert_eq!(state, LiveState::default());
    }

    #[test]
    fn finds_the_event_node() {
        let dir = tempfile::tempdir().unwrap();
        let root = Root::new(dir.path());
        let inputs = dir.path().join(DEVICES).join("gip0.0/input");
        assert_eq!(event_node(&root, "gip0.0"), None);
        fs::create_dir_all(inputs.join("input7/eventfoo")).unwrap();
        fs::create_dir_all(inputs.join("input7/event")).unwrap();
        fs::create_dir_all(inputs.join("input7/js0")).unwrap();
        fs::create_dir_all(inputs.join("other/event1")).unwrap();
        assert_eq!(event_node(&root, "gip0.0"), None);
        fs::create_dir_all(inputs.join("input7/event23")).unwrap();
        assert_eq!(event_node(&root, "gip0.0").as_deref(), Some("event23"));
    }
}
