//! The stick correction of our driver on the Sticks page: what the driver
//! holds, what the user changes in memory, the calibration, and saving it
//! through the helper. Every gamepad, the Elite too. No Slint types.

use crate::real::Identity;
use crate::save::{ran, Ran};
use controla_core::live::connection;
use controla_core::pc::Side;
use controla_core::stickfix::{self, Axis, Change, Request, Stick, StickFix, ZONE_MAX};
use controla_core::sticks::{Measured, Report as Meter};
use controla_core::write::{Failure, HELPER};
use controla_core::Root;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

/// Instead of the calibration, without our driver's file.
pub const NO_DRIVER: &str =
    "Calibrating needs the Controla-X driver, with the wireless adapter or the cable.";
/// Instead of the calibration over Bluetooth, without our Bluetooth driver.
pub const NO_BLUETOOTH_DRIVER: &str = "Calibrating over Bluetooth needs the Controla-X Bluetooth \
                                       driver. The wireless adapter and the cable work too.";
/// At a controller on Bluetooth that has no calibration there yet.
pub const OWN_CALIBRATION: &str = "Bluetooth keeps its own calibration.";
/// What to do while calibrating.
pub const HOW: &str =
    "Push each stick, let it go, five times. Then roll it slowly around the edge.";

/// Once a stick is ready, and once both are.
pub const ONE_READY: &str =
    "One stick is ready: try it. Do the other one too, or save only this one.";
pub const BOTH_READY: &str = "Both sticks are ready. Compare before and after, then save.";

/// Resting places and directions a calibration needs.
pub const RESTS: usize = 5;
pub const DIRECTIONS: u32 = 32;
/// Laps around the edge before "It goes no further" is offered.
const LAPS: u32 = 2;

pub const SIDES: [Side; 2] = [Side::Left, Side::Right];

pub fn index(side: Side) -> usize {
    match side {
        Side::Left => 0,
        Side::Right => 1,
    }
}

/// The stick of a number from the window: 0 left, else right.
pub fn side(stick: i32) -> Side {
    if stick == 0 {
        Side::Left
    } else {
        Side::Right
    }
}

/// Of full, as the window has a stick: -1 to 1 over the whole range.
pub fn share(v: i32) -> f32 {
    ((f64::from(v) + 32768.0) / 65535.0 * 2.0 - 1.0) as f32
}

/// The raw value of a share.
fn value(share: f32) -> i32 {
    ((f64::from(share) + 1.0) / 2.0 * 65535.0 - 32768.0).round() as i32
}

/// What games would get with the still zone `shown` instead of `held`, from
/// what they get now. Inside the held zone they get the middle, so that is
/// all that can be shown there.
pub fn rezone([x, y]: [f32; 2], held: u8, shown: u8) -> [f32; 2] {
    if held == shown {
        return [x, y];
    }
    let (x, y) = (f64::from(value(x)), f64::from(value(y)));
    let r = x.hypot(y);
    let full = f64::from(stickfix::MAX);
    let z = full * f64::from(held) / 100.0;
    // The other way round of the driver's zone.
    let scale = if r < 1.0 {
        0.0
    } else {
        (r * (full - z) / full + z) / r
    };
    let raw = [x * scale, y * scale].map(|v| v.round() as i32);
    let stick = Stick {
        zone: shown,
        ..Stick::default()
    };
    stick.correct(raw).map(share)
}

/// Where the circles show the sticks: what games get, a ready stick as
/// it will be, and another still zone as it would be.
pub fn shown(entry: Option<&Entry>, events: [[f32; 2]; 2], raw: Option<[i32; 4]>) -> [[f32; 2]; 2] {
    let Some(entry) = entry else {
        return events;
    };
    let mut shown = events;
    for side in SIDES {
        let i = index(side);
        let raw = raw.map(|r| [r[2 * i], r[2 * i + 1]]);
        if let (Some(stick), Some(raw)) = (entry.after(side), raw) {
            shown[i] = stick.correct(raw).map(share);
        } else if entry.calibration.is_none() {
            if let Some(held) = entry.base().map(|b| b.get(side).zone) {
                shown[i] = rezone(events[i], held, entry.zone(side));
            }
        }
    }
    shown
}

/// What the driver gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    /// Not read yet.
    Waiting,
    /// No file of our driver: an older driver, Bluetooth, another driver.
    NoDriver,
    Failed(String),
    Fix(StickFix),
}

/// What the user wants of one stick: new axes from a calibration, another
/// still zone. Left out, a part stays as the driver holds it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Want {
    pub axes: Option<(Axis, Axis)>,
    pub zone: Option<u8>,
}

/// Changes not saved yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pending {
    Normal,
    Sticks([Want; 2]),
}

/// A calibration that runs: what was changed before it began comes back on
/// Cancel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Calibration {
    stash: Option<Pending>,
    /// The correction of each stick once it is ready; its still zone is the
    /// one shown.
    pub ready: [Option<Stick>; 2],
    /// Why a stick cannot be calibrated, in plain words; empty if nothing
    /// speaks against it.
    pub why: [String; 2],
    /// Shown corrected (after) or as now (before), once ready.
    pub after: [bool; 2],
    /// Resting places when the reason was given: it goes once more come.
    counted: [usize; 2],
}

#[derive(Debug)]
pub struct Entry {
    pub identity: Identity,
    pub read: Read,
    /// What `live::connection` gave when it was read; the helper gets it.
    connection: String,
    /// What the driver held when the change began.
    was: Option<StickFix>,
    pending: Option<Pending>,
    pub calibration: Option<Calibration>,
    pub saving: bool,
    saved_by: u64,
    /// How the last save ended.
    pub outcome: String,
}

/// A stick with what the user wants of it.
fn compose(mut stick: Stick, want: &Want) -> Stick {
    if let Some((x, y)) = want.axes {
        stick.x = x;
        stick.y = y;
    }
    if let Some(zone) = want.zone {
        stick.zone = zone;
    }
    stick
}

