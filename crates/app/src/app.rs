//! Puts the state on screen and applies what the user does.

use crate::body::Body;
use crate::caps;
use crate::fix::{self, Fixes};
use crate::follow::{self, Decision, Event, Follow, Heard, Listeners};
use crate::idle::{Idle, Show};
use crate::live::{self, Evdev, Grip, Meters, Raw, RawFeed, Reader, Rumbler, Update};
use crate::pack::{self, Pack, Side};
use crate::pc::{self, Pcs};
use crate::real::{self, Identity, Reads};
use crate::save;
use crate::stage::{self, Around, Canvas, Cutout, Photo, Pose, Scene, Spring};
use crate::state::{self, Mode, Setting, State};
use crate::terminal;
use crate::turn::Turn;
use crate::ui::{
    AppWindow, BoxData, Builtin, CapData, CurveData, DotData, EntryData, FirstData, Hand, KeyData,
    LightData, MarkData, MeterData, ModeData, Motion, Page, PartData, RowData, SliderData,
    SpotData, StickData, SwatchData, TabData, TrailPart,
};
use crate::view;
use controla_core::live::{connection, event_node, Info, LiveState, EV_ABS, EV_SYN, SYN_REPORT};
use controla_core::profile::LightColor;
use controla_core::profile::Profile as StoredProfile;
use controla_core::sticks::{Meter, Report, Sticks, Verdict, DIRECTIONS};
use controla_core::stored::{self, Profiles, Stored};
use controla_core::write::{blocked, helper_installed, Blocked};
use controla_core::{Check, Controller, Kind, Link, Root, Setup};
use slint::{
    Color, ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString,
    Timer, TimerMode, VecModel,
};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::f32::consts::{PI, TAU};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const TERMINAL_FAILED: &str = "The terminal could not be opened. Copy the command instead.";

/// Where the app reads and writes; tests point it at made-up folders.
pub struct Places {
    /// The system's files.
    pub root: Root,
    /// Holds the user's picture packs and the backups.
    pub data_home: Option<PathBuf>,
    pub home: Option<PathBuf>,
    /// Saves to the controller, after asking for the password.
    pub helper: save::Runner,
    /// Saves the settings of a controller without paddles, the same way.
    pub pc_helper: pc::Runner,
    /// Saves a stick correction of any controller, the same way.
    pub stick_helper: fix::Runner,
    /// Listens to a controller that is not shown, for a press on it.
    pub listen: Rc<follow::Start>,
    /// Starts the terminal for the driver command, and the demo.
    pub start: Rc<terminal::Start>,
}

/// Listens to the event node of a controller, read-only. Its messages reach
/// the window's thread.
pub fn listener(root: Root) -> Rc<follow::Start> {
    Rc::new(move |id: &Identity, generation| {
        let node = event_node(&root, &id.id)?;
        let kind = if id.elite {
            Kind::Elite2
        } else {
            Kind::Standard
        };
        follow::open_device(&node, kind, move |heard| {
            // Fails only when the window is already gone.
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(app) = LIVE.with_borrow(Weak::upgrade) {
                    app.on_heard(generation, heard);
                }
            });
        })
    })
}

/// Runs or stops the steps of the charging battery: they stop while the
/// desktop asks for less motion, and the battery shows its level.
pub fn pace_battery(window: &AppWindow, timer: &slint::Timer, animating: bool) {
    let calm = window.global::<Motion>().get_calm();
    if view::battery_moves(animating, calm) {
        if !timer.running() {
            timer.restart();
        }
    } else {
        timer.stop();
        window.set_step(0);
    }
}

const NO_PROFILE: &str = "Without a profile light, the controller uses its own default settings. \
                          The app can't read or change those. Choose a profile above to \
                          change its buttons.";
const VIEW_ONLY: &str = "Viewing only. Changing these settings comes in a later version.";

/// Two password windows at once would leave the user guessing which is which.
const ANOTHER_SAVE: &str = "Another save is running. Try again in a moment.";

/// Backups in the list to restore from.
const BACKUPS: usize = 8;

/// Why nothing can be saved to a controller; `None` if it can.
fn unwritable(root: &Root, controller: Option<&Controller>) -> Option<String> {
    let controller = controller?;
    if let Some(line) = view::bluetooth_line(controller) {
        return Some(line.into());
    }
    let why = match blocked(root, &controller.name) {
        Some(Blocked::Driver) => "Viewing only. This driver version can't save profiles.",
        Some(Blocked::Helper) => "Viewing only. Saving needs the installed Controla-X package.",
        // Tested over the cable and through the wireless adapter.
        None if controller.link == Link::Unknown => {
            "Viewing only. The app can't tell how this controller is connected."
        }
        None => return None,
    };
    Some(why.into())
}

/// Why these settings of a profile cannot be changed; `None` if one can.
fn locked(
    root: &Root,
    controller: Option<&Controller>,
    profile: &StoredProfile,
    names: &[&str],
) -> Option<String> {
    let known = || names.iter().any(|name| real::understood(profile, name));
    unwritable(root, controller).or_else(|| {
        let why = "Viewing only. This profile has settings the app does not understand, so it \
                   changes nothing here.";
        (!known()).then(|| why.into())
    })
}

/// Why the settings of a controller without paddles cannot be saved; `None`
/// if they can.
fn pc_unwritable(root: &Root, controller: Option<&Controller>) -> Option<String> {
    let controller = controller?;
    if let Some(line) = view::bluetooth_pc_line(controller) {
        return Some(line.into());
    }
    let why = if !helper_installed(root) {
        "Viewing only. Saving needs the installed Controla-X package."
    } else if controller.link == Link::Unknown {
        "Viewing only. The app can't tell how this controller is connected."
    } else {
        return None;
    };
    Some(why.into())
}

/// The columns of a controller without paddles.
fn pc_entries(entry: Option<&pc::Entry>, parts: &[&str], caps: &Caps) -> Vec<EntryData> {
    parts
        .iter()
        .map(|&part| {
            let shown = entry.and_then(|e| e.shown());
            let (value, changed) = entry
                .and_then(|e| pc::entry_value(e, part))
                .unwrap_or_default();
            let sent = pc::control(part)
                .zip(shown)
                .map(|(control, s)| s.button(control))
                .map(pc::word)
                .filter(|word| *word != part && *word != "Nothing");
            EntryData {
                cap: caps.of(part),
                sends_other: sent.is_some(),
                sent: sent.map(|t| caps.of(t)).unwrap_or_default(),
                id: part.into(),
                name: state::name(part).into(),
                value: value.into(),
                changed,
                long: false,
            }
        })
        .collect()
}

/// A light whose color the controller does not say.
const NEUTRAL: u32 = 0xffffff;

const DEMO_NOTE: &str =
    "This is the demo. To test a controller, connect it and start the app without the \
                         demo option.";

thread_local! {
    /// The reading thread answers on the window's thread, where this lives.
    static LIVE: RefCell<Weak<App>> = const { RefCell::new(Weak::new()) };
}

/// What the Test or the Sticks page is reading.
struct Session {
    id: String,
    elite: bool,
    /// The page it reads for: each page begins anew.
    mode: Mode,
    /// With the calibration, which measures anew too.
    calibrating: bool,
    node: String,
    /// Tells late messages of an earlier session apart.
    generation: u64,
    /// `None` if it could not be opened or the device went away.
    reader: Option<Reader>,
    began: Instant,
    /// The sticks of the demo move by themselves.
    demo: Option<DemoRun>,
}

impl Session {
    /// The time of the session, which the trail counts in.
    fn clock(&self) -> Duration {
        match &self.demo {
            Some(demo) => demo.now,
            None => self.began.elapsed(),
        }
    }
}

/// A trail of each stick: when and where it was shown.
type Trail = [VecDeque<(Duration, [f32; 2])>; 2];

/// A stick is shown at a new place once it moved this far, of full: a stick
/// that trembles at rest draws nothing.
const SHOWN_MOVE: f32 = 0.008;

/// How long the trail is.
const TRAIL: Duration = Duration::from_secs(1);
/// It fades in this many steps.
const TRAIL_PARTS: usize = 6;
/// Where the ring lies on the square of the stick test, from -100 to 100.
const RING: f32 = 94.0;

#[derive(Default)]
struct Live {
    session: Option<Session>,
    generation: u64,
    /// The newest state; `None` while nothing is being read.
    shown: Option<LiveState>,
    /// The numbers of the stick test, on the Sticks page.
    meters: Option<Meters>,
    /// The newest numbers of the calibration.
    raw: Option<Raw>,
    /// Set while the window is hidden: the calibration reads nothing then.
    raw_paused: Arc<AtomicBool>,
    trail: Trail,
    /// Where the sticks are shown, on the ring.
    spots: Option<[[f32; 2]; 2]>,
    /// Why nothing is being read.
    problem: String,
    can_rumble: bool,
    rumbler: Rumbler,
    rumble_note: String,
}

impl Live {
    fn close(&mut self) {
        self.session = None;
        self.shown = None;
        self.meters = None;
        self.raw = None;
        self.trail = Trail::default();
        self.spots = None;
        self.can_rumble = false;
        self.rumbler.stop();
        self.problem.clear();
        self.rumble_note.clear();
    }

    fn open(&mut self, root: &Root, key: (String, bool, Mode, bool), demo: bool) {
        let (id, elite, mode, calibrating) = key;
        self.generation += 1;
        let generation = self.generation;
        let kind = if elite { Kind::Elite2 } else { Kind::Standard };
        // A new one each time: a late look of the old thread changes nothing.
        self.raw_paused = Arc::new(AtomicBool::new(false));
        let mut session = Session {
            id,
            elite,
            mode,
            calibrating,
            node: String::new(),
            generation,
            reader: None,
            began: Instant::now(),
            demo: None,
        };
        if demo {
            session.demo = Some(DemoRun::new(elite, calibrating));
            self.session = Some(session);
            return;
        }
        session.node = event_node(root, &session.id).unwrap_or_default();
        if session.node.is_empty() && controla_core::live::unrecognized(root, &session.id) {
            self.problem = view::NOT_RECOGNIZED.into();
        } else if session.node.is_empty() {
            self.problem = "Linux shows no input device for this controller yet. \
                            Switch it off and on again."
                .into();
        } else {
            let raw = calibrating.then(|| {
                let (root, id) = (root.clone(), session.id.clone());
                let read: live::ReadRaw =
                    Box::new(move || controla_core::stickfix::read_raw(&root, &id));
                RawFeed::new(read, self.raw_paused.clone())
            });
            // Over Bluetooth Share comes on the controller's keyboard input.
            let share = controla_core::live::share_node(root, &session.id);
            let measure = mode == Mode::Sticks;
            match start_reader(
                &session.node,
                kind,
                generation,
                measure,
                raw,
                share.as_deref(),
            ) {
                Ok((reader, can_rumble)) => {
                    session.reader = Some(reader);
                    self.can_rumble = can_rumble;
                }
                Err(error) => self.problem = read_problem(&error),
            }
        }
        self.session = Some(session);
    }
}

fn read_problem(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::PermissionDenied => "No permission to read this controller. \
            Switch it off and on again, or log out and back in."
            .into(),
        _ => format!("Cannot read the controller: {error}"),
    }
}

/// Starts the thread, which hands the newest state to the window. Only one
/// message is ever on its way; newer states replace what it will pick up.
/// `measure`: with the stick test, which sees every reading in the thread.
fn start_reader(
    node: &str,
    kind: Kind,
    generation: u64,
    measure: bool,
    raw: Option<RawFeed>,
    share: Option<&str>,
) -> io::Result<(Reader, bool)> {
    let source = Evdev::open(node, kind)?.with_share(share);
    let source = if measure { source.measured() } else { source };
    let source = match raw {
        Some(raw) => source.calibrated(raw),
        None => source,
    };
    let can_rumble = source.can_rumble();
    let slot = Arc::new(Mutex::new(None));
    let reader = Reader::start(source, move |update| {
        let newest = |slot: &Mutex<Option<Update>>, update| {
            std::mem::replace(
                &mut *slot.lock().unwrap_or_else(PoisonError::into_inner),
                update,
            )
        };
        if newest(&slot, Some(update)).is_none() {
            let slot = slot.clone();
            // Fails only when the window is already gone.
            let _ = slint::invoke_from_event_loop(move || {
                let update = newest(&slot, None);
                if let (Some(app), Some(update)) = (LIVE.with_borrow(Weak::upgrade), update) {
                    app.on_live(generation, update);
                }
            });
        }
    })?;
    Ok((reader, can_rumble))
}

/// A real controller sends a reading about this often while it moves.
const READING: Duration = Duration::from_millis(4);

/// Both sticks at a time.
type Moment = (Duration, [[f32; 2]; 2]);

/// The demo sticks, read as if from a controller.
struct DemoRun {
    elite: bool,
    sticks: Sticks,
    /// Read up to here.
    now: Duration,
    /// The raw values last sent; the same again is not sent.
    raw: Option<[[i32; 2]; 2]>,
    /// The calibration, fed with every reading as our driver's raw values.
    calibration: Option<[Meter; 2]>,
}

/// The axes of the demo, as a wireless adapter has them.
fn demo_info() -> Info {
    let full = (-32768, 32767);
    let codes = Sticks::codes().into_iter().flatten();
    Info {
        kind: Kind::Standard,
        ranges: codes.map(|code| (code, full)).collect(),
    }
}

impl DemoRun {
    fn new(elite: bool, calibrating: bool) -> DemoRun {
        let full = (-32768, 32767);
        DemoRun {
            elite,
            sticks: Sticks::new(&demo_info()),
            now: Duration::ZERO,
            raw: None,
            calibration: calibrating.then(|| [Meter::new(full, full), Meter::new(full, full)]),
        }
    }

    /// What the calibration measured, as from our driver.
    fn measured(&self) -> Option<Raw> {
        let meters = self.calibration.as_ref()?;
        let [[x, y], [rx, ry]] = self.raw?;
        Some(Raw::Reading {
            at: [x, y, rx, ry],
            reports: Box::new([meters[0].report(), meters[1].report()]),
            measured: Box::new([meters[0].measured(), meters[1].measured()]),
        })
    }

    fn places(&self, at: Duration) -> [[f32; 2]; 2] {
        [0, 1].map(|stick| crate::demo::stick(self.elite, stick, at))
    }

    /// Reads up to `now`: every reading for the stick test, and the places of
    /// each frame of the last second for the trail.
    fn advance(&mut self, now: Duration) -> (Vec<Moment>, LiveState) {
        let raw = |places: [[f32; 2]; 2]| {
            places.map(|p| p.map(|v| (f64::from(v) * 32767.5 - 0.5).round() as i32))
        };
        let mut trail = Vec::new();
        match self.raw {
            // Gone for long: on from the last moment, as after lost events.
            Some(_) if now >= self.now && now - self.now <= Duration::from_secs(30) => {
                let mut at = self.now;
                while at + READING <= now {
                    at += READING;
                    self.read(raw(self.places(at)), at);
                }
                let mut frame = now.saturating_sub(TRAIL).max(self.now);
                while frame <= now {
                    trail.push((frame, self.places(frame)));
                    frame += FRAME;
                }
            }
            _ => {
                let values = raw(self.places(now));
                self.sticks.start(values, now);
                self.raw = Some(values);
                if let Some(meters) = &mut self.calibration {
                    meters.iter_mut().for_each(Meter::interrupt);
                    for (meter, value) in meters.iter_mut().zip(values) {
                        meter.feed(value, now);
                    }
                }
            }
        }
        if self.sticks.due().is_some_and(|due| due <= now) {
            self.sticks.tick(now);
        }
        self.now = now;
        let state = LiveState {
            sticks: self.places(now),
            ..LiveState::default()
        };
        (trail, state)
    }

    fn read(&mut self, values: [[i32; 2]; 2], at: Duration) {
        if self.sticks.due().is_some_and(|due| due <= at) {
            self.sticks.tick(at);
        }
        // As the app looks at the raw values: every reading.
        if let Some(meters) = &mut self.calibration {
            for (meter, value) in meters.iter_mut().zip(values) {
                meter.feed(value, at);
            }
        }
        if self.raw == Some(values) {
            return;
        }
        self.raw = Some(values);
        for (codes, values) in Sticks::codes().into_iter().zip(values) {
            for (code, value) in codes.into_iter().zip(values) {
                self.sticks.event(EV_ABS, code, value, at);
            }
        }
        self.sticks.event(EV_SYN, SYN_REPORT, 0, at);
    }
}

/// A stick on the ring: corners reach past 1 and are pulled in.
fn on_ring([x, y]: [f32; 2]) -> [f32; 2] {
    let far = x.hypot(y).max(1.0);
    [x / far, y / far]
}

/// Shows where the sticks are now, if they moved far enough from where
/// they are shown, and adds that to the trail. Older than the trail is
/// forgotten.
fn add_to_trail(
    trail: &mut Trail,
    spots: &mut Option<[[f32; 2]; 2]>,
    at: Duration,
    sticks: [[f32; 2]; 2],
) {
    let sticks = sticks.map(on_ring);
    let shown = spots.get_or_insert(sticks);
    for ((points, spot), place) in trail.iter_mut().zip(shown).zip(sticks) {
        let far = (place[0] - spot[0]).hypot(place[1] - spot[1]);
        if far >= SHOWN_MOVE {
            *spot = place;
            points.push_back((at, place));
        }
    }
    forget_trail(trail, at);
}

fn forget_trail(trail: &mut Trail, now: Duration) {
    for points in trail.iter_mut() {
        while points
            .front()
            .is_some_and(|p| now.saturating_sub(p.0) > TRAIL)
        {
            points.pop_front();
        }
    }
}

/// The trail as lines that fade with their age, the newest first.
fn trail_parts(points: &VecDeque<(Duration, [f32; 2])>, now: Duration) -> Vec<TrailPart> {
    let step = TRAIL / TRAIL_PARTS as u32;
    let point = |p: [f32; 2]| format!("{:.1} {:.1}", p[0] * RING, p[1] * RING);
    (0..TRAIL_PARTS)
        .map(|part| {
            let newest = now.saturating_sub(step * part as u32);
            let oldest = now.saturating_sub(step * (part as u32 + 1));
            // With the next newer place, so that the parts join.
            let mut places: Vec<_> = points
                .iter()
                .filter(|p| p.0 > oldest && p.0 <= newest)
                .map(|p| p.1)
                .collect();
            if let Some(next) = points.iter().find(|p| p.0 > newest) {
                places.push(next.1);
            }
            let commands = match places.len() {
                0 | 1 => String::new(),
                _ => {
                    let lines: Vec<_> = places.iter().map(|&p| point(p)).collect();
                    format!("M{}", lines.join("L"))
                }
            };
            TrailPart {
                commands: commands.into(),
                alpha: 0.8 * (1.0 - part as f32 / TRAIL_PARTS as f32),
            }
        })
        .collect()
}

/// The edge where it was reached: one arc for each direction that is done.
fn ring(done: u32) -> String {
    let at = |turn: f32| {
        let angle = turn * TAU / DIRECTIONS as f32;
        format!("{:.1} {:.1}", angle.cos() * RING, angle.sin() * RING)
    };
    (0..DIRECTIONS)
        .filter(|d| done & 1 << d != 0)
        .map(|d| {
            let d = d as f32;
            format!("M{}A{RING} {RING} 0 0 1 {}", at(d - 0.5), at(d + 0.5))
        })
        .collect()
}

/// The numbers of one stick, in words.
fn meter_data(report: &Report) -> MeterData {
    let rest = match report.off {
        Some(off) => format!("At rest {off:.1} % off"),
        None => "At rest: not yet".into(),
    };
    let reach = match report.least {
        Some((least, _)) => format!("Reach {least} %"),
        None if report.done == 0 => "Reach: not yet".into(),
        None => format!("Reach: {} of {DIRECTIONS} directions", report.directions()),
    };
    let tone = match report.verdict {
        Verdict::LetGo | Verdict::Roll => 0,
        Verdict::Centered => 1,
        _ => 2,
    };
    MeterData {
        ring: ring(report.done).into(),
        rest: rest.into(),
        reach: reach.into(),
        verdict: report.verdict.words().into(),
        tone,
        ..MeterData::default()
    }
}

/// The numbers of one stick with its correction: while calibrating what is
/// done of it, on the raw values.
fn stick_data(
    report: &Report,
    entry: Option<&fix::Entry>,
    side: controla_core::pc::Side,
    raw: Option<&Report>,
    writable: bool,
) -> MeterData {
    let mut data = meter_data(report);
    let Some(entry) = entry.filter(|e| e.base().is_some()) else {
        return data;
    };
    if entry.calibrated(side) {
        data.word = "Calibrated".into();
    }
    let held = entry.base().map_or(0, |b| b.get(side).zone);
    let i = fix::index(side);
    let shown = match &entry.calibration {
        Some(c) if c.ready[i].is_none() || !c.after[i] => held,
        _ => entry.zone(side),
    };
    data.zone = f32::from(shown) / 100.0;
    data.value = entry.zone(side).into();
    data.slider = writable;
    let Some(calibration) = &entry.calibration else {
        return data;
    };
    let empty = Report::default();
    let raw = raw.unwrap_or(&empty);
    data.ring = ring(raw.done).into();
    data.rest = format!("Let go: {} of {}", raw.rests.min(fix::RESTS), fix::RESTS).into();
    data.reach = format!("Edge: {} of {}", raw.directions(), fix::DIRECTIONS).into();
    let ready = calibration.ready[i].is_some();
    let why = &calibration.why[i];
    (data.verdict, data.tone) = match () {
        _ if ready => ("Ready".into(), 1),
        _ if !why.is_empty() => (why.as_str().into(), 2),
        _ => (SharedString::new(), 0),
    };
    data.slider = ready;
    data.ready = ready;
    data.after = calibration.after[i];
    data.as_is = entry.can_take_as_is(side, raw);
    data
}

/// How a part looks on the Test page.
fn mark(part: &str, state: Option<&LiveState>) -> MarkData {
    let Some(state) = state else {
        return MarkData::default();
    };
    let pull = match part {
        "LT" => Some(state.triggers[0]),
        "RT" => Some(state.triggers[1]),
        _ => None,
    };
    MarkData {
        down: state.pressed.contains(part),
        trigger: pull.is_some(),
        percent: pull.map_or(0, live::percent),
    }
}

/// A picture pack with its decoded pictures.
struct Art {
    pack: Pack,
    front: Image,
    back: Image,
    /// It has pictures of the turn: the built-in pictures of each kind. A pack
    /// of the user has none.
    turn: bool,
    /// Small pictures of its buttons, for one size of the screen's pixels.
    caps: RefCell<Rc<Caps>>,
}

#[derive(Default)]
struct Caps {
    scale: f32,
    all: Vec<(&'static str, CapData)>,
}

impl Caps {
    fn of(&self, name: &str) -> CapData {
        let found = self.all.iter().find(|c| c.0 == name);
        found.map(|c| c.1.clone()).unwrap_or_default()
    }
}

impl Art {
    fn caps(&self, scale: f32) -> Rc<Caps> {
        let mut caps = self.caps.borrow_mut();
        if caps.scale != scale {
            let photos = [&self.front, &self.back];
            let cap = |name| CapData {
                picture: caps::picture(name, &self.pack, photos, scale),
                mark: caps::mark(name).into(),
                ink: rgb(caps::ink(name)),
            };
            let names = pack::PARTS.into_iter().chain(["None"]);
            let all = names.map(|name| (name, cap(name))).collect();
            *caps = Rc::new(Caps { scale, all });
        }
        caps.clone()
    }
}

/// The picture last drawn: controller kind, side and size in screen pixels.
type Drawn = (bool, bool, [u32; 2]);

/// Long-lived models: changing rows keeps the items, and so the focus.
#[derive(Default)]
struct Models {
    tabs: Rc<VecModel<TabData>>,
    modes: Rc<VecModel<ModeData>>,
    profiles: Rc<VecModel<SharedString>>,
    left: Rc<VecModel<EntryData>>,
    right: Rc<VecModel<EntryData>>,
    parts: Rc<VecModel<PartData>>,
    lights: Rc<VecModel<LightData>>,
    stage_parts: Rc<VecModel<PartData>>,
    stage_lights: Rc<VecModel<LightData>>,
    keys: Rc<VecModel<KeyData>>,
    sliders: Rc<VecModel<SliderData>>,
    checks: Rc<VecModel<RowData>>,
    real_lines: Rc<VecModel<SharedString>>,
    graphs: Rc<VecModel<CurveData>>,
    groups: Rc<VecModel<i32>>,
    held: Rc<VecModel<KeyData>>,
    thumbs: Rc<VecModel<StickData>>,
    pulls: Rc<VecModel<i32>>,
    marks: Rc<VecModel<MarkData>>,
    dots: Rc<VecModel<DotData>>,
    pressed: Rc<VecModel<SharedString>>,
    stick_lines: Rc<VecModel<SharedString>>,
    backups: Rc<VecModel<SharedString>>,
    spots: Rc<VecModel<SpotData>>,
    stick_boxes: Rc<VecModel<BoxData>>,
    trails: [Rc<VecModel<TrailPart>>; 2],
    meters: Rc<VecModel<MeterData>>,
}

/// The controller of the Buttons page: how it is held, and what it is drawn
/// from. Nothing here runs once all springs are at rest.
#[derive(Default)]
struct Stand {
    turn: Spring,
    lean: [Spring; 2],
    /// Follows the pointer all the way around, on top of `turn`.
    spin: Spring,
    /// This page lets it follow; a click holds it until the pointer leaves.
    whole: bool,
    held_still: bool,
    drop: Spring,
    lift: Spring,
    /// The way each page looks at it: tilted and closer.
    tilt: Spring,
    side: Spring,
    near: Spring,
    /// The farthest `near` and `drop` since it came closer.
    reach: [f32; 2],
    pull: [Spring; 2],
    /// What thumbs do on the Test page: that is shown at once.
    sticks: [[f32; 2]; 2],
    held: u8,
    glow: [Spring; 3],
    /// It came in once already.
    entered: bool,
    canvas: Option<Canvas>,
    /// The body with its photos at the size on screen, for which kind and size.
    body: Option<(bool, [u32; 2], Body)>,
    /// The pictures of the turn of the shown controller; a user's pack has none.
    around: Option<Turn>,
    /// Makes the large photo, too, with the next picture.
    ahead: bool,
    /// The raised part, and of which side.
    cutout: Option<(&'static str, bool, Cutout)>,
    drawn: Option<StandDrawn>,
    last: Option<Instant>,
    /// Untouched, it turns by itself.
    idle: Idle,
    /// Woken from that: it goes from where it was the short way around.
    woke: bool,
    /// The last picture was drawn from the photo, not from the turn.
    photo: bool,
    /// The pictures given to the window: the whole stage, or only its ground
    /// with the box of a picture of the turn over it.
    stages: Pair,
    boxes: Pair,
    /// The boxes of the thumbs, laid over the whole stage while only they
    /// move, and on which canvas that stage was drawn.
    thumbs: [Pair; 2],
    base: Option<u64>,
    /// Where the boxes of the thumbs lie, for a canvas and a pose.
    thumb_boxes: Option<ThumbBoxes>,
    /// The stage shows only the ground of this canvas, in this glow.
    ground: Option<(u64, [u32; 3])>,
    /// Whole pictures of the turn shown so far.
    pictures: u64,
}

/// While it turns by itself on a quick screen, the frames between two
/// pictures are left out: nothing is drawn or shown then.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Pace {
    /// A frame for each frame of the screen.
    #[default]
    Each,
    /// A whole picture was drawn; the next screen frame shows it.
    Drawn,
    /// From that frame, until a timer wakes it for the next picture.
    Waits(Instant),
    /// Woken: the next frame draws the next picture.
    Due(Instant),
}

/// Two pictures for the window, used in turn: the one it shows is never
/// written, and neither is made again while its size stays.
#[derive(Default)]
struct Pair {
    buffers: [Option<SharedPixelBuffer<slint::Rgb8Pixel>>; 2],
    next: usize,
}

impl Pair {
    /// The one not shown, at this size; give it to the window next.
    fn next(&mut self, width: u32, height: u32) -> &mut SharedPixelBuffer<slint::Rgb8Pixel> {
        let buffer = &mut self.buffers[self.next];
        self.next ^= 1;
        let fits = |b: &SharedPixelBuffer<_>| (b.width(), b.height()) == (width, height);
        if !buffer.as_ref().is_some_and(fits) {
            *buffer = None;
        }
        buffer.get_or_insert_with(|| SharedPixelBuffer::new(width, height))
    }
}

/// The canvas, the pose without its sticks, and the box of each thumb.
type ThumbBoxes = (u64, Pose, [Option<[usize; 4]>; 2]);

/// Pose, glow, kind, size and part of the last picture.
type StandDrawn = (Pose, [f32; 3], bool, [u32; 2], &'static str);

impl Stand {
    fn pose(&self) -> Pose {
        // They are pulled once they are seen; turning by itself nothing is.
        let idle = self.idle.yaw();
        let seen = ((-self.turn.now.cos() - 0.9) * 10.0).clamp(0.0, 1.0);
        let seen = if idle.is_some() { 0.0 } else { seen };
        let yaw = self.turn.now + self.spin.now + self.side.now + self.lean[0].now;
        Pose {
            yaw: idle.unwrap_or(yaw),
            pitch: self.tilt.now + self.lean[1].now,
            drop: self.drop.now + self.idle.float(),
            lift: if idle.is_some() { 0.0 } else { self.lift.now },
            near: self.near.now,
            pull: [self.pull[0].now * seen, self.pull[1].now * seen],
            sticks: self.sticks,
            held: self.held,
        }
    }

    /// Too far between two sides to point at something.
    fn turning(&self) -> bool {
        self.idle.on()
            || (self.turn.now - self.turn.target).abs() > 0.12
            || self.spin.now.abs() > 0.02
            || self.spin.target != 0.0
    }

    /// Each spring with its quickness and what counts as arrived.
    fn springs(&mut self) -> impl Iterator<Item = (&mut Spring, f32, f32)> {
        let near = 0.0006;
        // There is more to see on the way with pictures of the turn.
        let quick = if self.around.is_some() { 3.6 } else { 8.0 };
        let lean = self.lean.iter_mut().map(move |s| (s, 9.0, near));
        let glow = self.glow.iter_mut().map(|s| (s, 9.0, 0.3));
        // Quick, as it follows a slider.
        let pull = self.pull.iter_mut().map(|s| (s, 20.0, 0.002));
        [
            (&mut self.turn, quick, near),
            (&mut self.spin, 6.0, near),
            (&mut self.drop, 7.0, 0.2),
            (&mut self.lift, 17.0, 0.2),
            (&mut self.tilt, 8.0, near),
            (&mut self.side, 8.0, near),
            (&mut self.near, 8.0, near),
        ]
        .into_iter()
        .chain(lean)
        .chain(pull)
        .chain(glow)
    }

    /// Moves everything on; false once all of it rests.
    fn step(&mut self, seconds: f32) -> bool {
        // Turning by itself, the springs wait.
        if self.idle.on() {
            return true;
        }
        // The pictures of the turn have nothing raised or pulled: that comes
        // once a side is reached, and until then it doesn't count as moving.
        let turning = self.turn.now != self.turn.target || self.spin.now != 0.0;
        let between = Turn::between(self.turn.now + self.spin.now);
        let flat = self.around.is_some() && turning && between;
        let targets = [&self.pull[0], &self.pull[1], &self.lift].map(|s| s.target);
        if flat {
            self.pull = [Spring::default(); 2];
            self.lift = Spring::default();
        }
        let moves = self.springs().fold(false, |moves, (s, rate, near)| {
            s.step(seconds, rate, near) | moves
        });
        if flat {
            let [left, right, lift] = targets.map(|target| Spring::at(0.0, target));
            (self.pull, self.lift) = ([left, right], lift);
        }
        // Near where it is wanted, it follows the pointer as always again.
        let yaw = self.turn.now + self.spin.now + self.side.now;
        let goal = self.turn.target + self.spin.target + self.side.target;
        if (yaw - goal).abs() < 0.3 {
            self.woke = false;
        }
        moves
    }

    /// Shows a side. With pictures of the turn it goes on the same way, so
    /// there and back is once around; called back halfway, it just returns.
    fn face(&mut self, back: bool) {
        if self.around.is_none() {
            self.turn.target = if back { PI } else { 0.0 };
        } else if (self.turn.target.cos() < 0.0) != back {
            let halfway = self.turn.target - self.turn.now > PI / 2.0;
            self.turn.target += if halfway { -PI } else { PI };
        }
    }

    fn follows(&self) -> bool {
        self.whole && self.around.is_some()
    }

    /// Whether the picture of its angle is still to come.
    fn waits(&self) -> bool {
        self.around.as_ref().is_some_and(|a| a.waits)
    }

    /// At rest: once around is where it began.
    fn settle(&mut self) {
        if self.idle.on() {
            return;
        }
        self.woke = false;
        let rounds = (self.turn.target / TAU).round() * TAU;
        if self.turn.now == self.turn.target && (self.turn.target - rounds).abs() < 0.01 {
            self.turn = Spring::default();
        }
        if self.spin.now == 0.0 && self.side.now == 0.0 {
            if let Some(around) = &mut self.around {
                around.rest();
            }
        }
    }

    fn body(&self) -> Option<&Body> {
        self.body.as_ref().map(|b| &b.2)
    }

    /// The pictures of the turn for the shown controller, `None` without any.
    /// Of another one nothing stays: its body, raised part, last picture and
    /// those still being unpacked. Turning by itself it stops; true if the
    /// pictures changed.
    fn belong(&mut self, turn: Option<Kind>) -> bool {
        if self.around.as_ref().map(Turn::kind) == turn {
            return false;
        }
        self.wake();
        // The old one stops unpacking as it goes.
        self.around = turn.and_then(Turn::built_in);
        if self.around.is_none() {
            self.spin.target = 0.0;
        }
        self.body = None;
        self.cutout = None;
        self.drawn = None;
        true
    }

    fn rests(&mut self) -> bool {
        !self.idle.on() && self.springs().all(|(s, _, _)| s.now == s.target)
    }

    /// Woken from the turn at rest: from the angle it has, the short way to
    /// where it is wanted now, never more than half a turn.
    fn unwind(&mut self) {
        if !self.woke || self.idle.on() {
            return;
        }
        let yaw = self.turn.now + self.spin.now + self.side.now;
        let goal = self.turn.target + self.spin.target + self.side.target;
        let off = yaw - goal;
        let off = off - (off / TAU).round() * TAU;
        if self.turn.now != self.turn.target {
            self.turn = Spring::at(self.turn.target, self.turn.target);
        }
        if self.side.now != self.side.target {
            self.side = Spring::at(self.side.target, self.side.target);
        }
        self.spin.now = self.spin.target + off;
    }

    /// Starts to turn by itself from where it is. The raised part and the
    /// triggers are down meanwhile; they come back up at rest.
    fn begin(&mut self) {
        let count = self.around.as_ref().map_or(1, Turn::count);
        let yaw = self.pose().yaw;
        let [left, right] = &mut self.pull;
        for spring in [left, right, &mut self.lift] {
            *spring = Spring::at(0.0, spring.target);
        }
        self.idle.begin(yaw, count);
        self.last = None;
    }

    /// Stops turning by itself; false if it did not.
    fn wake(&mut self) -> bool {
        let speed = self.idle.speed();
        // The float goes on from where it is and as quick as it is, through
        // the spring, to where the page has it.
        let (float, rising) = (self.idle.float(), self.idle.float_speed());
        let Some(yaw) = self.idle.end() else {
            return false;
        };
        let drop = &mut self.drop;
        *drop = Spring::moving(drop.now + float, drop.target, drop.speed() + rising);
        let from = yaw - self.turn.now - self.side.now - self.lean[0].now;
        // It keeps its speed, so that it never stops short.
        self.spin = Spring::moving(from, self.spin.target, speed);
        self.woke = true;
        self.unwind();
        true
    }
}

/// How a page holds the controller, as in [`Pose`].
#[derive(Default)]
struct Look {
    side: f32,
    tilt: f32,
    near: f32,
    drop: f32,
}

/// One frame of a movement.
const FRAME: Duration = Duration::from_millis(16);
/// How far around a click the stage must show only its ground, in logical
/// pixels, for the click to be beside the controller.
const BESIDE: f32 = 3.0;
/// Untouched this long, it turns by itself.
const QUIET: Duration = Duration::from_secs(3);

/// Frames in step with the screen, while something moves: the window calls
/// `frame` for each picture it shows.
struct Frames(slint::Weak<AppWindow>);

impl Frames {
    fn running(&self) -> bool {
        self.0.upgrade().is_some_and(|w| w.get_ticking())
    }

    fn start(&self) {
        if let Some(window) = self.0.upgrade() {
            window.set_ticking(true);
        }
    }

    fn stop(&self) {
        if let Some(window) = self.0.upgrade() {
            window.set_ticking(false);
        }
    }
}

/// The glow of a lamp: bright colors are dimmed more, so that white does not
/// wash out the stage.
fn glow(color: Option<u32>) -> [f32; 3] {
    let [_, r, g, b] = color.unwrap_or(0x5f7f88).to_be_bytes().map(f32::from);
    let light = (0.21 * r + 0.72 * g + 0.07 * b) / 255.0;
    let share = (0.31 / light.max(0.01)).clamp(0.31, 0.7);
    [r, g, b].map(|c| c * share)
}

struct Inner {
    state: State,
    /// Indexed by "is an Elite"; loaded when first shown.
    art: [Option<Rc<Art>>; 2],
    drawn: Option<Drawn>,
    /// "Save" was pressed in the demo.
    notice: bool,
    /// The connected controllers, for the backup.
    controllers: Vec<Controller>,
    /// The backups to choose from, and for which controller; none while the
    /// list is closed.
    backups: Option<(String, Vec<(String, Profiles)>)>,
    /// Their stored profiles.
    reads: Reads,
    /// The settings of those without paddles.
    pcs: Pcs,
    /// The stick correction of each, the Elite too.
    fixes: Fixes,
    /// The connected controllers as the last poll saw them.
    present: Vec<Identity>,
}

pub struct App {
    window: slint::Weak<AppWindow>,
    demo: bool,
    places: Places,
    models: Models,
    inner: RefCell<Inner>,
    live: RefCell<Live>,
    /// The controller is being asked for its profile.
    asking: Cell<bool>,
    /// Ends the running vibration.
    rumble_end: Timer,
    /// The trail fades and the demo sticks move, frame by frame.
    meter_clock: Timer,
    /// The demo sticks move again after a rest.
    meter_wake: Timer,
    /// While calibrating: looks whether the window is still shown.
    raw_watch: Timer,
    /// The stick correction of the shown controller can be saved, as last
    /// looked at.
    fix_writable: Cell<bool>,
    /// The window last drew a picture for the screen.
    drawn_at: Cell<Option<Instant>>,
    /// The time of the demo sticks, set by tests.
    demo_time: Cell<Option<Duration>>,
    stand: RefCell<Stand>,
    /// Runs only while the controller moves.
    frames: Frames,
    /// The window says when it draws, and the frames come from there.
    hooked: Cell<bool>,
    /// The frames between two pictures may be left out: the screen says
    /// when it shows a picture, and the window can be asked for a frame.
    paced: Cell<bool>,
    pace: Cell<Pace>,
    /// Wakes it for the next picture.
    skip: Timer,
    ready: Timer,
    /// Waits for the quiet in which it turns by itself.
    quiet: Timer,
    touched: Cell<Instant>,
    /// Which controller is in the user's hands.
    follow: RefCell<Follow>,
    listeners: RefCell<Listeners>,
    /// The last health check, for the first screen.
    checks: RefCell<Vec<Check>>,
    /// Some controller is listed.
    listed: Cell<bool>,
    /// The window was last asked for a frame, to see whether it is shown.
    asked_at: Cell<Option<Instant>>,
    /// The folders a driver install or a kernel update changes, as they were
    /// when the last check began.
    stamp: RefCell<Option<Stamp>>,
}

/// Modification times; a missing folder counts as `None`.
type Stamp = Vec<Option<std::time::SystemTime>>;

/// pacman's list of installed packages, the running kernel's module folder
/// and where DKMS puts our modules in it.
fn stamp(root: &Root) -> Stamp {
    let release = std::fs::read_to_string(root.path("proc/sys/kernel/osrelease"))
        .ok()
        .map(|r| r.trim().to_string())
        .filter(|r| !r.is_empty() && !r.contains('/') && r != "..");
    let mut paths = vec!["var/lib/pacman/local".to_string()];
    if let Some(release) = release {
        paths.push(format!("usr/lib/modules/{release}"));
        paths.push(format!("usr/lib/modules/{release}/updates/dkms"));
    }
    paths
        .iter()
        .map(|p| {
            std::fs::metadata(root.path(p))
                .and_then(|m| m.modified())
                .ok()
        })
        .collect()
}

fn sync<T: Clone + PartialEq + 'static>(model: &VecModel<T>, rows: Vec<T>) {
    if model.row_count() != rows.len() {
        model.set_vec(rows);
        return;
    }
    for (i, row) in rows.into_iter().enumerate() {
        if model.row_data(i).as_ref() != Some(&row) {
            model.set_row_data(i, row);
        }
    }
}

fn rgb(value: u32) -> Color {
    Color::from_argb_encoded(0xff00_0000 | value)
}

/// The user's pack, or the built-in one. A broken pack prints one line.
fn load_art(window: &AppWindow, data_home: Option<&Path>, kind: Kind) -> Art {
    let user = data_home.and_then(|home| pack::user_pack(home, kind));
    let user = user.map(|found| {
        let (pack, dir) = found?;
        let picture = |side: &Side| {
            Image::load_from_path(&dir.join(&side.image))
                .map_err(|_| format!("cannot decode {}", side.image))
        };
        Ok::<_, String>(Art {
            front: picture(&pack.front)?,
            back: picture(&pack.back)?,
            turn: false,
            caps: RefCell::default(),
            pack,
        })
    });
    match user {
        Some(Ok(art)) => return art,
        Some(Err(why)) => eprintln!("picture pack {} ignored: {why}", pack::folder_name(kind)),
        None => {}
    }
    let builtin = window.global::<Builtin>();
    Art {
        pack: pack::built_in(kind),
        front: match kind {
            Kind::Elite2 => builtin.get_front(),
            Kind::Standard => builtin.get_front_standard(),
        },
        back: match kind {
            Kind::Elite2 => builtin.get_back(),
            Kind::Standard => builtin.get_back_standard(),
        },
        turn: true,
        caps: RefCell::default(),
    }
}

/// A smooth copy at the size on screen; the renderer alone leaves jagged edges.
fn resample(source: &Image, size: [u32; 2]) -> Image {
    let full = source.size();
    if size[0] >= full.width || size[1] >= full.height || size.contains(&0) {
        return source.clone();
    }
    let Some(pixels) = source.to_rgba8_premultiplied() else {
        return source.clone();
    };
    let small = pack::shrink(pixels.as_bytes(), [full.width, full.height], size);
    let buffer = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&small, size[0], size[1]);
    Image::from_rgba8_premultiplied(buffer)
}

/// The sliders of a page, in the order shown.
fn sliders(state: &State) -> &'static [(Setting, &'static str)] {
    let elite = state.current().is_some_and(|p| p.elite);
    let all = all_sliders(state.mode);
    // Only an Elite has a light: its brightness comes first.
    if state.mode == Mode::Light && !elite {
        &all[1..]
    } else {
        all
    }
}

fn all_sliders(mode: Mode) -> &'static [(Setting, &'static str)] {
    match mode {
        Mode::Sticks => &[
            (Setting::Curve, "Speed"),
            (Setting::Dead, "Ignore small moves"),
        ],
        Mode::Triggers => &[
            (Setting::Lt, "Left trigger"),
            (Setting::Rt, "Right trigger"),
        ],
        Mode::Light => &[
            (Setting::Bright, "Brightness"),
            (Setting::Vib(0), "Left grip"),
            (Setting::Vib(1), "Right grip"),
            (Setting::Vib(2), "Left trigger"),
            (Setting::Vib(3), "Right trigger"),
        ],
        Mode::Buttons | Mode::Test => &[],
    }
}

fn page(state: &State) -> Page {
    if state.mode == Mode::Test {
        return Page::Test;
    }
    match state.mode {
        Mode::Sticks => Page::Sticks,
        Mode::Triggers => Page::Triggers,
        Mode::Light => Page::Light,
        _ if matches!(state.selected, "LT" | "RT") => Page::Trigger,
        _ if !State::remappable(state.selected) => Page::Fixed,
        _ => Page::Remap,
    }
}

/// One column. Without a profile the names stand alone.
fn entries(
    state: &State,
    stored: Option<&StoredProfile>,
    parts: &[&str],
    caps: &Caps,
) -> Vec<EntryData> {
    let demo = state.profile();
    parts
        .iter()
        .map(|&part| {
            let shown = match (stored, demo) {
                (Some(profile), _) => real::setting(profile, part),
                (None, Some(p)) => {
                    let value = match p.sends(part) {
                        "None" => "Nothing",
                        sends => sends,
                    };
                    Some((value.into(), p.changed(part)))
                }
                (None, None) => None,
            };
            let (value, changed) = shown.unwrap_or_default();
            let sends = |target: &&str| match (stored, demo) {
                (Some(profile), _) => real::sends(profile, part, target),
                (None, Some(p)) => State::remappable(part) && p.sends(part) == *target,
                (None, None) => false,
            };
            let sent = state::TARGETS.iter().copied().find(sends);
            let sent = sent.filter(|target| *target != part);
            // An unknown code is too wide for one line of a column.
            let long = value.starts_with("Unknown");
            EntryData {
                cap: caps.of(part),
                sends_other: sent.is_some(),
                sent: sent.map(|t| caps.of(t)).unwrap_or_default(),
                id: part.into(),
                name: state::name(part).into(),
                value: value.replace(" (", "\n(").into(),
                changed,
                long,
            }
        })
        .collect()
}

/// Which sliders stand together in one box: the light, or one place that shakes.
fn group(label: &str) -> i32 {
    match label {
        "Left grip" | "Right grip" => 1,
        "Left trigger" | "Right trigger" => 2,
        _ => 0,
    }
}

/// The sliders of a real profile: name and label, only understood settings.
fn real_sliders(state: &State, profile: &StoredProfile) -> Vec<(&'static str, &'static str)> {
    let all: &[_] = match state.mode {
        Mode::Light => &real::LIGHT_SLIDERS,
        Mode::Triggers => &real::TRIGGER_SLIDERS,
        _ => &[],
    };
    let understood = |s: &&(&'static str, _)| real::understood(profile, s.0);
    all.iter().filter(understood).copied().collect()
}

/// How to get from the profile in use to the shown one.
fn use_hint(used: usize, shown: usize) -> String {
    let using = match used {
        state::NO_PROFILE => "no profile".into(),
        n => format!("Profile {}", n + 1),
    };
    let (wanted, light) = match shown {
        state::NO_PROFILE => ("no profile".into(), "no profile light is on".into()),
        n => (
            format!("Profile {}", n + 1),
            format!("light {} is on", n + 1),
        ),
    };
    format!(
        "The controller is using {using}. To use {wanted}, press the profile button on the \
         controller until {light}."
    )
}

/// The page of a real controller, apart from the Test page.
struct RealPage {
    page: Page,
    heading: &'static str,
    lines: Vec<String>,
    graphs: Vec<real::Graph>,
}

fn real_page(state: &State, profile: Option<&StoredProfile>, status: String) -> RealPage {
    let mut real = RealPage {
        page: Page::Stored,
        heading: "Profiles",
        lines: vec![status],
        graphs: Vec::new(),
    };
    let Some(profile) = profile else {
        return real;
    };
    match state.mode {
        Mode::Buttons | Mode::Test => {
            let part = state.selected;
            real.page = Page::ViewButtons;
            real.heading = state::name(part);
            real.lines = vec![match real::setting(profile, part) {
                Some((value, _)) => format!("In this profile: {value}"),
                None if matches!(part, "LT" | "RT") => "Triggers can't send another button.".into(),
                None if part == "Share" => "Changing this button comes later.".into(),
                None => "The controller always sends this button as itself.".into(),
            }];
        }
        Mode::Sticks => {
            real.page = Page::ViewSticks;
            real.heading = "Stick curves";
            real.graphs = real::graphs(profile);
            let mut line =
                "Each graph shows the three stored points, on a scale of 0 to 255.".to_string();
            if real.graphs.len() == 1 {
                line = "All four stick curves are the same: three stored points, \
                        on a scale of 0 to 255."
                    .into();
            }
            real.lines = vec![line];
        }
        Mode::Triggers => {
            real.page = Page::ViewTriggers;
            real.heading = "Triggers";
            real.lines = match real::level(profile, "Range") {
                Some(_) => vec![
                    "How far you pull before a trigger counts as fully pressed. 100% is smooth \
                     over the whole way, good for driving. 1% works like an on/off button, good \
                     for shooting."
                        .into(),
                ],
                None => vec![real::NOT_UNDERSTOOD.into()],
            };
        }
        Mode::Light => {
            real.page = Page::ViewLight;
            real.heading = "Light and vibration";
            let color = match profile.color() {
                LightColor::Default => "Color: Default".into(),
                LightColor::Custom([r, g, b]) => format!("Color: #{r:02x}{g:02x}{b:02x}"),
                LightColor::Unknown(mode) => format!("Color: Unknown (0x{mode:02x})"),
            };
            real.lines = vec![color];
        }
    }
    real
}

fn part_data(name: &str, part: &pack::Part) -> PartData {
    let [x, y, width, height] = part.bounds();
    let [label_x, label_y] = part.label_at.unwrap_or([x + width / 2.0, y + height / 2.0]);
    let label = part.label.as_deref().unwrap_or_default();
    let (label, icon) = match label.strip_prefix("icon:") {
        Some(icon @ ("view" | "menu")) => ("", icon),
        Some(_) => ("", ""),
        None => (label, ""),
    };
    PartData {
        name: name.into(),
        path: part.path().into(),
        tab: part.tab,
        label: label.into(),
        icon: icon.into(),
        label_x,
        label_y,
        top: y,
        width,
        height,
    }
}

impl App {
    pub fn new(window: &AppWindow, demo: bool, places: Places) -> Rc<App> {
        let models = Models::default();
        window.set_tabs(ModelRc::from(models.tabs.clone()));
        window.set_profiles(ModelRc::from(models.profiles.clone()));
        window.set_left_entries(ModelRc::from(models.left.clone()));
        window.set_right_entries(ModelRc::from(models.right.clone()));
        window.set_parts(ModelRc::from(models.parts.clone()));
        window.set_stage_parts(ModelRc::from(models.stage_parts.clone()));
        window.set_stage_lights(ModelRc::from(models.stage_lights.clone()));
        window.set_lights(ModelRc::from(models.lights.clone()));
        window.set_keys(ModelRc::from(models.keys.clone()));
        window.set_backups(ModelRc::from(models.backups.clone()));
        window.set_sliders(ModelRc::from(models.sliders.clone()));
        window.set_checks(ModelRc::from(models.checks.clone()));
        window.set_modes(ModelRc::from(models.modes.clone()));
        window.set_marks(ModelRc::from(models.marks.clone()));
        window.set_dots(ModelRc::from(models.dots.clone()));
        window.set_pressed_names(ModelRc::from(models.pressed.clone()));
        window.set_stick_lines(ModelRc::from(models.stick_lines.clone()));
        window.set_real_lines(ModelRc::from(models.real_lines.clone()));
        window.set_graphs(ModelRc::from(models.graphs.clone()));
        window.set_slider_groups(ModelRc::from(models.groups.clone()));
        window.set_held(ModelRc::from(models.held.clone()));
        window.set_thumbs(ModelRc::from(models.thumbs.clone()));
        window.set_pulls(ModelRc::from(models.pulls.clone()));
        window.set_spots(ModelRc::from(models.spots.clone()));
        window.set_stick_boxes(ModelRc::from(models.stick_boxes.clone()));
        window.set_trail_left(ModelRc::from(models.trails[0].clone()));
        window.set_trail_right(ModelRc::from(models.trails[1].clone()));
        window.set_meters(ModelRc::from(models.meters.clone()));
        window.set_profile_prefix(if demo { "Profile " } else { "" }.into());
        let colors: &[(&str, u32)] = if demo { &state::COLORS } else { &real::COLORS };
        let swatches: Vec<SwatchData> = colors
            .iter()
            .map(|&(word, color)| SwatchData {
                word: word.into(),
                color: rgb(color),
            })
            .collect();
        window.set_swatches(ModelRc::new(VecModel::from(swatches)));

        let pads = if demo {
            crate::demo::pads()
        } else {
            Vec::new()
        };
        let mut pcs = Pcs::default();
        let mut fixes = Fixes::default();
        if demo {
            let present: Vec<Identity> = pads
                .iter()
                .map(|p| Identity {
                    id: p.id.clone(),
                    elite: p.elite,
                    connection: String::new(),
                })
                .collect();
            pcs.update(&present);
            for pad in pads.iter().filter(|p| !p.elite) {
                pcs.take(&pad.id, "", pc::Read::Settings(pc::demo()), "");
            }
            fixes.update(&present);
            for pad in &pads {
                fixes.take(&pad.id, "", fix::Read::Fix(fix::demo(pad.elite)), "");
            }
            let first = pads.first().and_then(|p| fixes.get_mut(&p.id));
            if let Some(entry) = first.filter(|_| crate::demo::calibrates()) {
                entry.calibrate();
            }
        }
        let app = Rc::new(App {
            window: window.as_weak(),
            demo,
            places,
            models,
            inner: RefCell::new(Inner {
                state: {
                    let mut state = State::new(pads);
                    if demo && crate::demo::opens_on_sticks() {
                        state.mode = Mode::Sticks;
                    }
                    state
                },
                art: [None, None],
                drawn: None,
                notice: false,
                controllers: Vec::new(),
                backups: None,
                reads: Reads::default(),
                pcs,
                fixes,
                present: Vec::new(),
            }),
            follow: RefCell::default(),
            listeners: RefCell::default(),
            live: RefCell::default(),
            asking: Cell::new(false),
            rumble_end: Timer::default(),
            meter_clock: Timer::default(),
            meter_wake: Timer::default(),
            raw_watch: Timer::default(),
            fix_writable: Cell::new(true),
            drawn_at: Cell::new(None),
            demo_time: Cell::new(None),
            stand: RefCell::default(),
            frames: Frames(window.as_weak()),
            hooked: Cell::new(false),
            paced: Cell::new(false),
            pace: Cell::default(),
            skip: Timer::default(),
            ready: Timer::default(),
            quiet: Timer::default(),
            touched: Cell::new(Instant::now()),
            checks: RefCell::default(),
            listed: Cell::new(false),
            asked_at: Cell::new(None),
            stamp: RefCell::new(None),
        });
        LIVE.set(Rc::downgrade(&app));
        app.connect(window);
        app
    }

    fn connect(self: &Rc<Self>, window: &AppWindow) {
        window.set_can_open_terminal(terminal::opener(&self.places.root).is_some());
        let app = Rc::downgrade(self);
        window.on_open_terminal(move || {
            if let Some(app) = app.upgrade() {
                app.open_terminal();
            }
        });
        let app = Rc::downgrade(self);
        window.on_look_around(move || {
            if let Some(app) = app.upgrade() {
                app.look_around();
            }
        });
        // Each closure changes the state; `act` then shows it.
        macro_rules! on {
            ($callback:ident, |$state:ident $(, $arg:ident)*| $change:expr) => {
                let app = Rc::downgrade(self);
                window.$callback(move |$($arg),*| {
                    if let Some(app) = app.upgrade() {
                        app.act(|$state| $change);
                    }
                });
            };
        }
        on!(on_pick_pad, |s, i| s.select_pad(i as usize));
        on!(on_pick_slot, |s, i| s.select_slot(i as usize));
        on!(on_flip, |s| s.flip());
        on!(on_pick_part, |s, part| s
            .select_part(SharedString::as_str(&part)));
        on!(on_open_triggers, |s| s.mode = Mode::Triggers);
        on!(
            on_pick_mode,
            |s, i| if let Some(m) = state::MODES.get(i as usize) {
                s.mode = m.0;
            }
        );
        let app = Rc::downgrade(self);
        window.on_pick_key(move |id| {
            let Some(app) = app.upgrade() else {
                return;
            };
            if app.shows_pc() {
                app.change_pc(|entry, part| entry.choose(part, &id));
                return;
            }
            if !app.demo {
                app.choose(&id);
                return;
            }
            app.act(|s| match s.mode {
                Mode::Sticks => {
                    if let Ok(curve) = id.parse() {
                        s.set(Setting::Curve, curve);
                    }
                }
                _ => s.map_selected(&id),
            });
        });
        let app = Rc::downgrade(self);
        window.on_slide(move |i, value| {
            let Some(app) = app.upgrade() else {
                return;
            };
            if app.shows_pc() {
                let mode = app.inner.borrow().state.mode;
                if let Some(&(part, _)) = pc::sliders(mode).get(i as usize) {
                    app.change_pc(|entry, _| entry.slide(part, value));
                }
                return;
            }
            if !app.demo {
                app.slide(i as usize, value);
                return;
            }
            app.act(|s| {
                if let Some(&(setting, _)) = sliders(s).get(i as usize) {
                    s.set(setting, value);
                }
            });
        });
        let app = Rc::downgrade(self);
        window.on_pick_color(move |i| {
            let Some(app) = app.upgrade() else {
                return;
            };
            if app.demo {
                app.act(|s| s.set_color(i as usize));
            } else if let Some((_, rgb)) = real::COLORS.get(i as usize) {
                let [_, r, g, b] = rgb.to_be_bytes();
                app.change("Color", |entry, slot| entry.paint(slot, [r, g, b]));
            }
        });
        let app = Rc::downgrade(self);
        window.on_undo(move || {
            if let Some(app) = app.upgrade() {
                app.undo();
            }
        });
        let app = Rc::downgrade(self);
        window.on_reset(move || {
            if let Some(app) = app.upgrade() {
                app.change_pc(|entry, _| entry.reset());
            }
        });
        let app = Rc::downgrade(self);
        window.on_read_again(move || {
            if let Some(app) = app.upgrade() {
                app.read_again();
            }
        });
        let app = Rc::downgrade(self);
        window.on_back_up(move || {
            if let Some(app) = app.upgrade() {
                app.back_up();
            }
        });
        let app = Rc::downgrade(self);
        window.on_list_backups(move || {
            if let Some(app) = app.upgrade() {
                app.list_backups();
            }
        });
        let app = Rc::downgrade(self);
        window.on_restore(move |i| {
            if let Some(app) = app.upgrade() {
                app.restore(i as usize);
            }
        });

        let app = Rc::downgrade(self);
        window.on_save(move || {
            if let Some(app) = app.upgrade() {
                app.save();
            }
        });
        let app = Rc::downgrade(self);
        window.on_start_over(move || {
            if let Some(app) = app.upgrade() {
                app.start_over();
            }
        });
        let app = Rc::downgrade(self);
        window.on_calibrate(move || {
            if let Some(app) = app.upgrade() {
                app.change_fix(fix::Entry::calibrate);
            }
        });
        let app = Rc::downgrade(self);
        window.on_cancel_calibration(move || {
            if let Some(app) = app.upgrade() {
                app.change_fix(fix::Entry::cancel);
            }
        });
        let app = Rc::downgrade(self);
        window.on_back_to_normal(move || {
            if let Some(app) = app.upgrade() {
                app.change_fix(fix::Entry::normal);
            }
        });
        let app = Rc::downgrade(self);
        window.on_stick_zone(move |stick, value| {
            if let Some(app) = app.upgrade() {
                app.change_fix(|e| e.slide(fix::side(stick), value));
            }
        });
        let app = Rc::downgrade(self);
        window.on_compare(move |stick, after| {
            if let Some(app) = app.upgrade() {
                app.change_fix(|e| e.compare(fix::side(stick), after));
            }
        });
        let app = Rc::downgrade(self);
        window.on_take_as_is(move |stick| {
            if let Some(app) = app.upgrade() {
                app.take_as_is(stick);
            }
        });
        let app = Rc::downgrade(self);
        window.on_view_changed(move || {
            if let Some(app) = app.upgrade() {
                app.update_live();
                // Back from the health page: on from where it stopped.
                if app.window.upgrade().is_some_and(|w| w.get_night()) {
                    app.aim();
                    app.arm();
                }
            }
        });
        let app = Rc::downgrade(self);
        // Unless the window says when it draws.
        window.on_frame(move || {
            if let Some(app) = app.upgrade().filter(|a| !a.hooked.get()) {
                app.frame();
            }
        });
        let app = Rc::downgrade(self);
        window.on_rumble(move |i| {
            if let Some(app) = app.upgrade() {
                app.rumble(if i == 0 { Grip::Left } else { Grip::Right });
            }
        });
        let app = Rc::downgrade(self);
        window.on_hover_picture(move |x, y| {
            if let Some(app) = app.upgrade() {
                app.hover(app.hit(x, y));
            }
        });
        let app = Rc::downgrade(self);
        window.on_leave_picture(move || {
            if let Some(app) = app.upgrade() {
                app.hover(None);
            }
        });
        let app = Rc::downgrade(self);
        window.on_click_picture(move |x, y| {
            if let Some(app) = app.upgrade() {
                // Beside the controller nothing happens: it goes on following.
                if app.hit(x, y).is_none() && app.beside(x, y) {
                    return;
                }
                // Only the stage of a wide window moves and can be held.
                let stage = app.window.upgrade().is_some_and(|w| w.get_night());
                if stage && app.hold() {
                    return;
                }
                if let Some(part) = app.hit(x, y) {
                    app.act(|s| s.select_part(&part));
                    if let Some(window) = app.window.upgrade() {
                        window.set_folded(false);
                    }
                }
            }
        });
        let app = Rc::downgrade(self);
        window.on_lean(move |x, y| {
            if let Some(app) = app.upgrade() {
                app.lean([x, y]);
            }
        });
        let app = Rc::downgrade(self);
        window.on_lean_back(move || {
            if let Some(app) = app.upgrade() {
                app.let_go();
            }
        });
        let app = Rc::downgrade(self);
        window.on_picture_resized(move || {
            if let Some(app) = app.upgrade() {
                app.draw_picture();
            }
        });
    }

    fn act(&self, change: impl FnOnce(&mut State)) {
        let moved = {
            let mut inner = self.inner.borrow_mut();
            let before = (inner.state.pad, inner.state.mode);
            change(&mut inner.state);
            inner.notice = false;
            inner.reads.seen();
            inner.pcs.seen();
            inner.fixes.seen();
            before != (inner.state.pad, inner.state.mode)
        };
        // A slider that went with its page never says that it was let go.
        if let (true, Some(window)) = (moved, self.window.upgrade()) {
            window.global::<Hand>().set_held(false);
        }
        self.show();
    }

    fn art(&self, window: &AppWindow) -> (bool, Rc<Art>) {
        let elite = {
            let inner = self.inner.borrow();
            inner.state.current().is_some_and(|p| p.elite)
        };
        let kind = if elite { Kind::Elite2 } else { Kind::Standard };
        let art = self.inner.borrow_mut().art[usize::from(elite)]
            .get_or_insert_with(|| {
                Rc::new(load_art(window, self.places.data_home.as_deref(), kind))
            })
            .clone();
        (elite, art)
    }

    fn hit(&self, x: f32, y: f32) -> Option<String> {
        let window = self.window.upgrade()?;
        let (_, art) = self.art(&window);
        let side = if self.inner.borrow().state.shows_back() {
            &art.pack.back
        } else {
            &art.pack.front
        };
        if window.get_night() {
            let stand = self.stand.borrow();
            let buttons = self.inner.borrow().state.mode == Mode::Buttons;
            if stand.turning() || !buttons {
                return None;
            }
            let body = stand.body()?;
            let pose = stand.pose();
            return body.hit(&pose, side, pose.back(), [x, y]).map(String::from);
        }
        side.hit(x, y).map(String::from)
    }

    /// Only the ground of the stage is seen at this point of the picture, and
    /// a few pixels around it: there the controller is not, as it is drawn.
    fn beside(&self, x: f32, y: f32) -> bool {
        let Some(window) = self.window.upgrade().filter(|w| w.get_night()) else {
            return false;
        };
        let stand = self.stand.borrow();
        let Some(canvas) = &stand.canvas else {
            return false;
        };
        let Some(stage) = window.get_stage().to_rgb8() else {
            return false;
        };
        if [stage.width(), stage.height()] != [canvas.width, canvas.height].map(|v| v as u32) {
            return false;
        }
        // What is laid over the stage, the top one first.
        let mut over: Vec<_> = self
            .models
            .stick_boxes
            .iter()
            .filter_map(|b| Some((b.picture.to_rgb8()?, [b.x, b.y])))
            .collect();
        over.reverse();
        let part = window.get_stage_box().to_rgb8();
        let at = [window.get_stage_box_x(), window.get_stage_box_y()];
        over.extend(part.map(|p| (p, at)));
        let shown = |x: usize, y: usize| {
            let laid = over.iter().find_map(|(picture, [left, top])| {
                let [u, v] = [x as i64 - i64::from(*left), y as i64 - i64::from(*top)];
                let [w, h] = [picture.width(), picture.height()].map(i64::from);
                ((0..w).contains(&u) && (0..h).contains(&v))
                    .then(|| picture.as_slice()[(v * w + u) as usize])
            });
            let pixel = laid.unwrap_or(stage.as_slice()[y * canvas.width + x]);
            [pixel.r, pixel.g, pixel.b]
        };
        // As app.slint lays the stage under the picture.
        let scale = window.window().scale_factor();
        let zoom = window.get_stage_zoom() * scale;
        let [w, h] = [window.get_picture_width(), window.get_picture_height()];
        let middle = [canvas.width as f32, window.get_stage_lit() as f32].map(|v| v / 2.0);
        let [cx, cy] = [
            middle[0] + (x - w / 2.0) * zoom,
            middle[1] + (y - h / 2.0) * zoom,
        ]
        .map(|v| v.round() as i64);
        let reach = (BESIDE * scale).round() as i64;
        (-reach..=reach).all(|dy| {
            (-reach..=reach).all(|dx| {
                let [x, y] = [cx + dx, cy + dy];
                if x < 0 || y < 0 || x as usize >= canvas.width || y as usize >= canvas.height {
                    return true;
                }
                let [x, y] = [x as usize, y as usize];
                canvas.ground_at(x, y).is_some_and(|g| g == shown(x, y))
            })
        })
    }

    fn hover(&self, part: Option<String>) {
        if let Some(window) = self.window.upgrade() {
            window.set_hovered(part.unwrap_or_default().into());
        }
    }

    /// Only when the side, the controller or the size changed.
    fn draw_picture(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        if window.get_night() {
            self.aim();
            return;
        }
        let (elite, art) = self.art(&window);
        let back = self.inner.borrow().state.shows_back();
        let scale = window.window().scale_factor();
        let size = [window.get_shown_width(), window.get_shown_height()]
            .map(|v| (v * scale).round().max(0.0) as u32);
        let drawn = (elite, back, size);
        if self.inner.borrow().drawn == Some(drawn) {
            return;
        }
        self.inner.borrow_mut().drawn = Some(drawn);
        let source = if back { &art.back } else { &art.front };
        window.set_picture(resample(source, size));
    }

    /// Leans the controller toward the pointer, -1 to 1 from the middle.
    fn lean(&self, [x, y]: [f32; 2]) {
        {
            let mut stand = self.stand.borrow_mut();
            let [x, y] = [x, y].map(|v| v.clamp(-1.0, 1.0));
            let (spin, lean) = match (stand.follows(), stand.held_still) {
                (true, true) => (0.0, [0.0; 2]),
                (true, false) => {
                    let sharp = |yaw| stand.around.as_ref().map_or(yaw, |a| a.sharp(yaw));
                    (sharp(x * PI), [0.0; 2])
                }
                // The thumbs move on the photo, seen straight on.
                _ if stand.around.is_some() => (0.0, [0.0; 2]),
                _ => (0.0, [x * 0.21, -y * 0.13]),
            };
            stand.spin.target = spin;
            (0..2).for_each(|i| stand.lean[i].target = lean[i]);
        }
        self.move_on();
    }

    /// A click on the controller that follows the pointer: it stays, with the
    /// side in front that is nearest.
    fn hold(&self) -> bool {
        let other = {
            let mut stand = self.stand.borrow_mut();
            if !stand.follows() || stand.held_still {
                return false;
            }
            stand.wake();
            stand.held_still = true;
            stand.spin.target = 0.0;
            stand.unwind();
            stand.spin.now.cos() < 0.0
        };
        // Only an Elite has paddles to show; any other comes back to its front.
        let paddles = {
            let state = &self.inner.borrow().state;
            state.mode == Mode::Buttons && state.current().is_some_and(|p| p.elite)
        };
        if other && paddles {
            {
                // The same angle, told from the other side.
                let mut stand = self.stand.borrow_mut();
                let half = PI.copysign(stand.spin.now);
                stand.spin.now -= half;
                let turned = stand.turn.target + half;
                stand.turn = Spring::at(turned, turned);
            }
            self.act(|s| s.flip());
        }
        self.move_on();
        true
    }

    fn let_go(&self) {
        self.stand.borrow_mut().held_still = false;
        self.lean([0.0; 2]);
        // Held, it did not turn by itself.
        self.arm();
    }

    /// Lets the stand go where the state wants it.
    fn aim(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let art = self.art(&window).1;
        let photo = !art.pack.back.triggers.is_empty();
        {
            let inner = self.inner.borrow();
            let state = &inner.state;
            let stored = state
                .current()
                .and_then(|p| inner.reads.get(&p.id))
                .and_then(|e| e.shown());
            let stored = stored.as_ref().and_then(|p| p.slots.get(state.slot));
            let elite = state.current().is_some_and(|p| p.elite);
            // Without paddles there is no light either.
            let color = match stored {
                _ if !elite => None,
                Some(layers) => {
                    real::light(&layers.profile).map(|[r, g, b]| u32::from_be_bytes([0, r, g, b]))
                }
                None => state.profile().map(|p| state::COLORS[p.color].1),
            };
            let kept = state.current().filter(|p| !p.elite);
            let kept = kept
                .and_then(|p| inner.pcs.get(&p.id))
                .and_then(|e| e.shown());
            let mut stand = self.stand.borrow_mut();
            let kind = if elite { Kind::Elite2 } else { Kind::Standard };
            stand.belong(art.turn.then_some(kind));
            let triggers = state.mode == Mode::Triggers;
            let back = match state.mode {
                Mode::Triggers => true,
                Mode::Buttons => state.shows_back(),
                _ => false,
            };
            stand.face(back);
            // Its own pictures from every side are never bent to an angle.
            let rendered = art.turn;
            let whole = !matches!(state.mode, Mode::Sticks | Mode::Test);
            stand.whole = whole;
            if !whole {
                stand.spin.target = 0.0;
            }
            if rendered {
                stand.lean.iter_mut().for_each(|lean| lean.target = 0.0);
            }
            let look = match state.mode {
                // The thumbs move as on the Test page.
                Mode::Sticks | Mode::Test if rendered => Look::default(),
                Mode::Sticks => Look {
                    side: 0.24,
                    tilt: 0.35,
                    near: 0.46,
                    drop: 185.0,
                },
                Mode::Test => Look {
                    tilt: 0.21,
                    ..Look::default()
                },
                Mode::Triggers if !photo => Look {
                    tilt: -0.35,
                    near: 0.03,
                    drop: 20.0,
                    ..Look::default()
                },
                _ => Look::default(),
            };
            stand.side.target = look.side;
            stand.tilt.target = look.tilt;
            stand.near.target = look.near;
            stand.drop.target = look.drop;
            // With the whole way to go they stand out; the shorter the way, the
            // farther they are in.
            let range = match (stored, state.profile()) {
                _ if !triggers => [100; 2],
                _ if !elite => kept.map_or([100; 2], |s| {
                    let side = [
                        controla_core::pc::Side::Left,
                        controla_core::pc::Side::Right,
                    ];
                    side.map(|side| i32::from(s.trigger(side)))
                }),
                (Some(layers), _) => {
                    [real::level(&layers.profile, "Range").unwrap_or(100).into(); 2]
                }
                (None, Some(p)) => [Setting::Lt, Setting::Rt].map(|s| i32::from(s.get(p))),
                (None, None) => [100; 2],
            };
            for (spring, range) in stand.pull.iter_mut().zip(range) {
                spring.target = (100 - range) as f32 / 100.0;
            }
            // On its own page the light shines as bright as it is set.
            let bright = stored
                .and_then(|l| real::level(&l.profile, "Bright"))
                .or(state.profile().map(|p| p.bright));
            let shine = match (state.mode, bright) {
                _ if !elite => 1.0,
                (Mode::Light, Some(bright)) => 0.5 + 1.3 * f32::from(bright) / 100.0,
                (Mode::Light, None) => 1.6,
                _ => 1.0,
            };
            // Behind the pictures of the turn it is blue, with a little of the
            // light; on the page of the light it is all of that. Without a
            // light that page is the one of the vibration, and blue too.
            let mut color = glow(color);
            if art.turn && (state.mode != Mode::Light || !elite) {
                let blue = [14.0, 52.0, 74.0];
                color = std::array::from_fn(|i| blue[i] * 0.85 + color[i] * 0.2);
            }
            for (spring, target) in stand.glow.iter_mut().zip(color) {
                spring.target = target * shine;
            }
            let part = (state.selected, state.shows_back());
            if stand.cutout.as_ref().map(|c| (c.0, c.1)) != Some(part) {
                stand.cutout = None;
                stand.lift = Spring::at(0.0, stage::LIFT);
            }
            if triggers {
                stand.cutout = None;
                stand.lift = Spring::default();
            }
            if !stand.entered && window.get_stage_zoom() > 0.0 {
                stand.entered = true;
                stand.turn.now = stand.turn.target - 0.95;
                stand.drop.now = 70.0;
            }
        }
        self.move_on();
    }

    /// Draws the stand, and goes on doing so while something moves.
    fn move_on(&self) {
        let calm = self.window.upgrade();
        let calm = calm.is_none_or(|w| w.global::<Motion>().get_calm());
        let rests = {
            let mut stand = self.stand.borrow_mut();
            stand.unwind();
            if calm {
                // Nothing turns by itself either.
                stand.idle.end();
                stand.lean = Default::default();
                stand.spin = Spring::default();
                stand.springs().for_each(|(s, _, _)| s.jump());
            }
            stand.rests()
        };
        if rests {
            self.stand.borrow_mut().settle();
            self.draw_stand();
            self.make_ready();
            self.arm();
            return;
        }
        if let Some(window) = self.window.upgrade() {
            window.set_turning(self.stand.borrow().turning());
        }
        if !self.frames.running() {
            self.stand.borrow_mut().last = None;
            self.frames.start();
        }
    }

    /// The window is about to draw a picture for the screen: one frame, shown
    /// at once. The window also wakes for other things, such as the pointer,
    /// and those are no frames. False: the window draws and shows nothing
    /// this time, as nothing is new.
    pub fn screen_frame(&self) -> bool {
        self.hooked.set(true);
        self.drawn_at.set(Some(Instant::now()));
        // Shown: the calibration reads again.
        if let Ok(live) = self.live.try_borrow() {
            live.raw_paused.store(false, Ordering::Relaxed);
        }
        // Shown again: the stick test goes on.
        if !self.meter_clock.running() {
            self.keep_time();
        }
        if !self.frames.running() || !self.stand.borrow().idle.on() {
            self.each();
            if self.frames.running() {
                self.frame();
            }
            return true;
        }
        match self.pace.get() {
            // The screen shows the picture now: until the frame for the next
            // one nothing is drawn. Leaving out a frame that the window
            // would draw also leaves out drawing again what changed in the
            // last one.
            Pace::Drawn => {
                let rest = self.stand.borrow().idle.rest_for();
                if let Some(rest) = rest {
                    self.pace.set(Pace::Waits(Instant::now()));
                    self.skip.start(TimerMode::SingleShot, rest, || {
                        if let Some(app) = LIVE.with_borrow(Weak::upgrade) {
                            app.due();
                        }
                    });
                    return false;
                }
                self.each();
            }
            // Drawn for something else; no frame of the turn.
            Pace::Waits(_) => return true,
            Pace::Due(since) => {
                let drawn = self.stand.borrow().pictures;
                if self.stand.borrow_mut().idle.woke(since.elapsed()) {
                    self.draw_stand();
                }
                if self.stand.borrow().pictures != drawn {
                    self.pace.set(Pace::Drawn);
                    self.stand.borrow_mut().last = Some(Instant::now());
                    return true;
                }
                // Not unpacked yet: frame by frame until it is.
                self.each();
                return true;
            }
            Pace::Each => {}
        }
        let drawn = self.stand.borrow().pictures;
        self.frame();
        let stand = self.stand.borrow();
        if self.paced.get() && stand.idle.on() && stand.pictures != drawn {
            self.pace.set(Pace::Drawn);
        }
        true
    }

    /// Frames between two pictures may be left out from now on: the window
    /// says when the screen shows a picture, and can be asked for one.
    pub fn pace_by_screen(&self) {
        self.paced.set(true);
    }

    /// The time for the next picture is near: the window is asked for a frame.
    fn due(&self) {
        if let Pace::Waits(since) = self.pace.get() {
            self.pace.set(Pace::Due(since));
            self.ask_frame();
        }
    }

    /// A frame for each frame of the screen again.
    fn each(&self) {
        let pace = self.pace.replace(Pace::Each);
        self.skip.stop();
        if pace == Pace::Each {
            return;
        }
        // The gap since the last frame is not one of the screen.
        self.stand.borrow_mut().idle.again();
        self.stand.borrow_mut().last = None;
        if matches!(pace, Pace::Waits(_)) {
            self.ask_frame();
        }
    }

    /// The window left out a frame it was asked for, and draws only once it
    /// is asked again: that is done here.
    fn ask_frame(&self) {
        use slint::winit_030::WinitWindowAccessor;
        if let Some(window) = self.window.upgrade() {
            window.window().with_winit_window(|w| w.request_redraw());
        }
    }

    fn frame(&self) {
        let now = Instant::now();
        let last = self.stand.borrow_mut().last.replace(now);
        self.pass(last.map_or(FRAME, |last| now - last));
    }

    /// The large photo of the Sticks page takes a moment to make. That is done
    /// while nothing moves, not when the page opens.
    fn make_ready(&self) {
        let made = |body: &Body| body.close.is_some();
        // The built-in pictures never come that close.
        let stand = self.stand.borrow();
        if stand.body().is_none_or(made) || stand.around.is_some() {
            return;
        }
        drop(stand);
        // Long after the entrance of the list, which it would hold up.
        let wait = Duration::from_millis(1500);
        self.ready.start(TimerMode::SingleShot, wait, || {
            let Some(app) = LIVE.with_borrow(Weak::upgrade) else {
                return;
            };
            if app.frames.running() || app.stand.borrow().around.is_some() {
                return;
            }
            {
                let mut stand = app.stand.borrow_mut();
                stand.ahead = true;
                stand.drawn = None;
            }
            app.draw_stand();
        });
    }

    /// A little time passes for the stand.
    fn pass(&self, time: Duration) {
        let night = self.window.upgrade().is_some_and(|w| w.get_night());
        if self.stand.borrow().idle.on() {
            if night {
                // Between two pictures nothing is drawn.
                if self.stand.borrow_mut().idle.frame(time) {
                    self.draw_stand();
                }
                return;
            }
            self.stand.borrow_mut().wake();
        }
        let moves = self.stand.borrow_mut().step(time.as_secs_f32());
        if !moves {
            self.stand.borrow_mut().settle();
        }
        if (!moves && !self.stand.borrow().waits()) || !night {
            self.frames.stop();
        }
        if night {
            self.draw_stand();
            if !self.frames.running() {
                self.make_ready();
                self.arm();
            }
        }
    }

    /// Somebody did something in the window, or something changed: it stops
    /// turning by itself, and the quiet begins again.
    pub fn touched(&self) {
        self.touched.set(Instant::now());
        self.each();
        if self.stand.borrow_mut().wake() {
            self.move_on();
        }
        self.arm();
    }

    /// Waits for the rest of the quiet, unless it waits already.
    fn arm(&self) {
        if self.quiet.running() {
            return;
        }
        let left = QUIET.saturating_sub(self.touched.get().elapsed());
        self.quiet.start(TimerMode::SingleShot, left, || {
            if let Some(app) = LIVE.with_borrow(Weak::upgrade) {
                app.rested(Instant::now());
            }
        });
    }

    /// The quiet may be over: it turns by itself where it may. Still moving,
    /// it waits until it rests.
    fn rested(&self, now: Instant) {
        if now.saturating_duration_since(self.touched.get()) < QUIET {
            self.arm();
            return;
        }
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let test = matches!(self.inner.borrow().state.mode, Mode::Test | Mode::Sticks);
        let calm = window.global::<Motion>().get_calm();
        // On the Test and Sticks pages, not while something is held: letting
        // it go is a touch, and the quiet begins from there.
        let held = test && live::in_use(&self.as_used(None));
        let allowed = window.get_night() && !held && !calm;
        let begun = {
            let mut stand = self.stand.borrow_mut();
            // The pointer does not turn it on the Test page; it turns by itself.
            let turns = if test {
                stand.around.is_some()
            } else {
                stand.follows()
            };
            let may = allowed && turns && !stand.held_still;
            // The frames stop once nothing moves; pointed at an angle, the
            // raised part waits for a side, which counts as rest too.
            let still = !self.frames.running() && !stand.waits() && !stand.idle.on();
            if may && still {
                stand.begin();
            }
            stand.idle.on()
        };
        if begun {
            self.move_on();
        }
    }

    /// The picture of the stand and the marks on it, unless both are there.
    fn draw_stand(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let (elite, art) = self.art(&window);
        let mut stand = self.stand.borrow_mut();
        let stand = &mut *stand;
        let kind = if elite { Kind::Elite2 } else { Kind::Standard };
        stand.belong(art.turn.then_some(kind));
        // Turning by itself: the whole picture, once it is there; until then
        // the last one stays.
        let idle = stand.idle.show();
        let mut whole = None;
        if let Some(Show::Whole(i)) = idle {
            match stand.around.as_mut().and_then(|t| t.whole(i, true)) {
                Some(frame) => {
                    stand.idle.shown();
                    stand.pictures += 1;
                    whole = Some(frame);
                }
                None => return,
            }
        }
        let (selected, wants_back) = {
            let inner = self.inner.borrow();
            // Only the Buttons page shows which part is selected.
            let buttons = inner.state.mode == Mode::Buttons;
            let selected = if buttons { inner.state.selected } else { "" };
            (selected, inner.state.shows_back())
        };
        let pose = stand.pose();
        let back = pose.back();
        let side = if back {
            &art.pack.back
        } else {
            &art.pack.front
        };
        let size = side.size.map(|s| s as f32);
        let zoom = window.get_stage_zoom() * window.window().scale_factor();
        let pixels = size.map(|s| (s * zoom).round().max(1.0) as u32);
        let now = stand.glow.map(|s| s.now);
        let drawn = (pose, now, elite, pixels, selected);
        window.set_turning(stand.turning());
        if stand.drawn == Some(drawn) {
            if let Some(body) = stand.body().filter(|_| !stand.turning()) {
                self.mark_stand(side, body, &pose, selected);
            }
            return;
        }
        let before = stand.drawn.replace(drawn);

        let photo = |source: &Image, pixels: [u32; 2]| {
            let small = resample(source, pixels);
            let (width, height) = (small.size().width, small.size().height);
            let bytes = small.to_rgba8_premultiplied();
            let bytes = bytes.as_ref().map(|b| b.as_bytes());
            Photo::new(bytes.unwrap_or(&[0; 16]), width.max(2), height.max(2))
        };
        let old = stand.body.as_ref().map(|p| (p.0, p.1));
        if old != Some((elite, pixels)) {
            let photos = [photo(&art.front, pixels), photo(&art.back, pixels)];
            let fine = photo(&art.back, art.pack.back.size);
            let body = Body::new(&art.pack, photos, fine);
            stand.body = Some((elite, pixels, body));
            stand.cutout = None;
        }
        // The front in a larger size, for the pages that come closer.
        let closer = stand.near.target.max(pose.near) > 0.12;
        let ahead = std::mem::take(&mut stand.ahead);
        if let Some((.., body)) = &mut stand.body {
            if (closer || ahead) && body.close.is_none() {
                let full = art.pack.front.size;
                let large = pixels.map(|p| (p as f32 * 1.5) as u32);
                let large = if large[0] < full[0] { large } else { full };
                body.closer(&art.pack, photo(&art.front, large));
            }
        }
        if let Some(body) = stand.body().filter(|_| !stand.turning()) {
            self.mark_stand(side, body, &pose, selected);
        }
        let Some((_, _, body)) = &mut stand.body else {
            return;
        };
        body.pull(pose.pull);
        let body = &*body;
        let photo = &body.photos[usize::from(back)];
        // Only shapes that are in the photo: the triggers are drawn on it.
        let raised = side.parts.get(selected).filter(|p| !p.tab);
        if idle.is_none() && stand.cutout.as_ref().map(|c| (c.0, c.1)) != Some((selected, back)) {
            stand.cutout = raised
                .filter(|_| back == wants_back)
                .map(|part| (selected, back, Cutout::new(part, photo, size[0])));
        }
        let lit = pixels.map(stage::room);
        // It keeps its room until it has moved away again.
        let reach = [stand.near.target, stand.drop.target];
        stand.reach = match stand.reach {
            [near, drop] if closer => [near.max(reach[0]), drop.max(reach[1])],
            _ => reach,
        };
        // Closer it needs more room, but not more than is seen.
        let screen = window.window().scale_factor();
        let [mut width, mut height] = lit;
        if closer {
            let [near, drop] = stand.reach;
            let large = pixels.map(|p| p as f32 * (1.12 + near));
            let wide = (window.get_seen_width() * screen).min(large[0]) as u32;
            width += wide.saturating_sub(width) / 2 * 2;
            // It comes down, so only below.
            let below = (window.get_seen_below() * screen).min(large[1] / 2.0 + drop * zoom);
            height = height.max(height / 2 + below as u32);
        }
        window.set_stage_lit(lit[1] as i32);
        let fits = |c: &Canvas| (c.width, c.height) == (width as usize, height as usize);
        if !stand.canvas.as_ref().is_some_and(fits) {
            let size = [width, height].map(|s| s as usize);
            stand.canvas = Some(Canvas::new(size, lit.map(|s| s as usize)));
        }
        let Some(canvas) = &stand.canvas else {
            return;
        };
        let goal = stand.turn.target + stand.spin.target + stand.side.target;
        let turn = stand.turn.now + stand.spin.now + stand.side.now;
        // Turning by itself it goes on, and the photo is never used: a side
        // looks the same as the rest of the way.
        let forward = idle.is_some() || goal >= turn;
        let moving =
            idle.is_some() || turn != goal || stand.spin.now != 0.0 || stand.side.now != 0.0;
        let from = if idle.is_some() { PI / 2.0 } else { turn };
        let around = stand.around.as_mut().filter(|_| moving);
        let around: Vec<_> = around.map_or_else(Vec::new, |t| {
            let (canvas, photo) = (t.canvas, t.photo);
            let frames = match whole {
                Some(frame) => vec![(frame, 1.0)],
                None => t.look(from, pose.yaw, forward),
            };
            let frames = frames.into_iter();
            frames.map(|(f, share)| (f, share, canvas, photo)).collect()
        });
        stand.photo = around.is_empty();
        let bounds = stand.around.as_ref().map(|t| (t.bounds, t.canvas, t.photo));
        let scene = Scene {
            canvas,
            body,
            cutout: stand.cutout.as_ref().map(|c| (c.1, c.0, &c.2)),
            pose,
            glow: now,
            turn: around
                .iter()
                .map(|(frame, share, canvas, photo)| Around {
                    frame,
                    share: *share,
                    canvas: *canvas,
                    photo: *photo,
                })
                .collect(),
        };
        // Whole pictures of the turn: the ground stays, and only the box
        // that they cover is drawn and shown again. Both change together.
        if let Some(bounds) = bounds.filter(|_| scene.whole()) {
            self.lay_thumbs(Vec::new());
            stand.base = None;
            let ground = Some((canvas.id(), scene.lamp()));
            if stand.ground != ground {
                let picture = stand.stages.next(width, height);
                scene.ground_into(picture.make_mut_bytes());
                window.set_stage(Image::from_rgb8(picture.clone()));
                stand.ground = ground;
            }
            // One box for all the float, so that it keeps its size.
            let float = if stand.idle.on() {
                crate::idle::FLOAT
            } else {
                0.0
            };
            let base = stand.drop.now;
            let downs = [base - float, base + float];
            let [x, y, w, h] = scene.covers(bounds.0, bounds.1, bounds.2, downs);
            if w == 0 || h == 0 {
                window.set_stage_box(Image::default());
                return;
            }
            let picture = stand.boxes.next(w as u32, h as u32);
            scene.part([x, y, w, h], picture.make_mut_bytes());
            window.set_stage_box(Image::from_rgb8(picture.clone()));
            window.set_stage_box_x(x as i32);
            window.set_stage_box_y(y as i32);
            return;
        }
        // Only the thumbs moved since the whole stage was drawn: only their
        // boxes are drawn, and laid over it.
        let mut still = pose;
        still.sticks = [[0.0; 2]; 2];
        let thumbs = before.filter(|b| {
            let mut was = b.0;
            was.sticks = pose.sticks;
            (was, b.1, b.2, b.3, b.4) == drawn
        });
        let thumbs = thumbs.filter(|_| scene.turn.is_empty() && idle.is_none());
        if let Some(before) = thumbs.filter(|_| stand.base == Some(canvas.id())) {
            let key = (canvas.id(), still);
            if stand.thumb_boxes.as_ref().map(|c| (c.0, c.1)) != Some(key) {
                let boxes = [0, 1].map(|stick| scene.stick_box(stick));
                stand.thumb_boxes = Some((key.0, key.1, boxes));
            }
            let boxes = stand.thumb_boxes.as_ref().map(|c| c.2).unwrap_or_default();
            let moved = |stick: usize| before.0.sticks[stick] != pose.sticks[stick];
            if (0..2).all(|stick| !moved(stick) || boxes[stick].is_some()) {
                let mut laid = self.models.stick_boxes.iter().collect::<Vec<_>>();
                laid.resize(2, BoxData::default());
                let pairs = stand.thumbs.iter_mut().zip(boxes).enumerate();
                let mut pictures: Vec<_> = pairs
                    .filter_map(|(stick, (pair, place))| {
                        let [x, y, w, h] = place.filter(|_| moved(stick))?;
                        Some((stick, [x, y, w, h], pair.next(w as u32, h as u32)))
                    })
                    .collect();
                let draws = pictures.iter_mut().map(|p| (p.1, p.2.make_mut_bytes()));
                scene.draw_boxes(draws.collect());
                for (stick, [x, y, ..], picture) in pictures {
                    laid[stick] = BoxData {
                        picture: Image::from_rgb8(picture.clone()),
                        x: x as i32,
                        y: y as i32,
                    };
                }
                self.lay_thumbs(laid);
                return;
            }
        }
        let picture = stand.stages.next(width, height);
        scene.draw(picture.make_mut_bytes());
        window.set_stage(Image::from_rgb8(picture.clone()));
        window.set_stage_box(Image::default());
        self.lay_thumbs(Vec::new());
        stand.base = Some(canvas.id());
        stand.ground = None;
    }

    /// The boxes of the thumbs over the stage; none once it is drawn whole.
    fn lay_thumbs(&self, boxes: Vec<BoxData>) {
        sync(&self.models.stick_boxes, boxes);
    }

    /// Outlines, names and lights, at the places where the photo shows them.
    fn mark_stand(&self, side: &Side, body: &Body, pose: &Pose, selected: &str) {
        let back = pose.back();
        let part = |(name, part): (&String, &pack::Part)| {
            let raised = name == selected && !part.tab;
            let lift = if raised { pose.lift } else { 0.0 };
            let place = |at| body.project(pose, back, name, lift, at);
            let flat = part_data(name, part);
            let [label_x, label_y] = place([flat.label_x, flat.label_y]);
            PartData {
                path: part.path_through(place).into(),
                label_x,
                label_y,
                ..flat
            }
        };
        sync(
            &self.models.stage_parts,
            side.parts.iter().map(part).collect(),
        );
        let light = |light: LightData| {
            let middle = [light.x + light.width / 2.0, light.y + light.height / 2.0];
            let [x, y] = body.project(pose, back, "View", 0.0, middle);
            LightData {
                x: x - light.width / 2.0 * (1.0 + pose.near),
                y: y - light.height / 2.0 * (1.0 + pose.near),
                width: light.width * (1.0 + pose.near),
                height: light.height * (1.0 + pose.near),
                ..light
            }
        };
        let lights = self.models.lights.iter().map(light).collect();
        sync(&self.models.stage_lights, lights);
    }

    /// Starts and forgets reads as controllers come and go. Called on every
    /// poll; the demo reads nothing.
    pub fn track(&self, controllers: &[Controller]) {
        if self.demo {
            return;
        }
        let present = controllers
            .iter()
            .map(|c| Identity {
                id: c.name.clone(),
                elite: c.kind == Kind::Elite2,
                connection: connection(&self.places.root, &c.name),
            })
            .collect::<Vec<_>>();
        let bluetooth: Vec<_> = controllers
            .iter()
            .filter_map(|c| Some((c.name.clone(), view::bluetooth_pc_line(c)?)))
            .collect();
        let (reads, pcs) = {
            let mut inner = self.inner.borrow_mut();
            inner.present.clone_from(&present);
            let reads = inner.reads.update(present.clone());
            let pcs = inner.pcs.update(&present);
            let fixes = inner.fixes.update(&present);
            let fixes = self.read_fixes(&mut inner) || fixes;
            (reads, self.read_pcs(&mut inner, &bluetooth) || pcs || fixes)
        };
        if reads {
            self.pump();
        }
        if reads || pcs {
            self.show();
        }
        self.follow(Event::List(self.identities()));
        // Those that could not be opened are tried again on each poll.
        self.update_listeners(true);
    }

    /// The connected controllers as the window has them, in the order of
    /// their tabs. A real one counts once a poll has seen it.
    fn identities(&self) -> Vec<Identity> {
        let inner = self.inner.borrow();
        let pads = inner.state.pads().iter();
        pads.filter_map(|p| {
            let found = inner
                .present
                .iter()
                .find(|i| i.id == p.id && i.elite == p.elite);
            match found {
                Some(identity) => Some(identity.clone()),
                None if self.demo => Some(Identity {
                    id: p.id.clone(),
                    elite: p.elite,
                    connection: String::new(),
                }),
                None => None,
            }
        })
        .collect()
    }

    fn current_identity(&self) -> Option<Identity> {
        let id = self.current_id()?;
        self.identities().into_iter().find(|i| i.id == id)
    }

    /// The shown controller must not be taken away now.
    fn busy(&self) -> bool {
        let window = self.window.upgrade();
        let health = window.as_ref().is_some_and(|w| w.get_health_page());
        let held = window
            .as_ref()
            .is_some_and(|w| w.global::<Hand>().get_held());
        let shaking = self.live.borrow().rumbler.playing();
        let inner = self.inner.borrow();
        let saving = inner.reads.saving() || inner.pcs.saving() || inner.fixes.saving();
        let id = inner.state.current().map(|p| p.id.as_str());
        let changed = id.is_some_and(|id| {
            let elite = inner.reads.get(id).is_some_and(|e| !e.edits().is_empty());
            let sticks = inner.fixes.get(id).is_some_and(fix::Entry::busy);
            elite || sticks || inner.pcs.get(id).is_some_and(|e| !e.edits().is_empty())
        });
        let demo = self.demo && inner.state.unsaved().is_some();
        health || held || shaking || saving || changed || demo
    }

    /// Applies the rules of following: shows another controller, or marks it.
    fn follow(&self, event: Event) {
        let busy = self.busy();
        let decision = self.follow.borrow_mut().decide(event, busy);
        if let Decision::Switch(to) = decision {
            let at = {
                let inner = self.inner.borrow();
                let mut pads = inner.state.pads().iter();
                let at = pads.position(|p| p.id == to.id && p.elite == to.elite);
                at.filter(|at| *at != inner.state.pad)
            };
            // The page stays where the other one has it; it counts as a touch.
            if let Some(at) = at {
                self.act(|s| s.select_pad(at));
            }
        }
        self.paint_marks();
        self.update_listeners(false);
    }

    /// A press or the end of a listener.
    fn on_heard(&self, generation: u64, heard: Heard) {
        let who = self.listeners.borrow_mut().heard(generation, heard);
        if let (Some(who), Heard::Press) = (who, heard) {
            self.follow(Event::Press(who));
        }
    }

    /// A listener for each controller that is not shown; none in the demo.
    fn update_listeners(&self, retry: bool) {
        if self.demo {
            return;
        }
        let shown = self.current_identity();
        let mut wanted = self.identities();
        wanted.retain(|i| Some(i) != shown.as_ref());
        let start = self.places.listen.clone();
        self.listeners
            .borrow_mut()
            .listen_to(&wanted, retry, &*start);
    }

    /// The marks on the tabs, as the rules of following set them.
    fn paint_marks(&self) {
        let follow = self.follow.borrow();
        let inner = self.inner.borrow();
        for (i, pad) in inner.state.pads().iter().enumerate() {
            let Some(mut tab) = self.models.tabs.row_data(i) else {
                continue;
            };
            let marked = follow.marked(&pad.id, pad.elite);
            if tab.marked != marked {
                tab.marked = marked;
                self.models.tabs.set_row_data(i, tab);
            }
        }
    }

    /// Reads the settings of the controllers without paddles again: udev may
    /// have given them theirs since. True if something changed.
    /// `bluetooth`: the controllers on Bluetooth that are held back, with
    /// their line.
    fn read_pcs(&self, inner: &mut Inner, bluetooth: &[(String, &'static str)]) -> bool {
        let root = &self.places.root;
        let mut changed = false;
        for id in inner.pcs.ids() {
            let before = connection(root, &id);
            let line = bluetooth.iter().find(|b| b.0 == id).map(|b| b.1);
            let read = match line {
                Some(line) => pc::Read::Bluetooth(line),
                None => match pc::read_settings(root, &id) {
                    // Over Bluetooth: our older driver, or Omarchy's.
                    None if controla_core::is_bluetooth(&id) => {
                        pc::Read::Bluetooth(view::NEWEST_DRIVER)
                    }
                    None => pc::Read::OldDriver,
                    Some(Err(why)) => pc::Read::Failed(why),
                    Some(Ok(settings)) => pc::Read::Settings(settings),
                },
            };
            let after = connection(root, &id);
            changed |= inner.pcs.take(&id, &before, read, &after);
        }
        changed
    }

    /// Reads the stick correction of every controller again, as
    /// [`App::read_pcs`]. True if something changed.
    fn read_fixes(&self, inner: &mut Inner) -> bool {
        let root = &self.places.root;
        let mut changed = false;
        for id in inner.fixes.ids() {
            let before = connection(root, &id);
            let read = fix::read(root, &id);
            let after = connection(root, &id);
            changed |= inner.fixes.take(&id, &before, read, &after);
        }
        changed
    }

    /// Changes the stick correction of the shown controller, in memory only.
    fn change_fix(&self, apply: impl FnOnce(&mut fix::Entry)) {
        let why = self.fix_unwritable();
        {
            let mut inner = self.inner.borrow_mut();
            let inner = &mut *inner;
            inner.notice = false;
            inner.fixes.seen();
            let Some(id) = inner.state.current().map(|p| p.id.clone()) else {
                return;
            };
            if let (None, Some(entry)) = (why, inner.fixes.get_mut(&id)) {
                apply(entry);
            }
        }
        // The circles show the change at once.
        self.place_again();
        self.show();
    }

    /// Why the stick correction of the shown controller cannot be saved, as
    /// for the settings of one without paddles; `None` if it can.
    fn fix_unwritable(&self) -> Option<String> {
        if self.demo {
            return None;
        }
        let inner = self.inner.borrow();
        let id = inner.state.current().map(|p| p.id.as_str());
        let controller = inner
            .controllers
            .iter()
            .find(|c| Some(c.name.as_str()) == id)?;
        // Kept over Bluetooth too, for an Elite as well.
        if !helper_installed(&self.places.root) {
            Some("Viewing only. Saving needs the installed Controla-X package.".into())
        } else if controller.link == Link::Unknown {
            Some("Viewing only. The app can't tell how this controller is connected.".into())
        } else {
            None
        }
    }

    /// Where the circles show the sticks, again after a change of the
    /// correction: at once, also while the sticks rest.
    fn place_again(&self) {
        let mut live = self.live.borrow_mut();
        let live = &mut *live;
        let Some(session) = live.session.as_ref().filter(|s| s.mode == Mode::Sticks) else {
            return;
        };
        let Some(state) = live.shown.as_ref() else {
            return;
        };
        let at = match &live.raw {
            Some(Raw::Reading { at, .. }) => Some(*at),
            _ => None,
        };
        let inner = self.inner.borrow();
        let places = fix::shown(inner.fixes.get(&session.id), state.sticks, at);
        live.spots = Some(places.map(on_ring));
    }

    /// "It goes no further": the stick as measured so far.
    fn take_as_is(&self, stick: i32) {
        let side = fix::side(stick);
        let measured = match self.live.borrow().raw.as_ref() {
            Some(Raw::Reading {
                reports, measured, ..
            }) => {
                let i = fix::index(side);
                Some((reports[i].clone(), measured[i].clone()))
            }
            _ => None,
        };
        if let Some((report, measured)) = measured {
            self.change_fix(|e| {
                if e.can_take_as_is(side, &report) {
                    e.take_as_is(side, &measured);
                }
            });
        }
    }

    /// The shown controller has no paddles: its settings are kept here.
    fn shows_pc(&self) -> bool {
        let inner = self.inner.borrow();
        inner.state.current().is_some_and(|p| !p.elite)
    }

    /// Changes a setting of the shown controller without paddles, in memory
    /// only, if it can be saved at all.
    fn change_pc(&self, apply: impl FnOnce(&mut pc::Entry, &'static str)) {
        {
            let mut inner = self.inner.borrow_mut();
            let inner = &mut *inner;
            inner.notice = false;
            inner.pcs.seen();
            let Some(id) = inner.state.current().map(|p| p.id.clone()) else {
                return;
            };
            let controller = inner.controllers.iter().find(|c| c.name == id);
            let why = match self.demo {
                true => None,
                false => pc_unwritable(&self.places.root, controller),
            };
            let selected = inner.state.selected;
            if let (None, Some(entry)) = (why, inner.pcs.get_mut(&id)) {
                apply(entry, selected);
            }
        }
        self.show();
    }

    /// Starts the next read in a thread of its own, if none is running.
    fn pump(&self) {
        let Some((ticket, id)) = self.inner.borrow_mut().reads.start() else {
            return;
        };
        let root = self.places.root.clone();
        let thread = std::thread::Builder::new().name("profiles".into());
        let spawned = thread.spawn(move || {
            let stored = stored::read(&root, &id);
            // Fails only when the window is already gone.
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(app) = LIVE.with_borrow(Weak::upgrade) {
                    app.on_read(ticket, stored);
                }
            });
        });
        if let Err(error) = spawned {
            self.on_read(ticket, Stored::Failed(error.to_string()));
        }
    }

    /// Asks the shown controller which profile it uses, so that the window can
    /// follow its profile button. One small question on every poll.
    pub fn ask_profile(&self) {
        let Some(id) = self.current_id().filter(|_| !self.asking.get()) else {
            return;
        };
        let Some((from, last)) = self.inner.borrow().reads.askable(&id) else {
            return;
        };
        self.asking.set(true);
        let root = self.places.root.clone();
        let thread = std::thread::Builder::new().name("profile".into());
        let spawned = thread.spawn(move || {
            let answer = stored::selected(&root, &id, last);
            // Fails only when the window is already gone.
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(app) = LIVE.with_borrow(Weak::upgrade) {
                    app.on_profile(&from, answer);
                }
            });
        });
        if spawned.is_err() {
            self.asking.set(false);
        }
    }

    /// No answer changes nothing: the next poll asks again.
    fn on_profile(&self, from: &Identity, answer: Result<Option<usize>, String>) {
        self.asking.set(false);
        let changed = answer.is_ok_and(|now| self.inner.borrow_mut().reads.answered(from, now));
        if changed {
            self.show();
        }
    }

    fn on_read(&self, ticket: u64, stored: Stored) {
        let kept = self.inner.borrow_mut().reads.finish(ticket, stored);
        self.pump();
        if kept {
            self.show();
        }
    }

    /// The id of the shown controller.
    fn current_id(&self) -> Option<String> {
        self.inner.borrow().state.current().map(|p| p.id.clone())
    }

    fn read_again(&self) {
        let Some(id) = self.current_id() else {
            return;
        };
        self.inner.borrow_mut().reads.again(&id);
        self.pump();
        self.show();
    }

    /// Sets the selected part of a real controller, in memory only.
    fn choose(&self, target: &str) {
        let part = self.inner.borrow().state.selected;
        self.change(part, |entry, slot| entry.choose(slot, part, target));
    }

    fn slide(&self, i: usize, value: i32) {
        let name = {
            let inner = self.inner.borrow();
            let entry = inner.state.current().and_then(|p| inner.reads.get(&p.id));
            let shown = entry.and_then(|e| e.shown());
            let layers = shown.as_ref().and_then(|p| p.slots.get(inner.state.slot));
            layers.and_then(|l| real_sliders(&inner.state, &l.profile).get(i).map(|s| s.0))
        };
        if let Some(name) = name {
            self.change(name, |entry, slot| entry.slide(slot, name, value));
        }
    }

    /// Changes a setting of the shown profile, if it can be saved at all.
    fn change(&self, name: &str, apply: impl FnOnce(&mut real::Entry, usize)) {
        {
            let mut inner = self.inner.borrow_mut();
            let inner = &mut *inner;
            inner.reads.seen();
            let slot = inner.state.slot;
            let Some(id) = inner.state.current().map(|p| p.id.clone()) else {
                return;
            };
            let controller = inner.controllers.iter().find(|c| c.name == id);
            let Some(entry) = inner.reads.get_mut(&id) else {
                return;
            };
            let profile = entry.profiles().and_then(|p| p.slots.get(slot));
            let lock = |p| locked(&self.places.root, controller, p, &[name]);
            if profile.is_some_and(|l| lock(&l.profile).is_none()) {
                apply(entry, slot);
            }
        }
        self.show();
    }

    fn undo(&self) {
        if self.sticks_bar() {
            // While calibrating, as Cancel.
            if let Some(id) = self.current_id() {
                if let Some(entry) = self.inner.borrow_mut().fixes.get_mut(&id) {
                    entry.cancel();
                    entry.undo();
                }
            }
            self.place_again();
            self.show();
            return;
        }
        if let Some(id) = self.current_id() {
            if let Some(entry) = self.inner.borrow_mut().pcs.get_mut(&id) {
                entry.undo();
            }
        }
        if let Some(id) = self.current_id().filter(|_| !self.demo) {
            if let Some(entry) = self.inner.borrow_mut().reads.get_mut(&id) {
                entry.undo();
            }
        }
        self.act(|s| s.undo());
    }

    /// Saves the changes of the shown controller in a thread of its own. The
    /// demo only says that it writes nothing.
    fn save(&self) {
        if self.demo {
            self.inner.borrow_mut().notice = true;
            self.show();
            return;
        }
        if self.sticks_bar() {
            self.save_fix();
            return;
        }
        if self.shows_pc() {
            self.save_pc();
            return;
        }
        if let Some((ticket, job)) = self.start_save() {
            let helper = self.places.helper.clone();
            let thread = std::thread::Builder::new().name("save".into());
            let spawned = thread.spawn(move || {
                let report = save::perform(&job, &helper);
                // Fails only when the window is already gone.
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(app) = LIVE.with_borrow(Weak::upgrade) {
                        app.on_saved(ticket, report);
                    }
                });
            });
            if let Err(error) = spawned {
                self.on_saved(
                    ticket,
                    save::Report {
                        text: format!("Nothing was saved: {error}."),
                        backup: None,
                        profiles: None,
                    },
                );
            }
        }
        self.show();
    }

    /// Saves the settings of the shown controller without paddles in a thread
    /// of its own.
    fn save_pc(&self) {
        if let Some((ticket, job)) = self.start_pc_save() {
            let helper = self.places.pc_helper.clone();
            let thread = std::thread::Builder::new().name("save".into());
            let spawned = thread.spawn(move || {
                let report = pc::perform(&job, &helper);
                // Fails only when the window is already gone.
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(app) = LIVE.with_borrow(Weak::upgrade) {
                        app.on_pc_saved(ticket, report);
                    }
                });
            });
            if let Err(error) = spawned {
                let text = format!("Nothing was saved: {error}.");
                let report = pc::Report {
                    text,
                    settings: None,
                };
                self.on_pc_saved(ticket, report);
            }
        }
        self.show();
    }

    fn start_pc_save(&self) -> Option<(u64, pc::Job)> {
        let id = self.current_id()?;
        let mut inner = self.inner.borrow_mut();
        let inner = &mut *inner;
        let controller = inner.controllers.iter().find(|c| c.name == id);
        if pc_unwritable(&self.places.root, controller).is_some() {
            return None;
        }
        // One password window at a time.
        if inner.reads.saving() || inner.pcs.saving() || inner.fixes.saving() {
            let entry = inner.pcs.get_mut(&id)?;
            entry.outcome = ANOTHER_SAVE.into();
            return None;
        }
        inner.pcs.start_save(&id, &self.places.root)
    }

    /// The save bar is about the stick correction of the shown controller:
    /// on the Sticks page, or elsewhere while it is the only change.
    fn sticks_bar(&self) -> bool {
        let inner = self.inner.borrow();
        let Some(pad) = inner.state.current() else {
            return false;
        };
        let Some(entry) = inner.fixes.get(&pad.id) else {
            return false;
        };
        let something = entry.busy() || !entry.outcome.is_empty();
        let others = if pad.elite {
            let demo = self.demo && inner.state.unsaved().is_some();
            demo || inner
                .reads
                .get(&pad.id)
                .is_some_and(|e| !e.edits().is_empty())
        } else {
            inner
                .pcs
                .get(&pad.id)
                .is_some_and(|e| !e.edits().is_empty())
        };
        something && (inner.state.mode == Mode::Sticks || !others)
    }

    /// Saves the stick correction of the shown controller in a thread of its
    /// own.
    fn save_fix(&self) {
        if let Some((ticket, job)) = self.start_fix_save() {
            let helper = self.places.stick_helper.clone();
            let thread = std::thread::Builder::new().name("save".into());
            let spawned = thread.spawn(move || {
                let report = fix::perform(&job, &helper);
                // Fails only when the window is already gone.
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(app) = LIVE.with_borrow(Weak::upgrade) {
                        app.on_fix_saved(ticket, report);
                    }
                });
            });
            if let Err(error) = spawned {
                let report = fix::Report {
                    text: format!("Nothing was saved: {error}."),
                    fix: None,
                    saved: false,
                };
                self.on_fix_saved(ticket, report);
            }
        }
        self.show();
    }

    fn start_fix_save(&self) -> Option<(u64, fix::Job)> {
        if self.fix_unwritable().is_some() {
            return None;
        }
        let id = self.current_id()?;
        let mut inner = self.inner.borrow_mut();
        let inner = &mut *inner;
        // One password window at a time.
        if inner.reads.saving() || inner.pcs.saving() || inner.fixes.saving() {
            inner.fixes.get_mut(&id)?.outcome = ANOTHER_SAVE.into();
            return None;
        }
        inner.fixes.start_save(&id, &self.places.root)
    }

    /// Saved and checked: the test starts over, on what games get now.
    fn on_fix_saved(&self, ticket: u64, report: fix::Report) {
        let saved = self.inner.borrow_mut().fixes.finish_save(ticket, report);
        if saved.is_some() && saved == self.current_id() {
            self.live.borrow_mut().close();
        }
        self.show();
    }

    fn on_pc_saved(&self, ticket: u64, report: pc::Report) {
        self.inner.borrow_mut().pcs.finish_save(ticket, report);
        self.show();
    }

    fn start_save(&self) -> Option<(u64, save::Job)> {
        let id = self.current_id()?;
        let mut inner = self.inner.borrow_mut();
        if inner.pcs.saving() || inner.fixes.saving() {
            inner.reads.get_mut(&id)?.outcome = ANOTHER_SAVE.into();
            return None;
        }
        let controller = inner.controllers.iter().find(|c| c.name == id)?.clone();
        let (ticket, stored, edits) = inner.reads.start_save(&id)?;
        let job = save::Job {
            root: self.places.root.clone(),
            data_home: self.places.data_home.clone(),
            home: self.places.home.clone(),
            controller: id,
            model: controller.model,
            firmware: controller.firmware,
            stored,
            edits,
        };
        Some((ticket, job))
    }

    fn on_saved(&self, ticket: u64, report: save::Report) {
        self.inner.borrow_mut().reads.finish_save(ticket, report);
        self.pump();
        self.show();
    }

    /// Opens the list of backups, or closes it.
    fn list_backups(&self) {
        let Some(id) = self.current_id() else {
            return;
        };
        {
            let mut inner = self.inner.borrow_mut();
            let inner = &mut *inner;
            let open = inner.backups.take().is_some_and(|b| b.0 == id);
            let controller = inner.controllers.iter().find(|c| c.name == id);
            if let (false, Some(controller)) = (open, controller) {
                let home = self.places.data_home.as_deref();
                let found = home.map(|h| save::list(h, &controller.model, BACKUPS));
                let found = found.unwrap_or_default();
                if let Some(entry) = inner.reads.get_mut(&id) {
                    entry.note = match found.is_empty() {
                        true => "There is no backup yet.".into(),
                        false => String::new(),
                    };
                }
                inner.backups = Some((id, found)).filter(|b| !b.1.is_empty());
            }
        }
        self.show();
    }

    /// Loads a backup from the open list as unsaved changes.
    fn restore(&self, i: usize) {
        let Some(id) = self.current_id() else {
            return;
        };
        {
            let mut inner = self.inner.borrow_mut();
            let inner = &mut *inner;
            let controller = inner.controllers.iter().find(|c| c.name == id);
            let list = inner.backups.take().filter(|b| b.0 == id);
            let old = list.and_then(|b| b.1.into_iter().nth(i));
            let (Some((_, old)), Some(entry)) = (old, inner.reads.get_mut(&id)) else {
                return;
            };
            match unwritable(&self.places.root, controller) {
                Some(why) => entry.note = why,
                None => entry.restore(&old),
            }
        }
        self.show();
    }

    fn back_up(&self) {
        let Some(id) = self.current_id() else {
            return;
        };
        {
            let mut inner = self.inner.borrow_mut();
            let inner = &mut *inner;
            let controller = inner.controllers.iter().find(|c| c.name == id);
            let profiles = inner.reads.get(&id).and_then(|e| e.profiles());
            let (Some(controller), Some(profiles)) = (controller, profiles) else {
                return;
            };
            let written = profiles
                .backup(&controller.model, &controller.firmware)
                .map_err(|e| e.to_string())
                .and_then(|backup| {
                    let home = self.places.data_home.as_deref();
                    let home = home.ok_or("no home folder to keep it in")?;
                    save::write(home, &save::now(), &backup)
                });
            let note = match written {
                Ok(path) => {
                    let path = save::tilde(&path, self.places.home.as_deref());
                    format!("Backed up and checked: {path}")
                }
                Err(why) => format!("Could not back up: {why}."),
            };
            if let Some(entry) = inner.reads.get_mut(&id) {
                entry.note = note;
            }
        }
        self.show();
    }

    /// The new list of connected controllers.
    pub fn set_controllers(&self, controllers: &[Controller]) {
        let tabs = view::cards(controllers)
            .into_iter()
            .zip(controllers)
            .map(|(card, controller)| {
                let status = view::tab_status(controller, &card);
                let elite = controller.kind == Kind::Elite2;
                TabData {
                    name: view::short_name(controller).into(),
                    status: status.into(),
                    lines: card.lines.into(),
                    low: card.lines <= 1,
                    charging: card.charging,
                    frames: card.frames.into(),
                    marked: self.follow.borrow().marked(&controller.name, elite),
                }
            })
            .collect();
        sync(&self.models.tabs, tabs);
        self.listed.set(!controllers.is_empty());
        self.paint_first();
        if !self.demo {
            let pads = controllers
                .iter()
                .map(|c| state::Pad {
                    id: c.name.clone(),
                    elite: c.kind == Kind::Elite2,
                    profiles: Vec::new(),
                })
                .collect();
            let mut inner = self.inner.borrow_mut();
            inner.controllers = controllers.to_vec();
            inner.state.set_pads(pads);
        }
        // A slider that left with the last controller was never let go.
        if let (true, Some(window)) = (controllers.is_empty(), self.window.upgrade()) {
            window.global::<Hand>().set_held(false);
        }
        self.show();
        self.follow(Event::List(self.identities()));
    }

    pub fn show_checks(&self, checks: &[Check]) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let rows = view::rows(checks)
            .into_iter()
            .map(|row| RowData {
                word: row.word.into(),
                reason: row.reason.into(),
                before: row.before.into(),
                fix: row.fix.into(),
                after: row.after.into(),
                command: row.command,
            })
            .collect();
        sync(&self.models.checks, rows);
        *self.checks.borrow_mut() = checks.to_vec();
        self.paint_first();
        let (mut health, healthy) = view::health(checks);
        if self.demo {
            // Its problems are made up: nobody should look for them.
            health = format!("Demo: {health}");
        }
        window.set_health(health.into());
        window.set_healthy(healthy);
        window.set_checking(false);
    }

    /// The first screen, from the last check; the window is only touched on
    /// a change, so focus and "Copied" stay.
    fn paint_first(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let first = view::first(&self.checks.borrow(), self.listed.get(), self.demo);
        let data = first.map_or_else(FirstData::default, |f| FirstData {
            setup: match f.setup {
                Setup::Install => "install",
                Setup::Repair => "repair",
                Setup::Restart => "restart",
            }
            .into(),
            title: f.title.into(),
            text: f.text.into(),
            before: f.before.into(),
            command: f.command.into(),
            after: f.after.into(),
        });
        let old = window.get_first();
        if old == data {
            return;
        }
        // A note about another command is gone with it.
        if old.command != data.command {
            window.set_terminal_note("".into());
        }
        window.set_first(data);
    }

    /// A check begins: what it will see is remembered, so a change during
    /// it brings another.
    pub fn check_started(&self) {
        *self.stamp.borrow_mut() = Some(stamp(&self.places.root));
    }

    /// The first screen asks for a new check now and then: only when the
    /// packages or the kernel's modules changed since the last one, not
    /// while the window is hidden, nor while pacman works, where our
    /// packages are recorded before they are built and would look broken.
    pub fn may_recheck(&self) -> bool {
        if self.demo {
            return false;
        }
        // A still window draws nothing by itself: a frame was asked for the
        // last time, and one that did not come means it is hidden.
        let asked = self.asked_at.replace(Some(Instant::now()));
        let shown = !self.hooked.get()
            || asked.is_none_or(|asked| self.drawn_at.get().is_some_and(|d| d >= asked));
        self.ask_frame();
        let root = &self.places.root;
        shown
            && !root.path("var/lib/pacman/db.lck").exists()
            && self.stamp.borrow().as_ref() != Some(&stamp(root))
    }

    /// Opens the user's terminal with the command of the first screen.
    fn open_terminal(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let command = window.get_first().command;
        let weak = window.as_weak();
        let failed = move || {
            let _ = weak.upgrade_in_event_loop(|w| w.set_terminal_note(TERMINAL_FAILED.into()));
        };
        let started = match terminal::opener(&self.places.root) {
            Some(opener) if !command.is_empty() => {
                (self.places.start)(&opener, &terminal::args(&command), Box::new(failed))
            }
            _ => Err(io::ErrorKind::NotFound.into()),
        };
        let note = if started.is_ok() { "" } else { TERMINAL_FAILED };
        window.set_terminal_note(note.into());
    }

    /// The demo in a second window; this one stays.
    fn look_around(&self) {
        if let Ok(program) = std::env::current_exe() {
            // Nothing to say if it does not come: this window stays as it is.
            let _ = (self.places.start)(&program, &["--demo".into()], Box::new(|| ()));
        }
    }

    pub fn show(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        // Something changed: a page, a part, a setting or the controller.
        self.touched();
        // A click on a tab: the rules go on from there.
        let current = self.current_identity();
        if self.follow.borrow().shown() != current.as_ref() {
            self.follow
                .borrow_mut()
                .decide(Event::Shown(current), false);
            self.paint_marks();
            self.update_listeners(false);
        }
        let (_, art) = self.art(&window);
        let models = &self.models;
        // The profile in use, at first and whenever the controller changes it.
        if let Some(id) = self.current_id() {
            let mut inner = self.inner.borrow_mut();
            if let Some(slot) = inner.reads.follow(&id) {
                inner.state.select_slot(slot);
            }
        }
        {
            let caps = art.caps(window.window().scale_factor());
            let inner = self.inner.borrow();
            let state = &inner.state;
            let pad = state.current();
            let profile = state.profile();
            let elite = pad.is_some_and(|p| p.elite);
            let entry = pad.and_then(|p| inner.reads.get(&p.id));
            // With the user's changes, which the controller may not hold yet.
            let shown = entry.and_then(|e| e.shown());
            let layers = shown.as_ref().and_then(|p| p.slots.get(state.slot));
            let stored = layers.map(|l| &l.profile);
            let controller = pad.and_then(|p| inner.controllers.iter().find(|c| c.name == p.id));
            let bluetooth = controller.and_then(view::bluetooth_line);
            let side = if state.shows_back() {
                &art.pack.back
            } else {
                &art.pack.front
            };

            window.set_pad(state.pad as i32);
            window.set_slot(state.slot as i32);
            window.set_elite(elite);
            // Without paddles there are no stick curves to change.
            let modes = state::MODES.iter().enumerate();
            let modes = modes.filter(|(_, m)| elite || pc::MODES.contains(&m.0));
            let modes = modes.map(|(id, &(mode, name))| ModeData {
                name: match mode {
                    Mode::Light if !elite => "Vibration".into(),
                    _ => name.into(),
                },
                id: id as i32,
            });
            sync(&models.modes, modes.collect());
            window.set_back(state.shows_back());
            window.set_mode(
                state::MODES
                    .iter()
                    .position(|m| m.0 == state.mode)
                    .unwrap_or(0) as i32,
            );
            window.set_selected(state.selected.into());
            let names: Vec<SharedString> = match entry.and_then(|e| e.profiles()) {
                Some(p) => (1..=p.slots.len())
                    .map(|n| format!("Profile {n}").into())
                    .chain(["No profile".into()])
                    .collect(),
                None if elite => pad
                    .map(|p| p.profiles.iter().map(|p| p.name.into()).collect())
                    .unwrap_or_default(),
                None => Vec::new(),
            };
            sync(&models.profiles, names);
            let real_slots = entry.and_then(|e| e.profiles());
            let used = real_slots.map(|p| p.selected.unwrap_or(state::NO_PROFILE));
            window.set_in_use(used.map_or(-1, |i| i as i32));
            // Changes work only in the profile that the controller uses.
            let hint = match used {
                Some(used) if used != state.slot => use_hint(used, state.slot),
                _ => String::new(),
            };
            window.set_use_hint(hint.into());
            let (left, right): (&[&str], &[&str]) = if state.shows_back() {
                (&state::PADDLES_LEFT, &state::PADDLES_RIGHT)
            } else if pad.is_some_and(|p| !p.elite) {
                (&pc::LEFT, &pc::RIGHT)
            } else {
                (&state::LEFT, &state::RIGHT)
            };
            if let Some(pad) = pad.filter(|p| !p.elite) {
                let entry = inner.pcs.get(&pad.id);
                sync(&models.left, pc_entries(entry, left, &caps));
                sync(&models.right, pc_entries(entry, right, &caps));
            } else {
                sync(&models.left, entries(state, stored, left, &caps));
                sync(&models.right, entries(state, stored, right, &caps));
            }

            window.set_picture_width(side.size[0] as f32);
            window.set_picture_height(side.size[1] as f32);
            sync(
                &models.parts,
                side.parts.iter().map(|(n, p)| part_data(n, p)).collect(),
            );
            // All lights are painted; only a known active one is lit.
            let lights = side.lights.iter().enumerate().map(|(i, &[x, y, w, h])| {
                let shown = elite && i == state.slot;
                let color = match stored {
                    Some(p) => Some(match p.color() {
                        LightColor::Custom([r, g, b]) => u32::from_be_bytes([0, r, g, b]),
                        _ => NEUTRAL,
                    }),
                    None => profile.map(|p| state::COLORS[p.color].1),
                };
                let lit = color.filter(|_| shown);
                LightData {
                    x,
                    y,
                    width: w,
                    height: h,
                    color: lit.map_or_else(Color::default, rgb),
                    on: lit.is_some(),
                }
            });
            sync(&models.lights, lights.collect());

            // The lower paddles are long and slanted: aim near their tips.
            let share = if matches!(state.selected, "P2" | "P4") {
                0.88
            } else {
                0.5
            };
            let anchor = side.parts.get(state.selected).map(|p| p.edges(share));
            let (l, r, y) = anchor.unwrap_or_default();
            window.set_anchored(anchor.is_some());
            window.set_anchor_left(l);
            window.set_anchor_right(r);
            window.set_anchor_y(y);

            window.set_pc_line("".into());
            let paddles = "Paddles show as the button they are set to.";
            window.set_test_hint(if elite { paddles } else { "" }.into());
            window.set_can_reset(false);
            window.set_save_word("Save to controller".into());
            if let Some(pad) = pad.filter(|p| !p.elite) {
                self.show_pc(&window, &inner, pad, controller, &caps);
            } else {
                let real = (!self.demo && state.mode != Mode::Test).then(|| {
                    // No profiles over Bluetooth: one line, not an error.
                    let line = bluetooth.map(|l| match l {
                        view::BLUETOOTH => view::NO_PROFILES,
                        other => other,
                    });
                    let status = line
                        .map(String::from)
                        .or_else(|| entry.and_then(|e| e.status()));
                    let status = status.unwrap_or_default();
                    let mut real = real_page(state, stored, status);
                    if stored.is_none() && real_slots.is_some() {
                        real.heading = "No profile";
                        real.lines = vec![NO_PROFILE.into()];
                    }
                    let before = entry.and_then(|e| e.before(state.slot, state.selected));
                    if let (Page::ViewButtons, Some(before)) = (real.page, before) {
                        real.lines
                            .push(format!("Not saved yet. On the controller: {before}"));
                    }
                    real
                });
                // Choices for a real controller, or why there are none.
                let part = real::changeable(state.selected);
                let lock = |names: &[&str]| {
                    stored.and_then(|p| locked(&self.places.root, controller, p, names))
                };
                let page_now = real.as_ref().map(|r| r.page);
                let names: Vec<&str> = match page_now {
                    Some(Page::ViewButtons) => vec![state.selected],
                    Some(Page::ViewLight) => real::LIGHT_SLIDERS.iter().map(|s| s.0).collect(),
                    Some(Page::ViewTriggers) => vec!["Range"],
                    _ => Vec::new(),
                };
                let (note, choose) = match page_now {
                    Some(Page::ViewButtons) if !part => (String::new(), false),
                    Some(Page::ViewSticks) => (VIEW_ONLY.into(), false),
                    Some(page) if !names.is_empty() => match (lock(&names), page) {
                        (Some(why), _) => (why, false),
                        (None, Page::ViewButtons) => {
                            ("Choose what it sends in games.".into(), true)
                        }
                        (None, _) => (String::new(), true),
                    },
                    _ => (String::new(), false),
                };
                window.set_view_note(note.into());
                window.set_page(real.as_ref().map_or_else(|| page(state), |r| r.page));
                let heading = real
                    .as_ref()
                    .map_or_else(|| state::name(state.selected), |r| r.heading);
                window.set_heading(heading.into());
                let (lines, graphs) = real.map(|r| (r.lines, r.graphs)).unwrap_or_default();
                sync(
                    &models.real_lines,
                    lines.into_iter().map(Into::into).collect(),
                );
                let graphs = graphs.into_iter().map(|g| CurveData {
                    label: g.label.into(),
                    line: g.line.into(),
                    marks: g.marks.into(),
                });
                sync(&models.graphs, graphs.collect());
                let swatch = stored.and_then(|p| match p.color() {
                    LightColor::Custom([r, g, b]) => Some(u32::from_be_bytes([0, r, g, b])),
                    _ => None,
                });
                window.set_has_free_color(swatch.is_some());
                window.set_free_color(swatch.map_or_else(Color::default, rgb));
                let again = entry.is_some_and(|e| e.can_read_again()) && bluetooth.is_none();
                window.set_can_read_again(again);
                let list = inner
                    .backups
                    .as_ref()
                    .filter(|b| pad.is_some_and(|p| p.id == b.0));
                let now = entry.and_then(|e| e.profiles());
                let rows = list.zip(now).map(|((_, list), now)| {
                    let row = |(time, old): &(String, Profiles)| -> SharedString {
                        let (edits, whole) = controla_core::write::restore(now, old);
                        match (edits.len(), whole) {
                            (0, true) => format!("{time}  (same as the controller)"),
                            (0, false) => format!("{time}  (other settings differ)"),
                            (1, _) => format!("{time}  (1 setting differs)"),
                            (n, _) => format!("{time}  ({n} settings differ)"),
                        }
                        .into()
                    };
                    list.iter().map(row).collect()
                });
                sync(&models.backups, rows.unwrap_or_default());
                window.set_backup_note(entry.map_or("", |e| e.note.as_str()).into());
                let buttons = page_now == Some(Page::ViewButtons);
                let real_keys = stored.filter(|_| choose && buttons).map(|stored| {
                    state::TARGETS
                        .iter()
                        .map(|&t| KeyData {
                            id: t.into(),
                            text: state::name(t).into(),
                            cap: caps.of(t),
                            pressed: real::sends(stored, state.selected, t),
                        })
                        .collect()
                });
                let demo_keys = || match (page(state), profile) {
                    (Page::Remap, Some(profile)) => state::TARGETS
                        .iter()
                        .map(|&t| KeyData {
                            id: t.into(),
                            text: state::name(t).into(),
                            cap: caps.of(t),
                            pressed: profile.sends(state.selected) == t,
                        })
                        .collect(),
                    (Page::Sticks, Some(profile)) => state::CURVES
                        .iter()
                        .map(|&(word, curve)| KeyData {
                            id: curve.to_string().into(),
                            text: word.into(),
                            cap: CapData::default(),
                            pressed: profile.curve == curve,
                        })
                        .collect(),
                    _ => Vec::new(),
                };
                sync(&models.keys, real_keys.unwrap_or_else(demo_keys));
                let rows = profile.map(|profile| {
                    sliders(state)
                        .iter()
                        .map(|&(setting, label)| SliderData {
                            label: label.into(),
                            value: setting.get(profile).into(),
                            group: group(label),
                            minimum: setting.range().0.into(),
                            maximum: setting.range().1.into(),
                        })
                        .collect()
                });
                // These pages also show what cannot be changed.
                let shown = [Page::ViewTriggers, Page::ViewLight].map(Some);
                let view = choose || shown.contains(&page_now);
                let real_rows = stored.filter(|_| view).map(|stored| {
                    real_sliders(state, stored)
                        .into_iter()
                        .map(|(name, label)| SliderData {
                            label: label.into(),
                            value: real::level(stored, name).unwrap_or_default().into(),
                            group: group(label),
                            minimum: if name == "Range" { 1 } else { 0 },
                            maximum: 100,
                        })
                        .collect()
                });
                let rows: Vec<SliderData> = real_rows.or(rows).unwrap_or_default();
                let mut groups: Vec<_> = rows.iter().map(|r| r.group).collect();
                groups.dedup();
                sync(&models.sliders, rows);
                sync(&models.groups, groups);
                window.set_can_change(choose);
                if let Some(rgb) = stored.and_then(real::light) {
                    let [r, g, b] = rgb;
                    let rgb = u32::from_be_bytes([0, r, g, b]);
                    let same = real::COLORS.iter().position(|c| c.1 == rgb);
                    window.set_swatch(same.map_or(-1, |i| i as i32));
                }
                if let Some(p) = profile {
                    window.set_swatch(p.color as i32);
                    window.set_curve(state::curve_path(p.curve, p.dead).into());
                }

                let saving = entry.is_some_and(|e| e.saving);
                window.set_can_save(
                    !saving && (self.demo || !entry.is_none_or(|e| e.edits().is_empty())),
                );
                let save = match state.unsaved() {
                    _ if !self.demo => entry.map(|e| e.save_text()).unwrap_or_default(),
                    Some(_) if inner.notice => "Demo: nothing is written".into(),
                    Some(name) => {
                        format!("You have changes in {name} that are not on the controller yet.")
                    }
                    None => String::new(),
                };
                let alarm =
                    !self.demo && entry.is_some_and(|e| !saving && save::alarming(&e.outcome));
                window.set_save_text(save.into());
                window.set_save_alarm(alarm);
            }
        }
        self.paint_sticks(&window);
        self.draw_picture();
        self.update_live();
    }

    /// The calibration on the Sticks page, and the save bar when it is about
    /// the sticks.
    fn paint_sticks(&self, window: &AppWindow) {
        let sticks_bar = self.sticks_bar();
        let why = self.fix_unwritable();
        self.fix_writable.set(why.is_none());
        let inner = self.inner.borrow();
        let on_page = inner.state.mode == Mode::Sticks;
        let entry = inner.state.current().and_then(|p| inner.fixes.get(&p.id));
        let calibrating = entry.is_some_and(|e| e.calibration.is_some());
        let saving = entry.is_some_and(|e| e.saving);
        let line = match entry {
            _ if !on_page => String::new(),
            Some(e) if calibrating => e.how().unwrap_or_default().into(),
            Some(e) if matches!(e.read, fix::Read::NoDriver | fix::Read::Failed(_)) => e.status(),
            Some(e) if e.base().is_some() => why.clone().unwrap_or_else(|| {
                // The same controller on the adapter has its own.
                let own = controla_core::is_bluetooth(&e.identity.id)
                    && e.base()
                        .is_some_and(controla_core::stickfix::StickFix::is_default)
                    && e.changes() == 0;
                if own {
                    fix::OWN_CALIBRATION.to_string()
                } else {
                    String::new()
                }
            }),
            _ => String::new(),
        };
        window.set_meter_line(line.into());
        window.set_calibrating(on_page && calibrating);
        let open = entry.is_some_and(|e| e.base().is_some()) && !saving && why.is_none();
        window.set_can_calibrate(on_page && open && !calibrating);
        let normal = why.is_none() && entry.is_some_and(fix::Entry::can_normal);
        window.set_can_normal(on_page && normal);
        window.set_meter_enabled(!saving);
        let Some(entry) = entry.filter(|_| sticks_bar) else {
            return;
        };
        let text = match entry.save_text() {
            text if self.demo && inner.notice && entry.changes() > 0 => {
                let _ = text;
                "Demo: nothing is written".into()
            }
            text => text,
        };
        window.set_save_text(text.into());
        window.set_save_alarm(!saving && save::alarming(&entry.outcome));
        window.set_can_save(!saving && entry.changes() > 0);
        window.set_save_word("Save".into());
    }

    /// The pages of a controller without paddles.
    fn show_pc(
        &self,
        window: &AppWindow,
        inner: &Inner,
        pad: &state::Pad,
        controller: Option<&Controller>,
        caps: &Caps,
    ) {
        let models = &self.models;
        let state = &inner.state;
        let entry = inner.pcs.get(&pad.id);
        let why = match self.demo {
            true => None,
            false => pc_unwritable(&self.places.root, controller),
        };
        // The Test and Sticks pages read the controller: nothing to change there.
        let reads = matches!(state.mode, Mode::Test | Mode::Sticks);
        let read = entry.is_some_and(|e| e.base().is_some());
        // The stick test works over Bluetooth too.
        let kept = read && state.mode != Mode::Sticks;
        let line = match entry {
            Some(e) if kept => e.kept_line(),
            _ => "",
        };
        window.set_pc_line(line.into());
        window.set_test_hint(entry.map_or("", |e| e.test_hint()).into());
        window.set_has_free_color(false);
        window.set_free_color(Color::default());
        window.set_can_read_again(false);
        window.set_backup_note("".into());
        sync(&models.backups, Vec::new());
        sync(&models.graphs, Vec::new());
        let page = entry
            .filter(|_| !reads)
            .map(|e| pc::page(e, state.mode, state.selected, why.as_deref()));
        let shown = match (&page, state.mode) {
            (_, Mode::Test) => Page::Test,
            (_, Mode::Sticks) => Page::Meter,
            (None, _) => Page::Stored,
            (Some(p), _) => match p.mode {
                Mode::Triggers => Page::ViewTriggers,
                Mode::Light => Page::ViewLight,
                _ => Page::ViewButtons,
            },
        };
        window.set_page(shown);
        let heading = match &page {
            Some(page) => page.heading,
            None if state.mode == Mode::Test => state::name(state.selected),
            None if state.mode == Mode::Sticks => "Sticks",
            None => "Settings",
        };
        window.set_heading(heading.into());
        let lines = match &page {
            Some(page) => page.lines.clone(),
            None if reads => Vec::new(),
            None => vec!["Reading the settings...".into()],
        };
        sync(
            &models.real_lines,
            lines.into_iter().map(Into::into).collect(),
        );
        window.set_view_note(page.as_ref().map_or("", |p| p.note.as_str()).into());
        window.set_can_change(page.as_ref().is_some_and(|p| p.choose));
        let keys = page.as_ref().map(|p| &p.keys[..]).unwrap_or_default();
        let keys = keys.iter().map(|&(id, pressed)| KeyData {
            id: id.into(),
            text: state::name(id).into(),
            cap: caps.of(id),
            pressed,
        });
        sync(&models.keys, keys.collect());
        let sliders = page.as_ref().map(|p| &p.sliders[..]).unwrap_or_default();
        let rows: Vec<SliderData> = sliders
            .iter()
            .map(|s| SliderData {
                label: s.label.into(),
                value: s.value.into(),
                group: s.group,
                minimum: s.minimum.into(),
                maximum: s.maximum.into(),
            })
            .collect();
        let mut groups: Vec<_> = rows.iter().map(|r| r.group).collect();
        groups.dedup();
        sync(&models.sliders, rows);
        sync(&models.groups, groups);
        let saving = entry.is_some_and(|e| e.saving);
        let edits = entry.map_or(0, |e| e.edits().len());
        window.set_can_save(!saving && edits > 0);
        let reset = entry.is_some_and(|e| e.can_reset());
        window.set_can_reset(!saving && why.is_none() && reset && !reads);
        let save = match entry {
            Some(_) if self.demo && inner.notice && edits > 0 => "Demo: nothing is written".into(),
            Some(entry) => entry.save_text(),
            None => String::new(),
        };
        let alarm = !self.demo && entry.is_some_and(|e| !saving && save::alarming(&e.outcome));
        window.set_save_text(save.into());
        window.set_save_alarm(alarm);
        window.set_save_word("Save".into());
    }

    /// Reads the selected controller while, and only while, its Test or
    /// Sticks page is shown. The demo moves its sticks on the Sticks page.
    /// Safe to call at any time.
    fn update_live(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let (wanted, ended) = {
            let mut inner = self.inner.borrow_mut();
            let inner = &mut *inner;
            let mode = inner.state.mode;
            let reads = match mode {
                Mode::Test => !self.demo,
                Mode::Sticks => true,
                _ => false,
            };
            let shown = reads && !window.get_health_page();
            let current = inner.state.current().filter(|_| shown);
            // Leaving the page or the controller ends a calibration unsaved.
            let keep = current
                .filter(|_| mode == Mode::Sticks)
                .map(|p| p.id.as_str());
            let ended = inner.fixes.end_calibrations(keep);
            let wanted = current.map(|p| {
                let entry = inner.fixes.get(&p.id);
                let calibrating = keep.is_some() && entry.is_some_and(|e| e.calibration.is_some());
                (p.id.clone(), p.elite, mode, calibrating)
            });
            (wanted, ended)
        };
        let opened = {
            let mut live = self.live.borrow_mut();
            let running = live
                .session
                .as_ref()
                .map(|s| (s.id.clone(), s.elite, s.mode, s.calibrating));
            let opened = running != wanted;
            if opened {
                live.close();
                if let Some(key) = wanted {
                    live.open(&self.places.root, key, self.demo);
                }
            }
            opened
        };
        if opened {
            self.meter_wake.stop();
            self.meter_clock.stop();
            self.demo_step();
            self.keep_time();
        }
        self.watch_shown();
        if ended {
            self.show();
            return;
        }
        self.paint_live();
    }

    /// While a real controller is calibrated: a frame is asked for now and
    /// then, and one that does not come means the window is hidden. The raw
    /// values are not looked at then.
    fn watch_shown(&self) {
        let calibrating = {
            let live = self.live.borrow();
            let session = live.session.as_ref();
            session.is_some_and(|s| s.calibrating && s.demo.is_none())
        };
        if !(calibrating && self.hooked.get()) {
            self.raw_watch.stop();
            return;
        }
        if self.raw_watch.running() {
            return;
        }
        self.raw_watch
            .start(TimerMode::Repeated, Duration::from_millis(250), || {
                if let Some(app) = LIVE.with_borrow(Weak::upgrade) {
                    let calibrating = (app.live.borrow().session.as_ref())
                        .is_some_and(|s| s.calibrating && s.demo.is_none());
                    if !calibrating {
                        app.raw_watch.stop();
                        return;
                    }
                    let seen = app.drawn_at.get();
                    let hidden = seen.is_none_or(|at| at.elapsed() > Duration::from_millis(600));
                    let live = app.live.borrow();
                    live.raw_paused.store(hidden, Ordering::Relaxed);
                    drop(live);
                    app.ask_frame();
                }
            });
    }

    /// The stick test begins again: a new session, nothing of the old one.
    fn start_over(&self) {
        if let Some(id) = self.current_id() {
            if let Some(entry) = self.inner.borrow_mut().fixes.get_mut(&id) {
                entry.restart();
            }
        }
        self.live.borrow_mut().close();
        self.show();
    }

    /// Tries a controller again that could not be read or went away.
    pub fn retry_live(&self) {
        {
            let mut live = self.live.borrow_mut();
            let lost = |s: &Session| s.reader.is_none() && s.demo.is_none();
            if !live.session.as_ref().is_some_and(lost) {
                return;
            }
            live.close();
        }
        self.update_live();
    }

    /// Stops the thread and any vibration, before the program ends.
    pub fn stop_live(&self) {
        self.live.borrow_mut().close();
        self.listeners.borrow_mut().clear();
    }

    fn on_live(&self, generation: u64, update: Update) {
        let mut ended = false;
        let before = {
            let mut live = self.live.borrow_mut();
            let live = &mut *live;
            if live.session.as_ref().map(|s| s.generation) != Some(generation) {
                return;
            }
            let before = live.shown.take();
            match update {
                Update::State(state, meters, raw) => {
                    let session = live.session.as_ref();
                    if let Some(session) = session.filter(|s| s.mode == Mode::Sticks) {
                        let now = session.clock();
                        let at = match &raw {
                            Some(Raw::Reading { at, .. }) => Some(*at),
                            _ => None,
                        };
                        let inner = self.inner.borrow();
                        let entry = inner.fixes.get(&session.id);
                        let places = fix::shown(entry, state.sticks, at);
                        add_to_trail(&mut live.trail, &mut live.spots, now, places);
                        live.meters = Some(meters);
                        live.raw = raw;
                    }
                    live.shown = Some(state);
                }
                Update::Gone => {
                    let mode = live.session.as_ref().map_or(Mode::Test, |s| s.mode);
                    // A calibration ends with its connection.
                    ended = self.inner.borrow_mut().fixes.end_calibrations(None);
                    // A new connection is measured anew.
                    live.close();
                    // Kept without a reader, so that it is tried again.
                    live.problem = "The controller disconnected. Switch it on again; \
                                    the test starts by itself."
                        .into();
                    if ended {
                        live.problem
                            .push_str(" The calibration ended without saving.");
                    }
                    live.session = self.inner.borrow().state.current().map(|p| Session {
                        id: p.id.clone(),
                        elite: p.elite,
                        mode,
                        calibrating: false,
                        node: String::new(),
                        generation,
                        reader: None,
                        began: Instant::now(),
                        demo: None,
                    });
                }
            }
            before
        };
        let calibration = self.measured() || ended;
        if calibration {
            self.place_again();
        }
        self.heard_live(before);
        self.keep_time();
        if calibration {
            self.show();
        }
    }

    /// What the calibration measured goes to its entry. True if a stick got
    /// ready, was refused, or the calibration ended.
    fn measured(&self) -> bool {
        let live = self.live.borrow();
        let Some(session) = live.session.as_ref().filter(|s| s.calibrating) else {
            return false;
        };
        let mut inner = self.inner.borrow_mut();
        let Some(entry) = inner.fixes.get_mut(&session.id) else {
            return false;
        };
        let before = entry.calibration.clone();
        match &live.raw {
            Some(Raw::Reading {
                reports, measured, ..
            }) => {
                for side in fix::SIDES {
                    let i = fix::index(side);
                    entry.measured(side, &reports[i], &measured[i]);
                }
            }
            Some(Raw::Lost(why)) => {
                entry.cancel();
                entry.outcome = format!("The calibration ended: {why}.");
            }
            None => {}
        }
        entry.calibration != before
    }

    /// The trail fades and the demo moves on, frame by frame, while the
    /// window shows them; never when nothing is left to change.
    fn keep_time(&self) {
        let busy = {
            let live = self.live.borrow();
            let Some(session) = live.session.as_ref().filter(|s| s.mode == Mode::Sticks) else {
                self.meter_clock.stop();
                self.meter_wake.stop();
                return;
            };
            let moves = session.demo.as_ref().map(|d| crate::demo::next_move(d.now));
            if let Some(Some(next)) = moves {
                let now = session.clock();
                let wait = next.saturating_sub(now) + Duration::from_millis(1);
                if !self.meter_wake.running() {
                    self.meter_wake.start(TimerMode::SingleShot, wait, || {
                        if let Some(app) = LIVE.with_borrow(Weak::upgrade) {
                            // A frame, so that it is seen to be shown.
                            app.ask_frame();
                            app.meter_frame();
                        }
                    });
                }
            }
            let fading = live.trail.iter().any(|t| !t.is_empty());
            fading || moves == Some(None)
        };
        // Hidden, the window draws nothing: once it shows again, on from there.
        let seen = !self.hooked.get()
            || self
                .drawn_at
                .get()
                .is_some_and(|at| at.elapsed() < Duration::from_millis(250));
        if !(busy && seen) {
            self.meter_clock.stop();
        } else if !self.meter_clock.running() {
            self.meter_clock.start(TimerMode::Repeated, FRAME, || {
                if let Some(app) = LIVE.with_borrow(Weak::upgrade) {
                    app.meter_frame();
                }
            });
        }
    }

    fn meter_frame(&self) {
        self.demo_step();
        {
            let mut live = self.live.borrow_mut();
            let live = &mut *live;
            if let Some(session) = &live.session {
                forget_trail(&mut live.trail, session.clock());
            }
        }
        if let Some(window) = self.window.upgrade() {
            self.paint_trail(&window);
        }
        self.keep_time();
    }

    /// The demo sticks move on to now; what changed is heard as from a
    /// controller.
    fn demo_step(&self) {
        let update = {
            let mut live = self.live.borrow_mut();
            let live = &mut *live;
            let Some(session) = live.session.as_mut() else {
                return;
            };
            let now = self
                .demo_time
                .get()
                .unwrap_or_else(|| session.began.elapsed());
            let Some(demo) = session.demo.as_mut() else {
                return;
            };
            let (trail, state) = demo.advance(now);
            for (at, places) in trail {
                add_to_trail(&mut live.trail, &mut live.spots, at, places);
            }
            let meters = demo.sticks.reports();
            let raw = demo.measured();
            let same = live.shown.as_ref() == Some(&state)
                && live.meters.as_ref() == Some(&meters)
                && live.raw == raw;
            (!same).then_some((session.generation, Update::State(state, meters, raw)))
        };
        if let Some((generation, update)) = update {
            self.on_live(generation, update);
        }
    }

    /// The demo sticks at a time of their round, for the pictures.
    #[cfg(test)]
    fn demo_at(&self, at: Duration) {
        self.demo_time.set(Some(at));
        self.demo_step();
        self.paint_live();
    }

    /// A state as the stand sees it: on the Sticks page a stick that rests
    /// off the middle, as one that drifts, is not in use. `None`: the newest.
    fn as_used(&self, state: Option<&LiveState>) -> LiveState {
        let live = self.live.borrow();
        let mut state = state.or(live.shown.as_ref()).cloned().unwrap_or_default();
        if let Some(meters) = live.meters.as_ref() {
            for (stick, report) in state.sticks.iter_mut().zip(meters) {
                if report.resting {
                    *stick = [0.0; 2];
                }
            }
        }
        state
    }

    /// Shows the newest state at once. Using the controller is a touch: it
    /// stops turning by itself, and the quiet begins again, also once all
    /// that was held is let go.
    fn heard_live(&self, before: Option<LiveState>) {
        let rest = LiveState::default();
        let touch = live::touches(
            &self.as_used(before.as_ref().or(Some(&rest))),
            &self.as_used(None),
        );
        self.paint_live();
        if touch {
            self.touched();
        }
    }

    /// Only what moves: no list is rebuilt and the picture is not resampled.
    fn paint_live(&self) {
        let Some(window) = self.window.upgrade() else {
            return;
        };
        let (_, art) = self.art(&window);
        let live = self.live.borrow();
        let state = live.shown.as_ref();
        let inner = self.inner.borrow();
        let night = window.get_night();
        // The stage shows the front.
        let side = if inner.state.shows_back() && !night {
            &art.pack.back
        } else {
            &art.pack.front
        };
        let models = &self.models;
        let tested = state.filter(|_| inner.state.mode == Mode::Test);
        // The thumbs move on the Sticks page too.
        let measured = inner.state.mode == Mode::Sticks;
        let moved = state.filter(|_| inner.state.mode == Mode::Test || measured);
        sync(
            &models.marks,
            side.parts.keys().map(|n| mark(n, tested)).collect(),
        );
        let sticks = |state: &LiveState| {
            [("LS", state.sticks[0]), ("RS", state.sticks[1])]
                .into_iter()
                .filter_map(|(name, value)| {
                    let stick = side.sticks.get(name)?;
                    let [x, y] = live::dot(stick, value);
                    Some(DotData {
                        x,
                        y,
                        center_x: stick.center[0],
                        center_y: stick.center[1],
                        ring: stick.ring,
                    })
                })
                .collect()
        };
        sync(&models.dots, moved.map(sticks).unwrap_or_default());
        let caps = art.caps(window.window().scale_factor());
        let held = tested.map(live::held).unwrap_or_default();
        let key = |part: &str| KeyData {
            id: part.into(),
            text: state::name(part).into(),
            cap: caps.of(part),
            pressed: true,
        };
        sync(&models.held, held.into_iter().map(key).collect());
        // In whole percents, as shown: a stick at rest trembles a little, and
        // that is nothing to draw the stage again for.
        let whole = |v: f32| (v * 100.0).round() / 100.0;
        // On the Sticks page where the stick test shows them.
        let thumbs = match live.spots.filter(|_| measured) {
            Some(spots) => spots,
            None => moved.map(|s| s.sticks).unwrap_or_default(),
        };
        let thumbs = thumbs.map(|s| s.map(whole));
        let stick = |[x, y]: [f32; 2]| {
            let far = x.hypot(y).max(1.0);
            StickData {
                x: x / far,
                y: y / far,
                text: match live::stick_words([x, y]) {
                    words if words == "centered" => "Centered".into(),
                    words => words.into(),
                },
            }
        };
        sync(&models.thumbs, thumbs.map(stick).into());
        let pulls = tested.map(|s| s.triggers).unwrap_or_default();
        sync(&models.pulls, pulls.map(live::percent).into());
        let names = state.map(live::names).unwrap_or_default();
        sync(&models.pressed, names.into_iter().map(Into::into).collect());
        let lines = state.map(|s| {
            vec![
                live::stick_text("Left stick", s.sticks[0]).into(),
                live::stick_text("Right stick", s.sticks[1]).into(),
            ]
        });
        sync(&models.stick_lines, lines.unwrap_or_default());
        let note = if self.demo && state.is_none() {
            DEMO_NOTE
        } else {
            &live.problem
        };
        window.set_test_note(note.into());
        window.set_can_rumble(live.can_rumble);
        window.set_rumble_note(live.rumble_note.as_str().into());

        window.set_meter(measured);
        let entry = inner.state.current().and_then(|p| inner.fixes.get(&p.id));
        let meters = match measured {
            true => {
                let reports = live.meters.clone().unwrap_or_default();
                let raw = match &live.raw {
                    Some(Raw::Reading { reports, .. }) => Some(reports),
                    _ => None,
                };
                fix::SIDES
                    .iter()
                    .zip(&reports)
                    .map(|(&side, report)| {
                        let raw = raw.map(|r| &r[fix::index(side)]);
                        stick_data(report, entry, side, raw, self.fix_writable.get())
                    })
                    .collect()
            }
            false => Vec::new(),
        };
        sync(&models.meters, meters);
        let spots = live.spots.filter(|_| measured);
        let spots = spots.map(|s| s.map(|[x, y]| SpotData { x, y }));
        sync(&models.spots, spots.map_or_else(Vec::new, Vec::from));

        // The controller on the stage does the same.
        let bits = stage::SINKS.iter().enumerate();
        let bits = bits.filter(|(_, part)| tested.is_some_and(|s| s.pressed.contains(*part)));
        let bits = bits.fold(0, |all, (i, _)| all | 1 << i);
        let thumbs = thumbs.map(|[x, y]| {
            let far = x.hypot(y).max(1.0);
            [x / far, y / far]
        });
        let changed = {
            let mut stand = self.stand.borrow_mut();
            let changed = (stand.sticks, stand.held) != (thumbs, bits);
            (stand.sticks, stand.held) = (thumbs, bits);
            changed
        };
        drop(live);
        drop(inner);
        self.paint_trail(&window);
        // While it moves anyway, the next frame shows it.
        if changed && night && !self.frames.running() {
            self.draw_stand();
        }
    }

    /// Only the trail: it fades between two readings.
    fn paint_trail(&self, window: &AppWindow) {
        let live = self.live.borrow();
        let session = live.session.as_ref().filter(|s| s.mode == Mode::Sticks);
        let shown = session.filter(|_| window.get_meter());
        for (model, points) in self.models.trails.iter().zip(&live.trail) {
            let parts = shown.map(|s| trail_parts(points, s.clock()));
            sync(model, parts.unwrap_or_default());
        }
    }

    /// The only thing that sends anything to a controller, and only on a click.
    fn rumble(self: &Rc<Self>, grip: Grip) {
        {
            let mut live = self.live.borrow_mut();
            let live = &mut *live;
            let Some(session) = live.session.as_ref().filter(|s| s.reader.is_some()) else {
                return;
            };
            if !live.can_rumble {
                return;
            }
            match live.rumbler.start(|| live::play(&session.node, grip)) {
                Ok(false) => return,
                Ok(true) => {
                    live.rumble_note.clear();
                    let app = Rc::downgrade(self);
                    self.rumble_end
                        .start(TimerMode::SingleShot, live::RUMBLE, move || {
                            if let Some(app) = app.upgrade() {
                                app.live.borrow_mut().rumbler.stop();
                            }
                        });
                }
                Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
                    live.rumble_note = "The grips cannot be tested: this user may read the \
                                        controller but not write to it."
                        .into();
                }
                Err(error) => live.rumble_note = format!("The grips cannot be tested: {error}"),
            }
        }
        self.paint_live();
    }

    /// A made-up state on the page, for the screenshot.
    #[cfg(test)]
    fn preview(&self, state: LiveState) {
        let before = {
            let mut live = self.live.borrow_mut();
            live.can_rumble = true;
            live.problem = String::new();
            live.shown.replace(state)
        };
        self.heard_live(before);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::tests::Temp;
    use crate::real::sample;
    use crate::save::fake::Files;
    use controla_core::{BatteryLevel, Charging, Link};
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
    use slint::platform::{Platform, WindowAdapter};
    use std::sync::Mutex;

    /// Draws into memory: no window is opened.
    struct Headless(Rc<MinimalSoftwareWindow>);

    impl Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
            Ok(self.0.clone())
        }

        fn set_clipboard_text(&self, text: &str, clipboard: slint::platform::Clipboard) {
            if clipboard == slint::platform::Clipboard::DefaultClipboard {
                CLIPBOARD.set(Some(text.into()));
            }
        }

        fn clipboard_text(&self, clipboard: slint::platform::Clipboard) -> Option<String> {
            (clipboard == slint::platform::Clipboard::DefaultClipboard)
                .then(|| CLIPBOARD.with_borrow(Clone::clone))
                .flatten()
        }
    }

    thread_local! {
        /// What the window copied, in place of the desktop's clipboard.
        static CLIPBOARD: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    /// A window drawn into memory, and the app on it.
    fn open(
        size: [u32; 2],
        demo: bool,
        data_home: Option<PathBuf>,
    ) -> (Rc<MinimalSoftwareWindow>, AppWindow, Rc<App>) {
        // Nothing of this system is read: no such folder exists.
        let helper: save::Runner = Arc::new(|_, _| panic!("nothing may be saved here"));
        open_on(size, demo, data_home, Root::new("/nonexistent"), helper)
    }

    fn open_on(
        size: [u32; 2],
        demo: bool,
        data_home: Option<PathBuf>,
        root: Root,
        helper: save::Runner,
    ) -> (Rc<MinimalSoftwareWindow>, AppWindow, Rc<App>) {
        let pc_helper: pc::Runner = Arc::new(|_, _, _| panic!("nothing may be saved here"));
        open_with(size, demo, data_home, root, helper, pc_helper)
    }

    fn open_with(
        size: [u32; 2],
        demo: bool,
        data_home: Option<PathBuf>,
        root: Root,
        helper: save::Runner,
        pc_helper: pc::Runner,
    ) -> (Rc<MinimalSoftwareWindow>, AppWindow, Rc<App>) {
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen.clone()))).unwrap();
        let window = AppWindow::new().unwrap();
        window.set_app_name("Controla-X".into());
        // Pictures show where a movement ends, not how it begins.
        window.global::<Motion>().set_calm(true);
        screen.set_size(slint::PhysicalSize::new(size[0], size[1]));
        window.show().unwrap();
        let places = Places {
            root,
            home: data_home.clone(),
            data_home,
            helper,
            pc_helper,
            stick_helper: Arc::new(|_, _, _| panic!("nothing may be saved here")),
            // Nothing of this system is ever opened.
            listen: Rc::new(|_, _| None),
            start: no_start(),
        };
        open_places(screen, window, demo, places)
    }

    fn open_places(
        screen: Rc<MinimalSoftwareWindow>,
        window: AppWindow,
        demo: bool,
        places: Places,
    ) -> (Rc<MinimalSoftwareWindow>, AppWindow, Rc<App>) {
        let app = App::new(&window, demo, places);
        (screen, window, app)
    }

    /// Nothing is ever started from a test.
    fn no_start() -> Rc<terminal::Start> {
        Rc::new(|program, _, _| panic!("a test may start nothing: {program:?}"))
    }

    /// Writes `<build folder>/shots/<name>.ppm`.
    fn shot(screen: &MinimalSoftwareWindow, name: &str) {
        let size = screen.size();
        let width = size.width as usize;
        let mut pixels = vec![slint::Rgb8Pixel::default(); width * size.height as usize];
        // The first rounds settle the layout and draw the controller.
        for _ in 0..4 {
            slint::platform::update_timers_and_animations();
            screen.request_redraw();
            screen.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, width);
            });
        }
        let mut file = format!("P6\n{} {}\n255\n", size.width, size.height).into_bytes();
        file.extend(pixels.iter().flat_map(|p| [p.r, p.g, p.b]));
        // The build's own folder, also when it is not the usual one.
        let target = option_env!("CARGO_TARGET_DIR").map(PathBuf::from);
        let target =
            target.unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"));
        let shots = target.join("shots");
        std::fs::create_dir_all(&shots).unwrap();
        std::fs::write(shots.join(format!("{name}.ppm")), file).unwrap();
    }

    fn pad(name: &str, kind: Kind) -> Controller {
        Controller {
            name: name.into(),
            model: "Microsoft Xbox Controller".into(),
            kind,
            link: Link::Dongle,
            recognized: true,
            battery_percent: None,
            battery_level: BatteryLevel::Ok,
            charging: Charging::NotReported,
            firmware: "5.23.6.0".into(),
        }
    }

    /// Made-up profiles: some changed buttons, one unknown code.
    fn made_up() -> Stored {
        let mut mapping = sample::mapping();
        mapping[5] = 0x05; // A sends B
        mapping[15] = 0x11; // the left stick press, another unknown code
        mapping[16] = 0x10; // the right stick press, a code nobody knows
        let mut curves = sample::curves();
        curves[13..19].copy_from_slice(&[40, 60, 128, 180, 215, 240]);
        sample::profiles(sample::profile(&mapping, &curves), Some(0))
    }

    #[test]
    fn stored_profiles_reach_the_window_and_the_backup() {
        let temp = Temp::new("app-backup");
        let (_screen, window, app) = open([1180, 900], false, Some(temp.0.clone()));
        let pads = [pad("gip0.0", Kind::Elite2)];
        app.track(&pads);
        app.set_controllers(&pads);
        let lines = || app.models.real_lines.iter().collect::<Vec<_>>();
        assert_eq!(lines(), ["Reading the profiles from the controller..."]);
        assert_eq!(app.models.profiles.row_count(), 0);
        assert!(!window.get_can_read_again());

        // No thread's answer arrives without an event loop.
        app.on_read(1, Stored::Failed("the controller is gone".into()));
        assert_eq!(
            lines(),
            ["Could not read the profiles: the controller is gone"]
        );
        assert!(window.get_can_read_again());

        app.read_again();
        app.on_read(2, made_up());
        let names: Vec<_> = app.models.profiles.iter().collect();
        assert_eq!(names, ["Profile 1", "Profile 2", "Profile 3", "No profile"]);
        assert_eq!(window.get_slot(), 0);
        let a = app.models.right.iter().find(|e| e.id == "A").unwrap();
        assert_eq!((a.value.as_str(), a.changed), ("B", true));
        let lit: Vec<_> = app.models.lights.iter().map(|l| l.on).collect();
        assert_eq!(lit, [true, false, false]);
        assert_eq!(window.get_save_text(), "");

        // Nothing can be chosen where nothing can be saved.
        app.act(|s| s.map_selected("Y"));
        app.choose("Y");
        assert_eq!(window.get_save_text(), "");
        assert_eq!(app.models.keys.row_count(), 0);
        assert!(window.get_view_note().contains("driver version can't save"));

        app.act(|s| s.flip());
        let p1 = app.models.left.iter().find(|e| e.id == "P1").unwrap();
        assert_eq!((p1.value.as_str(), p1.changed), ("A", false));

        app.back_up();
        let note = window.get_backup_note();
        assert!(
            note.starts_with("Backed up and checked: ~/controla-x/backups/"),
            "{note}"
        );
        let folder = temp.0.join("controla-x/backups");
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1);

        app.set_controllers(&[]);
        app.track(&[]);
        assert_eq!(app.models.profiles.row_count(), 0);
    }

    /// A made-up Elite on the cable whose buttons can be changed.
    fn elite(
        temp: &Temp,
        size: [u32; 2],
    ) -> (Rc<MinimalSoftwareWindow>, AppWindow, Rc<App>, Files) {
        let files = Files::new(&temp.0);
        let root = Root::new(&temp.0);
        let home = Some(temp.0.clone());
        let (screen, window, app) = open_on(size, false, home, root.clone(), files.helper());
        window.set_health("Everything works".into());
        let mut pads = [pad("gip0.0", Kind::Elite2)];
        pads[0].link = Link::Usb;
        app.track(&pads);
        app.set_controllers(&pads);
        app.on_read(1, stored::read(&root, "gip0.0"));
        app.act(|s| s.select_slot(0));
        (screen, window, app, files)
    }

    #[test]
    fn choose_save_and_undo() {
        let temp = Temp::new("app-save");
        let (_screen, window, app, files) = elite(&temp, [1180, 900]);
        let value = |part: &str| {
            let left = app.models.left.iter();
            let found = left.chain(app.models.right.iter()).find(|e| e.id == part);
            found.unwrap().value.to_string()
        };
        let pressed = || {
            let keys = app.models.keys.iter().filter(|k| k.pressed);
            keys.map(|k| k.id.to_string()).collect::<Vec<_>>()
        };
        assert_eq!(app.models.keys.row_count(), state::TARGETS.len());
        assert_eq!(window.get_save_text(), "");
        app.act(|s| s.flip());
        assert_eq!((value("P1"), pressed()), ("A".into(), vec!["A".into()]));

        app.choose("None");
        assert_eq!(value("P1"), "Nothing");
        assert_eq!(pressed(), ["None"]);
        assert_eq!(
            window.get_save_text(),
            "Not saved yet: 1 change in Profile 1."
        );
        assert!(window.get_can_save());
        let line = app.models.real_lines.iter().last().unwrap();
        assert_eq!(line, "Not saved yet. On the controller: A");
        // Back to what is stored: nothing left to save.
        app.choose("A");
        assert_eq!(window.get_save_text(), "");
        assert!(!window.get_can_save());
        app.choose("Y");
        app.undo();
        assert_eq!(
            (value("P1"), window.get_save_text().as_str()),
            ("A".into(), "")
        );

        app.choose("Y");
        app.act(|s| s.select_slot(2));
        app.act(|s| s.select_part("B"));
        app.choose("LS");
        let both = "Not saved yet: 1 change in Profile 1, 1 change in Profile 3.";
        assert_eq!(window.get_save_text(), both);

        // The poll and a new read keep them.
        let pads = app.inner.borrow().controllers.clone();
        app.track(&pads);
        app.set_controllers(&pads);
        app.read_again();
        app.on_read(2, stored::read(&app.places.root, "gip0.0"));
        assert_eq!(window.get_save_text(), both);

        // Cancelled: the changes stay.
        let (ticket, job) = app.start_save().unwrap();
        app.show();
        assert!(window.get_save_text().starts_with("Enter your password"));
        assert!(!window.get_can_save() && !window.get_can_read_again());
        assert!(app.start_save().is_none());
        app.choose("A");
        app.undo();
        let cancel: save::Runner = Arc::new(|_, _| save::Ran::Cancelled);
        app.on_saved(ticket, save::perform(&job, &cancel));
        assert_eq!(
            window.get_save_text(),
            format!("Cancelled, nothing was saved. {both}")
        );
        assert_eq!(files.data(0x20)[1], 0x04);

        let (ticket, job) = app.start_save().unwrap();
        app.on_saved(ticket, save::perform(&job, &app.places.helper));
        assert_eq!(window.get_save_text(), "Saved and checked.");
        assert!(!window.get_can_save());
        assert_eq!((files.data(0x20)[1], files.data(0x24)[6]), (0x07, 0x0e));
        assert_eq!(value("B"), "LS");
        app.act(|s| s.select_part("A"));
        assert_eq!(window.get_save_text(), "");
    }

    #[test]
    fn light_vibration_and_trigger_range() {
        let temp = Temp::new("app-looks");
        let (_screen, window, app, files) = elite(&temp, [1180, 900]);
        let rows = || {
            let rows = app.models.sliders.iter();
            rows.map(|r| (r.label.to_string(), r.value))
                .collect::<Vec<_>>()
        };
        assert!(rows().is_empty());
        app.act(|s| s.mode = Mode::Light);
        assert!(window.get_can_change());
        assert_eq!(rows().len(), 8);
        assert_eq!(rows()[0], ("Brightness".into(), 60));
        assert_eq!(window.get_swatch(), -1);

        app.slide(0, 85);
        app.window.unwrap().invoke_pick_color(1);
        assert_eq!(window.get_swatch(), 1);
        let rgb: Vec<_> = rows()[1..4].iter().map(|r| r.1).collect();
        assert_eq!(rgb, [100, 0, 0]);
        // One of the three colors keeps the other two.
        app.slide(3, 20);
        assert_eq!(window.get_swatch(), -1);
        app.slide(4, 70); // the left grip
        app.slide(7, 300); // out of range
        assert_eq!((rows()[4].1, rows()[7].1), (70, 100));
        app.act(|s| s.mode = Mode::Triggers);
        assert_eq!(rows(), [("Both triggers".into(), 0)]);
        app.slide(0, -5);
        assert_eq!(rows()[0].1, 1);
        app.slide(5, 50); // there is no such slider
        assert_eq!(
            window.get_save_text(),
            "Not saved yet: 5 changes in Profile 1."
        );

        let mut expected = files.data(0x20);
        expected[29] = 70;
        expected[31] = 0;
        expected[30] = 100;
        for at in [32, 34, 38, 40] {
            expected[at] = 3;
        }
        expected[44] = 85;
        expected[46..49].copy_from_slice(&[0xff, 0, 0x33]);
        let (ticket, job) = app.start_save().unwrap();
        app.on_saved(ticket, save::perform(&job, &app.places.helper));
        assert_eq!(window.get_save_text(), "Saved and checked.");
        assert_eq!(files.data(0x20), expected);
        assert!(!window.get_can_save());

        // What is not understood gets no slider and cannot be changed.
        app.act(|s| s.select_slot(1));
        let mut odd = files.data(0x22);
        (odd[34], odd[45]) = (9, 1);
        controla_core::write::Pages::write(&mut Files(files.0.clone()), 0x22, &odd).unwrap();
        app.read_again();
        app.on_read(3, stored::read(&app.places.root, "gip0.0"));
        assert!(rows().is_empty());
        assert!(window.get_view_note().contains("does not understand"));
        app.act(|s| s.mode = Mode::Light);
        let labels: Vec<_> = rows().into_iter().map(|r| r.0).collect();
        assert_eq!(labels[..2], ["Brightness", "Left grip"]);
        app.window.unwrap().invoke_pick_color(1);
        assert_eq!(window.get_save_text(), "");
    }

    #[test]
    fn a_backup_comes_back_through_a_normal_save() {
        let temp = Temp::new("app-restore");
        let (_screen, window, app, files) = elite(&temp, [1180, 900]);
        let rows = || app.models.backups.iter().collect::<Vec<_>>();
        app.list_backups();
        assert!(rows().is_empty());
        assert_eq!(window.get_backup_note(), "There is no backup yet.");

        // Two profiles change, each save after a backup of its own.
        let first: Vec<_> = (0x20..=0x2b).map(|p| files.data(p)).collect();
        let save = || {
            let (ticket, job) = app.start_save().unwrap();
            app.on_saved(ticket, save::perform(&job, &app.places.helper));
            assert_eq!(window.get_save_text(), "Saved and checked.");
        };
        app.act(|s| s.selected = "A");
        app.choose("Y");
        app.act(|s| s.mode = Mode::Light);
        app.slide(4, 70);
        app.act(|s| s.select_slot(1));
        app.window.unwrap().invoke_pick_color(1);
        save();
        let writes = |files: &Files| (0x20..=0x2b).map(|p| files.data(p)).collect::<Vec<_>>();
        assert_ne!(writes(&files), first);

        app.list_backups();
        assert_eq!(rows().len(), 1);
        assert!(rows()[0].ends_with("(3 settings differ)"), "{:?}", rows());
        app.list_backups();
        assert!(rows().is_empty());
        app.list_backups();
        app.slide(0, 5); // an unsaved change, which the backup replaces
        let before = writes(&files);
        app.restore(0);
        assert!(rows().is_empty());
        assert!(window
            .get_backup_note()
            .starts_with("The backup is loaded. Look"));
        assert_eq!(
            window.get_save_text(),
            "Not saved yet: 2 changes in Profile 1, 1 change in Profile 2."
        );
        assert_eq!(writes(&files), before);
        save();
        assert_eq!(writes(&files), first);

        // The same backup again has nothing left to do.
        app.list_backups();
        assert_eq!(rows().len(), 2);
        assert!(
            rows()[1].ends_with("(same as the controller)"),
            "{:?}",
            rows()
        );
        app.restore(1);
        assert_eq!(window.get_save_text(), "");
        assert!(window
            .get_backup_note()
            .contains("already holds everything"));
        app.restore(1); // the list is closed

        // Without the helper nothing is loaded that cannot be saved.
        app.list_backups();
        std::fs::remove_file(temp.0.join(controla_core::write::HELPER)).unwrap();
        app.restore(0);
        assert_eq!(window.get_save_text(), "");
        assert!(window.get_backup_note().contains("Viewing only"));
    }

    /// A real click on each slider has to move the one it is drawn as.
    fn click_down(width: u32, x: f32, rows: std::ops::Range<i32>) {
        let temp = Temp::new(&format!("app-click-{width}"));
        let (screen, _window, app, _files) = elite(&temp, [width, 1700]);
        app.act(|s| s.mode = Mode::Light);
        let values = || {
            app.models
                .sliders
                .iter()
                .map(|r| r.value)
                .collect::<Vec<_>>()
        };
        let labels: Vec<_> = app
            .models
            .sliders
            .iter()
            .map(|r| r.label.to_string())
            .collect();
        let mut names = Vec::new();
        for y in rows.step_by(17) {
            shot(&screen, "click");
            let before = values();
            let position = slint::LogicalPosition::new(x, y as f32);
            let button = slint::platform::PointerEventButton::Left;
            for event in [
                slint::platform::WindowEvent::PointerMoved { position },
                slint::platform::WindowEvent::PointerPressed { position, button },
                slint::platform::WindowEvent::PointerReleased { position, button },
            ] {
                screen.dispatch_event(event);
            }
            let now = values();
            let changed = |i: &usize| before[*i] != now[*i];
            // A click on a color changes more than one.
            if let [i] = (0..now.len()).filter(changed).collect::<Vec<_>>()[..] {
                names.push(labels[i].clone());
            }
            app.undo();
        }
        names.dedup();
        assert_eq!(names, labels, "{width} wide");
    }

    #[test]
    fn a_click_moves_the_slider_under_it() {
        click_down(1230, 1060.0, 170..800);
    }

    #[test]
    fn a_click_moves_the_slider_in_a_narrow_window() {
        click_down(720, 400.0, 1050..1600);
    }

    #[test]
    fn a_save_whose_controller_left_is_dropped() {
        let temp = Temp::new("app-save-left");
        let (_screen, window, app, _files) = elite(&temp, [1180, 900]);
        app.choose("Y");
        let (ticket, job) = app.start_save().unwrap();
        app.track(&[]);
        app.set_controllers(&[]);
        app.on_saved(ticket, save::perform(&job, &app.places.helper));
        assert_eq!(window.get_save_text(), "");
        assert!(app.inner.borrow_mut().reads.start().is_none());
    }

    #[test]
    fn the_window_follows_the_profile_button() {
        let temp = Temp::new("app-follow");
        let (_screen, window, app, _files) = elite(&temp, [1180, 900]);
        let used = |slot| {
            let (from, _) = app.inner.borrow().reads.askable("gip0.0").unwrap();
            app.asking.set(true);
            app.on_profile(&from, slot);
            assert!(!app.asking.get());
        };
        // Nothing marked: no profile, no light, nothing to choose.
        let none = || {
            assert_eq!((window.get_slot(), window.get_in_use()), (3, 3));
            assert_eq!(window.get_use_hint(), "");
            assert!(app.models.lights.iter().all(|l| !l.on));
            assert!(app.models.right.iter().all(|e| e.value.is_empty()));
            assert_eq!(app.models.keys.row_count(), 0);
            app.choose("Y");
            let line = app.models.real_lines.iter().next().unwrap();
            assert!(line.contains("its own default settings"), "{line}");
        };
        app.act(|s| s.select_slot(1));
        assert!(window
            .get_use_hint()
            .contains("using no profile. To use Profile 2"));
        app.act(|s| s.select_slot(3));
        none();
        used(Ok(Some(2)));
        assert_eq!((window.get_slot(), window.get_in_use()), (2, 2));
        assert_eq!(window.get_use_hint(), "");
        // Looking at another one is fine, and stays so.
        app.choose("Y");
        app.act(|s| s.select_slot(0));
        used(Ok(Some(2)));
        assert_eq!((window.get_slot(), window.get_in_use()), (0, 2));
        let hint = window.get_use_hint();
        assert!(hint.contains("using Profile 3. To use Profile 1") && hint.contains("light 1"));
        app.act(|s| s.select_slot(3));
        assert!(window
            .get_use_hint()
            .contains("until no profile light is on"));
        app.act(|s| s.select_slot(0));
        used(Err("no answer".into()));
        assert_eq!(window.get_in_use(), 2);
        used(Ok(Some(1)));
        assert_eq!(window.get_slot(), 1);
        // The change made in profile 3 is still there.
        assert_eq!(
            window.get_save_text(),
            "Not saved yet: 1 change in Profile 3."
        );
        // The round of the profile button ends without a profile.
        used(Ok(None));
        none();
        // Nobody asks during a save.
        app.start_save().unwrap();
        assert!(app.inner.borrow().reads.askable("gip0.0").is_none());
    }

    #[test]
    fn over_the_cable_and_wireless() {
        let temp = Temp::new("app-save-link");
        let (_screen, window, app, _files) = elite(&temp, [1180, 900]);
        for (link, free) in [
            (Link::Unknown, false),
            (Link::Dongle, true),
            (Link::Usb, true),
        ] {
            let mut pads = [pad("gip0.0", Kind::Elite2)];
            pads[0].link = link;
            app.set_controllers(&pads);
            assert_eq!(app.models.keys.row_count() > 0, free, "{link:?}");
            app.choose("Y");
            assert_eq!(window.get_can_save(), free, "{link:?}");
            app.undo();
        }
    }

    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_saving() {
        let temp = Temp::new("app-save-shots");
        let (screen, _window, app, _files) = elite(&temp, [1230, 1390]);
        app.act(|s| s.flip());
        shot(&screen, "save-choose");
        let (from, _) = app.inner.borrow().reads.askable("gip0.0").unwrap();
        app.on_profile(&from, Ok(Some(1)));
        shot(&screen, "follow-in-use");
        app.act(|s| s.select_slot(2));
        screen.set_size(slint::PhysicalSize::new(620, 1400));
        shot(&screen, "follow-other-narrow");
        app.on_profile(&from, Ok(None));
        shot(&screen, "no-profile-narrow");
        screen.set_size(slint::PhysicalSize::new(1230, 1390));
        shot(&screen, "no-profile");
        app.act(|s| s.select_slot(0));
        screen.set_size(slint::PhysicalSize::new(1230, 1390));
        app.choose("None");
        shot(&screen, "save-changed");
        app.slide(0, 85);
        app.act(|s| s.mode = Mode::Light);
        app.slide(4, 70);
        app.window.unwrap().invoke_pick_color(2);
        shot(&screen, "looks-light");
        app.act(|s| s.mode = Mode::Triggers);
        app.slide(0, 45);
        shot(&screen, "looks-triggers");
        app.act(|s| s.mode = Mode::Light);
        screen.set_size(slint::PhysicalSize::new(620, 1700));
        shot(&screen, "looks-light-narrow");
        screen.set_size(slint::PhysicalSize::new(1230, 1700));
        shot(&screen, "looks-light-tall");
        screen.set_size(slint::PhysicalSize::new(1230, 1390));
        app.act(|s| s.mode = Mode::Buttons);
        let (ticket, job) = app.start_save().unwrap();
        app.show();
        shot(&screen, "save-password");
        let damaged: save::Runner = Arc::new(|_, _| {
            let why = "the controller did not answer in time".into();
            save::Ran::Failed(controla_core::write::Failure::Damaged(why))
        });
        app.on_saved(ticket, save::perform(&job, &damaged));
        screen.set_size(slint::PhysicalSize::new(620, 1400));
        shot(&screen, "save-failed-narrow");
        screen.set_size(slint::PhysicalSize::new(1230, 1390));
        let (ticket, job) = app.start_save().unwrap();
        app.on_saved(ticket, save::perform(&job, &app.places.helper));
        shot(&screen, "save-done");
        app.list_backups();
        shot(&screen, "restore-list");
        screen.set_size(slint::PhysicalSize::new(620, 1400));
        shot(&screen, "restore-list-narrow");
        app.restore(0);
        shot(&screen, "restore-loaded-narrow");
    }

    /// The kernel log of a quiet system.
    struct QuietLog;

    impl controla_core::Commands for QuietLog {
        fn lines(&self, _: &str, _: &[&str], each: &mut dyn FnMut(&str)) -> bool {
            each("usb 1-2: new device");
            true
        }
    }

    /// A made-up Arch system with a dongle: `packages` are installed,
    /// `modules` loaded with their version.
    fn driver_system(dir: &Path, packages: &[&str], modules: &[(&str, &str)]) -> Root {
        let write = |p: &str, data: &[u8]| {
            let path = dir.join(p);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, data).unwrap();
        };
        let release = "7.0.0-test";
        write("proc/sys/kernel/osrelease", release.as_bytes());
        // Without modules no xone is built, loaded or bound either.
        let xone = !modules.is_empty();
        let loaded: &[u8] = if xone {
            b"xone_gip 1 1 xone_dongle, Live 0x0\nxone_dongle 1 0 - Live 0x0\n"
        } else {
            b""
        };
        write("proc/modules", loaded);
        if xone {
            write(
                &format!("usr/lib/modules/{release}/updates/dkms/xone_gip.ko.zst"),
                b"",
            );
        }
        std::fs::create_dir_all(dir.join(format!("usr/lib/modules/{release}/build"))).unwrap();
        write("sys/bus/usb/devices/1-2/idVendor", b"045e");
        write("sys/bus/usb/devices/1-2/idProduct", b"02fe");
        std::fs::create_dir_all(dir.join("sys/bus/usb/devices/1-2:1.0")).unwrap();
        if xone {
            std::os::unix::fs::symlink(
                "../../../drivers/xone-dongle",
                dir.join("sys/bus/usb/devices/1-2:1.0/driver"),
            )
            .unwrap();
        }
        write("usr/lib/firmware/xone_dongle_02fe.bin", b"");
        write("sys/firmware/efi/efivars/SecureBoot-0000", &[6, 0, 0, 0, 0]);
        write("etc/os-release", b"ID=arch\n");
        for package in packages {
            std::fs::create_dir_all(dir.join("var/lib/pacman/local").join(package)).unwrap();
        }
        for (module, version) in modules {
            write(&format!("sys/module/{module}/version"), version.as_bytes());
        }
        for file in [
            "controla-x-xone-dkms-0.6.2.cx1-1",
            "controla-x-xpadneo-dkms-0.10.6.cx1-1",
            "controla-x-xpadneo-rules-0.10.6.cx1-1",
        ] {
            write(
                &format!("usr/share/controla-x/drivers/{file}-any.pkg.tar.zst"),
                b"",
            );
        }
        Root::new(dir)
    }

    /// The health list with the driver line, from the real checks.
    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_driver_line() {
        let base = [
            "xpadneo-0.10.5-2",
            "xone-dongle-firmware-2.0.0-1",
            "dkms-3.4.5-1",
        ];
        let ours = [
            "controla-x-xone-dkms-0.6.2.cx1-1",
            "controla-x-xpadneo-dkms-0.10.6.cx1-1",
        ];
        type System<'a> = (&'a str, Vec<&'a str>, &'a [(&'a str, &'a str)]);
        let systems: [System; 4] = [
            ("health-driver-not-installed", base.to_vec(), &[]),
            (
                "health-driver-other",
                [&base[..], &["xone-dkms-0.6.0-1"]].concat(),
                &[("xone_gip", "0.6.0")],
            ),
            (
                "health-driver-restart",
                [&base[..], &ours[..]].concat(),
                &[("xone_gip", "0.6.0")],
            ),
            (
                "health-driver-ours",
                [&base[..], &ours[..]].concat(),
                &[("xone_gip", "0.6.2.cx1")],
            ),
        ];
        let (screen, window, app) = open([1180, 860], false, None);
        for (name, packages, modules) in systems {
            let temp = Temp::new(name);
            let root = driver_system(&temp.0, &packages, modules);
            let checks = controla_core::doctor(&root, &QuietLog);
            app.show_checks(&checks);
            window.set_health_page(true);
            shot(&screen, name);
        }
    }

    const BASE: [&str; 3] = [
        "xpadneo-0.10.5-2",
        "xone-dongle-firmware-2.0.0-1",
        "dkms-3.4.5-1",
    ];
    const OURS: [&str; 2] = [
        "controla-x-xone-dkms-0.6.2.cx1-1",
        "controla-x-xpadneo-dkms-0.10.6.cx1-1",
    ];

    /// The systems the first screen is made for, by name.
    fn first_system(dir: &Path, name: &str) -> Root {
        fn with<'a>(extra: &[&'a str]) -> Vec<&'a str> {
            [&BASE[..], extra].concat()
        }
        let root = match name {
            "first-install" => driver_system(dir, &BASE, &[]),
            "first-other-driver" => {
                driver_system(dir, &with(&["xone-dkms-0.6.0-1"]), &[("xone_gip", "0.6.0")])
            }
            // Headers, Microsoft's firmware by hand, the rules and another
            // driver: the longest command.
            "first-install-firmware" => {
                let root = driver_system(
                    dir,
                    &["dkms-3.4.5-1", "xone-dkms-0.6.0-1"],
                    &[("xone_gip", "0.6.0")],
                );
                std::fs::remove_dir(dir.join("usr/lib/modules/7.0.0-test/build")).unwrap();
                std::fs::write(dir.join("usr/lib/modules/7.0.0-test/pkgbase"), "linux\n").unwrap();
                root
            }
            "first-repair" => driver_system(dir, &with(&OURS), &[]),
            "first-restart" => driver_system(dir, &with(&OURS), &[("xone_gip", "0.6.0")]),
            "healthy" => driver_system(dir, &with(&OURS), &[("xone_gip", "0.6.2.cx1")]),
            _ => unreachable!("{name}"),
        };
        // Both of ours built, where they are installed.
        if ["first-restart", "healthy"].contains(&name) {
            let dkms = dir.join("usr/lib/modules/7.0.0-test/updates/dkms");
            std::fs::write(dkms.join("hid_xpadneo.ko.zst"), "").unwrap();
        }
        root
    }

    fn first_checks(name: &str) -> Vec<Check> {
        let temp = Temp::new(name);
        controla_core::doctor(&first_system(&temp.0, name), &QuietLog)
    }

    #[test]
    fn the_first_screen_for_each_system() {
        let (_screen, window, app) = open([1180, 860], false, None);
        for (name, setup) in [
            ("first-install", "install"),
            ("first-other-driver", "install"),
            ("first-install-firmware", "install"),
            ("first-repair", "repair"),
            ("first-restart", "restart"),
            ("healthy", ""),
        ] {
            let checks = first_checks(name);
            app.show_checks(&checks);
            let first = window.get_first();
            assert_eq!(first.setup, setup, "{name}");
            let driver = checks.iter().find(|c| c.id == "driver").unwrap();
            if setup == "restart" {
                assert_eq!(first.text, driver.reason);
                assert_eq!(first.command, "");
            } else if !setup.is_empty() {
                assert_eq!(first.command.as_str(), driver.fix.as_deref().unwrap());
            }
            // With a controller listed: none, and back without it.
            let pads = [pad("gip0.0", Kind::Standard)];
            app.set_controllers(&pads);
            assert_eq!(window.get_first().setup, "", "{name}");
            app.set_controllers(&[]);
            assert_eq!(window.get_first().setup, setup, "{name}");
        }
        let longest = first_checks("first-install-firmware");
        let command = longest[1].fix.as_deref().unwrap();
        assert!(
            command.starts_with(
                "sudo pacman -S --needed linux-headers && sudo pacman -S --needed base-devel git"
            ),
            "{command}"
        );
        assert!(
            command.ends_with("controla-x-xpadneo-rules-*.pkg.tar.zst"),
            "{command}"
        );
    }

    #[test]
    fn the_demo_never_shows_the_first_screen() {
        let (_screen, window, app) = open([1180, 860], true, None);
        app.show_checks(&first_checks("first-install"));
        assert_eq!(window.get_first().setup, "");
        assert!(!app.may_recheck());
    }

    #[test]
    fn escape_goes_back_from_the_details() {
        let (screen, window, app) = open([1180, 860], false, None);
        app.show_checks(&first_checks("first-restart"));
        let key = |k: slint::platform::Key| {
            let text: slint::SharedString = k.into();
            screen.dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
            screen.dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
        };
        // Backwards, "Details" is the first stop. It goes with its page.
        key(slint::platform::Key::Backtab);
        key(slint::platform::Key::Return);
        assert!(window.get_health_page());
        shot(&screen, "first-details");
        key(slint::platform::Key::Escape);
        assert!(!window.get_health_page());
    }

    #[test]
    fn copy_gives_exactly_the_command() {
        let (screen, window, app) = open([1180, 860], false, None);
        let checks = first_checks("first-install-firmware");
        app.show_checks(&checks);
        shot(&screen, "first-copy");
        CLIPBOARD.set(None);
        let (x, y) = COPY_AT;
        click(&screen, x, y);
        let command = checks[1].fix.clone();
        assert_eq!(CLIPBOARD.with_borrow(Clone::clone), command);
        // Nothing to open here: no terminal, so no button and no start.
        assert!(!window.get_can_open_terminal());
        window.invoke_open_terminal();
        assert_eq!(window.get_terminal_note(), TERMINAL_FAILED);
        // A check with the same answer keeps the note.
        app.show_checks(&checks);
        assert_eq!(window.get_terminal_note(), TERMINAL_FAILED);
    }

    /// Where "Copy command" is in the picture `first-copy`.
    const COPY_AT: (f32, f32) = (298.0, 501.0);

    #[test]
    fn open_in_terminal_starts_the_opener_with_the_command() {
        let temp = Temp::new("first-terminal");
        let root = first_system(&temp.0, "first-install");
        std::fs::create_dir_all(temp.0.join("usr/bin")).unwrap();
        std::fs::write(temp.0.join(terminal::OPENER), "").unwrap();
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen.clone()))).unwrap();
        let window = AppWindow::new().unwrap();
        screen.set_size(slint::PhysicalSize::new(1180, 860));
        window.show().unwrap();
        type Started = Rc<RefCell<Vec<(PathBuf, Vec<std::ffi::OsString>)>>>;
        let started: Started = Rc::default();
        type Failed = Rc<RefCell<Option<Box<dyn FnOnce() + Send>>>>;
        let failed: Failed = Rc::default();
        let (seen, later) = (started.clone(), failed.clone());
        // Records what would be started; nothing runs.
        let start: Rc<terminal::Start> = Rc::new(move |program, args, on_fail| {
            seen.borrow_mut()
                .push((program.to_path_buf(), args.to_vec()));
            *later.borrow_mut() = Some(on_fail);
            Ok(())
        });
        let places = Places {
            root: root.clone(),
            data_home: None,
            home: None,
            helper: Arc::new(|_, _| panic!("nothing may be saved here")),
            pc_helper: Arc::new(|_, _, _| panic!("nothing may be saved here")),
            stick_helper: Arc::new(|_, _, _| panic!("nothing may be saved here")),
            listen: Rc::new(|_, _| None),
            start,
        };
        let (_screen, window, app) = open_places(screen, window, false, places);
        assert!(window.get_can_open_terminal());
        let checks = controla_core::doctor(&root, &QuietLog);
        app.show_checks(&checks);
        window.invoke_open_terminal();
        let command = checks[1].fix.clone().unwrap();
        {
            let started = started.borrow();
            assert_eq!(started.len(), 1);
            assert_eq!(started[0].0, temp.0.join(terminal::OPENER));
            assert_eq!(started[0].1, terminal::args(&command));
        }
        assert_eq!(window.get_terminal_note(), "");
        assert!(failed.borrow().is_some());
        // "Look around first": this program again, with --demo (recorded
        // only, as everything here).
        window.invoke_look_around();
        let started = started.borrow();
        assert_eq!(started.len(), 2);
        assert_eq!(started[1].0, std::env::current_exe().unwrap());
        assert_eq!(started[1].1, ["--demo"]);
    }

    #[test]
    fn rechecks_only_while_shown_and_pacman_rests() {
        let temp = Temp::new("first-recheck");
        let root = first_system(&temp.0, "first-install");
        let files = Files::new(&temp.0);
        let (_screen, _window, app) = open_on([1180, 860], false, None, root, files.helper());
        // The window has not said yet that it draws: shown.
        assert!(app.may_recheck());
        assert!(app.may_recheck());
        // Now it does: a frame since the last ask, or hidden.
        app.screen_frame();
        assert!(app.may_recheck());
        assert!(!app.may_recheck(), "no frame came");
        app.screen_frame();
        assert!(app.may_recheck());
        // pacman works: its lock file is there.
        std::fs::write(temp.0.join("var/lib/pacman/db.lck"), "").unwrap();
        app.screen_frame();
        assert!(!app.may_recheck());
        std::fs::remove_file(temp.0.join("var/lib/pacman/db.lck")).unwrap();
        app.screen_frame();
        assert!(app.may_recheck());
    }

    #[test]
    fn rechecks_only_after_a_change() {
        let temp = Temp::new("first-changes");
        let root = first_system(&temp.0, "first-install");
        let files = Files::new(&temp.0);
        let (_screen, _window, app) = open_on([1180, 860], false, None, root, files.helper());
        let modules = temp.0.join("usr/lib/modules/7.0.0-test");
        let dkms = modules.join("updates/dkms");
        let pacman = temp.0.join("var/lib/pacman/local");
        let mut time = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let mut touch = |dir: &Path| {
            time += Duration::from_secs(1);
            std::fs::File::open(dir)
                .unwrap()
                .set_modified(time)
                .unwrap();
        };
        // No check yet: one is due.
        assert!(app.may_recheck());
        app.check_started();
        assert!(!app.may_recheck(), "nothing changed");
        assert!(!app.may_recheck());
        for dir in [&pacman, &modules] {
            touch(dir);
            assert!(app.may_recheck(), "{dir:?}");
            app.check_started();
            assert!(!app.may_recheck(), "{dir:?}");
        }
        // DKMS makes its folder: missing to there counts too.
        assert!(!dkms.exists());
        std::fs::create_dir_all(modules.join("updates")).unwrap();
        touch(&modules);
        app.check_started();
        // Only inside `updates`: the kernel's folder keeps its time.
        std::fs::create_dir(&dkms).unwrap();
        assert!(app.may_recheck(), "missing, then made");
        app.check_started();
        assert!(!app.may_recheck());
        touch(&dkms);
        assert!(app.may_recheck());
        app.check_started();
        assert!(!app.may_recheck());
        // A change during a check: the next tick checks again.
        app.check_started();
        touch(&pacman);
        assert!(app.may_recheck());
        // A change under pacman's lock waits for the lock to go.
        app.check_started();
        let lock = temp.0.join("var/lib/pacman/db.lck");
        std::fs::write(&lock, "").unwrap();
        touch(&pacman);
        assert!(!app.may_recheck());
        assert!(!app.may_recheck());
        std::fs::remove_file(&lock).unwrap();
        assert!(app.may_recheck(), "after the lock");
        app.check_started();
        assert!(!app.may_recheck());
    }

    /// The first screen in each state, wide and in the smallest window, and
    /// the health page with its Copy buttons.
    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_first_screen() {
        let (screen, window, app) = open([1180, 860], false, None);
        window.set_can_open_terminal(true);
        for name in [
            "first-install",
            "first-install-firmware",
            "first-other-driver",
            "first-repair",
            "first-restart",
        ] {
            app.show_checks(&first_checks(name));
            for (size, suffix) in [([1180, 860], ""), ([760, 600], "-small")] {
                screen.set_size(slint::PhysicalSize::new(size[0], size[1]));
                shot(&screen, &format!("{name}{suffix}"));
            }
        }
        // Keyboard focus on the last button, below the fold.
        app.show_checks(&first_checks("first-install-firmware"));
        window.set_terminal_note(TERMINAL_FAILED.into());
        screen.set_size(slint::PhysicalSize::new(760, 600));
        for _ in 0..40 {
            let text = slint::SharedString::from(slint::platform::Key::Tab);
            screen.dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
            screen.dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
            shot(&screen, "first-focus-step");
        }
        shot(&screen, "first-focus-small");
        window.set_terminal_note("".into());
        // The health page, with Copy at each command.
        app.show_checks(&first_checks("first-install-firmware"));
        window.set_health_page(true);
        for (size, suffix) in [([1180, 860], ""), ([760, 600], "-small")] {
            screen.set_size(slint::PhysicalSize::new(size[0], size[1]));
            shot(&screen, &format!("health-copy{suffix}"));
        }
    }

    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_night_look() {
        let temp = Temp::new("app-night");
        let (screen, _window, app, _files) = elite(&temp, [1180, 860]);
        shot(&screen, "night-front");
        app.act(|s| s.flip());
        shot(&screen, "night-back");
        app.window.unwrap().global::<Motion>().set_calm(false);
        app.act(|s| s.flip());
        (0..11).for_each(|_| app.pass(FRAME));
        shot(&screen, "night-turn");
        app.window.unwrap().global::<Motion>().set_calm(true);
        app.act(|s| s.flip());
        shot(&screen, "night-back");
        app.lean([0.9, -0.7]);
        app.window.unwrap().global::<Motion>().set_calm(false);
        app.lean([0.9, -0.7]);
        (0..200).for_each(|_| app.pass(FRAME));
        app.choose("X");
        shot(&screen, "night-changed");
        // Once the line is open.
        std::thread::sleep(Duration::from_millis(260));
        shot(&screen, "night-changed");
        app.window.unwrap().global::<Motion>().set_calm(true);
        app.act(|s| s.select_slot(3));
        shot(&screen, "night-none");
        app.act(|s| s.select_slot(1));
        app.back_up();
        app.list_backups();
        shot(&screen, "night-backups");
        screen.set_size(slint::PhysicalSize::new(760, 600));
        app.act(|_| ());
        shot(&screen, "night-small");
        app.list_backups();
        app.restore(0);
        app.act(|s| s.select_part("LT"));
        screen.set_size(slint::PhysicalSize::new(1230, 1390));
        shot(&screen, "night-tall");
        screen.set_size(slint::PhysicalSize::new(2560, 1400));
        shot(&screen, "night-wide");
        screen.set_size(slint::PhysicalSize::new(1180, 860));
        app.undo();
        app.act(|s| s.select_slot(0));
        app.act(|s| s.select_part("RS"));
        app.window.unwrap().invoke_pick_color(0);
        shot(&screen, "night-white");
        let long = "Saving failed: the controller did not answer in time. Some settings may have \
                    changed. Click Read again. The backup is named on the Buttons page.";
        app.window.unwrap().set_save_text(long.into());
        app.window.unwrap().set_backup_note("Backup from before the save: ~/.local/share/controla-x/backups/2026-01-01-000000-UTC.json".into());
        app.window.unwrap().set_health("2 things to fix".into());
        app.window.unwrap().set_healthy(false);
        shot(&screen, "night-long");
        for name in ["night-focus-head", "night-focus-list", "night-focus-foot"] {
            for _ in 0..9 {
                let text = slint::SharedString::from(slint::platform::Key::Tab);
                screen.dispatch_event(slint::platform::WindowEvent::KeyPressed { text });
            }
            shot(&screen, name);
        }
    }

    fn click(screen: &MinimalSoftwareWindow, x: f32, y: f32) {
        // As the window tells the app.
        if let Some(app) = LIVE.with_borrow(Weak::upgrade) {
            app.touched();
        }
        let position = slint::LogicalPosition::new(x, y);
        let button = slint::platform::PointerEventButton::Left;
        for event in [
            slint::platform::WindowEvent::PointerMoved { position },
            slint::platform::WindowEvent::PointerPressed { position, button },
            slint::platform::WindowEvent::PointerReleased { position, button },
        ] {
            screen.dispatch_event(event);
        }
    }

    /// A second click on the open line of the list closes it, a third opens it.
    #[test]
    fn a_line_of_the_list_opens_and_closes() {
        let temp = Temp::new("app-fold");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        shot(&screen, "fold-0");
        let selected = || app.inner.borrow().state.selected;
        for (i, closed) in [false, true, false, true].into_iter().enumerate() {
            click(&screen, 960.0, 486.0);
            std::thread::sleep(Duration::from_millis(260));
            shot(&screen, &format!("fold-{}", i + 1));
            assert_eq!((selected(), window.get_folded()), ("B", closed));
        }
        // Another one, from anywhere, is open again.
        app.act(|s| s.select_part("P2"));
        shot(&screen, "fold-5");
        assert!(!window.get_folded());
    }

    /// Clicks go to what is seen, however the controller is held.
    #[test]
    fn clicks_on_the_leaning_controller() {
        let temp = Temp::new("app-lean");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        shot(&screen, "lean");
        window.global::<Motion>().set_calm(false);
        let rest = || {
            let steps = (0..400).take_while(|_| app.stand.borrow_mut().step(0.016));
            assert!(steps.count() < 400, "it never rests");
            for _ in 0..2000 {
                app.pass(FRAME);
                if !app.frames.running() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            panic!("it never stops");
        };
        let picture = |x: f32, y: f32| {
            // As app.slint places it.
            let room = 1180.0 - 1180.0 * 0.373;
            let zoom = window.get_stage_zoom();
            let [w, h] = [window.get_picture_width(), window.get_picture_height()];
            let left = 0.5 * room - w * zoom / 2.0;
            let top = (40.0 + (860.0 - h * zoom) / 2.0 - 36.0).max(60.0);
            [left + x * zoom, top + y * zoom]
        };
        for (part, back) in [("B", false), ("LS", false), ("P4", true), ("P1", true)] {
            if app.inner.borrow().state.shows_back() != back {
                app.act(|s| s.flip());
                assert!(app.stand.borrow().turning() && window.get_turning());
                assert_eq!(app.hit(600.0, 460.0), None);
            }
            rest();
            for lean in [[-0.4, -1.0], [0.4, 1.0], [0.0, 0.0]] {
                app.let_go();
                app.act(|s| s.select_part(if back { "P3" } else { "Menu" }));
                app.lean(lean);
                rest();
                // Held at an angle it rests too: nothing is drawn for nothing.
                assert!(!app.stand.borrow_mut().step(0.016) && !app.frames.running());
                // It followed the pointer; the first click makes it stay.
                assert_eq!(app.stand.borrow().turning(), lean[0] != 0.0);
                assert!(app.hold());
                rest();
                let marks: Vec<_> = app.models.stage_parts.iter().collect();
                let mark = marks.iter().find(|m| m.name == part).unwrap();
                let [x, y] = picture(mark.label_x, mark.label_y);
                click(&screen, x, y);
                assert_eq!(app.inner.borrow().state.selected, part, "{lean:?}");
            }
        }
        // The pointer leaves: it comes back to rest, and then nothing runs.
        app.let_go();
        rest();
        assert_eq!(app.stand.borrow().pose().pitch, 0.0);
        assert!(!app.frames.running());
    }

    /// With motion switched off the other side is there at once.
    #[test]
    fn without_motion_nothing_turns() {
        let temp = Temp::new("app-calm");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        window.global::<Motion>().set_calm(true);
        for _ in 0..2 {
            app.act(|s| s.flip());
            shot(&screen, "calm");
            let back = app.inner.borrow().state.shows_back();
            assert_eq!(app.stand.borrow().pose().back(), back);
            assert!(!window.get_turning() && !app.frames.running());
            assert!(app.stand.borrow_mut().rests());
        }
    }

    /// The entrance is played once. Later the list is there at once.
    #[test]
    fn the_list_never_makes_one_wait() {
        let temp = Temp::new("app-wait");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        // In a test build the large photo takes seconds, not milliseconds.
        app.stand.borrow_mut().ahead = true;
        app.stand.borrow_mut().drawn = None;
        app.draw_stand();
        assert!(app.stand.borrow().body().unwrap().close.is_some());
        app.ready.stop();
        window.global::<Motion>().set_calm(false);
        let list = |wait: u64| {
            let end = Instant::now() + Duration::from_millis(wait);
            let mut pixels = vec![slint::Rgb8Pixel::default(); 1180 * 860];
            loop {
                slint::platform::update_timers_and_animations();
                screen.request_redraw();
                screen.draw_if_needed(|r| {
                    r.render(&mut pixels, 1180);
                });
                if Instant::now() >= end {
                    break;
                }
            }
            let rows = pixels.chunks(1180).skip(260);
            rows.flat_map(|row| row[745..1150].to_vec())
                .collect::<Vec<_>>()
        };
        list(1000);
        assert!(window.global::<Motion>().get_entered());
        let changes: [fn(&mut State); 4] = [
            |s| s.flip(),
            |s| s.select_slot(1),
            |s| s.flip(),
            |s| s.select_slot(0),
        ];
        for (i, change) in changes.into_iter().enumerate() {
            app.act(change);
            let soon = list(260);
            assert!(soon == list(500), "change {i}");
            assert!(soon.iter().any(|p| p.r > 200), "no list after change {i}");
        }
    }

    /// `SIZE=1230x1390 cargo test --release -p controla-app speed_of_the_night -- --ignored --nocapture`
    #[test]
    #[ignore = "measures"]
    fn speed_of_the_night_look() {
        let size = std::env::var("SIZE").unwrap_or("1180x860".into());
        let (width, height) = size.split_once('x').unwrap();
        let (width, height): (u32, u32) = (width.parse().unwrap(), height.parse().unwrap());
        let (screen, window, app) = open([width, height], true, None);
        window.global::<Motion>().set_calm(false);
        let mut pixels = vec![slint::Rgb8Pixel::default(); (width * height) as usize];
        let mut frames = |what: &str, count: usize, each: &dyn Fn(usize)| {
            let mut times = Vec::new();
            for i in 0..count {
                let start = Instant::now();
                each(i);
                if app.frames.running() {
                    app.pass(FRAME);
                }
                slint::platform::update_timers_and_animations();
                screen.draw_if_needed(|r| {
                    r.render(&mut pixels, width as usize);
                });
                let spent = start.elapsed();
                times.push(spent.as_secs_f64() * 1e3);
                std::thread::sleep(FRAME.saturating_sub(spent));
            }
            let first = times[0];
            times.sort_by(f64::total_cmp);
            let late = times.iter().filter(|t| **t > 16.7).count();
            println!(
                "{size} {what}: first {first:.1}, median {:.1}, slowest {:.1} ms, late {late} of {count}",
                times[count / 2],
                times[count - 1]
            );
        };
        frames("entrance", 90, &|i| {
            if i == 0 {
                app.set_controllers(&crate::demo::controllers());
            }
        });
        frames("lean", 200, &|i| {
            app.lean([(i as f32 * 0.07).sin(), (i as f32 * 0.05).cos()]);
        });
        frames("follow the pointer", 240, &|i| {
            app.lean([(i as f32 * 0.04).sin(), 0.0])
        });
        frames("let go", 60, &|_| app.let_go());
        frames("turn", 90, &|i| {
            if i == 0 {
                app.act(|s| s.flip());
            }
        });
        frames("make ready", 130, &|_| ());
        frames("to the triggers", 90, &|i| {
            if i == 0 {
                app.act(|s| s.mode = Mode::Triggers);
            }
        });
        frames("pull and lean", 120, &|i| {
            app.act(|s| s.set(Setting::Lt, 60 + (i as f32 * 0.2).sin() as i32 * 40));
            app.lean([(i as f32 * 0.07).sin(), (i as f32 * 0.05).cos()]);
        });
        frames("to the light", 60, &|i| {
            if i == 0 {
                app.act(|s| s.mode = Mode::Light);
            }
        });
        frames("drag the brightness", 100, &|i| {
            let bright = 60 + ((i as f32 * 0.2).sin() * 40.0) as i32;
            app.act(|s| s.set(Setting::Bright, bright));
        });
        frames("to the test", 60, &|i| {
            if i == 0 {
                app.act(|s| s.mode = Mode::Test);
            }
        });
        frames("thumbs on the sticks", 120, &|i| {
            let (y, x) = (i as f32 * 0.15).sin_cos();
            app.preview(LiveState {
                pressed: if i % 20 < 10 {
                    ["A", "LB"].into()
                } else {
                    ["Down"].into()
                },
                sticks: [[x, y], [-y, x * 0.5]],
                triggers: [x.abs(), y.abs()],
            });
        });
        frames("to the sticks", 90, &|i| {
            if i == 0 {
                app.act(|s| s.mode = Mode::Sticks);
            }
        });
        frames("lean near the sticks", 120, &|i| {
            app.lean([(i as f32 * 0.07).sin(), (i as f32 * 0.05).cos()]);
        });
        app.act(|s| s.mode = Mode::Buttons);
        frames("open a line", 40, &|i| {
            if i == 0 {
                app.act(|s| s.select_part("P4"));
            }
        });
    }

    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_night_demo() {
        let (screen, _window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        app.act(|s| s.select_part("Y"));
        shot(&screen, "night-demo");
        app.act(|s| s.select_pad(1));
        app.act(|s| s.select_part("LT"));
        shot(&screen, "night-standard");
        app.window.unwrap().global::<Motion>().set_calm(false);
        app.stand.borrow_mut().turn.now = 0.6;
        app.pass(FRAME);
        shot(&screen, "night-standard-turn");
    }

    /// The built-in pictures as the user's own pack: one without a turn.
    fn own_pack(home: &Path, kind: Kind) {
        let dir = home
            .join("controla-x/pictures")
            .join(pack::folder_name(kind));
        std::fs::create_dir_all(&dir).unwrap();
        let builtin = Path::new(env!("CARGO_MANIFEST_DIR")).join("pictures/builtin");
        let layout = match kind {
            Kind::Elite2 => "layout.json",
            Kind::Standard => "layout-standard.json",
        };
        std::fs::copy(builtin.join(layout), dir.join("layout.json")).unwrap();
        let pack = pack::built_in(kind);
        for image in [&pack.front.image, &pack.back.image] {
            std::fs::copy(builtin.join(image), dir.join(image)).unwrap();
        }
    }

    /// The large photo is made by itself once all is quiet, and only once.
    /// The built-in pictures never come that close, so a pack of the user's.
    #[test]
    fn the_large_photo_is_made_ready() {
        let temp = Temp::new("app-ready");
        own_pack(&temp.0, Kind::Standard);
        let (screen, _window, app) = open([760, 600], true, Some(temp.0.clone()));
        app.set_controllers(&crate::demo::controllers());
        app.act(|s| s.select_pad(1));
        shot(&screen, "ready");
        assert!(app.stand.borrow().around.is_none());
        let made = || app.stand.borrow().body().unwrap().close.is_some();
        assert!(!made() && app.ready.running());
        std::thread::sleep(Duration::from_millis(1600));
        slint::platform::update_timers_and_animations();
        assert!(made() && !app.ready.running());
        app.act(|s| s.flip());
        assert!(!app.ready.running());
    }

    /// What the hands do is seen on the stage and in the panel, and nothing of
    /// it stays when the page is left.
    #[test]
    fn the_test_page() {
        let temp = Temp::new("app-hands");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        // From the back, too, it shows the front.
        app.act(|s| s.select_part("P2"));
        app.act(|s| s.mode = Mode::Test);
        shot(&screen, "hands-test");
        assert!(window.get_night() && !app.stand.borrow().pose().back());
        app.preview(LiveState {
            pressed: ["A", "RB"].into(),
            sticks: [[0.62, -0.41], [1.0, 1.0]],
            triggers: [0.72, 0.0],
        });
        let held: Vec<_> = app.models.held.iter().map(|k| k.id.to_string()).collect();
        assert_eq!(held.len(), 3);
        assert!(["LT", "RB", "A"]
            .iter()
            .all(|p| held.iter().any(|h| h == p)));
        let pose = app.stand.borrow().pose();
        assert_eq!(pose.held.count_ones(), 1);
        assert_eq!(pose.sticks[0], [0.62, -0.41]);
        assert!((pose.sticks[1][0].hypot(pose.sticks[1][1]) - 1.0).abs() < 0.01);
        assert_eq!(app.models.pulls.iter().collect::<Vec<_>>(), [72, 0]);
        let texts: Vec<_> = app.models.thumbs.iter().map(|t| t.text).collect();
        assert_eq!(texts, ["62% right, 41% up", "100% right, 100% down"]);
        // Each mark belongs to the part it is drawn on.
        let marks = app.models.marks.iter().zip(app.models.stage_parts.iter());
        let down: Vec<_> = marks.filter(|m| m.0.down).map(|m| m.1.name).collect();
        assert_eq!(down.len(), 2);
        assert!(down.iter().all(|n| n == "A" || n == "RB"));
        assert_eq!(app.hit(300.0, 400.0), None);

        // A trembling stick at rest draws nothing; one that moves draws only
        // the box of its thumb.
        let at = |x: f32| LiveState {
            sticks: [[x, 0.0], [0.0; 2]],
            ..LiveState::default()
        };
        app.preview(at(0.101));
        let pointer = |image: Image| image.to_rgb8().map(|p| p.as_bytes().as_ptr());
        let drawn = || {
            let boxes = app.models.stick_boxes.iter().map(|b| pointer(b.picture));
            (pointer(window.get_stage()), boxes.collect::<Vec<_>>())
        };
        let before = drawn();
        app.preview(at(0.103));
        assert_eq!(drawn(), before);
        app.preview(at(0.12));
        let (stage, boxes) = drawn();
        assert_eq!(stage, before.0);
        assert!(boxes.len() == 2 && boxes[0].is_some() && boxes[1].is_none());
        assert_ne!(boxes, before.1);

        app.act(|s| s.mode = Mode::Light);
        let pose = app.stand.borrow().pose();
        assert_eq!((pose.held, pose.sticks), (0, [[0.0; 2]; 2]));
        assert!(app.models.marks.iter().all(|m| !m.down));
    }

    /// The stage glows in the color that is chosen, as bright as it is set, and
    /// what can only be looked at is still there.
    #[test]
    fn the_light_page() {
        let temp = Temp::new("app-light");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        app.act(|s| s.mode = Mode::Light);
        shot(&screen, "lamp-test");
        assert!(window.get_night());
        let glow = || app.stand.borrow().glow.map(|s| s.now);
        window.invoke_pick_color(6);
        let [red, green, blue] = glow();
        assert!(blue > 3.0 * green && green > red);
        app.slide(0, 5);
        assert!(glow()[2] < blue * 0.6);
        let groups: Vec<_> = app.models.groups.iter().collect();
        assert_eq!(groups, [0, 1, 2]);
        assert!(window.get_save_text().contains("2 changes"));
        assert_eq!(app.hit(300.0, 400.0), None);
        // On the other pages it is mostly the blue of the pictures.
        app.act(|s| s.mode = Mode::Buttons);
        let [red, green, blue] = glow();
        assert!(blue > 80.0 && blue > green && green > red);
    }

    /// It stands straight as on the Test page, without names around it or
    /// anything to click on; the panel shows the stick test, then the stored
    /// points and that they are only for looking.
    #[test]
    fn the_sticks_page() {
        let temp = Temp::new("app-sticks");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        shot(&screen, "sticks-test");
        app.act(|s| s.select_part("P2"));
        app.act(|s| s.mode = Mode::Sticks);
        shot(&screen, "sticks-test");
        assert!(window.get_night() && !window.get_turning());
        let pose = app.stand.borrow().pose();
        assert!(!pose.back() && pose.yaw.abs() < 0.001 && pose.pitch == 0.0);
        assert!(window.get_meter());
        // Made-up folders: there is no device to read.
        assert!(window.get_test_note().contains("no input device"));
        assert_eq!(app.models.meters.row_count(), 2);
        assert_eq!(app.hit(300.0, 400.0), None);
        assert_eq!(app.models.graphs.row_count(), 1);
        assert!(window.get_view_note().contains("Viewing only"));
        assert_eq!(app.models.sliders.row_count(), 0);
        let high = || app.stand.borrow().canvas.as_ref().unwrap().height;
        let close = high();
        window.global::<Motion>().set_calm(false);
        app.act(|s| s.mode = Mode::Buttons);
        app.pass(FRAME);
        assert_eq!(high(), close, "cut while it moves away");
        (0..200).for_each(|_| app.pass(FRAME));
        assert_eq!(high(), close);
        let pose = app.stand.borrow().pose();
        assert_eq!((pose.near, pose.pitch, pose.drop), (0.0, 0.0, 0.0));
    }

    /// The controller stays on the stage and shows its triggers. They stand out
    /// at 100% and go in with the slider. Nothing on it can be clicked there.
    #[test]
    fn the_triggers_page() {
        let temp = Temp::new("app-triggers");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        shot(&screen, "triggers-test");
        app.act(|s| s.mode = Mode::Triggers);
        assert!(window.get_night());
        assert!(app.stand.borrow().pose().back());
        app.slide(0, 45);
        assert_eq!(app.stand.borrow().pose().pull, [0.55; 2]);
        assert!(window.get_save_text().contains("1 change"));
        for y in 0..20 {
            assert_eq!(app.hit(300.0, y as f32 * 40.0), None);
        }
        // The top of a trigger that is in is gone from the photo, and comes back.
        let top = |app: &App| {
            let stand = app.stand.borrow();
            stand.body().unwrap().bases[1].alpha(1200.0, [250.0, 98.0])
        };
        app.slide(0, 1);
        assert!(top(&app) < 40);
        app.slide(0, 100);
        assert_eq!(app.stand.borrow().pose().pull, [0.0; 2]);
        assert!(top(&app) > 200);
        // The paddles are on the same side: nothing turns, and the triggers are
        // out there whatever the slider says.
        app.slide(0, 1);
        window.global::<Motion>().set_calm(false);
        app.act(|s| s.select_part("P2"));
        for _ in 0..200 {
            app.pass(FRAME);
            assert!(app.stand.borrow().pose().yaw.cos() < -0.99);
        }
        assert!(top(&app) > 200);
        window.global::<Motion>().set_calm(true);
        app.act(|s| s.flip());
        let pose = app.stand.borrow().pose();
        assert_eq!((pose.back(), pose.pitch, pose.pull), (false, 0.0, [0.0; 2]));
    }

    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_night_triggers() {
        let temp = Temp::new("app-night-triggers");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        screen.set_size(slint::PhysicalSize::new(760, 600));
        shot(&screen, "trig-buttons-760");
        screen.set_size(slint::PhysicalSize::new(1180, 860));
        app.act(|s| s.mode = Mode::Triggers);
        shot(&screen, "trig-real");
        app.slide(0, 100);
        shot(&screen, "trig-100");
        app.slide(0, 1);
        shot(&screen, "trig-1");
        window.set_can_change(false);
        window.set_view_note("Viewing only. This driver version can't save profiles.".into());
        shot(&screen, "trig-locked");
        app.slide(0, 45);
        for size in [[1230, 1390], [760, 600]] {
            screen.set_size(slint::PhysicalSize::new(size[0], size[1]));
            shot(&screen, &format!("trig-{}", size[0]));
        }
    }

    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_night_test() {
        let temp = Temp::new("app-night-test");
        let (screen, _window, app, _files) = elite(&temp, [1180, 860]);
        app.act(|s| s.mode = Mode::Test);
        shot(&screen, "test-problem");
        app.preview(LiveState {
            pressed: ["A", "RB"].into(),
            sticks: [[0.62, -0.41], [0.0; 2]],
            triggers: [0.0; 2],
        });
        for size in [[1230, 1390], [760, 600], [1180, 860]] {
            screen.set_size(slint::PhysicalSize::new(size[0], size[1]));
            shot(&screen, &format!("test-{}", size[0]));
        }
        app.preview(LiveState {
            pressed: ["X", "Y", "LS", "LB", "View", "Down"].into(),
            sticks: [[-0.7, 0.7], [1.0, 0.2]],
            triggers: [0.72, 1.0],
        });
        shot(&screen, "test-many");
        app.preview(LiveState::default());
        shot(&screen, "test-none");
    }

    /// What is seen less often.
    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_night_rest() {
        let temp = Temp::new("app-night-rest");
        let (screen, window, app) = open([1180, 860], false, Some(temp.0.clone()));
        window.set_health("Everything works".into());
        let pads = [pad("gip0.0", Kind::Elite2), pad("gip1.0", Kind::Standard)];
        app.track(&pads);
        app.set_controllers(&pads);
        app.on_read(1, made_up());
        let held = |parts: &[&'static str]| {
            app.preview(LiveState {
                pressed: parts.iter().copied().collect(),
                ..LiveState::default()
            });
        };
        app.act(|s| s.select_slot(0));
        app.act(|s| s.mode = Mode::Sticks);
        shot(&screen, "rest-1-four-curves");
        app.act(|s| s.mode = Mode::Test);
        held(&["LS", "RS"]);
        shot(&screen, "rest-2-long-names");
        screen.set_size(slint::PhysicalSize::new(720, 1180));
        held(&["A", "LB", "View", "Down"]);
        shot(&screen, "rest-3-narrow");
        screen.set_size(slint::PhysicalSize::new(1180, 860));
        held(&["View", "Menu", "A"]);
        shot(&screen, "rest-4-icons");
        app.act(|s| s.select_slot(3));
        for (i, mode) in [Mode::Sticks, Mode::Light, Mode::Test]
            .into_iter()
            .enumerate()
        {
            app.act(|s| s.mode = mode);
            shot(&screen, &format!("rest-5-none-{i}"));
        }
        app.act(|s| s.select_pad(1));
        for (i, mode) in [Mode::Sticks, Mode::Light, Mode::Test]
            .into_iter()
            .enumerate()
        {
            app.act(|s| s.mode = mode);
            shot(&screen, &format!("rest-6-seriesx-{i}"));
        }
    }

    /// For `tools/readme-pictures.sh`: the demo on a healthy system.
    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_for_the_readme() {
        let (screen, window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        window.set_health("Everything works".into());
        window.set_healthy(true);
        window.set_checking(false);
        app.act(|s| s.select_part("Y"));
        shot(&screen, "readme-elite");
        app.act(|s| s.mode = Mode::Light);
        shot(&screen, "readme-light");
        app.act(|s| s.select_pad(1));
        app.act(|s| s.mode = Mode::Buttons);
        app.act(|s| s.select_part("Share"));
        shot(&screen, "readme-series-x");
        app.act(|s| s.select_pad(0));
        app.demo_time.set(Some(Duration::ZERO));
        app.act(|s| s.mode = Mode::Sticks);
        app.demo_at(Duration::from_secs_f32(10.5));
        shot(&screen, "readme-sticks");
    }

    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_night_test_demo() {
        let (screen, _window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        app.act(|s| s.mode = Mode::Test);
        shot(&screen, "test-demo");
    }

    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_night_light() {
        let temp = Temp::new("app-night-light");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        app.act(|s| s.mode = Mode::Light);
        for size in [[1230, 1390], [760, 600], [1180, 860]] {
            screen.set_size(slint::PhysicalSize::new(size[0], size[1]));
            shot(&screen, &format!("light-{}", size[0]));
        }
        window.invoke_pick_color(6);
        shot(&screen, "light-blue");
        app.slide(0, 5);
        shot(&screen, "light-dim");
        window.set_can_change(false);
        window.set_view_note("Viewing only. This driver version can't save profiles.".into());
        shot(&screen, "light-locked");
    }

    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_night_light_demo() {
        let (screen, _window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        app.act(|s| s.mode = Mode::Light);
        shot(&screen, "light-demo");
        app.act(|s| s.select_pad(1));
        app.act(|s| s.mode = Mode::Light);
        shot(&screen, "light-standard");
    }

    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_night_sticks() {
        let temp = Temp::new("app-night-sticks");
        let (screen, _window, app, _files) = elite(&temp, [1180, 860]);
        app.act(|s| s.mode = Mode::Sticks);
        for size in [[1180, 860], [1230, 1390], [760, 600]] {
            screen.set_size(slint::PhysicalSize::new(size[0], size[1]));
            shot(&screen, &format!("sticks-{}", size[0]));
        }
    }

    /// The stick test of the demo: at rest, half way around and done, for
    /// both controllers, wide, narrow, and in the old layout.
    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_stick_test() {
        let (screen, _window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        for (pad, name) in [(0, "elite"), (1, "seriesx")] {
            screen.set_size(slint::PhysicalSize::new(1180, 860));
            app.demo_time.set(Some(Duration::ZERO));
            app.act(|s| s.select_pad(pad));
            app.act(|s| s.mode = Mode::Sticks);
            for (secs, phase) in [(0.7, "rest"), (1.9, "half"), (10.5, "done")] {
                app.demo_at(Duration::from_secs_f32(secs));
                for size in [[1180, 860], [760, 860], [720, 1400]] {
                    screen.set_size(slint::PhysicalSize::new(size[0], size[1]));
                    shot(&screen, &format!("meter-{name}-{}-{phase}", size[0]));
                }
            }
        }
    }

    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_calibration() {
        let (screen, _window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        let sizes = [[1180, 860], [760, 860], [720, 1400]];
        let shots = |name: &str, phase: &str| {
            for size in sizes {
                screen.set_size(slint::PhysicalSize::new(size[0], size[1]));
                shot(&screen, &format!("calibrate-{name}-{}-{phase}", size[0]));
            }
        };
        for (pad, name) in [(0, "elite"), (1, "seriesx")] {
            screen.set_size(slint::PhysicalSize::new(1180, 860));
            app.demo_time.set(Some(Duration::ZERO));
            app.act(|s| s.select_pad(pad));
            app.act(|s| s.mode = Mode::Sticks);
            shots(name, "page");
            app.change_fix(fix::Entry::calibrate);
            app.demo_at(Duration::from_secs_f32(3.0));
            shots(name, "half");
            app.demo_at(Duration::from_secs_f32(10.5));
            shots(name, "after");
            for stick in 0..2 {
                app.change_fix(|e| e.compare(fix::side(stick), false));
            }
            shots(name, "before");
            app.change_fix(fix::Entry::cancel);
            // A short stick and a worn one, as from a controller.
            app.change_fix(fix::Entry::calibrate);
            let short = fix::fake::meter([0, 0], 2.1, 0.65);
            let worn = fix::fake::meter([0, 0], 2.1, 0.5);
            let generation = {
                let mut live = app.live.borrow_mut();
                let session = live.session.as_mut().unwrap();
                // Only these numbers: the demo sticks stand still.
                session.demo = None;
                session.generation
            };
            app.on_live(generation, calibration(&short, &worn, [0; 4]));
            app.take_as_is(1);
            shots(name, "short");
            app.change_fix(fix::Entry::cancel);
            let id = app.current_id().unwrap();
            let gone = fix::Read::NoDriver;
            app.inner.borrow_mut().fixes.take(&id, "", gone, "");
            app.show();
            shots(name, "nodriver");
        }
    }

    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_night_sticks_demo() {
        let (screen, _window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        app.act(|s| s.mode = Mode::Sticks);
        shot(&screen, "sticks-demo");
        app.act(|s| s.select_pad(1));
        app.act(|s| s.mode = Mode::Sticks);
        shot(&screen, "sticks-standard");
    }

    /// From one edge to the other is once around, and a click there shows the
    /// side that is seen.
    #[test]
    fn it_follows_the_pointer_all_the_way_around() {
        let temp = Temp::new("app-follow-pointer");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        shot(&screen, "follow");
        window.global::<Motion>().set_calm(false);
        let pass = || (0..250).for_each(|_| app.pass(FRAME));
        let yaw = || app.stand.borrow().pose().yaw;
        for x in [-1.0, -0.5, 0.5, 1.0] {
            app.lean([x, 0.3]);
            pass();
            assert!((yaw() - x * PI).abs() < 0.01);
            assert!(window.get_turning());
        }
        assert!(app.hold());
        pass();
        assert!(app.inner.borrow().state.shows_back() && yaw().cos() < -0.999);
        // It stays there until the pointer leaves.
        app.lean([0.2, 0.0]);
        pass();
        assert!(yaw().cos() < -0.999 && !app.stand.borrow().turning());
        app.let_go();
        app.lean([0.5, 0.0]);
        pass();
        assert!(yaw().cos().abs() < 0.01);
        app.let_go();
        pass();
        assert!(yaw().cos() < -0.999);
        // Where thumbs move, it stays: the Sticks and the Test page.
        for mode in [Mode::Sticks, Mode::Test] {
            app.act(|s| s.mode = mode);
            app.lean([1.0, 0.0]);
            pass();
            assert!(yaw() == 0.0 && !app.hold(), "{mode:?}");
        }
    }

    /// The pointer goes there, and the stage is drawn as it is seen there.
    fn point_and_rest(screen: &MinimalSoftwareWindow, app: &App, [x, y]: [f32; 2]) {
        let position = slint::LogicalPosition::new(x, y);
        screen.dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
        rest(app);
    }

    /// A point of the picture on the stage, in the window, as app.slint places it.
    fn on_stage(window: &AppWindow, [x, y]: [f32; 2]) -> [f32; 2] {
        let size = window
            .window()
            .size()
            .to_logical(window.window().scale_factor());
        let room = size.width - (size.width * 0.373).clamp(350.0, 470.0);
        let zoom = window.get_stage_zoom();
        let [w, h] = [window.get_picture_width(), window.get_picture_height()];
        let left = 0.5 * room - w * zoom / 2.0;
        let top = (40.0 + (size.height - h * zoom) / 2.0 - 36.0).max(60.0);
        [left + x * zoom, top + y * zoom]
    }

    /// What a click may change: the side, the part, held or not.
    fn seen_state(app: &App) -> (bool, &'static str, Mode, bool) {
        let inner = app.inner.borrow();
        let state = &inner.state;
        let held = app.stand.borrow().held_still;
        (state.shows_back(), state.selected, state.mode, held)
    }

    /// Right beside the list, at the left edge, in the see-through corner of
    /// the picture: a click there changes nothing, and it goes on following.
    #[test]
    fn a_click_beside_the_controller_changes_nothing() {
        let temp = Temp::new("app-click-beside");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        let corner = on_stage(&window, [4.0, 4.0]);
        let places = [[732.0, 430.0], [8.0, 430.0], corner];
        // The paddles, and then the front.
        for (back, part) in [(true, "P3"), (false, "X")] {
            app.act(|s| s.select_part(part));
            assert_eq!(app.inner.borrow().state.shows_back(), back);
            for at in places {
                point_and_rest(&screen, &app, at);
                let before = seen_state(&app);
                let spin = app.stand.borrow().spin.target;
                assert!(app.stand.borrow().turning(), "{at:?}");
                click(&screen, at[0], at[1]);
                rest(&app);
                assert_eq!(seen_state(&app), before, "{part} {at:?}");
                assert_eq!(app.stand.borrow().spin.target, spin, "{part} {at:?}");
                assert!(!app.stand.borrow().held_still);
            }
            // It still follows.
            point_and_rest(&screen, &app, [370.0, 430.0]);
            let spin = app.stand.borrow().spin.target;
            point_and_rest(&screen, &app, [600.0, 430.0]);
            assert_ne!(app.stand.borrow().spin.target, spin);
        }
    }

    /// Held already, a click beside it changes nothing either.
    #[test]
    fn a_click_beside_the_held_controller_changes_nothing() {
        let temp = Temp::new("app-click-beside-held");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        app.act(|s| s.select_part("P3"));
        let middle = on_stage(
            &window,
            [
                window.get_picture_width() / 2.0,
                window.get_picture_height() / 2.0,
            ],
        );
        point_and_rest(&screen, &app, middle);
        click(&screen, middle[0], middle[1]);
        rest(&app);
        assert!(app.stand.borrow().held_still);
        let before = seen_state(&app);
        for at in [[732.0, 430.0], [8.0, 430.0], on_stage(&window, [4.0, 4.0])] {
            point_and_rest(&screen, &app, at);
            click(&screen, at[0], at[1]);
            rest(&app);
            assert_eq!(seen_state(&app), before, "{at:?}");
        }
    }

    /// In a narrow window nothing follows the pointer: the first click on the
    /// picture chooses the button at once.
    #[test]
    fn the_first_click_chooses_in_a_narrow_window() {
        let temp = Temp::new("app-first-click");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        // A real window opens wide; there the controller follows the pointer.
        app.act(|_| ());
        app.lean([0.5, 0.5]);
        assert!(window.get_night());
        screen.set_size(slint::PhysicalSize::new(640, 600));
        app.act(|_| ());
        assert!(!window.get_night());
        app.act(|s| s.select_part("A"));
        let at = |part: &str| {
            (0..1200)
                .flat_map(|x| (0..1000).map(move |y| (x as f32, y as f32)))
                .find(|&(x, y)| app.hit(x, y).as_deref() == Some(part))
                .unwrap()
        };
        let (x, y) = at("B");
        window.invoke_click_picture(x, y);
        assert_eq!(window.get_selected(), "B");
    }

    /// On the turned controller a click holds it, with the side in front that
    /// is seen; then clicks on parts select them, as before.
    #[test]
    fn a_click_on_the_turned_controller_holds_and_flips() {
        let temp = Temp::new("app-click-turned");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        app.act(|s| s.select_part("P3"));
        point_and_rest(&screen, &app, [732.0, 430.0]);
        assert!(app.stand.borrow().pose().yaw.cos() > 0.5);
        // At once, while the turned controller is drawn there.
        let middle = on_stage(
            &window,
            [
                window.get_picture_width() / 2.0,
                window.get_picture_height() / 2.0,
            ],
        );
        click(&screen, middle[0], middle[1]);
        rest(&app);
        assert!(app.stand.borrow().held_still);
        assert!(!app.inner.borrow().state.shows_back());
        for part in ["B", "LS", "Menu"] {
            let marks: Vec<_> = app.models.stage_parts.iter().collect();
            let mark = marks.iter().find(|m| m.name == part).unwrap();
            let at = on_stage(&window, [mark.label_x, mark.label_y]);
            click(&screen, at[0], at[1]);
            rest(&app);
            assert_eq!(app.inner.borrow().state.selected, part);
            assert!(app.stand.borrow().held_still);
        }
    }

    /// The Series X and the other pages: the same.
    #[test]
    fn a_click_beside_the_series_x_changes_nothing() {
        let temp = Temp::new("app-click-beside-x");
        let (screen, window, app, _fake) = either(&temp, Kind::Standard, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        for mode in [Mode::Buttons, Mode::Triggers] {
            app.act(|s| s.mode = mode);
            for at in [[732.0, 430.0], [8.0, 430.0], on_stage(&window, [4.0, 4.0])] {
                point_and_rest(&screen, &app, at);
                let before = seen_state(&app);
                click(&screen, at[0], at[1]);
                rest(&app);
                assert_eq!(seen_state(&app), before, "{mode:?} {at:?}");
            }
        }
    }

    /// The way of the triggers goes down little by little, and back to all of it.
    #[test]
    fn the_triggers_follow_their_slider() {
        let temp = Temp::new("app-slide");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        app.act(|s| s.mode = Mode::Triggers);
        let value = || app.models.sliders.row_data(0).unwrap().value;
        let mut last = -1.0;
        for percent in [100, 75, 50, 25, 1] {
            window.invoke_slide(0, percent);
            shot(&screen, &format!("slide-{percent}"));
            let pull = app.stand.borrow().pose().pull;
            assert!(value() == percent && pull[0] > last && pull[0] == pull[1]);
            last = pull[0];
        }
        // The button below the bar.
        click(&screen, 1090.0, 398.0);
        shot(&screen, "slide-back");
        assert_eq!((value(), app.stand.borrow().pose().pull), (100, [0.0; 2]));
        // Moving, it passes the places between.
        window.global::<Motion>().set_calm(false);
        window.invoke_slide(0, 1);
        let mut steps = Vec::new();
        for _ in 0..60 {
            app.pass(Duration::from_millis(6));
            steps.push(app.stand.borrow().pose().pull[0]);
        }
        assert!(steps.windows(2).all(|s| s[1] - s[0] < 0.12));
        assert!(steps.last().is_some_and(|s| (s - 0.99).abs() < 0.02));
    }

    /// Around and around, and called back halfway.
    #[test]
    fn once_around_is_where_it_began() {
        around_for(Kind::Elite2);
    }

    #[test]
    fn once_around_is_where_it_began_series_x() {
        around_for(Kind::Standard);
    }

    fn around_for(kind: Kind) {
        let temp = Temp::new(&format!("app-around-{kind:?}"));
        let (_screen, window, app, _fakes) = either(&temp, kind, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        let turn = || app.stand.borrow().turn.now;
        let pass = |count: usize| (0..count).for_each(|_| app.pass(FRAME));
        for _ in 0..2 {
            other_side(&app);
            pass(20);
            assert!(turn() > 0.3 && turn() < PI);
            pass(200);
            assert_eq!(turn(), PI);
            other_side(&app);
            pass(20);
            assert!(turn() > PI + 0.3, "it goes on the same way");
            pass(200);
            assert_eq!(turn(), 0.0);
        }
        other_side(&app);
        pass(8);
        let before = turn();
        other_side(&app);
        pass(200);
        assert!(before > 0.0 && turn() == 0.0);
        assert!(!app.frames.running());
    }

    /// Either kind on made-up folders, and what makes them up.
    fn either(
        temp: &Temp,
        kind: Kind,
        size: [u32; 2],
    ) -> (
        Rc<MinimalSoftwareWindow>,
        AppWindow,
        Rc<App>,
        Box<dyn std::any::Any>,
    ) {
        match kind {
            Kind::Elite2 => {
                let (screen, window, app, files) = elite(temp, size);
                (screen, window, app, Box::new(files))
            }
            Kind::Standard => {
                let (screen, window, app, fake) = series_x(temp, size);
                (screen, window, app, Box::new(fake))
            }
        }
    }

    fn kind_of_turn(app: &App) -> Option<Kind> {
        app.stand.borrow().around.as_ref().map(Turn::kind)
    }

    /// The other side: the paddles of an Elite, the triggers of any other.
    fn other_side(app: &App) {
        if app.inner.borrow().state.current().is_some_and(|p| p.elite) {
            app.act(|s| s.flip());
        } else {
            app.act(|s| {
                s.mode = match s.mode {
                    Mode::Triggers => Mode::Buttons,
                    _ => Mode::Triggers,
                }
            });
        }
    }

    /// Frames until nothing moves any more.
    fn rest(app: &App) {
        for _ in 0..3000 {
            app.pass(FRAME);
            if !app.frames.running() {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("it never rests");
    }

    /// The quiet is over, as the timer would say.
    fn quiet(app: &App) -> bool {
        app.rested(Instant::now() + QUIET + Duration::from_millis(10));
        app.stand.borrow().idle.on()
    }

    /// Frames while it turns by itself; the angles shown. Never the photo, nothing
    /// raised or pulled, and no marks.
    fn by_itself(app: &App, window: &AppWindow, frames: usize) -> Vec<f32> {
        let mut yaws = Vec::new();
        for _ in 0..frames {
            // A busy test machine unpacks slower than a picture is drawn:
            // what is measured here is the turn, not that.
            for _ in 0..50 {
                if !app.stand.borrow().waits() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            app.pass(FRAME);
            let stand = app.stand.borrow();
            let pose = stand.pose();
            assert!(stand.idle.on() && window.get_turning() && app.frames.running());
            assert!(!stand.photo && pose.lift == 0.0 && pose.pull == [0.0; 2]);
            assert!(stand.lift.now == 0.0 && stand.pull.iter().all(|p| p.now == 0.0));
            yaws.push(pose.yaw);
            drop(stand);
            std::thread::sleep(Duration::from_millis(1));
        }
        yaws
    }

    /// The angles after a touch, until it rests: how far it went in all.
    fn way_back(app: &App) -> f32 {
        let yaw = || app.stand.borrow().pose().yaw;
        let mut last = yaw();
        let mut way = 0.0;
        for _ in 0..3000 {
            app.pass(FRAME);
            let now = yaw();
            way += (now - last + PI).rem_euclid(TAU) - PI;
            last = now;
            if !app.frames.running() {
                return way;
            }
        }
        panic!("it never rests");
    }

    /// It rests at the side the page shows.
    fn at_side(app: &App) -> bool {
        let back = app.inner.borrow().state.shows_back();
        let yaw = app.stand.borrow().pose().yaw;
        (yaw.cos() + if back { 1.0 } else { -1.0 }).abs() < 0.001
    }

    /// Untouched for 3 s it turns by itself, slowly faster, the angle only
    /// growing, and a touch stops it.
    #[test]
    fn it_turns_by_itself_after_the_quiet() {
        turns_by_itself_after_the_quiet_for(Kind::Elite2);
    }

    #[test]
    fn it_turns_by_itself_after_the_quiet_series_x() {
        turns_by_itself_after_the_quiet_for(Kind::Standard);
    }

    fn turns_by_itself_after_the_quiet_for(kind: Kind) {
        let temp = Temp::new(&format!("app-idle-{kind:?}"));
        let (_screen, window, app, _fakes) = either(&temp, kind, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        rest(&app);
        // The built-in Elite needs no large photo.
        assert!(!app.ready.running() && app.quiet.running());
        app.touched();
        app.rested(Instant::now() + Duration::from_secs(2));
        assert!(!app.stand.borrow().idle.on() && !app.frames.running());
        assert!(quiet(&app) && window.get_turning());
        let yaws = by_itself(&app, &window, 260);
        let steps: Vec<_> = yaws
            .windows(2)
            .map(|w| (w[1] - w[0]).rem_euclid(TAU))
            .collect();
        assert!(steps.iter().all(|&s| s < 0.1), "it went back");
        // Slow at first; then a whole picture each frame here.
        let picture = TAU / 720.0;
        assert!(steps[2] < 0.001 && steps[200..].iter().any(|&s| s > 0.9 * picture));
        assert!(steps[200..].iter().all(|&s| s < 2.5 * picture));
        // Touched, it goes back the short way, and the marks come back.
        app.touched();
        assert!(!app.stand.borrow().idle.on());
        assert!(way_back(&app).abs() <= PI + 0.05);
        assert!(app.stand.borrow().pose().yaw.cos() > 0.999);
        assert!(!app.stand.borrow().turning() && !window.get_turning());
        assert!(!app.models.stage_parts.iter().collect::<Vec<_>>().is_empty());
    }

    /// Past the sides it uses the pictures of the turn, never the photo, and a
    /// pointer that lies still does not stop it.
    #[test]
    fn it_turns_past_the_sides_by_itself() {
        turns_past_the_sides_by_itself_for(Kind::Elite2);
    }

    #[test]
    fn it_turns_past_the_sides_by_itself_series_x() {
        turns_past_the_sides_by_itself_for(Kind::Standard);
    }

    fn turns_past_the_sides_by_itself_for(kind: Kind) {
        let temp = Temp::new(&format!("app-idle-side-{kind:?}"));
        let (_screen, window, app, _fakes) = either(&temp, kind, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        // Pointed at, just before the back.
        app.lean([0.97, 0.0]);
        rest(&app);
        assert!(quiet(&app));
        let yaws = by_itself(&app, &window, 220);
        let first = yaws[0];
        let last = *yaws.last().unwrap();
        assert!(first < PI && last > PI, "{first} {last}");
        // More than twice around: at 60 Hz 720 pictures a round.
        let yaws = by_itself(&app, &window, 1600);
        let way: f32 = yaws.windows(2).map(|w| (w[1] - w[0]).rem_euclid(TAU)).sum();
        assert!(way > 2.0 * TAU, "{way}");
        // Woken by a change of the side: still the short way, to where the
        // pointer has it.
        other_side(&app);
        assert!(way_back(&app).abs() <= PI + 0.05);
        let stand = app.stand.borrow();
        let goal = stand.turn.target + stand.spin.target + stand.side.target;
        assert!((stand.pose().yaw - goal).abs() < 0.001 && stand.spin.target > 3.0);
    }

    /// Woken with the pointer on the far side, and then held: always the
    /// short way, and it stays held.
    #[test]
    fn woken_it_goes_the_short_way() {
        woken_goes_the_short_way_for(Kind::Elite2);
    }

    #[test]
    fn woken_it_goes_the_short_way_series_x() {
        woken_goes_the_short_way_for(Kind::Standard);
    }

    fn woken_goes_the_short_way_for(kind: Kind) {
        let temp = Temp::new(&format!("app-idle-wake-{kind:?}"));
        let (_screen, window, app, _fakes) = either(&temp, kind, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        rest(&app);
        assert!(quiet(&app));
        by_itself(&app, &window, 150);
        app.touched();
        app.lean([0.95, 0.0]);
        assert!(way_back(&app).abs() <= PI + 0.05);
        assert!((app.stand.borrow().pose().yaw - 0.95 * PI).abs() < 0.02);
        // Again, and held at once.
        assert!(quiet(&app));
        by_itself(&app, &window, 150);
        app.touched();
        assert!(app.hold());
        assert!(way_back(&app).abs() <= PI + 0.05);
        assert!(at_side(&app));
        // Held, it does not turn by itself until the pointer leaves.
        assert!(!quiet(&app));
        app.let_go();
        rest(&app);
        assert!(quiet(&app));
    }

    /// Not held, not with less motion, not on the health page; and the health
    /// page stops it where it was, until it comes back.
    #[test]
    fn it_does_not_turn_by_itself_everywhere() {
        let temp = Temp::new("app-idle-not");
        let (_screen, window, app, _files) = elite(&temp, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        rest(&app);
        app.lean([0.5, 0.0]);
        rest(&app);
        assert!(app.hold());
        rest(&app);
        assert!(!quiet(&app));
        app.let_go();
        rest(&app);
        window.global::<Motion>().set_calm(true);
        assert!(!quiet(&app) && !app.frames.running());
        window.global::<Motion>().set_calm(false);
        window.set_health_page(true);
        assert!(!quiet(&app));
        window.set_health_page(false);
        assert!(quiet(&app));
        // Calm while it turns: it stops at once.
        by_itself(&app, &window, 5);
        window.global::<Motion>().set_calm(true);
        app.touched();
        app.pass(FRAME);
        assert!(!app.stand.borrow().idle.on() && !app.frames.running());
        window.global::<Motion>().set_calm(false);
        // The health page stops it, and closed it goes on to rest.
        assert!(quiet(&app));
        by_itself(&app, &window, 120);
        window.set_health_page(true);
        slint::platform::update_timers_and_animations();
        app.pass(FRAME);
        assert!(!app.stand.borrow().idle.on() && !app.frames.running());
        window.set_health_page(false);
        slint::platform::update_timers_and_animations();
        assert!(app.frames.running());
        rest(&app);
        assert!(at_side(&app));
    }

    /// The 3 s are waited for by one timer, also when touched meanwhile.
    #[test]
    fn the_quiet_is_one_timer() {
        let temp = Temp::new("app-idle-timer");
        let (_screen, window, app, _files) = elite(&temp, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        rest(&app);
        app.quiet.stop();
        let ago = |ms: u64| Instant::now() - QUIET + Duration::from_millis(ms);
        app.touched.set(ago(30));
        app.arm();
        // Touched again: the timer finds time left and waits on.
        app.touched.set(ago(150));
        std::thread::sleep(Duration::from_millis(50));
        slint::platform::update_timers_and_animations();
        assert!(!app.stand.borrow().idle.on() && app.quiet.running());
        std::thread::sleep(Duration::from_millis(150));
        slint::platform::update_timers_and_animations();
        assert!(app.stand.borrow().idle.on() && !app.quiet.running());
    }

    /// Each screen frame while it turns shows a change, also between two
    /// pictures: a screen paces the window only by what it shows.
    #[test]
    fn each_frame_while_it_turns_shows_something() {
        let temp = Temp::new("app-idle-paced");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        rest(&app);
        let mut pixels = vec![slint::Rgb8Pixel::default(); 1180 * 860];
        // How much is shown again, as on screen, where only what changed is.
        let mut draw = || {
            let mut area = 0;
            screen.draw_if_needed(|r| {
                r.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
                let size = r.render(&mut pixels, 1180).bounding_box_size();
                area = size.width * size.height;
            });
            area
        };
        // The first draws start short animations of the window, some a moment
        // after a still one: it is settled after a run of still ones.
        let mut still = 0;
        for _ in 0..500 {
            slint::platform::update_timers_and_animations();
            still = if draw() == 0 { still + 1 } else { 0 };
            if still == 30 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(still, 30, "the window never settles");
        // At rest nothing is drawn, and it stays that way.
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(10));
            slint::platform::update_timers_and_animations();
            assert_eq!(draw(), 0);
        }
        // The window says when it draws: only that makes a frame.
        app.screen_frame();
        assert!(quiet(&app));
        let mut same = 0;
        for _ in 0..700 {
            let before = app.stand.borrow().idle.show();
            app.screen_frame();
            let after = app.stand.borrow().idle.show();
            std::thread::sleep(Duration::from_millis(1));
            slint::platform::update_timers_and_animations();
            assert_eq!(app.stand.borrow().idle.show(), after);
            let area = draw();
            assert!(app.frames.running() && area > 0);
            if matches!(after, Some(Show::Whole(_))) && before == after {
                // Nothing new: just the one pixel.
                assert!(area <= 4, "{area}");
                same += 1;
            }
        }
        // An unoptimized build is slower than the pictures: none stays for
        // a second frame.
        if !cfg!(debug_assertions) {
            assert!(same > 100, "{same}");
        }
    }

    /// What the window draws again for each new picture while it turns by
    /// itself, and how long that takes. Run it alone:
    /// `cargo test --release -p controla-app speed_of_the_window -- --ignored --nocapture`
    #[test]
    #[ignore = "measures"]
    fn speed_of_the_window() {
        let temp = Temp::new("app-window-speed");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        rest(&app);
        let mut pixels = vec![slint::Rgb8Pixel::default(); 1180 * 860];
        let mut draw = || {
            let mut rects = Vec::new();
            screen.draw_if_needed(|r| {
                r.set_repaint_buffer_type(RepaintBufferType::ReusedBuffer);
                let region = r.render(&mut pixels, 1180);
                let rect = |(at, size): (slint::PhysicalPosition, slint::PhysicalSize)| {
                    [at.x, at.y, size.width as i32, size.height as i32]
                };
                rects = region.iter().map(rect).collect();
            });
            rects
        };
        let mut still = 0;
        for _ in 0..500 {
            slint::platform::update_timers_and_animations();
            still = if draw().is_empty() { still + 1 } else { 0 };
            if still == 30 {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(still == 30 && quiet(&app));
        let [mut made, mut shown] = [const { Vec::new() }; 2];
        let mut areas = Vec::new();
        for _ in 0..400 {
            let before = app.stand.borrow().idle.show();
            let start = cpu_ms(libc::CLOCK_PROCESS_CPUTIME_ID);
            app.screen_frame();
            let middle = cpu_ms(libc::CLOCK_THREAD_CPUTIME_ID);
            slint::platform::update_timers_and_animations();
            let rects = draw();
            let end = cpu_ms(libc::CLOCK_THREAD_CPUTIME_ID);
            if app.stand.borrow().idle.show() != before {
                made.push(cpu_ms(libc::CLOCK_PROCESS_CPUTIME_ID) - start - (end - middle));
                shown.push(end - middle);
                areas.push(rects);
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
        let area = |r: &Vec<[i32; 4]>| r.iter().map(|r| r[2] * r[3]).sum::<i32>();
        areas.sort_unstable_by_key(area);
        println!(
            "{} new pictures; stage image {:?}; cpu a picture: the rest {:.2} ms, window {:.2} ms",
            areas.len(),
            window.get_stage().size(),
            mean(&made),
            mean(&shown),
        );
        let mid = areas.len() / 2;
        for i in [0, mid, areas.len().saturating_sub(1)] {
            if let Some(rects) = areas.get(i) {
                println!("drawn again, {} px: {rects:?}", area(rects));
            }
        }
    }

    /// The window drawn whole, as on a screen that shows it the first time.
    fn render(screen: &MinimalSoftwareWindow) -> Vec<slint::Rgb8Pixel> {
        let size = screen.size();
        let width = size.width as usize;
        let mut pixels = vec![slint::Rgb8Pixel::default(); width * size.height as usize];
        screen.request_redraw();
        screen.draw_if_needed(|r| {
            r.set_repaint_buffer_type(RepaintBufferType::NewBuffer);
            r.render(&mut pixels, width);
        });
        pixels
    }

    /// The stage shows the ground of the canvas in use, in its glow now,
    /// and the box lies within it; or it shows a whole picture and no box.
    fn nothing_old(app: &App, window: &AppWindow) {
        let stand = app.stand.borrow();
        let stage = window.get_stage().to_rgb8().unwrap();
        let part = window.get_stage_box().size();
        let Some(canvas) = &stand.canvas else {
            return;
        };
        assert_eq!(
            [stage.width(), stage.height()],
            [canvas.width, canvas.height].map(|v| v as u32)
        );
        let Some((id, lamp)) = stand.ground else {
            assert_eq!(part.width * part.height, 0);
            return;
        };
        assert_eq!(id, canvas.id());
        let now = stand.glow.map(|s| (s.now * 16.0) as u32);
        assert!(stand.drawn.is_none_or(|_| lamp == now), "{lamp:?} {now:?}");
        assert!(stage.as_bytes() == canvas.ground_bytes(lamp).as_slice());
        let [x, y] = [window.get_stage_box_x(), window.get_stage_box_y()].map(|v| v as u32);
        assert!(x + part.width <= stage.width() && y + part.height <= stage.height());
    }

    /// Frames until a picture of the turn is shown in its box.
    fn until_boxed(app: &App, window: &AppWindow) {
        for _ in 0..3000 {
            app.pass(FRAME);
            if window.get_stage_box().size().width > 0 {
                return;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        panic!("never a box");
    }

    /// While it turns by itself the stage is its ground with a box of the
    /// picture on it: on screen that is exactly the whole picture, at any size
    /// and scale; and after a change of size, scale, page or controller
    /// nothing old is left of either.
    #[test]
    fn the_box_lies_exactly_on_the_stage() {
        let (screen, window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        window.global::<Motion>().set_calm(false);
        for (size, scale) in [
            ([1180, 860], 1.0),
            ([1213, 877], 1.0),
            ([1180, 860], 1.25),
            ([1301, 905], 1.5),
        ] {
            window
                .window()
                .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged {
                    scale_factor: scale,
                });
            screen.set_size(slint::PhysicalSize::new(size[0], size[1]));
            app.touched();
            rest(&app);
            nothing_old(&app, &window);
            assert!(quiet(&app));
            until_boxed(&app, &window);
            nothing_old(&app, &window);
            let split = render(&screen);
            let (stage, part) = (window.get_stage(), window.get_stage_box());
            window.set_stage(Image::from_rgb8(whole_stage(&window)));
            window.set_stage_box(Image::default());
            let whole = render(&screen);
            let wrong = split.iter().zip(&whole).filter(|(a, b)| a != b).count();
            assert_eq!(wrong, 0, "{size:?} at {scale}");
            window.set_stage(stage);
            window.set_stage_box(part);
            // The two boxes are used in turn, never copied.
            let mut seen = Vec::new();
            for _ in 0..12 {
                until_boxed(&app, &window);
                let part = window.get_stage_box().to_rgb8().unwrap();
                if !seen.contains(&part.as_bytes().as_ptr()) {
                    seen.push(part.as_bytes().as_ptr());
                }
                app.pass(FRAME);
                nothing_old(&app, &window);
            }
            assert!(seen.len() <= 2, "{size:?} at {scale}: {}", seen.len());
        }
        // Another page while it turns, another size, another controller.
        let changes: [&dyn Fn(); 3] = [
            &|| app.act(|s| s.mode = Mode::Light),
            &|| screen.set_size(slint::PhysicalSize::new(1250, 880)),
            &|| app.act(|s| s.select_pad(1)),
        ];
        for change in changes {
            app.touched();
            rest(&app);
            assert!(quiet(&app));
            until_boxed(&app, &window);
            change();
            for _ in 0..200 {
                app.pass(FRAME);
                nothing_old(&app, &window);
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    /// The stage as it is seen: the box, if there is one, laid on it.
    fn whole_stage(window: &AppWindow) -> SharedPixelBuffer<slint::Rgb8Pixel> {
        let mut stage = window.get_stage().to_rgb8().unwrap();
        if let Some(part) = window.get_stage_box().to_rgb8() {
            let [x, y] = [window.get_stage_box_x(), window.get_stage_box_y()].map(|v| v as usize);
            let (width, part_width) = (stage.width() as usize, part.width() as usize);
            let pixels = stage.make_mut_slice();
            for (row, line) in part.as_slice().chunks(part_width).enumerate() {
                pixels[(y + row) * width + x..][..part_width].copy_from_slice(line);
            }
        }
        stage
    }

    /// Larger text: the same window on the screen, drawn at a larger scale,
    /// has less room; twice the same scale changes nothing more, and back at
    /// the start it is the same picture as before.
    #[test]
    fn larger_text_keeps_the_window_and_its_pixels() {
        let (screen, window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        rest(&app);
        assert!(window.get_night());
        let before = render(&screen);
        assert!(crate::scale::apply(window.window(), 2.0));
        assert!(!crate::scale::apply(window.window(), 2.0));
        assert_eq!(screen.size(), slint::PhysicalSize::new(1180, 860));
        let room = window.window().size().to_logical(2.0);
        assert_eq!([room.width, room.height], [590.0, 430.0]);
        // The layout has the new room: too narrow for the night look.
        assert!(!window.get_night());
        large(&window, 2.0);
        render(&screen);
        assert!(crate::scale::apply(window.window(), 1.0));
        large(&window, 1.0);
        assert!(window.get_night());
        rest(&app);
        assert!(before == render(&screen));
    }

    /// What app.slint knows of the text factor.
    fn large(window: &AppWindow, text: f32) {
        window.set_text_scale(text);
    }

    /// The room larger text leaves: 1180x860 at twice the text, 1179x860 at
    /// 1.5, and the smallest window at 1; narrow and tall, to see a whole
    /// page at once; wide and low, as a tiling desktop may make it.
    const LARGE: [(&str, [u32; 2], f32); 7] = [
        ("x2", [590, 430], 2.0),
        ("x15", [786, 573], 1.5),
        ("small", [480, 360], 1.0),
        ("tall-x2", [590, 2600], 2.0),
        ("tall-small", [480, 2600], 1.0),
        ("low", [760, 360], 1.0),
        ("low-wide", [1180, 360], 1.0),
    ];

    fn large_size(screen: &MinimalSoftwareWindow, window: &AppWindow, room: [u32; 2], text: f32) {
        crate::scale::apply(window.window(), text);
        large(window, text);
        let physical = room.map(|v| (v as f32 * text).round() as u32);
        screen.set_size(slint::PhysicalSize::new(physical[0], physical[1]));
    }

    /// A picture at the top, then one scrolled to the end, at the middle and
    /// low on the right, where a second column scrolls.
    fn large_shots(screen: &MinimalSoftwareWindow, name: &str) {
        shot(screen, &format!("{name}-top"));
        let size = screen.size().to_logical(screen.window().scale_factor());
        let wheel = |x: f32, y: f32, delta_y: f32| {
            screen.dispatch_event(slint::platform::WindowEvent::PointerMoved {
                position: slint::LogicalPosition::new(x, y),
            });
            screen.dispatch_event(slint::platform::WindowEvent::PointerScrolled {
                position: slint::LogicalPosition::new(x, y),
                delta_x: 0.0,
                delta_y,
            });
        };
        let places = [
            (size.width / 2.0, size.height / 2.0),
            (size.width * 0.85, size.height * 0.7),
            (size.width * 0.15, size.height * 0.7),
        ];
        for (x, y) in places {
            wheel(x, y, -20000.0);
        }
        shot(screen, &format!("{name}-end"));
        for (x, y) in places {
            wheel(x, y, 20000.0);
        }
        screen.dispatch_event(slint::platform::WindowEvent::PointerExited);
    }

    /// Ticket 039: every page of the demo, the stick test and calibration.
    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_large_text_pages() {
        let (screen, window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        for (size, room, text) in LARGE {
            large_size(&screen, &window, room, text);
            for (pad, name) in [(0, "elite"), (1, "seriesx")] {
                app.act(|s| s.select_pad(pad));
                for (mode, page) in crate::state::MODES {
                    app.act(|s| s.mode = mode);
                    let page = page.split(' ').next().unwrap().to_lowercase();
                    large_shots(&screen, &format!("large-{size}-{name}-{page}"));
                }
            }
            app.act(|s| s.select_pad(0));
            app.demo_time.set(Some(Duration::ZERO));
            app.act(|s| s.mode = Mode::Sticks);
            app.demo_at(Duration::from_secs_f32(1.9));
            large_shots(&screen, &format!("large-{size}-meter"));
            app.change_fix(fix::Entry::calibrate);
            app.demo_at(Duration::from_secs_f32(10.5));
            large_shots(&screen, &format!("large-{size}-calibrate"));
            app.change_fix(fix::Entry::cancel);
            app.demo_time.set(None);
        }
    }

    /// Ticket 039: the first screen with the longest command, the health list.
    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_large_text_first() {
        let (screen, window, app) = open([1180, 860], false, None);
        window.set_can_open_terminal(true);
        for (size, room, text) in LARGE {
            large_size(&screen, &window, room, text);
            window.set_health_page(false);
            app.show_checks(&first_checks("first-install-firmware"));
            large_shots(&screen, &format!("large-{size}-first"));
            window.set_health_page(true);
            large_shots(&screen, &format!("large-{size}-health"));
        }
    }

    /// Ticket 039: the save bar with a long error.
    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_large_text_save() {
        let temp = Temp::new("app-large-save");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        app.choose("None");
        let (ticket, job) = app.start_save().unwrap();
        app.show();
        let damaged: save::Runner = Arc::new(|_, _| {
            // As long as the helper's reason can be.
            let why = "the controller did not answer in time, and the second try \
                       after it was plugged in again did not answer either, so it \
                       was given up after the third try. "
                .repeat(2)
                .chars()
                .take(200)
                .collect();
            save::Ran::Failed(controla_core::write::Failure::Damaged(why))
        });
        app.on_saved(ticket, save::perform(&job, &damaged));
        for (size, room, text) in LARGE {
            large_size(&screen, &window, room, text);
            large_shots(&screen, &format!("large-{size}-save"));
        }
    }

    /// CPU time of the whole process or of this thread, in ms.
    fn cpu_ms(clock: libc::clockid_t) -> f64 {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `time` is a valid place for the answer, and nothing else is
        // touched.
        let done = unsafe { libc::clock_gettime(clock, &mut time) };
        assert_eq!(done, 0);
        time.tv_sec as f64 * 1e3 + time.tv_nsec as f64 / 1e6
    }

    /// On a quick screen the frames between two pictures are left out: the
    /// frame that shows a picture draws nothing, a timer wakes it half a
    /// frame before the next one, and each picture comes on its own screen
    /// frame, all steps the same. A touch brings back every frame at once.
    #[test]
    fn between_two_pictures_nothing_is_drawn() {
        let temp = Temp::new("app-idle-skips");
        let (_screen, window, app, _files) = elite(&temp, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        app.pace_by_screen();
        rest(&app);
        assert!(quiet(&app));
        // A screen of 165 Hz, and a window that draws when it is asked to:
        // at the next screen frame after it showed something, or at once.
        let period = Duration::from_secs_f64(1.0 / 165.0);
        let start = Instant::now();
        let slot = |at: Instant| (at - start).as_secs_f64() / period.as_secs_f64();
        let mut next = start;
        let (mut shown, mut drawn_between, mut missed) = (Vec::new(), 0, 0);
        let mut asked = true;
        // A busy test machine wakes late now and then: only pictures woken
        // on time, after a frame that came on time, are judged.
        let (mut synced, mut punctual) = (true, Vec::new());
        while start.elapsed() < Duration::from_millis(2500) {
            slint::platform::update_timers_and_animations();
            let pace = app.pace.get();
            let now = Instant::now();
            let due = matches!(pace, Pace::Due(_));
            if !(due || (asked && now >= next)) {
                std::thread::sleep(Duration::from_micros(300));
                continue;
            }
            let planned = match pace {
                Pace::Due(since) => since + app.stand.borrow().idle.rest_for().unwrap_or_default(),
                _ => next,
            };
            let pictures = app.stand.borrow().pictures;
            let whole = matches!(app.stand.borrow().idle.show(), Some(Show::Whole(_)));
            let draws = app.screen_frame();
            let new = app.stand.borrow().pictures != pictures;
            // What is drawn is shown at the next screen frame, and from
            // there it may draw again.
            let done = Instant::now();
            // Together less than the half frame that the wake has to spare.
            let spare = period.mul_f64(if due { 0.3 } else { 0.1 });
            let on_time = done.saturating_duration_since(planned) < spare;
            let at = slot(done).floor() + 1.0;
            next = start + period.mul_f64(at);
            asked = draws;
            if new {
                shown.push(at as i64);
                // Not drawn when woken: then it was not unpacked in time.
                punctual.push(due && on_time && synced);
            } else if draws && whole && !due {
                drawn_between += 1;
            } else if due {
                // Woken, but the picture was not unpacked yet.
                missed += 1;
            }
            if !due {
                synced = on_time;
            }
        }
        let every = app.stand.borrow().idle.every() as i64;
        assert!(every > 1);
        let steps: Vec<_> = shown.windows(2).map(|w| w[1] - w[0]).collect();
        let judged: Vec<_> = steps
            .iter()
            .zip(punctual.windows(2))
            .skip(steps.len() / 2)
            .filter(|(_, p)| p[0] && p[1])
            .map(|(s, _)| *s)
            .collect();
        println!("every {every}, not unpacked when woken {missed}: {judged:?}");
        // Alone the test judges nearly all; among many others, few.
        assert!(shown.len() > 20, "{steps:?}");
        assert!(judged.iter().all(|&s| s == every), "{judged:?}");
        assert!(drawn_between <= 2, "{drawn_between}");
        assert!(missed * 10 <= shown.len(), "{missed}");
        // Touched, it draws every frame again, now.
        app.touched();
        assert_eq!(app.pace.get(), Pace::Each);
        assert!(!app.skip.running());
    }

    /// Turning by itself it floats up and down, twice a round and not at the
    /// front or the back: from one frame to the next never more than its
    /// speed allows, from the start on and over rounds. Its box keeps its
    /// size, so that two buffers do. Woken at any angle, it goes on from
    /// where it is to where it belongs, with no jump and nothing beyond.
    #[test]
    fn it_floats_smoothly() {
        let temp = Temp::new("app-idle-float");
        let (_screen, window, app, _files) = elite(&temp, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        // At most this much a frame of 16 ms: quicker than the float ever is
        // at 60 Hz, and much slower than a jump.
        let most = 0.5;
        let drop = || app.stand.borrow().pose().drop;
        rest(&app);
        assert!(quiet(&app));
        let (mut last, mut low, mut high) = (drop(), 0.0_f32, 0.0_f32);
        let mut boxes = Vec::new();
        let mut sizes = Vec::new();
        for _ in 0..1600 {
            for _ in 0..50 {
                if !app.stand.borrow().waits() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            app.pass(FRAME);
            let now = drop();
            assert!((now - last).abs() <= most, "{last} {now}");
            (low, high, last) = (low.min(now), high.max(now), now);
            let yaw = app.stand.borrow().pose().yaw;
            // Not at all at the sides.
            assert!(now.abs() <= crate::idle::FLOAT * (2.0 * yaw).sin().abs() + 0.01);
            if let Some(part) = window.get_stage_box().to_rgb8() {
                let ptr = part.as_bytes().as_ptr();
                if !boxes.contains(&ptr) {
                    boxes.push(ptr);
                }
                if !sizes.contains(&(part.width(), part.height())) {
                    sizes.push((part.width(), part.height()));
                }
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(low < -11.5 && high > 11.5, "{low} {high}");
        assert!(
            boxes.len() <= 2 && sizes.len() == 1,
            "{} {sizes:?}",
            boxes.len()
        );
        // Woken at many angles, as it speeds up and at full speed.
        for frames in [7, 40, 95, 190, 260, 333, 420] {
            app.touched();
            rest(&app);
            assert!(quiet(&app));
            for _ in 0..frames {
                app.pass(FRAME);
                std::thread::sleep(Duration::from_millis(1));
            }
            let before = drop();
            app.pass(FRAME);
            let start = drop();
            app.touched();
            assert_eq!(drop(), start, "{frames}: no jump at the wake");
            // Its speed goes on too, and then changes only as a spring can.
            let (mut last, mut step, mut beyond) = (start, start - before, 0.0_f32);
            for _ in 0..3000 {
                app.pass(FRAME);
                let now = drop();
                assert!(
                    (now - last - step).abs() <= 0.15,
                    "{frames}: {step} {}",
                    now - last
                );
                assert!((now - last).abs() <= 1.0, "{frames}: {last} {now}");
                step = now - last;
                if now * start < 0.0 {
                    beyond = beyond.max(now.abs());
                }
                last = now;
                if !app.frames.running() {
                    break;
                }
            }
            assert!(beyond < 0.5, "{frames}: {start} went {beyond} beyond");
            assert_eq!(drop(), 0.0);
        }
    }

    /// Not in the layout without the stage; a window made that narrow stops it.
    #[test]
    fn without_the_stage_it_does_not_turn_by_itself() {
        let temp = Temp::new("app-idle-narrow");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        shot(&screen, "idle-narrow");
        window.global::<Motion>().set_calm(false);
        // Narrow, but the stage is there.
        screen.set_size(slint::PhysicalSize::new(800, 860));
        shot(&screen, "idle-narrow");
        rest(&app);
        assert!(window.get_night() && quiet(&app));
        app.pass(FRAME);
        assert!(app.stand.borrow().idle.on());
        screen.set_size(slint::PhysicalSize::new(700, 860));
        shot(&screen, "idle-narrow");
        assert!(!window.get_night());
        app.pass(FRAME);
        assert!(!app.stand.borrow().idle.on() && !app.frames.running());
        assert!(!quiet(&app));
    }

    /// A Series X has its own pictures of the turn, and turns by itself too.
    #[test]
    fn a_series_x_turns_by_itself() {
        let (screen, window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        app.act(|s| s.select_pad(1));
        shot(&screen, "idle-series-x");
        window.global::<Motion>().set_calm(false);
        rest(&app);
        assert_eq!(kind_of_turn(&app), Some(Kind::Standard));
        assert!(quiet(&app));
        by_itself(&app, &window, 60);
    }

    /// Without pictures of the turn, from the user's own pack, it does not.
    #[test]
    fn a_pack_without_a_turn_does_not_turn_by_itself() {
        let temp = Temp::new("app-idle-pack");
        own_pack(&temp.0, Kind::Standard);
        let (_screen, window, app) = open([1180, 860], true, Some(temp.0.clone()));
        app.set_controllers(&crate::demo::controllers());
        app.act(|s| s.select_pad(1));
        window.global::<Motion>().set_calm(false);
        rest(&app);
        assert!(!quiet(&app) && kind_of_turn(&app).is_none());
        // Its Triggers page shows the back of its own pictures.
        app.act(|s| s.mode = Mode::Triggers);
        rest(&app);
        let pose = app.stand.borrow().pose();
        assert!(pose.back() && pose.pitch == 0.0);
        assert!(app.models.stage_parts.iter().next().is_none());
        assert_eq!(app.hit(600.0, 400.0), None);
        app.act(|s| s.mode = Mode::Test);
        rest(&app);
        assert!(!quiet(&app) && !app.stand.borrow().pose().back());
    }

    /// The user's own pictures of an Elite: no turn, and the back on its
    /// Triggers page.
    #[test]
    fn an_elite_pack_without_a_turn() {
        let temp = Temp::new("app-pack-elite");
        own_pack(&temp.0, Kind::Elite2);
        let (_screen, window, app) = open([1180, 860], true, Some(temp.0.clone()));
        app.set_controllers(&crate::demo::controllers());
        window.global::<Motion>().set_calm(false);
        rest(&app);
        assert!(!quiet(&app) && kind_of_turn(&app).is_none());
        app.act(|s| s.mode = Mode::Triggers);
        rest(&app);
        let pose = app.stand.borrow().pose();
        assert!(pose.back() && pose.pitch == 0.0);
        assert!(!quiet(&app));
    }

    /// A pack whose back has no triggers drawn: the back is tilted to show
    /// them, for a Series X as for an Elite.
    #[test]
    fn a_pack_without_triggers_tilts_the_back() {
        let temp = Temp::new("app-pack-no-triggers");
        own_pack(&temp.0, Kind::Standard);
        let layout = temp.0.join("controla-x/pictures/standard/layout.json");
        let text = std::fs::read_to_string(&layout).unwrap();
        let mut json: serde_json::Value = serde_json::from_str(&text).unwrap();
        let back = json["back"].as_object_mut().unwrap();
        assert!(back.remove("triggers").is_some() && back.remove("behind").is_some());
        std::fs::write(&layout, json.to_string()).unwrap();
        let (_screen, _window, app) = open([1180, 860], true, Some(temp.0.clone()));
        app.set_controllers(&crate::demo::controllers());
        app.act(|s| s.select_pad(1));
        app.act(|s| s.mode = Mode::Triggers);
        assert!(kind_of_turn(&app).is_none());
        let pose = app.stand.borrow().pose();
        assert!(pose.back() && (pose.pitch + 0.35).abs() < 0.001);
    }

    /// The built-in Elite turns by itself; the Series X shown next has only
    /// the user's own pictures: nothing of the turn stays, and it rests in
    /// front.
    #[test]
    fn from_a_turn_to_a_pack_without_one() {
        let temp = Temp::new("app-pack-switch");
        own_pack(&temp.0, Kind::Standard);
        let (_screen, window, app) = open([1180, 860], true, Some(temp.0.clone()));
        app.set_controllers(&crate::demo::controllers());
        window.global::<Motion>().set_calm(false);
        rest(&app);
        assert_eq!(kind_of_turn(&app), Some(Kind::Elite2));
        assert!(quiet(&app));
        by_itself(&app, &window, 200);
        app.act(|s| s.select_pad(1));
        assert!(kind_of_turn(&app).is_none() && !app.stand.borrow().idle.on());
        rest(&app);
        let stand = app.stand.borrow();
        assert!(stand.photo && stand.body.as_ref().is_some_and(|b| !b.0));
        assert!(stand.pose().yaw.cos() > 0.999 && !stand.turning());
    }

    /// Elite, Series X, Elite: each time the pictures of the turn, the body
    /// and what is drawn belong to the one that is shown. At rest, in the
    /// middle of a turn and while it turns by itself.
    #[test]
    fn each_controller_shows_its_own_turn() {
        let (screen, window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        window.global::<Motion>().set_calm(false);
        let kinds = [Kind::Elite2, Kind::Standard, Kind::Elite2, Kind::Standard];
        let show = |kind: Kind| app.act(|s| s.select_pad(usize::from(kind == Kind::Standard)));
        let own = |kind: Kind| {
            let stand = app.stand.borrow();
            let body = stand.body.as_ref().map(|b| b.0);
            assert_eq!(kind_of_turn(&app), Some(kind));
            assert_eq!(body, Some(kind == Kind::Elite2), "{kind:?}");
        };
        // Red camo is red; the Elite is not.
        let red = || {
            let stage = whole_stage(&window);
            let pixels = stage.as_slice();
            let red = pixels.iter().filter(|p| p.r > 90 && p.r > 2 * p.g.max(p.b));
            red.count() as f32 / pixels.len() as f32
        };
        let looks = |kind: Kind| {
            let share = red();
            println!("{kind:?}: {share:.4} red");
            assert_eq!(share > 0.045, kind == Kind::Standard, "{kind:?}: {share}");
        };
        for kind in kinds {
            show(kind);
            rest(&app);
            own(kind);
            looks(kind);
        }
        shot(&screen, "own-turn-rest");
        // On its way to the side, from the pictures of the turn.
        for kind in kinds {
            app.lean([0.5, 0.0]);
            (0..12).for_each(|_| app.pass(FRAME));
            assert!(app.stand.borrow().turning() && !app.stand.borrow().photo);
            show(kind);
            app.pass(FRAME);
            own(kind);
            assert!(!app.stand.borrow().photo);
            looks(kind);
            app.lean([0.0; 2]);
            rest(&app);
        }
        // Turning by itself: the switch is a touch, and from there it goes
        // back with the pictures of the one shown now.
        for kind in kinds {
            rest(&app);
            assert!(quiet(&app));
            by_itself(&app, &window, 40);
            show(kind);
            assert!(!app.stand.borrow().idle.on());
            app.pass(FRAME);
            own(kind);
            looks(kind);
            assert!(way_back(&app).abs() <= PI + 0.05);
            own(kind);
        }
        // Turning by itself while the pictures change under it: it stops, and
        // shows nothing of the other.
        assert!(quiet(&app));
        by_itself(&app, &window, 40);
        app.inner.borrow_mut().state.select_pad(0);
        // Between two whole pictures nothing is drawn.
        for _ in 0..10 {
            app.pass(FRAME);
            if !app.stand.borrow().idle.on() {
                break;
            }
        }
        own(Kind::Elite2);
        assert!(!app.stand.borrow().idle.on());
        looks(Kind::Elite2);
        rest(&app);
    }

    /// Its Triggers page shows its back, as for the Elite, and the triggers go
    /// in as far as the range of each side says. Nothing there is clicked.
    #[test]
    fn the_triggers_page_of_a_series_x() {
        let temp = Temp::new("app-series-x-triggers");
        let (screen, window, app, _fake) = series_x(&temp, [1180, 860]);
        app.act(|s| s.mode = Mode::Triggers);
        shot(&screen, "series-x-triggers-back");
        let pose = app.stand.borrow().pose();
        assert!(window.get_night() && pose.back());
        assert_eq!((pose.pitch, pose.pull), (0.0, [0.0; 2]));
        let slide = |i: usize, v: i32| {
            let part = pc::sliders(Mode::Triggers)[i].0;
            app.change_pc(|e, _| e.slide(part, v));
        };
        slide(0, 30);
        slide(1, 80);
        let pull = app.stand.borrow().pose().pull;
        assert!((pull[0] - 0.7).abs() < 0.001 && (pull[1] - 0.2).abs() < 0.001);
        assert!(app.models.stage_parts.iter().next().is_none());
        for y in 0..20 {
            assert_eq!(app.hit(300.0, y as f32 * 40.0), None);
        }
        // No paddles to show, and back to the front.
        assert!(!window.get_elite() && window.get_test_hint().is_empty());
        app.act(|s| s.mode = Mode::Buttons);
        assert!(!app.stand.borrow().pose().back());
        assert!(!app
            .models
            .stage_parts
            .iter()
            .any(|p| p.name.starts_with('P')));
    }

    /// The window as if the test ran: a session that reads nothing of this
    /// system, and the number its states come with.
    fn testing(app: &App) -> u64 {
        app.act(|s| s.mode = Mode::Test);
        let live = app.live.borrow();
        let session = live.session.as_ref().unwrap();
        assert!(session.reader.is_none());
        session.generation
    }

    fn live(pressed: &[&'static str], sticks: [[f32; 2]; 2], triggers: [f32; 2]) -> LiveState {
        LiveState {
            pressed: pressed.iter().copied().collect(),
            sticks,
            triggers,
        }
    }

    /// The Test page turns by itself after the same quiet; a stick that
    /// trembles at rest does not stop it, but any use does, and a press is in
    /// the list at once. While something is held it does not begin, and the
    /// quiet begins again once it is let go.
    #[test]
    fn the_test_page_turns_by_itself() {
        test_page_for(Kind::Elite2);
    }

    #[test]
    fn the_test_page_of_a_series_x_turns_by_itself() {
        test_page_for(Kind::Standard);
    }

    fn test_page_for(kind: Kind) {
        let temp = Temp::new(&format!("app-test-idle-{kind:?}"));
        let (_screen, window, app, _fakes) = either(&temp, kind, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        let generation = testing(&app);
        let hear = |state: LiveState| {
            app.on_live(generation, Update::State(state, Meters::default(), None));
        };
        rest(&app);
        // Not before the quiet is over.
        app.rested(Instant::now());
        assert!(!app.stand.borrow().idle.on());
        assert!(quiet(&app));
        assert_eq!(kind_of_turn(&app), Some(kind));
        by_itself(&app, &window, 40);
        // The pointer does not turn it here.
        app.lean([0.8, 0.0]);
        assert_eq!(app.stand.borrow().spin.target, 0.0);
        let trembles = live(&[], [[0.06, -0.09], [0.0, 0.1]], [0.03, 0.0]);
        hear(trembles.clone());
        hear(live(&[], [[0.05, -0.1], [0.02, 0.1]], [0.0; 2]));
        by_itself(&app, &window, 20);
        // A press: it stops, and the list says so while it still turns back.
        let touched = app.touched.get();
        hear(live(&["A"], [[0.06, -0.09], [0.0, 0.1]], [0.0; 2]));
        assert!(!app.stand.borrow().idle.on() && app.touched.get() > touched);
        let pressed: Vec<_> = app.models.pressed.iter().map(|p| p.to_string()).collect();
        assert_eq!(pressed, [state::name("A")]);
        assert!(way_back(&app).abs() <= PI + 0.05);
        assert!(app.stand.borrow().pose().yaw.cos() > 0.999);
        assert!(!window.get_turning());
        // Back in front, the marks and stick dots are there.
        let down = app.models.marks.iter().filter(|m| m.down).count();
        assert_eq!(down, 1);
        assert_eq!(app.models.dots.row_count(), 2);
        // Held, it does not begin; let go, the quiet begins from there.
        assert!(!quiet(&app));
        hear(live(&["A"], [[0.0; 2]; 2], [0.0; 2]));
        assert!(!quiet(&app));
        let before = app.touched.get();
        std::thread::sleep(Duration::from_millis(2));
        hear(trembles.clone());
        assert!(app.touched.get() > before && app.quiet.running());
        app.rested(Instant::now() + QUIET - Duration::from_millis(100));
        assert!(!app.stand.borrow().idle.on());
        assert!(quiet(&app));
        // A trigger, a stick and their changes count as well.
        for used in [
            live(&[], [[0.0; 2]; 2], [0.05, 0.0]),
            live(&[], [[0.0; 2], [0.0, 0.16]], [0.0; 2]),
        ] {
            by_itself(&app, &window, 10);
            hear(used.clone());
            assert!(!app.stand.borrow().idle.on());
            rest(&app);
            assert!(!quiet(&app));
            let mut more = used;
            more.triggers[0] *= 2.0;
            more.sticks[1][1] *= 2.0;
            hear(more);
            hear(trembles.clone());
            rest(&app);
            assert!(quiet(&app));
        }
        // Gone while held: the quiet begins again from there too.
        by_itself(&app, &window, 10);
        hear(live(&[], [[0.0; 2]; 2], [0.5, 0.5]));
        rest(&app);
        assert!(!quiet(&app));
        let before = app.touched.get();
        std::thread::sleep(Duration::from_millis(2));
        app.on_live(generation, Update::Gone);
        assert!(app.touched.get() > before);
        rest(&app);
        assert!(quiet(&app));
    }

    /// What the stick test has measured, left and right.
    fn measured(app: &App) -> (Vec<usize>, usize) {
        let live = app.live.borrow();
        let rests = live
            .meters
            .as_ref()
            .map_or_else(Vec::new, |m| m.iter().map(|r| r.rests).collect());
        let trail = live.trail.iter().map(VecDeque::len).sum();
        (rests, trail)
    }

    /// Another controller, another page, the health page and Start over
    /// each begin anew: never one controller's numbers for another.
    #[test]
    fn the_stick_test_starts_over() {
        let (_screen, window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        app.act(|s| s.mode = Mode::Sticks);
        app.demo_at(Duration::from_secs(10));
        let (rests, trail) = measured(&app);
        assert!(rests.iter().all(|&r| r > 1) && trail == 0, "{rests:?}");
        let verdicts: Vec<_> = app.models.meters.iter().map(|m| m.verdict).collect();
        assert_eq!(verdicts, ["Centered", "Drifts a little"]);
        let once = |change: &dyn Fn()| {
            // A new round of the demo, measured to the end.
            app.demo_time.set(Some(Duration::ZERO));
            app.live.borrow_mut().close();
            app.update_live();
            app.demo_at(Duration::from_secs(10));
            assert!(measured(&app).0.iter().all(|&r| r > 1));
            change();
            app.demo_at(Duration::from_secs(10));
            assert_eq!(measured(&app), (vec![0, 0], 0));
            let verdicts: Vec<_> = app.models.meters.iter().map(|m| m.verdict).collect();
            assert_eq!(verdicts, ["Let go of the stick"; 2]);
        };
        once(&|| app.act(|s| s.select_pad(1)));
        once(&|| app.act(|s| s.select_pad(0)));
        once(&|| window.invoke_start_over());
        // Another page and the health page end it.
        app.act(|s| s.mode = Mode::Light);
        assert!(app.live.borrow().session.is_none() && !window.get_meter());
        app.act(|s| s.mode = Mode::Sticks);
        assert!(app.live.borrow().session.is_some() && window.get_meter());
        window.set_health_page(true);
        app.update_live();
        assert!(app.live.borrow().session.is_none());
        assert!(!app.meter_clock.running() && !app.meter_wake.running());
    }

    /// A disconnect forgets what was measured; the next connection is new.
    #[test]
    fn a_disconnect_starts_the_stick_test_over() {
        let temp = Temp::new("app-sticks-gone");
        let (_screen, window, app, _files) = elite(&temp, [1180, 860]);
        app.act(|s| s.mode = Mode::Sticks);
        let generation = app.live.borrow().session.as_ref().unwrap().generation;
        let mut meters = Meters::default();
        meters[1].rests = 3;
        meters[1].off = Some(2.5);
        let moved = live(&[], [[0.0; 2], [0.6, 0.0]], [0.0; 2]);
        app.on_live(
            generation,
            Update::State(live(&[], [[0.0; 2]; 2], [0.0; 2]), meters.clone(), None),
        );
        app.on_live(generation, Update::State(moved, meters, None));
        assert_eq!(measured(&app), (vec![0, 3], 1));
        assert_eq!(
            app.models.meters.row_data(1).unwrap().rest,
            "At rest 2.5 % off"
        );
        app.on_live(generation, Update::Gone);
        assert_eq!(measured(&app), (vec![], 0));
        assert!(window.get_test_note().contains("disconnected"));
        assert_eq!(
            app.live.borrow().session.as_ref().unwrap().mode,
            Mode::Sticks
        );
    }

    /// A stick that rests off the middle, as one that drifts, does not keep
    /// the controller from turning; a stick that is moved does.
    #[test]
    fn a_drifting_stick_does_not_keep_it_awake() {
        let temp = Temp::new("app-sticks-awake");
        let (_screen, window, app, _files) = elite(&temp, [1180, 860]);
        window.global::<Motion>().set_calm(false);
        app.act(|s| s.mode = Mode::Sticks);
        let generation = app.live.borrow().session.as_ref().unwrap().generation;
        let hear = |sticks: [[f32; 2]; 2], resting: bool| {
            let mut meters = Meters::default();
            meters.iter_mut().for_each(|m| m.resting = resting);
            app.on_live(
                generation,
                Update::State(live(&[], sticks, [0.0; 2]), meters, None),
            );
        };
        let drifts = [[0.18, 0.0], [0.0; 2]];
        hear(drifts, true);
        rest(&app);
        assert!(quiet(&app));
        by_itself(&app, &window, 20);
        hear([[0.17, 0.01], [0.0; 2]], true);
        assert!(app.stand.borrow().idle.on());
        // Moved: it stops and stands straight, and does not begin while held.
        hear([[0.6, 0.0], [0.0; 2]], false);
        assert!(!app.stand.borrow().idle.on());
        rest(&app);
        assert!(!quiet(&app));
        assert!(app.stand.borrow().pose().yaw.cos() > 0.999);
        hear(drifts, true);
        rest(&app);
        assert!(quiet(&app));
    }

    /// The trail fades out after the last movement, and then nothing runs:
    /// until the demo sticks move again.
    #[test]
    fn the_trail_fades_and_the_clock_stops() {
        let (_screen, _window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        app.act(|s| s.mode = Mode::Sticks);
        app.demo_at(Duration::from_secs(2));
        let drawn = |app: &App| {
            let parts = app
                .models
                .trails
                .iter()
                .flat_map(|t| t.iter().collect::<Vec<_>>());
            parts.filter(|p| !p.commands.is_empty()).count()
        };
        assert!(drawn(&app) > 6 && app.meter_clock.running());
        app.demo_at(Duration::from_secs(9));
        assert!(drawn(&app) > 0 && app.meter_clock.running());
        app.demo_at(Duration::from_millis(10_300));
        assert_eq!(drawn(&app), 0);
        assert!(!app.meter_clock.running() && app.meter_wake.running());
        // Nothing moves at rest, so nothing new is shown.
        let spots: Vec<_> = app.models.spots.iter().collect();
        app.demo_at(Duration::from_millis(12_000));
        assert_eq!(app.models.spots.iter().collect::<Vec<_>>(), spots);
    }

    /// Below the 0.8 % a stick trembles, it is not shown again and adds
    /// nothing to the trail.
    #[test]
    fn trembling_draws_nothing() {
        let mut trail = Trail::default();
        let mut spots = None;
        let ms = Duration::from_millis;
        add_to_trail(&mut trail, &mut spots, ms(0), [[0.1, 0.0], [0.0; 2]]);
        for i in 1..100 {
            let shake = if i % 2 == 0 { 0.005 } else { -0.005 };
            add_to_trail(
                &mut trail,
                &mut spots,
                ms(i * 4),
                [[0.1 + shake, 0.0], [0.0, shake]],
            );
        }
        assert_eq!(spots, Some([[0.1, 0.0], [0.0; 2]]));
        assert!(trail.iter().all(VecDeque::is_empty));
        add_to_trail(&mut trail, &mut spots, ms(500), [[0.5, 0.0], [0.0; 2]]);
        assert_eq!(trail[0].len(), 1);
        assert_eq!(trail_parts(&trail[0], ms(600)).len(), TRAIL_PARTS);
        add_to_trail(&mut trail, &mut spots, ms(1600), [[0.5, 0.0], [0.0; 2]]);
        assert!(trail[0].is_empty());
        // The ring: an arc for each direction that is done, none without.
        assert_eq!(ring(0), "");
        assert_eq!(ring(0b101).matches('A').count(), 2);
    }

    #[test]
    #[ignore = "writes pictures"]
    fn film_of_the_start_and_the_mouse() {
        let (screen, window, app) = open([1180, 860], true, None);
        window.global::<Motion>().set_calm(false);
        app.set_controllers(&crate::demo::controllers());
        for i in 0..40 {
            shot(&screen, &format!("start-{i:02}"));
            app.pass(FRAME);
            std::thread::sleep(FRAME);
        }
        // Slowly over the whole width, as a hand does it.
        for i in 0..120 {
            app.lean([i as f32 / 59.5 - 1.0, 0.0]);
            app.pass(FRAME);
            shot(&screen, &format!("mouse-{i:03}"));
            std::thread::sleep(FRAME);
        }
    }

    #[test]
    #[ignore = "writes pictures"]
    fn film_of_the_turn() {
        let temp = Temp::new("app-film-turn");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        shot(&screen, "round-000");
        window.global::<Motion>().set_calm(false);
        for i in 1..=120 {
            if i == 1 || i == 61 {
                app.act(|s| s.flip());
            }
            app.pass(FRAME);
            shot(&screen, &format!("round-{i:03}"));
            std::thread::sleep(FRAME);
        }
    }

    #[test]
    #[ignore = "writes pictures"]
    fn film_of_the_pages() {
        let temp = Temp::new("app-film");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        shot(&screen, "film-start");
        window.global::<Motion>().set_calm(false);
        let film = |name: &str| {
            for i in 0..12 {
                (0..5).for_each(|_| app.pass(FRAME));
                shot(&screen, &format!("film-{name}-{i:02}"));
            }
        };
        app.act(|s| s.mode = Mode::Triggers);
        app.slide(0, 100);
        film("front");
        app.lean([1.0, 1.0]);
        film("lean-a");
        app.lean([-1.0, -1.0]);
        film("lean-b");
        app.lean([0.0, 0.0]);
        app.act(|s| s.select_part("P2"));
        film("paddles");
        app.act(|s| s.mode = Mode::Triggers);
        film("again");
        app.act(|s| s.mode = Mode::Sticks);
        film("sticks");
        app.act(|s| s.mode = Mode::Test);
        film("test");
    }

    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_night_triggers_demo() {
        let (screen, _window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        app.act(|s| s.mode = Mode::Triggers);
        shot(&screen, "trig-demo");
        app.act(|s| s.select_pad(1));
        app.act(|s| s.mode = Mode::Triggers);
        shot(&screen, "trig-standard");
    }

    #[test]
    fn other_controllers_say_so() {
        let (_screen, window, app) = open([1180, 900], false, None);
        let pads = [pad("gip0.0", Kind::Standard)];
        app.track(&pads);
        app.set_controllers(&pads);
        let names: Vec<_> = app.models.modes.iter().map(|m| m.name).collect();
        assert_eq!(
            names,
            ["Buttons", "Sticks", "Triggers", "Vibration", "Test"]
        );
        assert_eq!(app.models.profiles.row_count(), 0);
        // An older driver: how things are, and nothing to change.
        for mode in [Mode::Buttons, Mode::Triggers, Mode::Light] {
            app.act(|s| s.mode = mode);
            let page = window.get_page();
            assert!(
                [Page::ViewButtons, Page::ViewTriggers, Page::ViewLight].contains(&page),
                "{page:?}"
            );
            assert_eq!(window.get_view_note(), pc::OLD_DRIVER);
            assert!(!window.get_can_change() && !window.get_can_save());
            assert!(!window.get_can_reset() && !window.get_can_read_again());
            assert_eq!(app.models.keys.row_count(), 0);
            assert_eq!(window.get_pc_line(), "");
            let lines: Vec<_> = app.models.real_lines.iter().collect();
            assert!(!lines.iter().any(|l| l.contains("profile")), "{lines:?}");
        }
        app.act(|s| s.mode = Mode::Triggers);
        let values: Vec<_> = app.models.sliders.iter().map(|s| s.value).collect();
        assert_eq!(values, [100, 100]);
        app.act(|s| s.mode = Mode::Buttons);
        let share = app.models.left.iter().find(|e| e.id == "Share").unwrap();
        assert_eq!((share.value.as_str(), share.changed), ("Share", false));
        assert!(app.models.left.iter().all(|e| !e.id.starts_with('P')));
        assert_eq!(window.get_test_hint(), "");
    }

    /// A Series X on made-up folders.
    fn series_x(
        temp: &Temp,
        size: [u32; 2],
    ) -> (Rc<MinimalSoftwareWindow>, AppWindow, Rc<App>, pc::fake::Pad) {
        let fake = pc::fake::Pad::new(&temp.0, 0, 43, true);
        let root = Root::new(&temp.0);
        let helper: save::Runner = Arc::new(|_, _| panic!("no Elite here"));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let pc_helper = pc::fake::helper(&temp.0, calls);
        let (screen, window, app) = open_with(size, false, None, root, helper, pc_helper);
        window.set_health("Everything works".into());
        let mut pads = [pad("gip0.0", Kind::Standard)];
        pads[0].model = "Series X|S".into();
        app.track(&pads);
        app.set_controllers(&pads);
        (screen, window, app, fake)
    }

    #[test]
    fn the_pages_of_a_series_x() {
        let temp = Temp::new("app-series-x");
        let (_screen, window, app, fake) = series_x(&temp, [1180, 860]);
        assert_eq!(app.models.tabs.row_data(0).unwrap().name, "Series X|S");
        assert_eq!(window.get_pc_line(), pc::KEPT);
        assert_eq!(window.get_page(), Page::ViewButtons);
        assert_eq!(window.get_view_note(), "Choose what it sends in games.");
        app.act(|s| s.select_part("Share"));
        let keys: Vec<_> = app.models.keys.iter().map(|k| k.id).collect();
        assert_eq!(keys.len(), 14);
        assert_eq!(&keys[12..], ["Share", "None"]);
        assert!(
            app.models
                .keys
                .iter()
                .find(|k| k.id == "Share")
                .unwrap()
                .pressed
        );
        app.change_pc(|e, part| e.choose(part, "A"));
        let share = app.models.left.iter().find(|e| e.id == "Share").unwrap();
        assert_eq!((share.value.as_str(), share.changed), ("A", true));
        let lines: Vec<_> = app.models.real_lines.iter().collect();
        assert_eq!(
            lines,
            ["Sends: A", "Not saved yet. It sends Share until you save."]
        );
        assert_eq!(window.get_save_text(), "Not saved yet: 1 change.");
        assert!(window.get_can_save() && window.get_can_reset());
        assert_eq!(window.get_save_word(), "Save");
        // Only in memory.
        assert_eq!(fake.settings(), controla_core::pc::Settings::default());

        app.act(|s| s.mode = Mode::Triggers);
        assert_eq!(window.get_page(), Page::ViewTriggers);
        let slide = |i: usize, v: i32| {
            let part = pc::sliders(Mode::Triggers)[i].0;
            app.change_pc(|e, _| e.slide(part, v));
        };
        slide(0, 0);
        slide(1, 55);
        let values: Vec<_> = app
            .models
            .sliders
            .iter()
            .map(|s| (s.value, s.minimum))
            .collect();
        assert_eq!(values, [(1, 1), (55, 1)]);
        assert_eq!(window.get_save_text(), "Not saved yet: 3 changes.");
        app.act(|s| s.mode = Mode::Light);
        assert_eq!(window.get_page(), Page::ViewLight);
        let labels: Vec<_> = app.models.sliders.iter().map(|s| s.label).collect();
        assert_eq!(labels, ["Left grip", "Right grip"]);
        assert_eq!(app.models.groups.row_count(), 1);

        // Reset fills in the defaults; saving is another click.
        app.change_pc(|e, _| e.reset());
        assert_eq!(window.get_save_text(), "");
        assert!(!window.get_can_reset());
        app.change_pc(|e, part| e.choose(part, "B"));
        app.act(|s| s.select_part("X"));
        app.change_pc(|e, part| e.choose(part, "Y"));
        app.undo();
        assert_eq!(window.get_save_text(), "");
        let x = app.models.right.iter().find(|e| e.id == "X").unwrap();
        assert_eq!((x.value.as_str(), x.changed), ("X", false));

        // The fixed ones.
        for (part, line) in [
            ("View", "The controller always sends this button as itself."),
            ("RT", "Triggers can't send another button."),
        ] {
            app.act(|s| s.select_part(part));
            let lines: Vec<_> = app.models.real_lines.iter().collect();
            assert_eq!(lines, [line]);
            assert_eq!(app.models.keys.row_count(), 0);
        }
        // What the Test page says follows what the driver holds.
        app.act(|s| s.mode = Mode::Test);
        assert_eq!(
            (window.get_page(), window.get_test_hint().as_str()),
            (Page::Test, "")
        );
        fake.set(&pc::demo());
        app.track(&[pad("gip0.0", Kind::Standard)]);
        assert_eq!(window.get_test_hint(), pc::TEST_HINT);
    }

    #[test]
    fn save_a_series_x() {
        let temp = Temp::new("app-series-x-save");
        let (_screen, window, app, fake) = series_x(&temp, [1180, 860]);
        app.act(|s| s.select_part("Share"));
        app.change_pc(|e, part| e.choose(part, "A"));
        let (ticket, job) = app.start_pc_save().unwrap();
        assert_eq!(job.connection, "input43");
        app.show();
        assert!(window.get_save_text().starts_with("Enter your password"));
        assert!(!window.get_can_save() && !window.get_can_reset());
        assert!(app.start_pc_save().is_none());
        // Cancelled: the change stays.
        let cancel: pc::Runner = Arc::new(|_, _, _| save::Ran::Cancelled);
        app.on_pc_saved(ticket, pc::perform(&job, &cancel));
        assert_eq!(
            window.get_save_text(),
            "Cancelled, nothing was saved. Not saved yet: 1 change."
        );
        let (ticket, job) = app.start_pc_save().unwrap();
        app.on_pc_saved(ticket, pc::perform(&job, &app.places.pc_helper));
        assert_eq!(window.get_save_text(), "Saved and checked.");
        let share = controla_core::pc::Control::Share;
        assert_eq!(fake.settings().button(share), pc::TARGETS[0].1);
        assert!(!window.get_can_save());
        let lines: Vec<_> = app.models.real_lines.iter().collect();
        assert_eq!(lines, ["Sends: A"]);
        // The next poll reads the same.
        app.track(&[pad("gip0.0", Kind::Standard)]);
        assert_eq!(window.get_save_text(), "Saved and checked.");
    }

    #[test]
    fn an_elite_and_a_series_x_saved_one_after_the_other() {
        let temp = Temp::new("app-two-saves");
        let files = Files::new(&temp.0);
        let fake = pc::fake::Pad::new(&temp.0, 1, 44, true);
        let root = Root::new(&temp.0);
        let calls = Arc::new(Mutex::new(Vec::new()));
        let pc_helper = pc::fake::helper(&temp.0, calls.clone());
        let home = Some(temp.0.clone());
        let (_screen, window, app) = open_with(
            [1180, 860],
            false,
            home,
            root.clone(),
            files.helper(),
            pc_helper,
        );
        let mut pads = [pad("gip0.0", Kind::Elite2), pad("gip1.0", Kind::Standard)];
        pads[0].link = Link::Usb;
        app.track(&pads);
        app.set_controllers(&pads);
        app.on_read(1, stored::read(&root, "gip0.0"));
        // The Elite first.
        app.act(|s| s.select_pad(0));
        app.act(|s| s.select_slot(0));
        app.act(|s| s.select_part("A"));
        app.choose("B");
        let (elite_ticket, elite_job) = app.start_save().unwrap();
        // Meanwhile the Series X waits for it.
        app.act(|s| s.select_pad(1));
        app.act(|s| s.select_part("B"));
        app.change_pc(|e, part| e.choose(part, "X"));
        assert!(app.start_pc_save().is_none());
        app.show();
        assert_eq!(
            window.get_save_text(),
            format!("{ANOTHER_SAVE} Not saved yet: 1 change.")
        );
        app.on_saved(elite_ticket, save::perform(&elite_job, &app.places.helper));
        let (ticket, job) = app.start_pc_save().unwrap();
        // And the Elite waits for the Series X.
        app.act(|s| s.select_pad(0));
        app.act(|s| s.select_part("X"));
        app.choose("Y");
        assert!(app.start_save().is_none());
        app.act(|s| s.select_pad(1));
        app.on_pc_saved(ticket, pc::perform(&job, &app.places.pc_helper));
        assert_eq!(window.get_save_text(), "Saved and checked.");
        assert_eq!(*calls.lock().unwrap(), ["gip1.0 input44 B:B:X"]);
        let b = controla_core::pc::Control::Button(controla_core::profile::Input::B);
        assert_eq!(fake.settings().button(b), pc::TARGETS[2].1);
        app.act(|s| s.select_pad(0));
        let (ticket, job) = app.start_save().unwrap();
        app.on_saved(ticket, save::perform(&job, &app.places.helper));
        assert_eq!(window.get_save_text(), "Saved and checked.");
    }

    /// Who is listened to, and the number of each listener.
    type Ears = Rc<RefCell<Vec<(String, u64)>>>;

    /// An Elite at gip0.0 (input40) and a Series X at gip1.0 (input44), each
    /// with a listener that hears what the test says.
    fn two_in_hands(temp: &Temp) -> (AppWindow, Rc<App>, Ears, pc::fake::Pad, Vec<Controller>) {
        let files = Files::new(&temp.0);
        let elite_input = temp
            .0
            .join("sys/bus/xone-gip/devices/gip0.0/input/input40/id");
        std::fs::create_dir_all(&elite_input).unwrap();
        std::fs::write(elite_input.join("product"), "0b00\n").unwrap();
        let fake = pc::fake::Pad::new(&temp.0, 1, 44, true);
        let heard: Ears = Rc::default();
        let devices = Rc::new(RefCell::new(Vec::new()));
        let listen: Rc<follow::Start> = {
            let (heard, devices) = (heard.clone(), devices.clone());
            Rc::new(move |id: &Identity, generation| {
                heard.borrow_mut().push((id.id.clone(), generation));
                let (device, reader) = follow::fake::reader();
                devices.borrow_mut().push(device);
                Some(reader)
            })
        };
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen.clone()))).unwrap();
        let window = AppWindow::new().unwrap();
        window.global::<Motion>().set_calm(true);
        screen.set_size(slint::PhysicalSize::new(1180, 860));
        window.show().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let places = Places {
            root: Root::new(&temp.0),
            data_home: Some(temp.0.clone()),
            home: Some(temp.0.clone()),
            helper: files.helper(),
            pc_helper: pc::fake::helper(&temp.0, calls),
            stick_helper: Arc::new(|_, _, _| panic!("no stick correction here")),
            listen,
            start: no_start(),
        };
        let (_screen, window, app) = open_places(screen, window, false, places);
        let mut pads = vec![pad("gip0.0", Kind::Elite2), pad("gip1.0", Kind::Standard)];
        pads[0].link = Link::Usb;
        app.track(&pads);
        app.set_controllers(&pads);
        (window, app, heard, fake, pads)
    }

    /// Who was listened to last.
    fn listened(heard: &Ears) -> String {
        heard.borrow().last().unwrap().0.clone()
    }

    fn press(app: &App, heard: &Ears, name: &str) {
        let generation = heard.borrow().iter().rev().find(|h| h.0 == name).unwrap().1;
        app.on_heard(generation, Heard::Press);
    }

    #[test]
    fn the_window_follows_the_controller_in_the_hands() {
        let temp = Temp::new("app-in-hands");
        let (window, app, heard, _fake, pads) = two_in_hands(&temp);
        // At the start: the one connected last, the other one listened to.
        assert_eq!(window.get_pad(), 1);
        assert_eq!(app.listeners.borrow().running(), 1);
        assert_eq!(listened(&heard), "gip0.0");
        // A press on the Elite: the page stays, as it has one too.
        app.act(|s| s.mode = Mode::Triggers);
        let touched = app.touched.get();
        press(&app, &heard, "gip0.0");
        assert_eq!((window.get_pad(), window.get_mode()), (0, 2));
        assert!(app.touched.get() > touched, "a switch is a touch");
        assert_eq!(listened(&heard), "gip1.0");
        assert_eq!(app.listeners.borrow().running(), 1);
        // A late message of the listener that ended changes nothing.
        let old = heard.borrow()[0].1;
        app.on_heard(old, Heard::Press);
        assert_eq!(window.get_pad(), 0);
        // The Sticks page: the Series X has one too, so it stays.
        app.act(|s| s.mode = Mode::Sticks);
        press(&app, &heard, "gip1.0");
        assert_eq!((window.get_pad(), window.get_mode()), (1, 1));
        app.act(|s| s.mode = Mode::Buttons);

        // Unsaved changes: only a mark, and a click works as always.
        app.change_pc(|e, part| e.choose(part, "B"));
        press(&app, &heard, "gip0.0");
        assert_eq!(window.get_pad(), 1);
        assert!(app.models.tabs.row_data(0).unwrap().marked);
        assert!(!app.models.tabs.row_data(1).unwrap().marked);
        app.undo();
        assert_eq!(window.get_pad(), 1, "no switch later on");
        window.invoke_pick_pad(0);
        assert_eq!(window.get_pad(), 0);
        assert!(!app.models.tabs.row_data(0).unwrap().marked);
        // After the click the rules go on.
        press(&app, &heard, "gip1.0");
        assert_eq!(window.get_pad(), 1);

        // Neither while it saves, nor while it vibrates.
        let (ticket, _job) = {
            app.change_pc(|e, part| e.choose(part, "X"));
            app.start_pc_save().unwrap()
        };
        press(&app, &heard, "gip0.0");
        assert_eq!(window.get_pad(), 1);
        let report = pc::Report {
            text: "Cancelled, nothing was saved.".into(),
            settings: None,
        };
        app.on_pc_saved(ticket, report);
        app.undo();
        let shaking = app.live.borrow_mut().rumbler.start(|| Ok(Box::new(())));
        assert!(shaking.unwrap());
        press(&app, &heard, "gip0.0");
        assert_eq!(window.get_pad(), 1);
        app.live.borrow_mut().rumbler.stop();

        // Neither while a slider is held, nor on the health page.
        window.global::<Hand>().set_held(true);
        press(&app, &heard, "gip0.0");
        assert_eq!(window.get_pad(), 1);
        window.global::<Hand>().set_held(false);
        window.set_health_page(true);
        press(&app, &heard, "gip0.0");
        assert_eq!(window.get_pad(), 1);
        window.set_health_page(false);
        press(&app, &heard, "gip0.0");
        assert_eq!(window.get_pad(), 0);

        // The window closes: no thread is left.
        app.track(&pads);
        app.stop_live();
        assert_eq!(app.listeners.borrow().running(), 0);
    }

    #[test]
    fn swapped_names_show_the_new_one_with_its_own_pages() {
        let temp = Temp::new("app-in-hands-swap");
        let (window, app, _heard, fake, pads) = two_in_hands(&temp);
        assert_eq!((window.get_pad(), window.get_elite()), (1, false));
        app.change_pc(|e, part| e.choose(part, "B"));
        // Both left and came back in the other order: gip0.0 is the Series X.
        let devices = temp.0.join("sys/bus/xone-gip/devices");
        let elite_dir = devices.join("gip0.0/input");
        std::fs::remove_dir_all(&elite_dir).unwrap();
        std::fs::remove_dir_all(devices.join("gip1.0/input")).unwrap();
        let series = pc::fake::Pad::new(&temp.0, 0, 61, true);
        let elite_input = devices.join("gip1.0/input/input60/id");
        std::fs::create_dir_all(&elite_input).unwrap();
        std::fs::write(elite_input.join("product"), "0b00\n").unwrap();
        std::fs::remove_file(fake.dir().join("settings")).unwrap();
        let mut swapped = vec![pad("gip0.0", Kind::Standard), pad("gip1.0", Kind::Elite2)];
        swapped[1].link = Link::Usb;
        app.track(&swapped);
        app.set_controllers(&swapped);
        // The one connected last, with its own pages, and no change carried over.
        assert_eq!((window.get_pad(), window.get_elite()), (0, false));
        assert_eq!(app.current_id().as_deref(), Some("gip0.0"));
        assert_eq!(window.get_save_text(), "");
        assert_eq!(
            app.inner
                .borrow()
                .pcs
                .get("gip0.0")
                .unwrap()
                .identity
                .connection,
            "input61"
        );
        assert!(!app.models.tabs.row_data(1).unwrap().marked);
        assert_eq!(series.settings(), controla_core::pc::Settings::default());
        drop(pads);
    }

    #[test]
    fn health_page_and_one_controller_connecting() {
        let temp = Temp::new("app-in-hands-health");
        let fake = pc::fake::Pad::new(&temp.0, 0, 43, true);
        let root = Root::new(&temp.0);
        let helper: save::Runner = Arc::new(|_, _| panic!("no Elite here"));
        let (_screen, window, app) = open_on([1180, 860], false, None, root, helper);
        app.track(&[]);
        app.set_controllers(&[]);
        window.set_health_page(true);
        let pads = [pad(&fake.name, Kind::Standard)];
        app.track(&pads);
        app.set_controllers(&pads);
        assert_eq!(app.current_id().as_deref(), Some("gip0.0"));
        assert!(!app.models.tabs.row_data(0).unwrap().marked);
    }

    #[test]
    fn holding_a_slider_is_known_to_the_window() {
        let temp = Temp::new("app-hand");
        let (screen, window, app, _fake) = series_x(&temp, [1180, 860]);
        app.act(|s| s.mode = Mode::Light);
        shot(&screen, "hand");
        let left_grip = app.models.sliders.row_data(0).unwrap().value;
        let position = slint::LogicalPosition::new(960.0, 175.0);
        let button = slint::platform::PointerEventButton::Left;
        screen.dispatch_event(slint::platform::WindowEvent::PointerMoved { position });
        screen.dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button });
        assert!(window.global::<Hand>().get_held());
        assert_ne!(app.models.sliders.row_data(0).unwrap().value, left_grip);
        screen.dispatch_event(slint::platform::WindowEvent::PointerReleased { position, button });
        assert!(!window.global::<Hand>().get_held());
        // Held when its page goes: let go all the same.
        screen.dispatch_event(slint::platform::WindowEvent::PointerPressed { position, button });
        assert!(window.global::<Hand>().get_held());
        app.act(|s| s.mode = Mode::Triggers);
        assert!(!window.global::<Hand>().get_held());
    }

    #[test]
    fn a_new_or_a_lost_controller_changes_the_shown_one() {
        let temp = Temp::new("app-in-hands-list");
        let (window, app, heard, fake, mut pads) = two_in_hands(&temp);
        press(&app, &heard, "gip0.0");
        assert_eq!(window.get_pad(), 0);
        // Connected anew under its name, as another controller: shown at once.
        fake.reconnect(51);
        app.track(&pads);
        app.set_controllers(&pads);
        assert_eq!(window.get_pad(), 1);
        assert_eq!(
            app.inner
                .borrow()
                .pcs
                .get("gip1.0")
                .unwrap()
                .identity
                .connection,
            "input51"
        );
        // A third one while the Series X has work open: a mark instead.
        app.change_pc(|e, part| e.choose(part, "B"));
        let third = pc::fake::Pad::new(&temp.0, 2, 60, true);
        pads.push(pad(&third.name, Kind::Standard));
        app.track(&pads);
        app.set_controllers(&pads);
        assert_eq!(window.get_pad(), 1);
        assert!(app.models.tabs.row_data(2).unwrap().marked);
        assert_eq!(app.listeners.borrow().running(), 2);
        // The shown one leaves: the one connected last is shown.
        pads.remove(1);
        app.track(&pads);
        app.set_controllers(&pads);
        assert_eq!(window.get_pad(), 1);
        assert_eq!(app.current_id().as_deref(), Some("gip2.0"));
        assert!(!app.models.tabs.row_data(1).unwrap().marked);
        assert_eq!(app.listeners.borrow().running(), 1);
        // A thread whose device went away ends; the next poll tries again.
        let elite = heard
            .borrow()
            .iter()
            .rev()
            .find(|h| h.0 == "gip0.0")
            .unwrap()
            .1;
        app.on_heard(elite, Heard::Gone);
        assert_eq!(app.listeners.borrow().running(), 0);
        app.track(&pads);
        assert_eq!(app.listeners.borrow().running(), 1);
        // None left: as without controllers.
        app.track(&[]);
        app.set_controllers(&[]);
        assert_eq!(app.listeners.borrow().running(), 0);
        assert!(app.current_id().is_none());
    }

    const SIZES: [[u32; 2]; 2] = [[1180, 860], [760, 600]];

    /// All four pages of a Series X, wide and small.
    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_series_x() {
        let temp = Temp::new("app-shots-series-x");
        let (screen, _window, app, fake) = series_x(&temp, SIZES[0]);
        fake.set(&pc::demo());
        app.track(&[pad("gip0.0", Kind::Standard)]);
        for size in SIZES {
            screen.set_size(slint::PhysicalSize::new(size[0], size[1]));
            let name = |page: &str| format!("series-x-{page}-{}", size[0]);
            app.act(|s| s.mode = Mode::Buttons);
            app.act(|s| s.select_part("Share"));
            shot(&screen, &name("buttons"));
            app.change_pc(|e, part| e.choose(part, "B"));
            shot(&screen, &name("buttons-unsaved"));
            app.undo();
            app.act(|s| s.mode = Mode::Triggers);
            shot(&screen, &name("triggers"));
            let left = pc::sliders(Mode::Triggers)[0].0;
            app.change_pc(|e, _| e.slide(left, 30));
            shot(&screen, &name("triggers-unsaved"));
            app.undo();
            app.act(|s| s.mode = Mode::Light);
            shot(&screen, &name("vibration"));
            let left = pc::sliders(Mode::Light)[0].0;
            app.change_pc(|e, _| e.slide(left, 40));
            shot(&screen, &name("vibration-unsaved"));
            app.undo();
            app.act(|s| s.mode = Mode::Test);
            app.preview(LiveState {
                pressed: ["A", "Share", "Up"].into(),
                sticks: [[-0.5, 0.3], [0.2, -0.6]],
                triggers: [0.4, 1.0],
            });
            shot(&screen, &name("test"));
        }
        // An older driver.
        std::fs::remove_file(fake.dir().join("settings")).unwrap();
        app.track(&[pad("gip0.0", Kind::Standard)]);
        for size in SIZES {
            screen.set_size(slint::PhysicalSize::new(size[0], size[1]));
            app.act(|s| s.mode = Mode::Buttons);
            shot(&screen, &format!("series-x-old-driver-{}", size[0]));
            app.act(|s| s.mode = Mode::Triggers);
            shot(
                &screen,
                &format!("series-x-old-driver-triggers-{}", size[0]),
            );
        }
    }

    /// The demo's Series X, and a mark on the Elite's tab.
    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_demo_series_x() {
        let (screen, window, app) = open(SIZES[0], true, None);
        window.set_health("Everything works".into());
        app.set_controllers(&crate::demo::controllers());
        app.act(|s| s.select_pad(1));
        app.follow
            .borrow_mut()
            .decide(Event::Press(app.identities()[0].clone()), true);
        app.paint_marks();
        for size in SIZES {
            screen.set_size(slint::PhysicalSize::new(size[0], size[1]));
            app.act(|s| s.mode = Mode::Buttons);
            shot(&screen, &format!("series-x-demo-{}", size[0]));
            app.act(|s| s.mode = Mode::Light);
            shot(&screen, &format!("series-x-demo-vibration-{}", size[0]));
        }
    }

    #[test]
    fn without_the_helper_a_series_x_is_only_shown() {
        let temp = Temp::new("app-series-x-view");
        let (_screen, window, app, _fake) = series_x(&temp, [1180, 860]);
        std::fs::remove_file(temp.0.join(controla_core::write::HELPER)).unwrap();
        app.act(|s| s.select_part("A"));
        assert!(window
            .get_view_note()
            .contains("installed Controla-X package"));
        app.change_pc(|e, part| e.choose(part, "B"));
        assert_eq!(window.get_save_text(), "");
        assert!(!window.get_can_change() && !window.get_can_reset());
        assert_eq!(app.models.keys.row_count(), 0);
    }

    #[test]
    fn the_demo_series_x() {
        let (_screen, window, app) = open([1180, 860], true, None);
        app.set_controllers(&crate::demo::controllers());
        app.act(|s| s.mode = Mode::Sticks);
        app.act(|s| s.select_pad(1));
        assert_eq!(window.get_mode(), 1, "the stick test is for all");
        assert_eq!(window.get_page(), Page::Meter);
        assert!(window.get_meter() && window.get_pc_line().is_empty());
        // Nothing to save or reset there.
        assert!(!window.get_can_reset() && window.get_save_text().is_empty());
        let names: Vec<_> = app.models.modes.iter().map(|m| m.name).collect();
        assert_eq!(
            names,
            ["Buttons", "Sticks", "Triggers", "Vibration", "Test"]
        );
        assert_eq!(app.models.profiles.row_count(), 0);
        let share = app.models.left.iter().find(|e| e.id == "Share").unwrap();
        assert_eq!(share.value.as_str(), "Y");
        app.act(|s| s.select_part("Share"));
        assert!(window.get_can_change());
        window.invoke_pick_key("B".into());
        assert_eq!(window.get_save_text(), "Not saved yet: 1 change.");
        window.invoke_save();
        assert_eq!(window.get_save_text(), "Demo: nothing is written");
        window.invoke_undo();
        assert_eq!(window.get_save_text(), "");
        // The light of the Elite does not come along.
        app.act(|s| s.mode = Mode::Light);
        assert!(!window.get_elite());
        assert_eq!(app.models.lights.iter().filter(|l| l.on).count(), 0);
    }

    /// `cargo test -- --ignored` writes `target/shots/test-page.ppm`.
    #[test]
    #[ignore = "writes a picture"]
    fn screenshot_of_the_test_page() {
        let (screen, window, app) = open([1180, 1080], true, None);
        window.set_health("2 things to fix".into());
        window.set_healthy(false);
        app.set_controllers(&crate::demo::controllers());
        app.act(|s| s.mode = Mode::Test);
        app.preview(LiveState {
            pressed: ["A", "Y", "LS", "LB", "View", "Down"].into(),
            sticks: [[-0.7, -0.7], [0.4, 0.2]],
            triggers: [0.55, 1.0],
        });
        shot(&screen, "test-page");
        app.preview(LiveState {
            pressed: ["LB"].into(),
            ..LiveState::default()
        });
        shot(&screen, "test-bumper");
    }

    /// Real controllers with made-up bytes, never the Test page.
    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_stored_profiles() {
        let temp = Temp::new("app-shots");
        let (screen, window, app) = open([1180, 1080], false, Some(temp.0.clone()));
        window.set_health("Everything works".into());
        let pads = [pad("gip0.0", Kind::Elite2)];
        app.track(&pads);
        app.set_controllers(&pads);
        shot(&screen, "reading");
        app.on_read(
            1,
            Stored::Failed("the controller did not answer in time".into()),
        );
        shot(&screen, "failed");
        app.read_again();
        app.on_read(2, made_up());
        app.act(|s| s.select_part("RS"));
        shot(&screen, "front");
        app.back_up();
        shot(&screen, "backed-up");
        app.act(|s| s.flip());
        shot(&screen, "paddles");
        app.act(|s| s.flip());
        // Tall enough for the whole page.
        screen.set_size(slint::PhysicalSize::new(1180, 1400));
        app.act(|s| s.mode = Mode::Sticks);
        shot(&screen, "sticks");
        app.act(|s| s.mode = Mode::Triggers);
        shot(&screen, "triggers");
        app.act(|s| s.mode = Mode::Light);
        shot(&screen, "light");
        app.act(|s| s.select_slot(1));
        app.act(|s| s.mode = Mode::Buttons);
        screen.set_size(slint::PhysicalSize::new(760, 1400));
        app.act(|s| s.select_slot(0));
        shot(&screen, "narrow");
        // The second profile has four equal curves.
        screen.set_size(slint::PhysicalSize::new(1180, 1400));
        app.act(|s| s.select_slot(1));
        app.act(|s| s.mode = Mode::Sticks);
        shot(&screen, "sticks-equal");
        // The answer of a backup has to be readable on every page.
        screen.set_size(slint::PhysicalSize::new(1230, 1390));
        let long =
            "Backed up and checked: ~/.local/share/controla-x/backups/2026-01-01-000000-UTC.json";
        window.set_backup_note(long.into());
        for (mode, name) in [
            (Mode::Buttons, "note-buttons"),
            (Mode::Sticks, "note-sticks"),
            (Mode::Triggers, "note-triggers"),
            (Mode::Light, "note-light"),
        ] {
            app.act(|s| s.mode = mode);
            window.set_backup_note(long.into());
            shot(&screen, name);
        }
        screen.set_size(slint::PhysicalSize::new(620, 1400));
        app.act(|s| s.mode = Mode::Buttons);
        window.set_backup_note(long.into());
        shot(&screen, "note-narrow");
    }

    #[test]
    fn only_an_elite_has_a_light() {
        let mut state = State::new(crate::demo::pads());
        state.mode = Mode::Light;
        assert_eq!(sliders(&state)[0].0, Setting::Bright);
        assert_eq!(sliders(&state).len(), 5);
        state.select_pad(1);
        assert_eq!(sliders(&state)[0].0, Setting::Vib(0));
        assert_eq!(sliders(&state).len(), 4);
    }

    /// A controller on made-up folders, with our driver's stick files unless
    /// `offered` is false, and the helper for the sticks.
    fn sticks_pad(
        temp: &Temp,
        kind: Kind,
        offered: bool,
    ) -> (AppWindow, Rc<App>, pc::fake::Pad, Arc<Mutex<Vec<String>>>) {
        let (_screen, window, app, fake, calls) = sticks_pad_with(temp, kind, offered);
        (window, app, fake, calls)
    }

    /// The same, and the screen it is drawn on.
    fn sticks_pad_on(
        temp: &Temp,
        kind: Kind,
        offered: bool,
    ) -> (Rc<MinimalSoftwareWindow>, AppWindow, Rc<App>, pc::fake::Pad) {
        let (screen, window, app, fake, _calls) = sticks_pad_with(temp, kind, offered);
        (screen, window, app, fake)
    }

    type SticksPad = (
        Rc<MinimalSoftwareWindow>,
        AppWindow,
        Rc<App>,
        pc::fake::Pad,
        Arc<Mutex<Vec<String>>>,
    );

    fn sticks_pad_with(temp: &Temp, kind: Kind, offered: bool) -> SticksPad {
        let fake = pc::fake::Pad::new(&temp.0, 0, 43, kind == Kind::Standard);
        if offered {
            fix::fake::offer(&fake);
        }
        if kind == Kind::Elite2 {
            fix::fake::elite(&fake);
        }
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen.clone()))).unwrap();
        let window = AppWindow::new().unwrap();
        window.global::<Motion>().set_calm(true);
        screen.set_size(slint::PhysicalSize::new(1180, 860));
        window.show().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let places = Places {
            root: Root::new(&temp.0),
            data_home: None,
            home: None,
            helper: Arc::new(|_, _| panic!("no profile is saved here")),
            pc_helper: pc::fake::helper(&temp.0, Arc::new(Mutex::new(Vec::new()))),
            stick_helper: fix::fake::helper(&temp.0, calls.clone()),
            listen: Rc::new(|_, _| None),
            start: no_start(),
        };
        let (screen, window, app) = open_places(screen, window, false, places);
        window.set_health("Everything works".into());
        let pads = [pad("gip0.0", kind)];
        app.track(&pads);
        app.set_controllers(&pads);
        app.act(|s| s.mode = Mode::Sticks);
        (screen, window, app, fake, calls)
    }

    /// What the calibration measured, as the reading thread sends it.
    fn calibration(left: &Meter, right: &Meter, at: [i32; 4]) -> Update {
        let raw = Raw::Reading {
            at,
            reports: Box::new([left.report(), right.report()]),
            measured: Box::new([left.measured(), right.measured()]),
        };
        let sticks = [[0.1, 0.0], [0.0, 0.0]];
        Update::State(live(&[], sticks, [0.0; 2]), Meters::default(), Some(raw))
    }

    fn generation(app: &App) -> u64 {
        app.live.borrow().session.as_ref().unwrap().generation
    }

    fn calibrating(app: &App) -> bool {
        app.live.borrow().session.as_ref().unwrap().calibrating
    }

    /// The whole way: half done, ready, before and after, the slider, saved
    /// with the right words, and the test starts over on what games get now.
    #[test]
    fn calibrate_and_save_in_the_window() {
        let temp = Temp::new("app-calibrate");
        let (window, app, fake, calls) = sticks_pad(&temp, Kind::Standard, true);
        assert!(window.get_can_calibrate() && !window.get_can_normal());
        assert_eq!(window.get_meter_line(), "");
        assert!(app.models.meters.row_data(0).unwrap().slider);
        assert!(!app.busy() && !calibrating(&app));
        window.invoke_calibrate();
        assert!(window.get_calibrating() && !window.get_can_calibrate());
        assert_eq!(window.get_meter_line(), fix::HOW);
        assert!(calibrating(&app) && app.busy());
        assert_eq!(
            window.get_save_text(),
            "Calibrating: nothing is ready to save yet."
        );
        assert!(!window.get_can_save());
        let first = generation(&app);
        let still = fix::fake::meter([0, 0], 0.0, 1.0);
        let half = fix::fake::meter([900, -300], 0.4, 1.0);
        app.on_live(first, calibration(&half, &still, [900, -300, 0, 0]));
        let row = app.models.meters.row_data(0).unwrap();
        assert_eq!(row.rest, "Let go: 5 of 5");
        assert!(row.reach.starts_with("Edge: ") && row.reach.ends_with(" of 32"));
        assert!(!row.ready && !row.slider && !row.as_is);
        // Ready: the stick as it will be.
        let done = fix::fake::meter([900, -300], 1.1, 1.0);
        app.on_live(first, calibration(&done, &still, [900, -300, 0, 0]));
        let stick = controla_core::stickfix::Stick::from_meter(&done).unwrap();
        let row = app.models.meters.row_data(0).unwrap();
        assert!(row.ready && row.after && row.slider);
        assert_eq!((row.verdict.as_str(), row.tone), ("Ready", 1));
        assert_eq!(window.get_meter_line(), fix::ONE_READY);
        assert_eq!(row.value, i32::from(stick.zone));
        assert_eq!(window.get_save_text(), "Not saved yet: 1 change.");
        assert!(window.get_can_save());
        let spot = |i: usize| app.live.borrow().spots.unwrap()[i];
        assert!(spot(0).iter().all(|v| v.abs() < 1e-4), "corrected at rest");
        window.invoke_compare(0, false);
        assert!(spot(0)[0] > 0.09, "as games get it now");
        window.invoke_compare(0, true);
        window.invoke_stick_zone(0, 9);
        assert_eq!(app.models.meters.row_data(0).unwrap().value, 9);
        // Nothing has reached the driver.
        assert!(fix::fake::get(&fake).is_default());
        let (ticket, job) = app.start_fix_save().unwrap();
        app.show();
        assert!(window.get_save_text().starts_with("Enter your password"));
        assert!(!window.get_meter_enabled() && !window.get_can_save());
        let report = fix::perform(&job, &app.places.stick_helper);
        app.on_fix_saved(ticket, report);
        let stick = controla_core::stickfix::Stick { zone: 9, ..stick };
        let words = format!(
            "--sticks gip0.0 input43 was:{} left:{stick}",
            controla_core::stickfix::StickFix::default()
        );
        assert_eq!(*calls.lock().unwrap(), [words]);
        assert_eq!(
            fix::fake::get(&fake).get(controla_core::pc::Side::Left),
            stick
        );
        assert_eq!(window.get_save_text(), "Saved and checked.");
        assert!(!window.get_calibrating() && !calibrating(&app));
        assert!(generation(&app) > first, "the test starts over");
        let row = app.models.meters.row_data(0).unwrap();
        assert_eq!((row.word.as_str(), row.value), ("Calibrated", 9));
        assert!(window.get_can_normal() && !app.busy());
    }

    /// Leaving the page, a disconnect, raw values that stop and another
    /// controller end a calibration without saving.
    #[test]
    fn a_calibration_ends_unsaved() {
        let temp = Temp::new("app-calibrate-end");
        let (window, app, fake, calls) = sticks_pad(&temp, Kind::Standard, true);
        let ready = || {
            window.invoke_calibrate();
            let done = fix::fake::meter([0, 0], 1.1, 1.0);
            let generation = generation(&app);
            app.on_live(generation, calibration(&done, &done, [0; 4]));
            assert_eq!(window.get_save_text(), "Not saved yet: 2 changes.");
            assert_eq!(window.get_meter_line(), fix::BOTH_READY);
        };
        ready();
        app.act(|s| s.mode = Mode::Test);
        app.act(|s| s.mode = Mode::Sticks);
        assert!(!window.get_calibrating() && !app.busy());
        assert_eq!(window.get_save_text(), "");
        ready();
        app.on_live(generation(&app), Update::Gone);
        assert!(!window.get_calibrating() && !app.busy());
        assert!(window
            .get_test_note()
            .ends_with("The calibration ended without saving."));
        // Switched on again.
        app.retry_live();
        ready();
        let lost = Raw::Lost("the driver no longer gives the raw stick values".into());
        let state = live(&[], [[0.0; 2]; 2], [0.0; 2]);
        app.on_live(
            generation(&app),
            Update::State(state, Meters::default(), Some(lost)),
        );
        assert!(!window.get_calibrating() && !calibrating(&app));
        assert_eq!(
            window.get_save_text(),
            "The calibration ended: the driver no longer gives the raw stick values."
        );
        // Another controller at the name.
        ready();
        fake.reconnect(44);
        fix::fake::offer(&fake);
        app.track(&[pad("gip0.0", Kind::Standard)]);
        assert!(!window.get_calibrating() && !app.busy());
        assert!(calls.lock().unwrap().is_empty());
        assert!(fix::fake::get(&fake).is_default());
    }

    /// While calibrating, or with a change of the sticks unsaved, the window
    /// does not follow another controller.
    #[test]
    fn a_calibration_keeps_the_controller() {
        let temp = Temp::new("app-calibrate-keep");
        let (window, app, _fake, _calls) = sticks_pad(&temp, Kind::Standard, true);
        let other = Identity {
            id: "gip1.0".into(),
            elite: true,
            connection: "input50".into(),
        };
        app.follow.borrow_mut().decide(
            Event::List(vec![app.current_identity().unwrap(), other.clone()]),
            false,
        );
        window.invoke_calibrate();
        assert_eq!(
            app.follow
                .borrow_mut()
                .decide(Event::Press(other.clone()), app.busy()),
            Decision::Mark(other.clone())
        );
        window.invoke_cancel_calibration();
        assert!(!app.busy());
        window.invoke_stick_zone(1, 6);
        assert!(app.busy());
        window.invoke_undo();
        assert!(!app.busy());
        assert_eq!(app.models.meters.row_data(1).unwrap().value, 0);
    }

    /// Without our driver's files the test works and one line says why
    /// there is nothing more.
    #[test]
    fn an_older_driver_has_the_test_only() {
        let temp = Temp::new("app-calibrate-old");
        let (window, app, _fake, _calls) = sticks_pad(&temp, Kind::Standard, false);
        assert_eq!(window.get_meter_line(), fix::NO_DRIVER);
        assert!(!window.get_can_calibrate() && !window.get_can_normal());
        let row = app.models.meters.row_data(0).unwrap();
        assert!(!row.slider && row.word.is_empty());
        assert_eq!(row.rest, "At rest: not yet");
        window.invoke_calibrate();
        assert!(!window.get_calibrating() && !app.busy());
    }

    /// A slider alone shows its effect at once and saves on its own; a
    /// change of another page keeps its own save bar there.
    #[test]
    fn a_slider_and_a_change_elsewhere() {
        let temp = Temp::new("app-calibrate-slider");
        let (window, app, fake, calls) = sticks_pad(&temp, Kind::Standard, true);
        let pushed = live(&[], [[0.08, 0.0], [0.0; 2]], [0.0; 2]);
        app.on_live(
            generation(&app),
            Update::State(pushed, Meters::default(), None),
        );
        let spot = || app.live.borrow().spots.unwrap()[0][0];
        assert!(spot() > 0.07);
        window.invoke_stick_zone(0, 10);
        assert!(spot().abs() < 1e-4, "inside the new still zone");
        assert!((app.models.meters.row_data(0).unwrap().zone - 0.1).abs() < 1e-6);
        // A change of the buttons too.
        app.act(|s| s.mode = Mode::Buttons);
        app.act(|s| s.select_part("Share"));
        app.change_pc(|e, part| e.choose(part, "A"));
        assert_eq!(window.get_save_text(), "Not saved yet: 1 change.");
        assert!(
            app.start_pc_save().is_some(),
            "the bar of this page saves the buttons"
        );
        app.inner.borrow_mut().pcs.get_mut("gip0.0").unwrap().saving = false;
        app.act(|s| s.mode = Mode::Sticks);
        let (ticket, job) = app.start_fix_save().unwrap();
        // One password window at a time.
        assert!(app.start_pc_save().is_none());
        let report = fix::perform(&job, &app.places.stick_helper);
        app.on_fix_saved(ticket, report);
        assert_eq!(calls.lock().unwrap().len(), 1);
        assert!(calls.lock().unwrap()[0].ends_with(" left:0,-32768,32767,0,-32768,32767,10"));
        assert_eq!(
            fix::fake::get(&fake)
                .get(controla_core::pc::Side::Left)
                .zone,
            10
        );
        // The buttons are still to be saved.
        app.act(|s| s.mode = Mode::Buttons);
        assert_eq!(window.get_save_text(), "Not saved yet: 1 change.");
        assert_eq!(
            pc::fake::Pad::settings(&fake),
            controla_core::pc::Settings::default()
        );
    }

    /// The Elite the same way; its profiles are not touched.
    #[test]
    fn the_elite_is_calibrated_alike() {
        let temp = Temp::new("app-calibrate-elite");
        let (window, app, fake, calls) = sticks_pad(&temp, Kind::Elite2, true);
        window.invoke_calibrate();
        let done = fix::fake::meter([0, 600], 1.1, 1.0);
        let still = fix::fake::meter([0, 0], 0.0, 1.0);
        app.on_live(generation(&app), calibration(&still, &done, [0, 0, 0, 600]));
        assert!(app.models.meters.row_data(1).unwrap().ready);
        let (ticket, job) = app.start_fix_save().unwrap();
        let report = fix::perform(&job, &app.places.stick_helper);
        app.on_fix_saved(ticket, report);
        assert_eq!(window.get_save_text(), "Saved and checked.");
        let words = calls.lock().unwrap().clone();
        assert!(words[0].contains(" right:") && !words[0].contains(" left:"));
        assert!(
            fix::fake::get(&fake)
                .get(controla_core::pc::Side::Right)
                .y
                .center
                > 300
        );
        assert!(!fake.dir().join("settings").exists());
        assert!(!app.inner.borrow().reads.saving());
    }

    /// The demo calibrates with made-up raw values and saves nothing.
    #[test]
    fn the_demo_calibrates_and_saves_nothing() {
        let (_screen, window, app) = open([1180, 860], true, None);
        app.act(|s| s.select_pad(1));
        app.act(|s| s.mode = Mode::Sticks);
        app.demo_time.set(Some(Duration::ZERO));
        window.invoke_calibrate();
        app.demo_at(Duration::from_secs_f32(10.5));
        let rows: Vec<_> = app.models.meters.iter().collect();
        assert!(rows.iter().all(|r| r.ready), "{rows:?}");
        assert!(window.get_can_save());
        app.save();
        assert_eq!(window.get_save_text(), "Demo: nothing is written");
        assert!(window.get_calibrating());
    }

    /// "Start over" while calibrating measures anew: a ready stick too.
    #[test]
    fn start_over_while_calibrating() {
        let temp = Temp::new("app-calibrate-again");
        let (window, app, _fake, _calls) = sticks_pad(&temp, Kind::Standard, true);
        window.invoke_calibrate();
        let done = fix::fake::meter([0, 0], 1.1, 1.0);
        app.on_live(generation(&app), calibration(&done, &done, [0; 4]));
        assert_eq!(window.get_save_text(), "Not saved yet: 2 changes.");
        let first = generation(&app);
        window.invoke_start_over();
        assert!(window.get_calibrating() && calibrating(&app));
        assert!(generation(&app) > first);
        assert_eq!(
            window.get_save_text(),
            "Calibrating: nothing is ready to save yet."
        );
        assert!(app.models.meters.iter().all(|r| !r.ready));
        let again = fix::fake::meter([0, 700], 1.1, 1.0);
        app.on_live(generation(&app), calibration(&again, &again, [0; 4]));
        let stick = controla_core::stickfix::Stick::from_meter(&again).unwrap();
        let entry = app.inner.borrow();
        let entry = entry.fixes.get("gip0.0").unwrap();
        assert_eq!(entry.stick(controla_core::pc::Side::Right), Some(stick));
    }

    /// While calibrating a frame is asked for now and then, to tell a hidden
    /// window; that ends with the calibration, also by leaving the page or a
    /// disconnect.
    #[test]
    fn the_look_for_a_hidden_window_ends_with_the_calibration() {
        let temp = Temp::new("app-calibrate-watch");
        let (window, app, _fake, _calls) = sticks_pad(&temp, Kind::Standard, true);
        app.screen_frame();
        window.invoke_calibrate();
        assert!(app.raw_watch.running());
        app.act(|s| s.mode = Mode::Test);
        assert!(!app.raw_watch.running());
        app.act(|s| s.mode = Mode::Sticks);
        window.invoke_calibrate();
        assert!(app.raw_watch.running());
        app.on_live(generation(&app), Update::Gone);
        assert!(!app.raw_watch.running());
        // Hidden: nothing drawn for long, the raw values rest.
        app.retry_live();
        window.invoke_calibrate();
        app.drawn_at
            .set(Instant::now().checked_sub(Duration::from_secs(2)));
        std::thread::sleep(Duration::from_millis(260));
        slint::platform::update_timers_and_animations();
        assert!(app.live.borrow().raw_paused.load(Ordering::Relaxed));
        app.screen_frame();
        assert!(!app.live.borrow().raw_paused.load(Ordering::Relaxed));
    }

    /// Without the installed helper nothing can be saved: no calibration
    /// is begun that could not be kept.
    #[test]
    fn no_calibration_without_the_helper() {
        let temp = Temp::new("app-calibrate-helper");
        let (window, app, _fake, _calls) = sticks_pad(&temp, Kind::Standard, true);
        std::fs::remove_file(temp.0.join(controla_core::write::HELPER)).unwrap();
        app.show();
        assert!(!window.get_can_calibrate() && !window.get_can_normal());
        assert_eq!(
            window.get_meter_line(),
            "Viewing only. Saving needs the installed Controla-X package."
        );
        assert!(!app.models.meters.row_data(0).unwrap().slider);
        window.invoke_calibrate();
        window.invoke_stick_zone(0, 8);
        assert!(!app.busy() && app.start_fix_save().is_none());
    }

    const BT_SERIES_X: &str = "0005:045E:0B13.0012";
    const BT_ELITE: &str = "0005:045E:0B05.0013";
    const BT_PAIRING: &str = "0005:0000:0000.0011";
    /// Made up; it must show nowhere.
    const BT_ADDRESS: &str = "a0:b1:c2:d3:e4:f5";

    /// A controller on Bluetooth as the kernel shows it: gamepad and keyboard
    /// inputs, and with xpadneo its battery. Never an `event` node: nothing
    /// may open a device.
    fn bluetooth_pad(root: &Path, name: &str, driver: &str) {
        let dir = root.join("sys/bus/hid/devices").join(name);
        for (input, keys) in [
            ("input31", "7cdb000000000000 0 0 0 0"),
            ("input32", "1000000 0 0 10000000000 0 8000000001000002"),
        ] {
            let caps = dir.join("input").join(input).join("capabilities");
            std::fs::create_dir_all(&caps).unwrap();
            std::fs::write(caps.join("key"), format!("{keys}\n")).unwrap();
            std::fs::write(caps.join("../uniq"), format!("{BT_ADDRESS}\n")).unwrap();
            // Older xpadneo calls every model so, the Elite too.
            std::fs::create_dir_all(caps.join("../id")).unwrap();
            std::fs::write(caps.join("../id/product"), "028e\n").unwrap();
        }
        let uevent = format!("HID_NAME=Xbox Wireless Controller\nHID_UNIQ={BT_ADDRESS}\n");
        std::fs::write(dir.join("uevent"), uevent).unwrap();
        let driver_link = format!("../../../../bus/hid/drivers/{driver}");
        std::os::unix::fs::symlink(driver_link, dir.join("driver")).unwrap();
        if driver == "xpadneo" {
            let battery = dir.join("power_supply/xpadneo_battery_0");
            std::fs::create_dir_all(&battery).unwrap();
            std::fs::write(battery.join("capacity_level"), "High\n").unwrap();
            std::fs::write(battery.join("status"), "Discharging\n").unwrap();
            let model = format!("Xbox Wireless Controller [{BT_ADDRESS}]\n");
            std::fs::write(battery.join("model_name"), model).unwrap();
        }
        // The helper is installed: only the driver decides what can be saved.
        let helper = root.join(controla_core::write::HELPER);
        std::fs::create_dir_all(helper.parent().unwrap()).unwrap();
        std::fs::write(&helper, "").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn bluetooth_gone(root: &Path, name: &str) {
        std::fs::remove_dir_all(root.join("sys/bus/hid/devices").join(name)).unwrap();
    }

    /// One poll, as the window does it.
    fn poll(app: &App, root: &Root) -> Vec<Controller> {
        use controla_core::Backend;
        let pads = controla_core::AllBackends.controllers(root);
        app.retry_live();
        app.track(&pads);
        app.set_controllers(&pads);
        pads
    }

    fn on_bluetooth(
        temp: &Temp,
        pads: &[(&str, &str)],
    ) -> (Rc<MinimalSoftwareWindow>, AppWindow, Rc<App>, Root) {
        for (name, driver) in pads {
            bluetooth_pad(&temp.0, name, driver);
        }
        let root = Root::new(&temp.0);
        let helper: save::Runner = Arc::new(|_, _| panic!("nothing is saved over Bluetooth"));
        let pc_helper: pc::Runner = Arc::new(|_, _, _| panic!("nothing is saved over Bluetooth"));
        let (screen, window, app) =
            open_with([1180, 860], false, None, root.clone(), helper, pc_helper);
        window.set_health("Everything works".into());
        poll(&app, &root);
        (screen, window, app, root)
    }

    /// Nothing the window shows holds the address.
    fn no_address(app: &App, window: &AppWindow) {
        let mut seen: Vec<String> = app
            .models
            .tabs
            .iter()
            .flat_map(|t| [t.name.to_string(), t.status.to_string()])
            .collect();
        seen.extend(app.models.real_lines.iter().map(|l| l.to_string()));
        seen.extend(
            [
                window.get_view_note(),
                window.get_test_note(),
                window.get_meter_line(),
                window.get_heading(),
                window.get_save_text(),
            ]
            .map(|s| s.to_string()),
        );
        let upper = BT_ADDRESS.to_uppercase();
        assert!(
            seen.iter()
                .all(|s| !s.contains(BT_ADDRESS) && !s.contains(&upper)),
            "{seen:?}"
        );
    }

    #[test]
    fn a_series_x_on_bluetooth() {
        let temp = Temp::new("app-bt-series-x");
        let (screen, window, app, _root) = on_bluetooth(&temp, &[(BT_SERIES_X, "xpadneo")]);
        let tab = app.models.tabs.row_data(0).unwrap();
        assert_eq!(
            (tab.name.as_str(), tab.status.as_str()),
            ("Series X|S", "High, Bluetooth")
        );
        // The buttons are shown, as the controller has them over Bluetooth.
        assert_eq!(window.get_page(), Page::ViewButtons);
        assert_eq!(window.get_view_note(), view::NEWEST_DRIVER);
        assert_eq!(window.get_pc_line(), "");
        assert!(!window.get_can_change() && !window.get_can_save());
        assert_eq!(app.models.keys.row_count(), 0);
        let a = app.models.right.iter().find(|e| e.id == "A").unwrap();
        assert_eq!((a.value.as_str(), a.changed), ("A", false));
        shot(&screen, "bluetooth-buttons");
        assert!(app.start_pc_save().is_none());
        for mode in [Mode::Triggers, Mode::Light] {
            app.act(|s| s.mode = mode);
            assert_eq!(window.get_view_note(), view::NEWEST_DRIVER, "{mode:?}");
            assert!(!window.get_can_change());
        }
        no_address(&app, &window);

        // The stick test works; calibrating needs our driver.
        app.act(|s| s.mode = Mode::Sticks);
        assert_eq!(window.get_page(), Page::Meter);
        assert_eq!(window.get_meter_line(), fix::NO_BLUETOOTH_DRIVER);
        assert!(!window.get_can_calibrate() && !window.get_can_normal());
        let session = app.live.borrow().session.as_ref().map(|s| s.id.clone());
        assert_eq!(session.as_deref(), Some(BT_SERIES_X));
        // A recognized controller is read: no line to switch it off and on.
        assert_ne!(window.get_test_note(), view::NOT_RECOGNIZED);
        // The fake has no event node: as if the device had been opened.
        app.live.borrow_mut().problem.clear();
        let generation = app.live.borrow().session.as_ref().unwrap().generation;
        let mut meters = Meters::default();
        meters[0].rests = 2;
        meters[0].off = Some(4.0);
        let drifts = live(&[], [[0.04, -0.02], [0.5, 0.5]], [0.0; 2]);
        app.on_live(generation, Update::State(drifts, meters, None));
        assert!(window.get_meter());
        shot(&screen, "bluetooth-sticks");

        app.act(|s| s.mode = Mode::Test);
        assert_eq!(window.get_page(), Page::Test);
        app.preview(LiveState {
            pressed: ["A", "LB"].into(),
            sticks: [[0.3, 0.0], [0.0, -0.8]],
            triggers: [0.0, 0.6],
        });
        let held: Vec<_> = app.models.held.iter().map(|k| k.id.to_string()).collect();
        assert!(["A", "LB", "RT"]
            .iter()
            .all(|p| held.iter().any(|h| h == p)));
        shot(&screen, "bluetooth-test");
        no_address(&app, &window);
    }

    #[test]
    fn at_pairing_it_says_to_switch_off_and_on() {
        let temp = Temp::new("app-bt-pairing");
        let (_screen, window, app, root) = on_bluetooth(&temp, &[(BT_PAIRING, "hid-generic")]);
        let tab = app.models.tabs.row_data(0).unwrap();
        assert_eq!(tab.name.as_str(), "Xbox controller");
        assert_eq!(tab.status.as_str(), "Battery unknown, Bluetooth");
        assert_eq!(window.get_view_note(), view::NOT_RECOGNIZED);
        app.act(|s| s.mode = Mode::Test);
        assert_eq!(window.get_test_note(), view::NOT_RECOGNIZED);
        assert!(app.live.borrow().session.as_ref().unwrap().reader.is_none());
        no_address(&app, &window);

        // Off and on: back under another name, with its own driver.
        bluetooth_gone(&temp.0, BT_PAIRING);
        bluetooth_pad(&temp.0, BT_SERIES_X, "xpadneo");
        poll(&app, &root);
        assert_eq!(app.models.tabs.row_count(), 1);
        assert_eq!(app.models.tabs.row_data(0).unwrap().name, "Series X|S");
        assert_eq!(app.current_id().as_deref(), Some(BT_SERIES_X));
        assert_ne!(window.get_test_note(), view::NOT_RECOGNIZED);
        app.act(|s| s.mode = Mode::Buttons);
        assert_eq!(window.get_view_note(), view::NEWEST_DRIVER);
    }

    #[test]
    fn an_elite_on_bluetooth() {
        let temp = Temp::new("app-bt-elite");
        let (_screen, window, app, root) = on_bluetooth(&temp, &[(BT_ELITE, "xpadneo")]);
        assert_eq!(app.models.tabs.row_data(0).unwrap().name, "Elite Series 2");
        assert!(window.get_elite());
        // No thread's answer arrives without an event loop.
        app.on_read(1, stored::read(&root, BT_ELITE));
        for mode in [Mode::Buttons, Mode::Triggers, Mode::Light] {
            app.act(|s| s.mode = mode);
            let lines: Vec<_> = app.models.real_lines.iter().collect();
            assert_eq!(lines, [view::NO_PROFILES], "{mode:?}");
            assert!(!window.get_can_read_again() && !window.get_can_change());
        }
        app.act(|s| s.mode = Mode::Sticks);
        assert!(window.get_meter());
        assert_eq!(window.get_meter_line(), fix::NO_BLUETOOTH_DRIVER);
        no_address(&app, &window);
    }

    /// Not recognized yet: the Elite, but the line to switch it off and on.
    #[test]
    fn an_elite_at_pairing() {
        let temp = Temp::new("app-bt-elite-generic");
        let (_screen, window, app, root) = on_bluetooth(&temp, &[(BT_ELITE, "hid-generic")]);
        assert!(window.get_elite());
        app.on_read(1, stored::read(&root, BT_ELITE));
        let lines: Vec<_> = app.models.real_lines.iter().collect();
        assert_eq!(lines, [view::NOT_RECOGNIZED]);
        app.act(|s| s.mode = Mode::Test);
        assert_eq!(window.get_test_note(), view::NOT_RECOGNIZED);
    }

    #[test]
    fn with_a_controller_on_xone_and_gone_in_the_stick_test() {
        let temp = Temp::new("app-bt-and-xone");
        let _xone = pc::fake::Pad::new(&temp.0, 0, 43, true);
        let (_screen, window, app, root) = on_bluetooth(&temp, &[(BT_SERIES_X, "xpadneo")]);
        let names: Vec<_> = app
            .models
            .tabs
            .iter()
            .map(|t| t.status.to_string())
            .collect();
        assert_eq!(names.len(), 2);
        assert!(!names[0].contains("Bluetooth") && names[1].ends_with(", Bluetooth"));
        window.invoke_pick_pad(1);
        app.act(|s| s.mode = Mode::Sticks);
        app.live.borrow_mut().problem.clear();
        let generation = app.live.borrow().session.as_ref().unwrap().generation;
        let mut meters = Meters::default();
        meters[1].rests = 3;
        let rest = live(&[], [[0.0; 2]; 2], [0.0; 2]);
        app.on_live(generation, Update::State(rest, meters.clone(), None));
        let moved = live(&[], [[0.0; 2], [0.6, 0.0]], [0.0; 2]);
        app.on_live(generation, Update::State(moved, meters, None));
        assert_eq!(measured(&app), (vec![0, 3], 1));
        // It goes away in the middle of the test.
        app.on_live(generation, Update::Gone);
        assert_eq!(measured(&app), (vec![], 0));
        assert!(window.get_test_note().contains("disconnected"));
        bluetooth_gone(&temp.0, BT_SERIES_X);
        poll(&app, &root);
        assert_eq!(app.models.tabs.row_count(), 1);
        assert_eq!(app.current_id().as_deref(), Some("gip0.0"));
        // Back again under another name.
        bluetooth_pad(&temp.0, "0005:045E:0B13.0014", "xpadneo");
        poll(&app, &root);
        assert_eq!(app.models.tabs.row_count(), 2);
    }

    #[test]
    fn the_window_follows_a_controller_on_bluetooth() {
        let temp = Temp::new("app-bt-follow");
        let _xone = pc::fake::Pad::new(&temp.0, 0, 43, true);
        bluetooth_pad(&temp.0, BT_SERIES_X, "xpadneo");
        let heard: Ears = Rc::default();
        let listen: Rc<follow::Start> = {
            let heard = heard.clone();
            let devices = Rc::new(RefCell::new(Vec::new()));
            Rc::new(move |id: &Identity, generation| {
                heard.borrow_mut().push((id.id.clone(), generation));
                let (device, reader) = follow::fake::reader();
                devices.borrow_mut().push(device);
                Some(reader)
            })
        };
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen.clone()))).unwrap();
        let window = AppWindow::new().unwrap();
        window.global::<Motion>().set_calm(true);
        screen.set_size(slint::PhysicalSize::new(1180, 860));
        window.show().unwrap();
        let root = Root::new(&temp.0);
        let places = Places {
            root: root.clone(),
            data_home: None,
            home: None,
            helper: Arc::new(|_, _| panic!("nothing is saved here")),
            pc_helper: Arc::new(|_, _, _| panic!("nothing is saved here")),
            stick_helper: Arc::new(|_, _, _| panic!("nothing is saved here")),
            listen,
            start: no_start(),
        };
        let (_screen, window, app) = open_places(screen, window, false, places);
        poll(&app, &root);
        // The one connected last is shown, here the xone one (input43 after
        // input31); the one on Bluetooth is listened to.
        assert_eq!(window.get_pad(), 0);
        assert_eq!(listened(&heard), BT_SERIES_X);
        press(&app, &heard, BT_SERIES_X);
        assert_eq!(window.get_pad(), 1);
        assert_eq!(listened(&heard), "gip0.0");
        press(&app, &heard, "gip0.0");
        assert_eq!(window.get_pad(), 0);
        app.stop_live();
    }

    /// The newer firmware: xpadneo gives no battery, BlueZ is asked.
    #[test]
    fn the_battery_from_bluez_in_the_tab() {
        let temp = Temp::new("app-bt-battery");
        let (screen, window, app, root) = on_bluetooth(&temp, &[(BT_SERIES_X, "xpadneo")]);
        let supplies = temp
            .0
            .join("sys/bus/hid/devices")
            .join(BT_SERIES_X)
            .join("power_supply");
        std::fs::remove_dir_all(supplies).unwrap();
        use controla_core::Backend;
        for (percent, lines, name) in [(95, 5, "bluetooth-tab-95"), (12, 1, "bluetooth-tab-12")] {
            let ask: crate::battery::Ask = Arc::new(move |_, _| Some(percent));
            let batteries = crate::battery::Batteries::new(root.clone(), ask);
            let now = Instant::now();
            batteries.fill(&mut controla_core::AllBackends.controllers(&root), now);
            let began = Instant::now();
            let pads = loop {
                let mut pads = controla_core::AllBackends.controllers(&root);
                batteries.fill(&mut pads, now);
                if pads[0].battery_percent.is_some() {
                    break pads;
                }
                assert!(began.elapsed() < Duration::from_secs(2));
                std::thread::sleep(Duration::from_millis(1));
            };
            app.track(&pads);
            app.set_controllers(&pads);
            let tab = app.models.tabs.row_data(0).unwrap();
            assert_eq!(tab.status.as_str(), format!("{percent} %, Bluetooth"));
            assert_eq!((tab.lines, tab.low), (lines, lines <= 1));
            no_address(&app, &window);
            shot(&screen, name);
        }
    }

    /// Screen, window, app, and the words the helper was handed.
    type Calibrated = (
        Rc<MinimalSoftwareWindow>,
        AppWindow,
        Rc<App>,
        Arc<Mutex<Vec<String>>>,
    );

    /// A controller on Bluetooth with our Bluetooth driver's files, the
    /// product `product` on its inputs, and the helper on the made-up folders.
    fn calibrated_over_bluetooth(temp: &Temp, name: &str, product: &str) -> Calibrated {
        bluetooth_pad(&temp.0, name, "xpadneo");
        let dir = temp.0.join("sys/bus/hid/devices").join(name);
        for input in ["input31", "input32"] {
            let file = dir.join("input").join(input).join("id/product");
            std::fs::write(file, format!("{product}\n")).unwrap();
        }
        let default = controla_core::stickfix::StickFix::default();
        std::fs::write(dir.join("sticks"), format!("{default}\n")).unwrap();
        std::fs::write(dir.join("sticks_raw"), "0 0 0 0\n").unwrap();
        std::fs::create_dir_all(temp.0.join("etc")).unwrap();
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen.clone()))).unwrap();
        let window = AppWindow::new().unwrap();
        window.set_app_name("Controla-X".into());
        window.global::<Motion>().set_calm(true);
        screen.set_size(slint::PhysicalSize::new(1180, 860));
        window.show().unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let root = Root::new(&temp.0);
        let places = Places {
            root: root.clone(),
            data_home: None,
            home: None,
            helper: Arc::new(|_, _| panic!("no profiles over Bluetooth")),
            pc_helper: Arc::new(|_, _, _| panic!("no settings over Bluetooth")),
            stick_helper: fix::fake::helper(&temp.0, calls.clone()),
            listen: Rc::new(|_, _| None),
            start: no_start(),
        };
        let (screen, window, app) = open_places(screen, window, false, places);
        window.set_health("Everything works".into());
        poll(&app, &root);
        (screen, window, app, calls)
    }

    #[test]
    fn calibrate_and_save_over_bluetooth() {
        let temp = Temp::new("app-bt-calibrate");
        let (screen, window, app, calls) = calibrated_over_bluetooth(&temp, BT_SERIES_X, "028e");
        // The other settings stay view-only.
        assert_eq!(window.get_view_note(), view::NEWEST_DRIVER);
        app.act(|s| s.mode = Mode::Sticks);
        assert_eq!(window.get_meter_line(), fix::OWN_CALIBRATION);
        assert!(window.get_can_calibrate() && !window.get_can_normal());
        assert!(app.models.meters.row_data(0).unwrap().slider);
        app.live.borrow_mut().problem.clear();
        let first = generation(&app);
        app.on_live(
            first,
            Update::State(
                live(&[], [[0.04, -0.02], [0.0; 2]], [0.0; 2]),
                Meters::default(),
                None,
            ),
        );
        shot(&screen, "bluetooth-sticks-ours");

        window.invoke_calibrate();
        assert!(calibrating(&app));
        assert_eq!(window.get_meter_line(), fix::HOW);
        let first = generation(&app);
        let still = fix::fake::meter([0, 0], 0.0, 1.0);
        let done = fix::fake::meter([900, -300], 1.1, 1.0);
        app.on_live(first, calibration(&done, &still, [900, -300, 0, 0]));
        assert_eq!(window.get_meter_line(), fix::ONE_READY);
        let (ticket, job) = app.start_fix_save().unwrap();
        let report = fix::perform(&job, &app.places.stick_helper);
        app.on_fix_saved(ticket, report);
        let stick = controla_core::stickfix::Stick::from_meter(&done).unwrap();
        let words = format!(
            "--sticks {BT_SERIES_X} input31 was:{} left:{stick}",
            controla_core::stickfix::StickFix::default()
        );
        assert_eq!(*calls.lock().unwrap(), [words]);
        assert_eq!(window.get_save_text(), "Saved and checked.");
        // Kept by the address, which shows nowhere.
        let kept = temp.0.join(controla_core::stickfix::KEPT);
        let names: Vec<_> = std::fs::read_dir(&kept)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, ["bt-a0b1c2d3e4f5"]);
        let row = app.models.meters.row_data(0).unwrap();
        assert_eq!(row.word.as_str(), "Calibrated");
        assert_eq!(window.get_meter_line(), "");
        assert!(window.get_can_normal());
        no_address(&app, &window);
    }

    /// xpadneo 0.10.6 says 0b00 on the inputs of an Elite, older ones 028e:
    /// one Elite either way, view-only, with stick calibration.
    fn an_elite_on_bluetooth_with_our_driver(product: &str) {
        const BT_ELITE_NEW: &str = "0005:045E:0B22.0014";
        let temp = Temp::new(&format!("app-bt-elite-{product}"));
        let (_screen, window, app, calls) = calibrated_over_bluetooth(&temp, BT_ELITE_NEW, product);
        assert_eq!(app.models.tabs.row_count(), 1);
        let tab = app.models.tabs.row_data(0).unwrap();
        assert_eq!(tab.name.as_str(), "Elite Series 2");
        assert!(tab.status.ends_with(", Bluetooth"), "{}", tab.status);
        assert!(window.get_elite());
        let root = Root::new(&temp.0);
        app.on_read(1, stored::read(&root, BT_ELITE_NEW));
        for mode in [Mode::Buttons, Mode::Triggers, Mode::Light] {
            app.act(|s| s.mode = mode);
            let lines: Vec<_> = app.models.real_lines.iter().collect();
            assert_eq!(lines, [view::NO_PROFILES], "{mode:?}");
            assert!(!window.get_can_change() && !window.get_can_save());
        }
        app.act(|s| s.mode = Mode::Sticks);
        assert_eq!(window.get_meter_line(), fix::OWN_CALIBRATION);
        assert!(window.get_can_calibrate());
        assert!(calls.lock().unwrap().is_empty());
        no_address(&app, &window);
    }

    #[test]
    fn an_elite_on_bluetooth_with_the_newer_xpadneo() {
        an_elite_on_bluetooth_with_our_driver("0b00");
    }

    #[test]
    fn an_elite_on_bluetooth_with_the_older_xpadneo() {
        an_elite_on_bluetooth_with_our_driver("028e");
    }

    #[test]
    fn sticks_over_bluetooth_without_our_driver() {
        let temp = Temp::new("app-bt-calibrate-none");
        let (screen, window, app, _root) = on_bluetooth(&temp, &[(BT_SERIES_X, "xpadneo")]);
        app.act(|s| s.mode = Mode::Sticks);
        assert_eq!(window.get_meter_line(), fix::NO_BLUETOOTH_DRIVER);
        assert!(!window.get_can_calibrate() && !window.get_can_normal());
        app.live.borrow_mut().problem.clear();
        let generation = generation(&app);
        app.on_live(
            generation,
            Update::State(
                live(&[], [[0.04, -0.02], [0.0; 2]], [0.0; 2]),
                Meters::default(),
                None,
            ),
        );
        shot(&screen, "bluetooth-sticks-without");
    }

    /// A Series X on Bluetooth with our newest driver: the file `settings`.
    fn bluetooth_settings(temp: &Temp) -> Calibrated {
        bluetooth_pad(&temp.0, BT_SERIES_X, "xpadneo");
        let dir = temp.0.join("sys/bus/hid/devices").join(BT_SERIES_X);
        let normal = controla_core::pc::Settings::default();
        std::fs::write(dir.join("settings"), format!("{normal}\n")).unwrap();
        std::fs::create_dir_all(temp.0.join("etc")).unwrap();
        let root = Root::new(&temp.0);
        let helper: save::Runner = Arc::new(|_, _| panic!("no profiles over Bluetooth"));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let pc_helper = pc::fake::helper(&temp.0, calls.clone());
        let (screen, window, app) =
            open_with([1180, 860], false, None, root.clone(), helper, pc_helper);
        window.set_health("Everything works".into());
        poll(&app, &root);
        (screen, window, app, calls)
    }

    fn bt_settings(temp: &Temp) -> controla_core::pc::Settings {
        let file = temp
            .0
            .join("sys/bus/hid/devices")
            .join(BT_SERIES_X)
            .join("settings");
        controla_core::pc::Settings::parse(&std::fs::read(file).unwrap()).unwrap()
    }

    fn bt_kept(temp: &Temp) -> Vec<String> {
        let kept = temp.0.join(controla_core::pc::KEPT);
        let Ok(names) = std::fs::read_dir(&kept) else {
            return Vec::new();
        };
        names
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    #[test]
    fn a_series_x_on_bluetooth_with_our_driver() {
        let temp = Temp::new("app-bt-settings");
        let (screen, window, app, calls) = bluetooth_settings(&temp);
        assert_eq!(app.current_id().as_deref(), Some(BT_SERIES_X));
        // Like the adapter, with its own line while nothing is kept there.
        assert_eq!(window.get_page(), Page::ViewButtons);
        assert_eq!(window.get_view_note(), "Choose what it sends in games.");
        assert_eq!(window.get_pc_line(), pc::KEPT_BLUETOOTH);
        shot(&screen, "bluetooth-buttons-ours");
        app.act(|s| s.select_part("Share"));
        assert_eq!(app.models.keys.row_count(), 14);
        app.change_pc(|e, part| e.choose(part, "A"));
        assert_eq!(window.get_save_text(), "Not saved yet: 1 change.");
        assert!(window.get_can_save() && window.get_can_reset());
        assert_eq!(window.get_pc_line(), pc::KEPT_BLUETOOTH);
        // Only in memory.
        assert!(bt_settings(&temp).is_default());

        app.act(|s| s.mode = Mode::Triggers);
        assert_eq!(window.get_page(), Page::ViewTriggers);
        let part = pc::sliders(Mode::Triggers)[0].0;
        app.change_pc(|e, _| e.slide(part, 60));
        shot(&screen, "bluetooth-triggers-ours");
        app.act(|s| s.mode = Mode::Light);
        assert_eq!(window.get_page(), Page::ViewLight);
        let part = pc::sliders(Mode::Light)[1].0;
        app.change_pc(|e, _| e.slide(part, 40));
        shot(&screen, "bluetooth-vibration-ours");
        assert_eq!(window.get_save_text(), "Not saved yet: 3 changes.");
        no_address(&app, &window);

        let (ticket, job) = app.start_pc_save().unwrap();
        assert_eq!(job.connection, "input31");
        app.on_pc_saved(ticket, pc::perform(&job, &app.places.pc_helper));
        assert_eq!(window.get_save_text(), "Saved and checked.");
        assert_eq!(
            *calls.lock().unwrap(),
            [format!(
                "{BT_SERIES_X} input31 Share:Share:A left-trigger:100:60 right-grip:100:40"
            )]
        );
        let saved = bt_settings(&temp);
        assert_eq!(saved.trigger(controla_core::pc::Side::Left), 60);
        assert_eq!(saved.grip(controla_core::pc::Side::Right), 40);
        // Kept by the address, which shows nowhere.
        assert_eq!(bt_kept(&temp), ["bt-a0b1c2d3e4f5"]);
        assert_eq!(window.get_pc_line(), pc::KEPT_BLUETOOTH);
        no_address(&app, &window);
        app.act(|s| s.mode = Mode::Test);
        assert_eq!(window.get_test_hint(), pc::TEST_HINT);

        // Reset to normal and save: nothing is kept any more.
        app.act(|s| s.mode = Mode::Buttons);
        app.change_pc(|e, _| e.reset());
        assert_eq!(window.get_save_text(), "Not saved yet: 3 changes.");
        let (ticket, job) = app.start_pc_save().unwrap();
        app.on_pc_saved(ticket, pc::perform(&job, &app.places.pc_helper));
        assert_eq!(window.get_save_text(), "Saved and checked.");
        assert!(bt_settings(&temp).is_default());
        assert!(bt_kept(&temp).is_empty());
        assert_eq!(window.get_pc_line(), pc::KEPT_BLUETOOTH);
        no_address(&app, &window);
    }

    #[test]
    fn a_series_x_on_bluetooth_is_saved_only_on_its_connection() {
        let temp = Temp::new("app-bt-settings-again");
        let (_screen, window, app, calls) = bluetooth_settings(&temp);
        let root = Root::new(&temp.0);
        app.act(|s| s.select_part("Share"));
        app.change_pc(|e, part| e.choose(part, "A"));
        let (ticket, job) = app.start_pc_save().unwrap();
        // Off and on before the password is given: a new input number.
        let inputs = temp
            .0
            .join("sys/bus/hid/devices")
            .join(BT_SERIES_X)
            .join("input");
        std::fs::rename(inputs.join("input31"), inputs.join("input40")).unwrap();
        app.on_pc_saved(ticket, pc::perform(&job, &app.places.pc_helper));
        assert!(window.get_save_text().contains("another controller"));
        assert!(calls.lock().unwrap().is_empty());
        assert!(bt_settings(&temp).is_default() && bt_kept(&temp).is_empty());

        // Gone, and back under a new number: changing works there again.
        bluetooth_gone(&temp.0, BT_SERIES_X);
        poll(&app, &root);
        let again = "0005:045E:0B13.0014";
        bluetooth_pad(&temp.0, again, "xpadneo");
        let dir = temp.0.join("sys/bus/hid/devices").join(again);
        let normal = controla_core::pc::Settings::default();
        std::fs::write(dir.join("settings"), format!("{normal}\n")).unwrap();
        poll(&app, &root);
        assert_eq!(app.current_id().as_deref(), Some(again));
        assert_eq!(window.get_pc_line(), pc::KEPT_BLUETOOTH);
        app.act(|s| s.select_part("Share"));
        app.change_pc(|e, part| e.choose(part, "A"));
        let (ticket, job) = app.start_pc_save().unwrap();
        app.on_pc_saved(ticket, pc::perform(&job, &app.places.pc_helper));
        assert_eq!(window.get_save_text(), "Saved and checked.");
        assert_eq!(bt_kept(&temp), ["bt-a0b1c2d3e4f5"]);
        no_address(&app, &window);
    }

    /// The Elite stays view-only on Bluetooth, even with the file there.
    #[test]
    fn an_elite_on_bluetooth_with_the_file() {
        let temp = Temp::new("app-bt-elite-settings");
        bluetooth_pad(&temp.0, BT_ELITE, "xpadneo");
        let dir = temp.0.join("sys/bus/hid/devices").join(BT_ELITE);
        let normal = controla_core::pc::Settings::default();
        std::fs::write(dir.join("settings"), format!("{normal}\n")).unwrap();
        let root = Root::new(&temp.0);
        let helper: save::Runner = Arc::new(|_, _| panic!("no profiles over Bluetooth"));
        let pc_helper: pc::Runner = Arc::new(|_, _, _| panic!("no settings for an Elite"));
        let (_screen, window, app) =
            open_with([1180, 860], false, None, root.clone(), helper, pc_helper);
        poll(&app, &root);
        assert!(window.get_elite());
        app.on_read(1, stored::read(&root, BT_ELITE));
        for mode in [Mode::Buttons, Mode::Triggers, Mode::Light] {
            app.act(|s| s.mode = mode);
            let lines: Vec<_> = app.models.real_lines.iter().collect();
            assert_eq!(lines, [view::NO_PROFILES], "{mode:?}");
            assert!(!window.get_can_change() && !window.get_can_save());
            assert_eq!(window.get_pc_line(), "");
        }
        assert!(app.start_pc_save().is_none());
        no_address(&app, &window);
    }

    /// Not recognized yet: no settings, even with the file.
    #[test]
    fn a_series_x_at_pairing_with_the_file() {
        let temp = Temp::new("app-bt-settings-generic");
        bluetooth_pad(&temp.0, BT_SERIES_X, "hid-generic");
        let dir = temp.0.join("sys/bus/hid/devices").join(BT_SERIES_X);
        let normal = controla_core::pc::Settings::default();
        std::fs::write(dir.join("settings"), format!("{normal}\n")).unwrap();
        let root = Root::new(&temp.0);
        let helper: save::Runner = Arc::new(|_, _| panic!("nothing is saved here"));
        let pc_helper: pc::Runner = Arc::new(|_, _, _| panic!("nothing is saved here"));
        let (_screen, window, app) =
            open_with([1180, 860], false, None, root.clone(), helper, pc_helper);
        poll(&app, &root);
        assert_eq!(window.get_view_note(), view::NOT_RECOGNIZED);
        assert!(!window.get_can_change());
        app.act(|s| s.select_part("Share"));
        app.change_pc(|e, part| e.choose(part, "A"));
        assert!(app.start_pc_save().is_none());
    }

    // What a screen reader and the keyboard find. The toolkit offers no
    // stable way to read this in a test; its own tree is read here.
    use slint::platform::Key;
    use slint::private_unstable_api::re_exports::{
        AccessibilityAction, AccessibleRole, AccessibleStringProperty as Said, ItemRc, WindowInner,
    };

    /// Every item with a role, in the order of the tree, and whether the
    /// keyboard focus is in it.
    fn reader(window: &AppWindow) -> Vec<(ItemRc, bool)> {
        fn walk(item: ItemRc, focus: &Option<ItemRc>, found: &mut Vec<(ItemRc, bool)>) -> bool {
            let at = found.len();
            let mine = item.is_accessible();
            if mine {
                found.push((item.clone(), false));
            }
            let mut holds = focus.as_ref() == Some(&item);
            let mut child = item.first_child();
            while let Some(next) = child {
                holds |= walk(next.clone(), focus, found);
                child = next.next_sibling();
            }
            if mine && holds {
                found[at].1 = true;
            }
            holds
        }
        let inner = WindowInner::from_pub(window.window());
        let focus = inner.focus_item.borrow().upgrade();
        let mut found = Vec::new();
        walk(ItemRc::new_root(inner.component()), &focus, &mut found);
        found
    }

    fn said(item: &ItemRc, what: Said) -> String {
        let text = item.accessible_string_property(what);
        text.map(|t| t.to_string()).unwrap_or_default()
    }

    /// The names of all items with this role.
    fn names(window: &AppWindow, role: AccessibleRole) -> Vec<String> {
        let found = reader(window)
            .into_iter()
            .filter(|(i, _)| i.accessible_role() == role);
        found.map(|(i, _)| said(&i, Said::Label)).collect()
    }

    /// The item of this role and name.
    fn named(window: &AppWindow, role: AccessibleRole, name: &str) -> ItemRc {
        let found = reader(window).into_iter().map(|(i, _)| i);
        let mut found = found.filter(|i| i.accessible_role() == role);
        found
            .find(|i| said(i, Said::Label) == name)
            .unwrap_or_else(|| panic!("no {name:?} in {:?}", names(window, role)))
    }

    /// The name of the innermost control with the keyboard focus.
    fn focused(window: &AppWindow) -> Option<String> {
        let controls = [AccessibleRole::Button, AccessibleRole::Slider];
        let found = reader(window).into_iter().rev();
        let mut found = found.filter(|(i, f)| *f && controls.contains(&i.accessible_role()));
        found.next().map(|(i, _)| said(&i, Said::Label))
    }

    /// Draws as a frame would: what appears is made, and what waits for
    /// that is done.
    fn settle(screen: &MinimalSoftwareWindow) {
        let size = screen.size();
        let width = size.width as usize;
        let mut pixels = vec![slint::Rgb8Pixel::default(); width * size.height as usize];
        for _ in 0..3 {
            slint::platform::update_timers_and_animations();
            screen.request_redraw();
            screen.draw_if_needed(|renderer| {
                renderer.render(&mut pixels, width);
            });
        }
    }

    fn key(screen: &MinimalSoftwareWindow, key: Key) {
        let text: slint::SharedString = key.into();
        screen.dispatch_event(slint::platform::WindowEvent::KeyPressed { text: text.clone() });
        screen.dispatch_event(slint::platform::WindowEvent::KeyReleased { text });
        settle(screen);
    }

    /// Tab until the focus is on a control whose name starts so.
    fn tab_to(screen: &MinimalSoftwareWindow, window: &AppWindow, start: &str) {
        let mut seen = Vec::new();
        for _ in 0..80 {
            key(screen, Key::Tab);
            let now = focused(window);
            if now.as_deref().is_some_and(|n| n.starts_with(start)) {
                return;
            }
            seen.push(now);
        }
        panic!("Tab never reached {start:?}: {seen:?}");
    }

    /// The names Tab reaches in one round, from the first.
    fn tab_round(screen: &MinimalSoftwareWindow, window: &AppWindow) -> Vec<Option<String>> {
        let mut seen: Vec<Option<String>> = Vec::new();
        for _ in 0..120 {
            key(screen, Key::Tab);
            let now = focused_kind(window);
            if seen.len() > 1 && now == seen[0] {
                return seen;
            }
            seen.push(now);
        }
        panic!("Tab goes round no more: {seen:?}");
    }

    /// The controller answers on the Test and Sticks pages: one still state.
    fn heard(app: &App) {
        app.preview(live(&[], [[0.0; 2]; 2], [0.0; 2]));
    }

    /// What has the focus, with its role: names may repeat between kinds.
    fn focused_kind(window: &AppWindow) -> Option<String> {
        let controls = [AccessibleRole::Button, AccessibleRole::Slider];
        let found = reader(window).into_iter().rev();
        let mut found = found.filter(|(i, f)| *f && controls.contains(&i.accessible_role()));
        found
            .next()
            .map(|(i, _)| format!("{:?} {}", i.accessible_role(), said(&i, Said::Label)))
    }

    fn value_of(item: &ItemRc) -> i32 {
        said(item, Said::Value).parse().unwrap()
    }

    #[test]
    fn a_slider_keeps_inside_and_takes_the_readers_steps() {
        let temp = Temp::new("a11y-slider");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        app.act(|s| s.mode = Mode::Light);
        settle(&screen);
        let data = app.models.sliders.row_data(0).unwrap();
        let slider = || named(&window, AccessibleRole::Slider, &data.label);
        let now = || value_of(&slider());
        assert_eq!(said(&slider(), Said::ValueStep), "1");
        assert_eq!(said(&slider(), Said::Enabled), "true");
        let start = now();
        slider().accessible_action(&AccessibilityAction::Increment);
        assert_eq!(now(), start + 1);
        slider().accessible_action(&AccessibilityAction::Decrement);
        assert_eq!(now(), start);
        let set = |text: &str| {
            slider().accessible_action(&AccessibilityAction::SetValue(text.into()));
            now()
        };
        assert_eq!(set("1000"), data.maximum);
        assert_eq!(set("12.6"), 13);
        // Not a number: nothing happens.
        for text in ["", "x", "50%", "nan", "NaN", "inf", "-inf"] {
            assert_eq!(set(text), 13, "{text}");
        }
        assert_eq!(set("-5"), data.minimum);
        slider().accessible_action(&AccessibilityAction::Decrement);
        assert_eq!(now(), data.minimum);
        // The keys ask the same way; beyond the end nothing more happens.
        tab_to(&screen, &window, &data.label);
        key(&screen, Key::End);
        key(&screen, Key::PageUp);
        key(&screen, Key::UpArrow);
        assert_eq!(now(), data.maximum);
        key(&screen, Key::Home);
        key(&screen, Key::PageDown);
        assert_eq!(now(), data.minimum);
    }

    /// The triggers of the Test page are only shown.
    #[test]
    fn a_shown_slider_takes_nothing() {
        let temp = Temp::new("a11y-shown");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        app.act(|s| s.mode = Mode::Test);
        heard(&app);
        settle(&screen);
        for name in ["Left trigger", "Right trigger"] {
            let gauge = named(&window, AccessibleRole::Slider, name);
            assert_eq!(said(&gauge, Said::Enabled), "false");
            let before = value_of(&gauge);
            gauge.accessible_action(&AccessibilityAction::Increment);
            gauge.accessible_action(&AccessibilityAction::SetValue("70".into()));
            assert_eq!(value_of(&gauge), before);
        }
        let round = tab_round(&screen, &window);
        assert!(
            !round.iter().flatten().any(|n| n.starts_with("Slider")),
            "{round:?}"
        );
    }

    #[test]
    fn both_sticks_say_whose_slider_it_is() {
        let temp = Temp::new("a11y-zone");
        let (screen, window, app, _fake) = sticks_pad_on(&temp, Kind::Standard, true);
        heard(&app);
        settle(&screen);
        let sliders = names(&window, AccessibleRole::Slider);
        assert!(
            sliders.contains(&"Ignore small moves, Left stick".to_string()),
            "{sliders:?}"
        );
        assert!(
            sliders.contains(&"Ignore small moves, Right stick".to_string()),
            "{sliders:?}"
        );
    }

    /// On every page of both looks: each button has a name, no two sliders
    /// share one, Tab reaches each control once, and only the announcers
    /// talk by themselves.
    #[test]
    fn every_page_reads_well() {
        let temp = Temp::new("a11y-pages");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        app.choose("Y");
        for width in [1180, 700] {
            screen.set_size(slint::PhysicalSize::new(width, 860));
            for (mode, _) in state::MODES {
                app.act(|s| s.mode = mode);
                if matches!(mode, Mode::Test | Mode::Sticks) {
                    heard(&app);
                }
                settle(&screen);
                let page = format!("{mode:?} at {width}");
                let buttons = names(&window, AccessibleRole::Button);
                assert!(!buttons.is_empty(), "{page}");
                assert!(buttons.iter().all(|b| !b.is_empty()), "{page}: {buttons:?}");
                let mut sliders = names(&window, AccessibleRole::Slider);
                let all = sliders.len();
                sliders.sort();
                sliders.dedup();
                assert_eq!(sliders.len(), all, "{page}: {sliders:?}");
                let round = tab_round(&screen, &window);
                assert!(round.iter().all(Option::is_some), "{page}: {round:?}");
                let mut once = round.clone();
                once.sort();
                once.dedup();
                assert_eq!(once.len(), round.len(), "{page}: {round:?}");
                let talking: Vec<_> = reader(&window)
                    .into_iter()
                    .filter(|(i, _)| !matches!(said(i, Said::LiveRegion).as_str(), "" | "off"))
                    .map(|(i, _)| said(&i, Said::Label))
                    .collect();
                assert_eq!(talking, [window.get_save_text().to_string()], "{page}");
                // What the controller does is not said by itself.
                if mode == Mode::Test {
                    app.preview(live(&["A"], [[0.5, 0.2]; 2], [0.7, 0.1]));
                    settle(&screen);
                    let still: Vec<_> = reader(&window)
                        .into_iter()
                        .filter(|(i, _)| !matches!(said(i, Said::LiveRegion).as_str(), "" | "off"))
                        .map(|(i, _)| said(&i, Said::Label))
                        .collect();
                    assert_eq!(still, talking, "{page}");
                    heard(&app);
                }
            }
        }
    }

    #[test]
    fn a_line_says_it_opens_and_what_changed() {
        let temp = Temp::new("a11y-line");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        app.act(|s| s.select_part("Y"));
        settle(&screen);
        let line = |name: &str| named(&window, AccessibleRole::Button, name);
        assert_eq!(said(&line("Y sends Y, open"), Said::Expandable), "true");
        assert_eq!(said(&line("Y sends Y, open"), Said::Expanded), "true");
        assert_eq!(said(&line("X sends X"), Said::Expanded), "false");
        app.choose("A");
        settle(&screen);
        assert_eq!(said(&line("Y now sends A, open"), Said::Expanded), "true");
        line("X sends X").accessible_action(&AccessibilityAction::Expand);
        settle(&screen);
        assert_eq!(said(&line("X sends X, open"), Said::Expanded), "true");
        assert_eq!(said(&line("Y now sends A"), Said::Expanded), "false");
        // The older look says it the same way.
        screen.set_size(slint::PhysicalSize::new(700, 860));
        settle(&screen);
        line("Y now sends A");
    }

    #[test]
    fn the_health_list_and_back_keep_the_focus() {
        let temp = Temp::new("a11y-health");
        let (screen, window, _app, _files) = elite(&temp, [1180, 860]);
        let pill = "Everything works, open the health list";
        for width in [1180, 700] {
            screen.set_size(slint::PhysicalSize::new(width, 860));
            settle(&screen);
            tab_to(&screen, &window, pill);
            key(&screen, Key::Return);
            assert!(window.get_health_page());
            assert_eq!(focused(&window).as_deref(), Some("Back"), "{width}");
            key(&screen, Key::Return);
            assert!(!window.get_health_page());
            assert_eq!(focused(&window).as_deref(), Some(pill), "{width}");
            key(&screen, Key::Return);
            key(&screen, Key::Escape);
            assert!(!window.get_health_page());
            assert_eq!(focused(&window).as_deref(), Some(pill), "{width}");
        }
    }

    /// Undo and Save go with the bar: the focus goes to the chosen line.
    #[test]
    fn undo_and_save_leave_the_focus_on_the_line() {
        let temp = Temp::new("a11y-undo");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        app.act(|s| s.select_part("Y"));
        for (width, head) in [(1180, "Y sends Y, open"), (700, "Y sends Y")] {
            screen.set_size(slint::PhysicalSize::new(width, 860));
            app.choose("A");
            settle(&screen);
            tab_to(&screen, &window, "Undo changes");
            key(&screen, Key::Return);
            assert_eq!(window.get_save_text(), "");
            assert_eq!(focused(&window).as_deref(), Some(head), "{width}");
        }
        // Save: the bar asks for the password and its buttons go.
        screen.set_size(slint::PhysicalSize::new(1180, 860));
        app.choose("A");
        settle(&screen);
        tab_to(&screen, &window, "Save to controller");
        key(&screen, Key::Return);
        assert!(window.get_save_text().starts_with("Enter your password"));
        assert_eq!(focused(&window).as_deref(), Some("Y now sends A, open"));
        // The fake helper of the save thread is done by then.
        std::thread::sleep(Duration::from_millis(300));
    }

    /// The page tabs, the profiles and a line opened and closed keep it.
    #[test]
    fn pages_profiles_and_lines_keep_the_focus() {
        let temp = Temp::new("a11y-keep");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        for width in [1180, 700] {
            screen.set_size(slint::PhysicalSize::new(width, 860));
            app.act(|s| s.mode = Mode::Buttons);
            settle(&screen);
            tab_to(&screen, &window, "Sticks");
            key(&screen, Key::Return);
            assert_eq!(
                focused(&window).as_deref(),
                Some("Sticks, selected"),
                "{width}"
            );
            tab_to(&screen, &window, "Buttons");
            key(&screen, Key::Return);
            assert_eq!(
                focused(&window).as_deref(),
                Some("Buttons, selected"),
                "{width}"
            );
            tab_to(&screen, &window, "Profile 2");
            key(&screen, Key::Return);
            let now = focused(&window).unwrap_or_default();
            assert!(now.starts_with("Profile 2, selected"), "{width}: {now}");
            tab_to(&screen, &window, "Profile 1");
            key(&screen, Key::Return);
        }
        screen.set_size(slint::PhysicalSize::new(1180, 860));
        app.act(|s| s.select_part("Y"));
        settle(&screen);
        tab_to(&screen, &window, "X sends");
        key(&screen, Key::Return);
        assert_eq!(app.inner.borrow().state.selected, "X");
        assert_eq!(focused(&window).as_deref(), Some("X sends X, open"));
        // Into the open line, and Escape closes it.
        key(&screen, Key::Tab);
        assert_ne!(focused(&window).as_deref(), Some("X sends X, open"));
        key(&screen, Key::Escape);
        assert!(window.get_folded());
        assert_eq!(focused(&window).as_deref(), Some("X sends X"));
        key(&screen, Key::Return);
        assert!(!window.get_folded());
        assert_eq!(focused(&window).as_deref(), Some("X sends X, open"));
        // From a line to the other side of the controller: the line is gone.
        named(&window, AccessibleRole::Button, "Show paddles")
            .accessible_action(&AccessibilityAction::Default);
        settle(&screen);
        assert_eq!(focused(&window).as_deref(), Some("Show front"));
        named(&window, AccessibleRole::Button, "Show front")
            .accessible_action(&AccessibilityAction::Default);
        settle(&screen);
        app.act(|s| s.select_part("X"));
        settle(&screen);
        tab_to(&screen, &window, "X sends");
        // The poll changes nothing of it.
        let pads = app.inner.borrow().controllers.clone();
        app.track(&pads);
        app.set_controllers(&pads);
        settle(&screen);
        assert_eq!(focused(&window).as_deref(), Some("X sends X, open"));
    }

    #[test]
    fn the_backup_list_gives_the_focus_back() {
        let temp = Temp::new("a11y-backups");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        app.act(|s| s.select_slot(1));
        app.back_up();
        for width in [1180, 700] {
            screen.set_size(slint::PhysicalSize::new(width, 860));
            settle(&screen);
            tab_to(&screen, &window, "Restore a backup");
            let opener = named(&window, AccessibleRole::Button, "Restore a backup");
            assert_eq!(said(&opener, Said::Expanded), "false");
            key(&screen, Key::Return);
            assert_eq!(focused(&window).as_deref(), Some("Close the list"));
            let closer = named(&window, AccessibleRole::Button, "Close the list");
            assert_eq!(said(&closer, Said::Expanded), "true");
            key(&screen, Key::Escape);
            assert_eq!(window.get_backups().row_count(), 0);
            assert_eq!(
                focused(&window).as_deref(),
                Some("Restore a backup"),
                "{width}"
            );
            // A backup chosen: the list goes with it.
            key(&screen, Key::Return);
            let first = window.get_backups().row_data(0).unwrap();
            tab_to(&screen, &window, &first);
            key(&screen, Key::Return);
            assert_eq!(window.get_backups().row_count(), 0);
            assert_eq!(
                focused(&window).as_deref(),
                Some("Restore a backup"),
                "{width}"
            );
            app.undo();
        }
    }

    /// Clicked with the mouse while nothing had the keyboard focus: none
    /// is given, so no ring shows.
    #[test]
    fn the_mouse_gives_no_focus() {
        let temp = Temp::new("a11y-mouse");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        app.act(|s| s.select_part("Y"));
        app.choose("A");
        settle(&screen);
        assert_eq!(focused(&window), None);
        let undo = named(&window, AccessibleRole::Button, "Undo changes");
        let place = undo.map_to_window(undo.geometry().origin);
        let size = undo.geometry().size;
        click(
            &screen,
            place.x + size.width / 2.0,
            place.y + size.height / 2.0,
        );
        settle(&screen);
        assert_eq!(window.get_save_text(), "");
        assert_eq!(focused(&window), None);
        // Nor does the health list, and Escape still closes it.
        let pill = named(
            &window,
            AccessibleRole::Button,
            "Everything works, open the health list",
        );
        let place = pill.map_to_window(pill.geometry().origin);
        click(&screen, place.x + 10.0, place.y + 10.0);
        settle(&screen);
        assert!(window.get_health_page());
        assert_eq!(focused(&window), None);
        key(&screen, Key::Escape);
        assert!(!window.get_health_page());
        assert_eq!(focused(&window), None);
    }

    /// The save bar's words, the note after a backup and "Copied" are said
    /// once, from one place; a failed save at once.
    #[test]
    fn what_changes_is_said() {
        let temp = Temp::new("a11y-say");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        let live = || -> Vec<(String, String)> {
            let found = reader(&window).into_iter().map(|(i, _)| i);
            let talking =
                found.filter(|i| !matches!(said(i, Said::LiveRegion).as_str(), "" | "off"));
            talking
                .map(|i| (said(&i, Said::Label), said(&i, Said::LiveRegion)))
                .collect()
        };
        settle(&screen);
        assert_eq!(live(), []);
        app.act(|s| s.select_part("Y"));
        app.choose("A");
        let waiting = window.get_save_text().to_string();
        for width in [1180, 700] {
            screen.set_size(slint::PhysicalSize::new(width, 860));
            settle(&screen);
            assert_eq!(live(), [(waiting.clone(), "polite".into())]);
        }
        let (ticket, job) = app.start_save().unwrap();
        let broken: save::Runner = Arc::new(|_, _| save::Ran::Broken("no answer".into()));
        app.on_saved(ticket, save::perform(&job, &broken));
        assert!(window.get_save_alarm());
        let failed = window.get_save_text().to_string();
        assert_eq!(live()[0], (failed, "assertive".into()));
        app.undo();
        let (ticket, job) = app.start_save().unwrap_or_else(|| {
            app.choose("B");
            app.start_save().unwrap()
        });
        let cancel: save::Runner = Arc::new(|_, _| save::Ran::Cancelled);
        app.on_saved(ticket, save::perform(&job, &cancel));
        assert!(!window.get_save_alarm());
        app.undo();
        app.back_up();
        let note = window.get_backup_note().to_string();
        assert!(!note.is_empty());
        assert!(live().contains(&(note, "polite".into())), "{:?}", live());
    }

    #[test]
    fn copied_is_said() {
        let (screen, window, app) = open([1180, 860], false, None);
        app.show_checks(&first_checks("first-install-firmware"));
        settle(&screen);
        let (x, y) = COPY_AT;
        click(&screen, x, y);
        settle(&screen);
        let copied = reader(&window)
            .into_iter()
            .map(|(i, _)| i)
            .find(|i| said(i, Said::Label) == "Copied" && said(i, Said::LiveRegion) == "polite");
        assert!(copied.is_some());
        // The button keeps its name.
        named(&window, AccessibleRole::Button, "Copy command");
    }

    #[test]
    fn less_motion_stops_the_charging_steps() {
        let (_screen, window, _app) = open([1180, 860], true, None);
        let timer = slint::Timer::default();
        timer.start(slint::TimerMode::Repeated, Duration::from_secs(60), || {});
        timer.stop();
        window.set_step(3);
        window.global::<Motion>().set_calm(true);
        pace_battery(&window, &timer, true);
        assert!(!timer.running());
        assert_eq!(window.get_step(), 0);
        window.global::<Motion>().set_calm(false);
        pace_battery(&window, &timer, true);
        assert!(timer.running());
        pace_battery(&window, &timer, false);
        assert!(!timer.running());
    }

    /// The focus rings on the light bar, on an open line and on "Back", in
    /// both looks.
    #[test]
    #[ignore = "writes pictures"]
    fn screenshots_of_the_focus() {
        let temp = Temp::new("a11y-shots");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        app.act(|s| s.select_part("Y"));
        for (size, suffix) in [
            ([1180, 860], ""),
            ([760, 600], "-small"),
            ([700, 600], "-older"),
        ] {
            screen.set_size(slint::PhysicalSize::new(size[0], size[1]));
            app.choose("A");
            settle(&screen);
            tab_to(&screen, &window, "Undo changes");
            shot(&screen, &format!("ring-undo{suffix}"));
            tab_to(&screen, &window, "Save to controller");
            shot(&screen, &format!("ring-save{suffix}"));
            tab_to(&screen, &window, "Undo changes");
            key(&screen, Key::Return);
            shot(&screen, &format!("ring-line{suffix}"));
            tab_to(&screen, &window, "Everything works");
            key(&screen, Key::Return);
            shot(&screen, &format!("ring-back{suffix}"));
            key(&screen, Key::Escape);
        }
    }

    /// Buttons that go when pressed: the focus goes to what stays near.
    #[test]
    fn buttons_that_go_leave_the_focus_near() {
        let temp = Temp::new("a11y-go");
        let (screen, window, app, _files) = elite(&temp, [1180, 860]);
        app.act(|s| s.mode = Mode::Triggers);
        let data = app.models.sliders.row_data(0).unwrap();
        window.invoke_slide(0, 40);
        settle(&screen);
        tab_to(&screen, &window, "Set to 100%");
        key(&screen, Key::Return);
        let travel = named(&window, AccessibleRole::Slider, &data.label);
        assert_eq!(value_of(&travel), data.maximum);
        assert_eq!(focused(&window), Some(data.label.to_string()));
    }

    #[test]
    fn calibrate_and_cancel_leave_the_focus_near() {
        let temp = Temp::new("a11y-calibrate");
        let (screen, window, app, _fake) = sticks_pad_on(&temp, Kind::Standard, true);
        heard(&app);
        settle(&screen);
        tab_to(&screen, &window, "Calibrate");
        key(&screen, Key::Return);
        assert!(window.get_calibrating());
        // Calibrating starts the reading again; here nothing answers by itself.
        heard(&app);
        settle(&screen);
        assert_eq!(focused(&window).as_deref(), Some("Cancel"));
        key(&screen, Key::Return);
        heard(&app);
        settle(&screen);
        assert!(!window.get_calibrating());
        assert_eq!(focused(&window).as_deref(), Some("Calibrate"));
    }

    /// From a command field of the health list, Escape gives the focus to
    /// the health button.
    #[test]
    fn escape_from_a_command_field_keeps_the_focus() {
        let (screen, window, app) = open([1180, 860], false, None);
        app.show_checks(&first_checks("first-install-firmware"));
        window.set_health("2 things to fix".into());
        settle(&screen);
        let pill = "2 things to fix, open the health list";
        tab_to(&screen, &window, pill);
        key(&screen, Key::Return);
        assert!(window.get_health_page());
        let in_field = || {
            let found = reader(&window).into_iter().rev();
            let mut found =
                found.filter(|(i, f)| *f && i.accessible_role() == AccessibleRole::TextInput);
            found.next().is_some()
        };
        let mut steps = 0;
        while !in_field() {
            key(&screen, Key::Tab);
            steps += 1;
            assert!(steps < 40, "Tab never reached a command field");
        }
        key(&screen, Key::Escape);
        assert!(!window.get_health_page());
        assert_eq!(focused(&window).as_deref(), Some(pill));
    }

    /// The demo opens in a window of its own: the focus stays on the button.
    #[test]
    fn look_around_keeps_the_focus() {
        let screen = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(Headless(screen.clone()))).unwrap();
        let window = AppWindow::new().unwrap();
        screen.set_size(slint::PhysicalSize::new(1180, 860));
        window.show().unwrap();
        let started = Rc::new(std::cell::Cell::new(0));
        let seen = started.clone();
        // Records only; nothing runs.
        let start: Rc<terminal::Start> = Rc::new(move |_, _, _| {
            seen.set(seen.get() + 1);
            Ok(())
        });
        let places = Places {
            root: Root::new("/nonexistent"),
            data_home: None,
            home: None,
            helper: Arc::new(|_, _| panic!("nothing may be saved here")),
            pc_helper: Arc::new(|_, _, _| panic!("nothing may be saved here")),
            stick_helper: Arc::new(|_, _, _| panic!("nothing may be saved here")),
            listen: Rc::new(|_, _| None),
            start,
        };
        let (screen, window, app) = open_places(screen, window, false, places);
        app.show_checks(&first_checks("first-install"));
        settle(&screen);
        let look = "Look around first, without a driver";
        tab_to(&screen, &window, look);
        key(&screen, Key::Return);
        assert_eq!(started.get(), 1);
        std::thread::sleep(Duration::from_millis(150));
        settle(&screen);
        settle(&screen);
        assert_eq!(focused(&window).as_deref(), Some(look));
    }
}