/// A reason of the core as a sentence.
fn sentence(why: &str) -> String {
    let mut chars = why.chars();
    let first = chars.next().map(|c| c.to_uppercase().collect::<String>());
    let mut text = format!("{}{}.", first.unwrap_or_default(), chars.as_str());
    if why.contains("worn") {
        text.push_str(" Only a repair fixes that.");
    }
    text
}

impl Entry {
    pub fn new(identity: Identity) -> Self {
        Entry {
            identity,
            read: Read::Waiting,
            connection: String::new(),
            was: None,
            pending: None,
            calibration: None,
            saving: false,
            saved_by: 0,
            outcome: String::new(),
        }
    }

    /// What the driver holds, if it was read.
    pub fn base(&self) -> Option<&StickFix> {
        match &self.read {
            Read::Fix(fix) => Some(fix),
            _ => None,
        }
    }

    /// What the change is made on: what the driver held when it began.
    fn held(&self) -> Option<StickFix> {
        self.was.or_else(|| self.base().copied())
    }

    /// The sticks as they would be with the changes.
    pub fn stick(&self, side: Side) -> Option<Stick> {
        let held = self.held()?.get(side);
        Some(match self.pending {
            None => held,
            Some(Pending::Normal) => Stick::default(),
            Some(Pending::Sticks(wants)) => {
                let stick = compose(held, &wants[index(side)]);
                if stick.valid() {
                    stick
                } else {
                    held
                }
            }
        })
    }

    /// The still zone shown for a stick.
    pub fn zone(&self, side: Side) -> u8 {
        self.stick(side).map_or(0, |s| s.zone)
    }

    /// What the helper is asked to do; `None` without a change.
    pub fn request(&self) -> Option<Request> {
        let was = self.held()?;
        let change = match self.pending? {
            Pending::Normal if was.is_default() => return None,
            Pending::Normal => Change::Normal,
            Pending::Sticks(_) => {
                let [left, right] = SIDES.map(|side| {
                    let stick = self.stick(side)?;
                    (stick != was.get(side)).then_some(stick)
                });
                if left.is_none() && right.is_none() {
                    return None;
                }
                Change::Set { left, right }
            }
        };
        Some(Request { was, change })
    }

    /// How many sticks change; back to normal is one change.
    pub fn changes(&self) -> usize {
        match self.request().map(|r| r.change) {
            None => 0,
            Some(Change::Normal) => 1,
            Some(Change::Set { left, right }) => {
                usize::from(left.is_some()) + usize::from(right.is_some())
            }
        }
    }

    /// The user's changes keep the shown controller.
    pub fn busy(&self) -> bool {
        self.saving || self.calibration.is_some() || self.changes() > 0
    }

    /// Changes can be made: read, and no save runs.
    fn open(&self) -> bool {
        self.base().is_some() && !self.saving
    }

    /// Starts a change: what the driver holds now is what it is made on.
    fn begin(&mut self) {
        if self.was.is_none() {
            self.was = self.base().copied();
        }
    }

    /// Forgets a change that the driver holds already.
    fn settle(&mut self) {
        if self.request().is_none() && self.calibration.is_none() {
            self.pending = None;
            self.was = None;
        }
    }

    /// "Ignore small moves" of one stick, 0 to 30 %. While calibrating only
    /// a stick that is ready has one.
    pub fn slide(&mut self, side: Side, zone: i32) {
        if !self.open() {
            return;
        }
        let zone = zone.clamp(0, ZONE_MAX.into()) as u8;
        let i = index(side);
        if let Some(calibration) = &mut self.calibration {
            let Some(stick) = &mut calibration.ready[i] else {
                return;
            };
            stick.zone = zone;
            let stick = *stick;
            self.ready(side, stick);
            return;
        }
        self.begin();
        self.want(side, |w| w.zone = Some(zone));
        self.settle();
    }

    fn want(&mut self, side: Side, change: impl FnOnce(&mut Want)) {
        let mut wants = match self.pending {
            Some(Pending::Sticks(wants)) => wants,
            // After "Back to normal" the other parts are normal too.
            Some(Pending::Normal) => {
                [Want {
                    axes: Some((Axis::default(), Axis::default())),
                    zone: Some(0),
                }; 2]
            }
            None => [Want::default(); 2],
        };
        change(&mut wants[index(side)]);
        self.pending = Some(Pending::Sticks(wants));
    }

    /// Whether "Back to normal" would change anything.
    pub fn can_normal(&self) -> bool {
        self.open()
            && self.calibration.is_none()
            && SIDES
                .iter()
                .any(|&s| self.stick(s).is_some_and(|s| !s.is_default()))
    }

    /// Both sticks as without a correction, as a change to save.
    pub fn normal(&mut self) {
        if self.can_normal() {
            self.begin();
            self.pending = Some(Pending::Normal);
            self.settle();
        }
    }

    /// The driver holds a correction of the center or the reach.
    pub fn calibrated(&self, side: Side) -> bool {
        self.base().is_some_and(|fix| {
            let stick = fix.get(side);
            stick.x != Axis::default() || stick.y != Axis::default()
        })
    }

    pub fn undo(&mut self) {
        if !self.saving && self.calibration.is_none() {
            self.pending = None;
            self.was = None;
        }
    }

    /// Begins a calibration of both sticks. Changes made before come back
    /// with Cancel.
    pub fn calibrate(&mut self) {
        if !self.open() || self.calibration.is_some() {
            return;
        }
        self.begin();
        self.calibration = Some(Calibration {
            stash: self.pending.take(),
            ..Calibration::default()
        });
        self.outcome.clear();
    }

    /// "Start over" while calibrating: nothing measured is kept, also not a
    /// stick that was ready. What was changed before stays for Cancel.
    pub fn restart(&mut self) {
        if self.saving {
            return;
        }
        if let Some(calibration) = &mut self.calibration {
            *calibration = Calibration {
                stash: calibration.stash,
                ..Calibration::default()
            };
            self.pending = None;
        }
    }

    /// Ends a calibration without saving: as before it began.
    pub fn cancel(&mut self) {
        if self.saving {
            return;
        }
        if let Some(calibration) = self.calibration.take() {
            self.pending = calibration.stash;
            self.settle();
        }
    }

    /// What the meter of one stick measured, on raw values. A stick with
    /// five resting places and the whole ring becomes ready, or says why not.
    pub fn measured(&mut self, side: Side, report: &Meter, measured: &Measured) {
        let i = index(side);
        let Some(calibration) = &self.calibration else {
            return;
        };
        if calibration.ready[i].is_some() || self.saving {
            return;
        }
        if report.rests != calibration.counted[i] {
            if let Some(calibration) = &mut self.calibration {
                calibration.counted[i] = report.rests;
                calibration.why[i].clear();
            }
        }
        if report.rests >= RESTS && report.done == u32::MAX {
            self.take_as_is(side, measured);
        }
    }

    /// "It goes no further": there after two laps past 40 % everywhere, while
    /// the ring is not full.
    pub fn can_take_as_is(&self, side: Side, report: &Meter) -> bool {
        let i = index(side);
        self.calibration
            .as_ref()
            .is_some_and(|c| c.ready[i].is_none())
            && !self.saving
            && report.laps >= LAPS
            && report.least.is_some()
            && report.done != u32::MAX
    }

    /// Makes a correction of what was measured, or says why it cannot.
    pub fn take_as_is(&mut self, side: Side, measured: &Measured) {
        let i = index(side);
        let result = Stick::from_measured(measured);
        let Some(calibration) = &mut self.calibration else {
            return;
        };
        match result {
            Ok(stick) => {
                calibration.ready[i] = Some(stick);
                calibration.why[i].clear();
                calibration.after[i] = true;
                self.ready(side, stick);
            }
            Err(why) => {
                calibration.why[i] = sentence(&why);
                calibration.counted[i] = measured.rests.len();
            }
        }
    }

    /// A ready stick as the change of that side.
    fn ready(&mut self, side: Side, stick: Stick) {
        self.want(side, |w| {
            *w = Want {
                axes: Some((stick.x, stick.y)),
                zone: Some(stick.zone),
            }
        });
    }

    /// Before / After of a stick that is ready.
    pub fn compare(&mut self, side: Side, after: bool) {
        if let Some(calibration) = &mut self.calibration {
            calibration.after[index(side)] = after;
        }
    }

    /// What a ready stick gives for raw values; `None` if it is not ready or
    /// is shown as before.
    pub fn after(&self, side: Side) -> Option<Stick> {
        let calibration = self.calibration.as_ref()?;
        let i = index(side);
        calibration.ready[i].filter(|_| calibration.after[i])
    }

    /// Why nothing can be changed, from what was read; empty if it can.
    pub fn status(&self) -> String {
        match &self.read {
            Read::Waiting => "Reading the stick settings...".into(),
            Read::NoDriver if controla_core::is_bluetooth(&self.identity.id) => {
                NO_BLUETOOTH_DRIVER.into()
            }
            Read::NoDriver => NO_DRIVER.into(),
            Read::Failed(why) => format!("Could not read the stick settings: {why}."),
            Read::Fix(_) => String::new(),
        }
    }

    /// What to do now, while calibrating.
    pub fn how(&self) -> Option<&'static str> {
        let ready = self.calibration.as_ref()?.ready;
        Some(match ready.iter().flatten().count() {
            0 => HOW,
            1 => ONE_READY,
            _ => BOTH_READY,
        })
    }

    /// The line of the save bar; empty when there is nothing to say.
    pub fn save_text(&self) -> String {
        if self.saving {
            return "Enter your password in the window that opens. The changes are then \
                    saved and checked."
                .into();
        }
        let mut text = self.outcome.clone();
        let count = self.changes();
        let calibrating = self.calibration.is_some();
        if count > 0 || calibrating {
            if !text.is_empty() {
                text.push(' ');
            }
            match count {
                0 => text.push_str("Calibrating: nothing is ready to save yet."),
                1 => text.push_str("Not saved yet: 1 change."),
                n => text.push_str(&format!("Not saved yet: {n} changes.")),
            }
        }
        text
    }
}

/// The connected controllers, the Elite too.
#[derive(Debug, Default)]
pub struct Fixes {
    entries: Vec<Entry>,
    tickets: u64,
}

impl Fixes {
    /// The connected controllers. True if something changed. A controller
    /// that comes back is read anew, and a calibration of one that left ends.
    pub fn update(&mut self, present: &[Identity]) -> bool {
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
            .iter()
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

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.identity.id == id)
    }

    pub fn ids(&self) -> Vec<String> {
        self.entries.iter().map(|e| e.identity.id.clone()).collect()
    }

    /// A save runs, with its password window.
    pub fn saving(&self) -> bool {
        self.entries.iter().any(|e| e.saving)
    }

    /// Ends every calibration but that of `keep`, without saving.
    pub fn end_calibrations(&mut self, keep: Option<&str>) -> bool {
        let mut ended = false;
        for entry in &mut self.entries {
            if entry.calibration.is_some() && Some(entry.identity.id.as_str()) != keep {
                entry.cancel();
                ended |= entry.calibration.is_none();
            }
        }
        ended
    }

    /// What was read, between two looks at the connection; as
    /// [`crate::pc::Pcs::take`]. True if something changed.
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
        if entry.base().is_none() {
            // Nothing can be saved any more.
            entry.calibration = None;
            entry.pending = None;
            entry.was = None;
        }
        entry.settle();
        true
    }

    /// Starts a save of the changes: its ticket and job.
    pub fn start_save(&mut self, id: &str, root: &Root) -> Option<(u64, Job)> {
        let ticket = self.tickets + 1;
        let entry = self.get_mut(id).filter(|e| !e.saving)?;
        let request = entry.request()?;
        entry.saving = true;
        entry.outcome.clear();
        entry.saved_by = ticket;
        let job = Job {
            root: root.clone(),
            controller: entry.identity.id.clone(),
            connection: entry.connection.clone(),
            request,
        };
        self.tickets = ticket;
        Some((ticket, job))
    }

    /// A save ended: its controller's id if it was saved and checked, so
    /// that the test starts over. Dropped if its controller has left.
    pub fn finish_save(&mut self, ticket: u64, report: Report) -> Option<String> {
        let waiting = |e: &&mut Entry| e.saving && e.saved_by == ticket;
        let entry = self.entries.iter_mut().find(waiting)?;
        entry.saving = false;
        entry.outcome = report.text;
        if let Some(fix) = report.fix {
            entry.read = Read::Fix(fix);
            // What is left is made on what the driver holds now.
            if entry.was.is_some() {
                entry.was = Some(fix);
            }
        }
        if report.saved {
            entry.calibration = None;
            entry.pending = None;
            entry.was = None;
        }
        entry.settle();
        report.saved.then(|| entry.identity.id.clone())
    }

    /// The user went on; what the last save did has been seen.
    pub fn seen(&mut self) {
        for entry in &mut self.entries {
            entry.outcome.clear();
        }
    }
}

/// What the driver holds for a controller; `None` without our driver.
pub fn read(root: &Root, controller: &str) -> Read {
    match stickfix::read(root, controller) {
        None => Read::NoDriver,
        Some(Err(why)) => Read::Failed(why),
        Some(Ok(fix)) => Read::Fix(fix),
    }
}

/// Made-up correction for `--demo`: the Series X's left stick is calibrated.
pub fn demo(elite: bool) -> StickFix {
    let mut fix = StickFix::default();
    if !elite {
        let axis = |center: i16, low: i16| Axis {
            center,
            low,
            high: i16::MAX,
        };
        fix.set(
            Side::Left,
            &Stick {
                x: axis(0, -27852),
                y: axis(0, i16::MIN),
                zone: 4,
            },
        );
    }
    fix
}

/// Runs the helper. Tests put their own in its place.
pub type Runner = Arc<dyn Fn(&str, &str, &Request) -> Ran + Send + Sync>;

/// Asks for the password, every time, and waits for the save to end.
pub fn run_helper(controller: &str, connection: &str, request: &Request) -> Ran {
    let output = Command::new("/usr/bin/pkexec")
        .arg("--disable-internal-agent")
        .arg(Path::new("/").join(HELPER))
        .arg("--sticks")
        .arg(controller)
        .arg(connection)
        .args(request.words())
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
    /// The connection the correction was read with.
    pub connection: String,
    pub request: Request,
}

/// What the window shows afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub text: String,
    /// What the driver holds now, if it was read again.
    pub fix: Option<StickFix>,
    /// Saved and checked.
    pub saved: bool,
}

/// Checks, saves and reads again, as [`crate::pc::perform`].
pub fn perform(job: &Job, run: &Runner) -> Report {
    let report = |text: String, fix| Report {
        text,
        fix,
        saved: false,
    };
    let now = match stickfix::read(&job.root, &job.controller) {
        None => {
            let text = "Nothing was saved: the driver no longer offers a stick correction.";
            return report(text.into(), None);
        }
        Some(Err(why)) => return report(format!("Nothing was saved: {why}."), None),
        Some(Ok(now)) => now,
    };
    if connection(&job.root, &job.controller) != job.connection {
        let text = "Nothing was saved: another controller is connected by now.";
        return report(text.into(), None);
    }
    let was = job.request.was;
    if now != was {
        let text = "Nothing was saved: the stick settings have changed since they were read. \
                    The window now shows the new ones.";
        return report(text.into(), Some(now));
    }
    let ran = run(&job.controller, &job.connection, &job.request);
    let after = stickfix::read(&job.root, &job.controller).and_then(Result::ok);
    let expected = job.request.plan(&was).ok();
    let right = after.is_some() && after == expected;
    let same = after == Some(was);
    let saved = ran == Ran::Saved && right;
    let text = match ran {
        Ran::Cancelled => crate::save::CANCELLED.into(),
        Ran::NotAllowed => "Nothing was saved: the password was not accepted.".into(),
        Ran::Saved if right => crate::save::SAVED.into(),
        Ran::Saved => "The save was reported as done, but the check in this window failed. \
                       Look at the sticks again."
            .into(),
        Ran::Failed(Failure::Refused(why)) => format!("Nothing was saved: {why}."),
        Ran::Failed(Failure::PutBack(why)) if same => {
            format!("Not saved: {why}. Your old stick settings are back.")
        }
        Ran::Failed(failure) => format!(
            "Saving failed: {}. Some stick settings may have changed.",
            failure.why()
        ),
        Ran::Broken(why) if same => format!("Nothing was saved: {why}."),
        Ran::Broken(why) => format!("Saving failed: {why}. Some stick settings may have changed."),
    };
    Report {
        text,
        fix: after,
        saved,
    }
}

/// Our driver's files on a made-up controller, and a helper that does the
/// root part without root.
#[cfg(test)]
pub mod fake {
    use super::*;
    use crate::pc::fake::Pad;
    use controla_core::sticks::Meter;
    use std::fs;
    use std::sync::Mutex;
    use std::time::Duration;

    /// The files of our driver: no correction, the sticks at rest.
    pub fn offer(pad: &Pad) {
        set(pad, &StickFix::default());
        raw(pad, [0; 4]);
    }

    /// An Elite instead.
    pub fn elite(pad: &Pad) {
        let inputs = pad.dir().join("input");
        for input in fs::read_dir(inputs).unwrap().flatten() {
            fs::write(input.path().join("id/product"), "0b00\n").unwrap();
        }
    }

    pub fn set(pad: &Pad, fix: &StickFix) {
        fs::write(pad.dir().join("sticks"), format!("{fix}\n")).unwrap();
    }

    pub fn get(pad: &Pad) -> StickFix {
        StickFix::parse(&fs::read(pad.dir().join("sticks")).unwrap()).unwrap()
    }

    pub fn raw(pad: &Pad, [x, y, rx, ry]: [i32; 4]) {
        let text = format!("{x} {y} {rx} {ry}\n");
        fs::write(pad.dir().join("sticks_raw"), text).unwrap();
    }

    /// A meter fed with raw values of a stick: five rests at `rest`, then
    /// laps around the edge reaching `edge` of full.
    pub fn meter(rest: [i32; 2], laps: f64, edge: f64) -> Meter {
        let full = (stickfix::MIN, stickfix::MAX);
        let mut meter = Meter::new(full, full);
        let mut now = Duration::ZERO;
        let step = Duration::from_millis(4);
        let feed = |meter: &mut Meter, at: [f64; 2], now: &mut Duration| {
            let v = |share: f64| (share * 32767.0).round() as i32;
            meter.feed([v(at[0]), v(at[1])], *now);
            *now += step;
        };
        for i in 0..RESTS {
            let angle = i as f64;
            // Out as far as it reaches, and past half way.
            for k in 0..50 {
                let far = f64::from(k) / 49.0 * edge.max(0.6);
                feed(&mut meter, [angle.cos() * far, angle.sin() * far], &mut now);
            }
            let at = [f64::from(rest[0]) / 32767.0, f64::from(rest[1]) / 32767.0];
            for _ in 0..200 {
                feed(&mut meter, at, &mut now);
            }
        }
        let steps = (laps * 1000.0) as usize;
        for k in 0..steps {
            let angle = k as f64 / 1000.0 * std::f64::consts::TAU;
            feed(
                &mut meter,
                [angle.cos() * edge, angle.sin() * edge],
                &mut now,
            );
        }
        meter
    }

    /// The helper on the made-up folders, and the words it was handed.
    pub fn helper(root: &Path, calls: Arc<Mutex<Vec<String>>>) -> Runner {
        let root = Root::new(root);
        Arc::new(move |controller, connection, request| {
            let words = request.words().join(" ");
            calls
                .lock()
                .unwrap()
                .push(format!("--sticks {controller} {connection} {words}"));
            // As the helper reads them from its command line.
            let parsed = match Request::parse(&request.words()) {
                Ok(parsed) => parsed,
                Err(why) => return Ran::Failed(Failure::Refused(why)),
            };
            match stickfix::save(&root, controller, connection, &parsed) {
                Ok(()) => Ran::Saved,
                Err(failure) => Ran::Failed(failure),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{self, helper, meter};
    use super::*;
    use crate::pack::tests::Temp;
    use crate::pc::fake::Pad;
    use controla_core::sticks::Meter as Measure;
    use std::sync::Mutex;

    fn identity(root: &Root, id: &str, elite: bool) -> Identity {
        Identity {
            id: id.into(),
            elite,
            connection: connection(root, id),
        }
    }

    /// One entry, read from the made-up folders.
    fn read_one(root: &Root, id: &str, elite: bool) -> Fixes {
        let mut fixes = Fixes::default();
        let now = connection(root, id);
        fixes.update(&[identity(root, id, elite)]);
        assert!(fixes.take(id, &now, read(root, id), &now));
        fixes
    }

    fn calibrate(fixes: &mut Fixes, id: &str, side: Side, meter: &Measure) {
        let entry = fixes.get_mut(id).unwrap();
        entry.measured(side, &meter.report(), &meter.measured());
    }

    fn calls() -> Arc<Mutex<Vec<String>>> {
        Arc::new(Mutex::new(Vec::new()))
    }

    #[test]
    fn half_done_ready_and_saved_with_the_right_words() {
        let temp = Temp::new("fix-save");
        let pad = Pad::new(&temp.0, 0, 43, true);
        fake::offer(&pad);
        let root = Root::new(&temp.0);
        let mut fixes = read_one(&root, "gip0.0", false);
        let entry = fixes.get_mut("gip0.0").unwrap();
        assert!(!entry.busy() && !entry.can_normal());
        entry.calibrate();
        assert!(entry.busy());
        assert_eq!(
            entry.save_text(),
            "Calibrating: nothing is ready to save yet."
        );
        // Half done: rests, but no lap yet.
        let half = meter([600, -300], 0.0, 1.0);
        calibrate(&mut fixes, "gip0.0", Side::Left, &half);
        assert!(fixes.start_save("gip0.0", &root).is_none());
        let entry = fixes.get("gip0.0").unwrap();
        let calibration = entry.calibration.as_ref().unwrap();
        assert_eq!(calibration.ready, [None, None]);
        // Ready.
        let done = meter([600, -300], 1.2, 0.95);
        calibrate(&mut fixes, "gip0.0", Side::Left, &done);
        let entry = fixes.get("gip0.0").unwrap();
        let stick = entry.calibration.as_ref().unwrap().ready[0].unwrap();
        assert_eq!(stick, Stick::from_meter(&done).unwrap());
        assert_eq!(entry.zone(Side::Left), stick.zone);
        assert!(entry.after(Side::Left).is_some());
        assert_eq!(entry.save_text(), "Not saved yet: 1 change.");
        // Nothing has reached the driver.
        assert_eq!(fake::get(&pad), StickFix::default());
        let (ticket, job) = fixes.start_save("gip0.0", &root).unwrap();
        let calls = calls();
        let report = perform(&job, &helper(&temp.0, calls.clone()));
        assert_eq!(report.text, "Saved and checked.");
        let words = format!(
            "--sticks gip0.0 input43 was:{} left:{stick}",
            StickFix::default()
        );
        assert_eq!(*calls.lock().unwrap(), [words]);
        assert_eq!(fixes.finish_save(ticket, report), Some("gip0.0".into()));
        let entry = fixes.get("gip0.0").unwrap();
        assert!(entry.calibration.is_none() && !entry.busy());
        assert_eq!(fake::get(&pad).get(Side::Left), stick);
        assert_eq!(fake::get(&pad).get(Side::Right), Stick::default());
        assert!(entry.calibrated(Side::Left) && !entry.calibrated(Side::Right));
        assert!(entry.can_normal());
        let kept = temp.0.join(stickfix::KEPT).join("SERIAL043");
        assert_eq!(
            std::fs::read_to_string(kept).unwrap(),
            format!("{}\n", fake::get(&pad))
        );
    }

    #[test]
    fn both_sticks_each_at_its_own_pace_on_the_elite() {
        let temp = Temp::new("fix-elite");
        let pad = Pad::new(&temp.0, 0, 43, false);
        fake::offer(&pad);
        fake::elite(&pad);
        let root = Root::new(&temp.0);
        let mut fixes = read_one(&root, "gip0.0", true);
        fixes.get_mut("gip0.0").unwrap().calibrate();
        calibrate(
            &mut fixes,
            "gip0.0",
            Side::Right,
            &meter([0, 900], 1.1, 1.0),
        );
        calibrate(&mut fixes, "gip0.0", Side::Left, &meter([0, 0], 0.5, 1.0));
        assert_eq!(fixes.get("gip0.0").unwrap().changes(), 1);
        calibrate(
            &mut fixes,
            "gip0.0",
            Side::Left,
            &meter([-400, 0], 1.1, 1.0),
        );
        let entry = fixes.get_mut("gip0.0").unwrap();
        assert_eq!(entry.changes(), 2);
        entry.slide(Side::Right, 12);
        let (ticket, job) = fixes.start_save("gip0.0", &root).unwrap();
        let report = perform(&job, &helper(&temp.0, calls()));
        assert_eq!(report.text, "Saved and checked.");
        fixes.finish_save(ticket, report);
        assert_eq!(fake::get(&pad).get(Side::Right).zone, 12);
        assert!(fake::get(&pad).get(Side::Left).x.center < -300);
        // No profile file was touched: the Elite's are inside the controller.
        assert!(!pad.dir().join("settings").exists());
    }

    #[test]
    fn a_slider_only() {
        let temp = Temp::new("fix-slider");
        let pad = Pad::new(&temp.0, 0, 43, true);
        fake::offer(&pad);
        let root = Root::new(&temp.0);
        let mut fixes = read_one(&root, "gip0.0", false);
        let entry = fixes.get_mut("gip0.0").unwrap();
        entry.slide(Side::Right, 45);
        assert_eq!(entry.zone(Side::Right), ZONE_MAX);
        assert_eq!(entry.save_text(), "Not saved yet: 1 change.");
        // Back where it was: no change.
        entry.slide(Side::Right, 0);
        assert!(!entry.busy());
        entry.slide(Side::Right, 9);
        let (ticket, job) = fixes.start_save("gip0.0", &root).unwrap();
        let calls = calls();
        let report = perform(&job, &helper(&temp.0, calls.clone()));
        let right = Stick {
            zone: 9,
            ..Stick::default()
        };
        assert_eq!(
            *calls.lock().unwrap(),
            [format!(
                "--sticks gip0.0 input43 was:{} right:{right}",
                StickFix::default()
            )]
        );
        fixes.finish_save(ticket, report);
        let entry = fixes.get("gip0.0").unwrap();
        // The page shows what the driver holds.
        assert_eq!(entry.base(), Some(&fake::get(&pad)));
        assert_eq!(entry.zone(Side::Right), 9);
        assert!(!entry.calibrated(Side::Right));
    }

    #[test]
    fn back_to_normal() {
        let temp = Temp::new("fix-normal");
        let pad = Pad::new(&temp.0, 0, 43, true);
        let mut fix = demo(false);
        fix.set(
            Side::Right,
            &Stick {
                zone: 5,
                ..Stick::default()
            },
        );
        fake::set(&pad, &fix);
        fake::raw(&pad, [0; 4]);
        let root = Root::new(&temp.0);
        let mut fixes = read_one(&root, "gip0.0", false);
        let entry = fixes.get_mut("gip0.0").unwrap();
        assert!(entry.can_normal() && entry.calibrated(Side::Left));
        entry.normal();
        assert_eq!(entry.zone(Side::Left), 0);
        assert_eq!(entry.save_text(), "Not saved yet: 1 change.");
        assert!(!entry.can_normal());
        let (ticket, job) = fixes.start_save("gip0.0", &root).unwrap();
        let calls = calls();
        let report = perform(&job, &helper(&temp.0, calls.clone()));
        assert_eq!(
            *calls.lock().unwrap(),
            [format!("--sticks gip0.0 input43 was:{fix} normal")]
        );
        fixes.finish_save(ticket, report);
        assert!(fake::get(&pad).is_default());
        assert!(!temp.0.join(stickfix::KEPT).join("SERIAL043").exists());
        let entry = fixes.get_mut("gip0.0").unwrap();
        assert!(!entry.can_normal() && !entry.busy());
        // A slider after "Back to normal" keeps the rest normal.
        fake::set(&pad, &fix);
        let mut fixes = read_one(&root, "gip0.0", false);
        let entry = fixes.get_mut("gip0.0").unwrap();
        entry.normal();
        entry.slide(Side::Right, 7);
        let request = entry.request().unwrap();
        let Change::Set { left, right } = request.change else {
            panic!("{request:?}");
        };
        assert_eq!(left, Some(Stick::default()));
        assert_eq!(right.map(|s| s.zone), Some(7));
    }

    #[test]
    fn a_refused_password_keeps_the_calibration() {
        let temp = Temp::new("fix-refused");
        let pad = Pad::new(&temp.0, 0, 43, true);
        fake::offer(&pad);
        let root = Root::new(&temp.0);
        let mut fixes = read_one(&root, "gip0.0", false);
        fixes.get_mut("gip0.0").unwrap().calibrate();
        calibrate(&mut fixes, "gip0.0", Side::Left, &meter([0, 0], 1.1, 1.0));
        for (ran, text) in [
            (
                Ran::NotAllowed,
                "Nothing was saved: the password was not accepted.",
            ),
            (Ran::Cancelled, "Cancelled, nothing was saved."),
        ] {
            let (ticket, job) = fixes.start_save("gip0.0", &root).unwrap();
            let refused: Runner = Arc::new(move |_, _, _| ran.clone());
            let report = perform(&job, &refused);
            assert_eq!(report.text, text);
            assert_eq!(fixes.finish_save(ticket, report), None);
            let entry = fixes.get("gip0.0").unwrap();
            assert!(entry.calibration.as_ref().unwrap().ready[0].is_some());
            assert!(entry.save_text().starts_with(text));
            assert_eq!(entry.changes(), 1);
        }
        assert_eq!(fake::get(&pad), StickFix::default());
        // Cancel: as before.
        fixes.get_mut("gip0.0").unwrap().cancel();
        assert!(!fixes.get("gip0.0").unwrap().busy());
    }

    #[test]
    fn cancel_brings_back_what_was_changed_before() {
        let temp = Temp::new("fix-cancel");
        let pad = Pad::new(&temp.0, 0, 43, true);
        fake::offer(&pad);
        let root = Root::new(&temp.0);
        let mut fixes = read_one(&root, "gip0.0", false);
        let entry = fixes.get_mut("gip0.0").unwrap();
        entry.slide(Side::Left, 6);
        entry.calibrate();
        // A stick that is not ready has no slider while calibrating.
        entry.slide(Side::Right, 8);
        assert_eq!(entry.zone(Side::Left), 0);
        assert_eq!(entry.changes(), 0);
        entry.undo();
        assert!(entry.calibration.is_some(), "Undo is no Cancel");
        entry.cancel();
        assert_eq!(entry.zone(Side::Left), 6);
        assert_eq!(entry.zone(Side::Right), 0);
        // A stick that is not ready stays as it was: the slider of before is
        // not saved with a calibration.
        entry.calibrate();
        calibrate(&mut fixes, "gip0.0", Side::Right, &meter([0, 0], 1.1, 1.0));
        let request = fixes.get("gip0.0").unwrap().request().unwrap();
        assert!(matches!(
            request.change,
            Change::Set {
                left: None,
                right: Some(_)
            }
        ));
    }

    #[test]
    fn a_correction_already_there_is_measured_raw_and_replaced() {
        let temp = Temp::new("fix-again");
        let pad = Pad::new(&temp.0, 0, 43, true);
        let old = demo(false);
        fake::set(&pad, &old);
        fake::raw(&pad, [0; 4]);
        let root = Root::new(&temp.0);
        let mut fixes = read_one(&root, "gip0.0", false);
        fixes.get_mut("gip0.0").unwrap().calibrate();
        let raw = meter([1200, 0], 1.1, 0.9);
        calibrate(&mut fixes, "gip0.0", Side::Left, &raw);
        let entry = fixes.get("gip0.0").unwrap();
        // Made from the raw values alone: the old correction plays no part.
        let new = Stick::from_meter(&raw).unwrap();
        assert_eq!(entry.stick(Side::Left), Some(new));
        let request = entry.request().unwrap();
        assert_eq!(request.was, old);
        assert_eq!(
            request.change,
            Change::Set {
                left: Some(new),
                right: None
            }
        );
    }

    #[test]
    fn a_short_stick_goes_no_further_and_a_worn_one_is_refused() {
        let temp = Temp::new("fix-short");
        let pad = Pad::new(&temp.0, 0, 43, true);
        fake::offer(&pad);
        let root = Root::new(&temp.0);
        let mut fixes = read_one(&root, "gip0.0", false);
        fixes.get_mut("gip0.0").unwrap().calibrate();
        // Reaches 65 %: the ring at 70 % never fills.
        let once = meter([0, 0], 1.1, 0.65);
        let entry = fixes.get_mut("gip0.0").unwrap();
        entry.measured(Side::Left, &once.report(), &once.measured());
        assert!(!entry.can_take_as_is(Side::Left, &once.report()));
        let short = meter([0, 0], 2.1, 0.65);
        entry.measured(Side::Left, &short.report(), &short.measured());
        assert_eq!(entry.calibration.as_ref().unwrap().ready[0], None);
        assert!(entry.can_take_as_is(Side::Left, &short.report()));
        entry.take_as_is(Side::Left, &short.measured());
        let stick = entry.calibration.as_ref().unwrap().ready[0].unwrap();
        assert!(stick.x.high < 22000, "{stick:?}");
        assert!(!entry.can_take_as_is(Side::Left, &short.report()));
        // Worn: it reaches half way.
        let worn = meter([0, 0], 2.1, 0.5);
        assert!(entry.can_take_as_is(Side::Right, &worn.report()));
        entry.take_as_is(Side::Right, &worn.measured());
        let calibration = entry.calibration.as_ref().unwrap();
        assert_eq!(calibration.ready[1], None);
        assert_eq!(
            calibration.why[1],
            "The stick reaches less than 60 % to one side: it is worn. Only a repair fixes \
             that."
        );
        // It may go on.
        let better = meter([0, 0], 1.1, 1.0);
        entry.measured(Side::Right, &better.report(), &better.measured());
        let calibration = entry.calibration.as_ref().unwrap();
        assert!(calibration.ready[1].is_some() && calibration.why[1].is_empty());
        assert_eq!(entry.changes(), 2);
    }

    #[test]
    fn start_over_and_a_reason_that_goes() {
        let temp = Temp::new("fix-restart");
        let pad = Pad::new(&temp.0, 0, 43, true);
        fake::offer(&pad);
        let root = Root::new(&temp.0);
        let mut fixes = read_one(&root, "gip0.0", false);
        let entry = fixes.get_mut("gip0.0").unwrap();
        entry.slide(Side::Right, 5);
        entry.calibrate();
        let done = meter([300, 0], 1.1, 1.0);
        entry.measured(Side::Left, &done.report(), &done.measured());
        assert_eq!(entry.changes(), 1);
        entry.restart();
        let calibration = entry.calibration.as_ref().unwrap();
        assert_eq!(calibration.ready, [None, None]);
        assert_eq!(entry.changes(), 0);
        // Measured anew.
        let again = meter([-600, 0], 1.1, 1.0);
        entry.measured(Side::Left, &again.report(), &again.measured());
        assert_eq!(
            entry.stick(Side::Left),
            Some(Stick::from_meter(&again).unwrap())
        );
        // What was changed before comes back with Cancel.
        entry.cancel();
        assert_eq!((entry.zone(Side::Left), entry.zone(Side::Right)), (0, 5));
        // "It goes no further" too early: the reason goes once it rests again.
        entry.calibrate();
        let short = meter([0, 0], 2.1, 0.65);
        let mut early = short.measured();
        early.rests.truncate(3);
        entry.take_as_is(Side::Left, &early);
        let why = |e: &Entry| e.calibration.as_ref().unwrap().why[0].clone();
        assert_eq!(why(entry), "Push the stick and let it go five times first.");
        let mut report = short.report();
        report.rests = 3;
        entry.measured(Side::Left, &report, &early);
        assert!(!why(entry).is_empty(), "the same three");
        report.rests = 4;
        entry.measured(Side::Left, &report, &early);
        assert_eq!(why(entry), "");
    }

    #[test]
    fn controller_gone_or_another_one_in_the_middle() {
        let temp = Temp::new("fix-gone");
        let pad = Pad::new(&temp.0, 0, 43, true);
        fake::offer(&pad);
        let root = Root::new(&temp.0);
        let mut fixes = read_one(&root, "gip0.0", false);
        fixes.get_mut("gip0.0").unwrap().calibrate();
        calibrate(&mut fixes, "gip0.0", Side::Left, &meter([0, 0], 1.1, 1.0));
        let (ticket, job) = fixes.start_save("gip0.0", &root).unwrap();
        pad.reconnect(44);
        fake::offer(&pad);
        let never: Runner = Arc::new(|_, _, _| panic!("no password window"));
        let report = perform(&job, &never);
        assert_eq!(
            report.text,
            "Nothing was saved: another controller is connected by now."
        );
        // The other one arrives: the old entry and its calibration are gone.
        assert!(fixes.update(&[identity(&root, "gip0.0", false)]));
        assert_eq!(fixes.finish_save(ticket, report), None);
        assert!(!fixes.get("gip0.0").unwrap().busy());
        assert_eq!(fake::get(&pad), StickFix::default());
        // Gone in the middle: no file any more.
        let mut fixes = read_one(&root, "gip0.0", false);
        fixes.get_mut("gip0.0").unwrap().calibrate();
        std::fs::remove_file(pad.dir().join("sticks")).unwrap();
        let now = connection(&root, "gip0.0");
        assert!(fixes.take("gip0.0", &now, read(&root, "gip0.0"), &now));
        let entry = fixes.get("gip0.0").unwrap();
        assert!(entry.calibration.is_none() && !entry.busy());
        assert_eq!(entry.status(), NO_DRIVER);
    }

    #[test]
    fn changed_meanwhile_is_made_again_on_the_new_one() {
        let temp = Temp::new("fix-meanwhile");
        let pad = Pad::new(&temp.0, 0, 43, true);
        fake::offer(&pad);
        let root = Root::new(&temp.0);
        let mut fixes = read_one(&root, "gip0.0", false);
        fixes.get_mut("gip0.0").unwrap().slide(Side::Right, 9);
        // udev gave it its kept correction meanwhile; a later read does not
        // move what the change is made on.
        fake::set(&pad, &demo(false));
        let now = connection(&root, "gip0.0");
        fixes.take("gip0.0", &now, read(&root, "gip0.0"), &now);
        let entry = fixes.get("gip0.0").unwrap();
        assert_eq!(entry.request().unwrap().was, StickFix::default());
        let (ticket, job) = fixes.start_save("gip0.0", &root).unwrap();
        let never: Runner = Arc::new(|_, _, _| panic!("no password window"));
        let report = perform(&job, &never);
        assert!(
            report.text.contains("have changed since"),
            "{}",
            report.text
        );
        fixes.finish_save(ticket, report);
        // Only the still zone is asked for, on the new correction.
        let request = fixes.get("gip0.0").unwrap().request().unwrap();
        assert_eq!(request.was, demo(false));
        let right = Stick {
            zone: 9,
            ..Stick::default()
        };
        assert_eq!(
            request.change,
            Change::Set {
                left: None,
                right: Some(right)
            }
        );
    }

    #[test]
    fn an_older_driver_offers_nothing() {
        let temp = Temp::new("fix-old");
        let _pad = Pad::new(&temp.0, 0, 43, true);
        let root = Root::new(&temp.0);
        let mut fixes = read_one(&root, "gip0.0", false);
        let entry = fixes.get_mut("gip0.0").unwrap();
        assert_eq!(entry.read, Read::NoDriver);
        assert_eq!(entry.status(), NO_DRIVER);
        entry.calibrate();
        entry.slide(Side::Left, 5);
        entry.normal();
        assert!(entry.calibration.is_none() && !entry.busy());
        assert!(fixes.start_save("gip0.0", &root).is_none());
    }

    #[test]
    fn another_still_zone_as_it_would_be() {
        let zoned = |v: [i32; 2], zone: u8| {
            let stick = Stick {
                zone,
                ..Stick::default()
            };
            stick.correct(v).map(share)
        };
        for v in [[20000, 0], [-9000, 12000], [3000, -3000], [20000, 20000]] {
            for (held, shown) in [(0, 10), (10, 0), (12, 20), (20, 5)] {
                let now = zoned(v, held);
                let want = zoned(v, shown);
                let got = rezone(now, held, shown);
                // Inside the held zone only the middle is known.
                if now == [share(0); 2] {
                    continue;
                }
                for (g, w) in got.iter().zip(want) {
                    assert!(
                        (g - w).abs() < 0.001,
                        "{v:?} {held} {shown}: {got:?} {want:?}"
                    );
                }
            }
        }
        assert_eq!(rezone([0.3, 0.1], 4, 4), [0.3, 0.1]);
    }

    #[test]
    fn reasons_in_plain_words() {
        assert_eq!(
            sentence("push the stick and let it go five times first"),
            "Push the stick and let it go five times first."
        );
    }
}
