//! The live test: reading a controller, buzzing its grips, and the words and
//! positions shown for it. Reading opens the device read-only and never grabs
//! it. The only thing ever written to a controller is the vibration.

use crate::pack::{self, Stick};
use crate::state;
use controla_core::live::{
    Info, LiveState, EV_ABS, EV_KEY, EV_SYN, GUIDE, KEY_F12, KEY_RECORD, SYN_DROPPED, SYN_REPORT,
};
use controla_core::stickfix;
use controla_core::sticks::{Measured, Meter, Report, Sticks};
use controla_core::Kind;
use evdev::raw_stream::RawDevice;
use evdev::{FFEffect, FFEffectCode, FFEffectData, FFEffectKind, FFReplay, FFTrigger, KeyCode};
use std::any::Any;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// The numbers of the stick test, left and right.
pub type Meters = [Report; 2];

/// At most 60 states a second reach the window.
const FRAME: Duration = Duration::from_micros(16_667);
pub const RUMBLE: Duration = Duration::from_millis(400);
/// 60 percent of full strength.
const STRENGTH: u16 = (u16::MAX as u32 * 60 / 100) as u16;

/// Our driver's uncorrected sticks are looked at this often while
/// calibrating: inside a still zone no events come.
pub const RAW_EVERY: Duration = Duration::from_millis(4);
/// While the window is hidden only whether it shows again is looked at.
const PAUSED_LOOK: Duration = Duration::from_millis(100);

/// The last uncorrected X, Y, RX, RY of our driver; `None` without it.
pub type ReadRaw = Box<dyn FnMut() -> Option<Result<[i32; 4], String>> + Send>;

/// What the calibration measured on the uncorrected sticks.
#[derive(Clone, Debug, PartialEq)]
pub enum Raw {
    Reading {
        /// X, Y, RX, RY.
        at: [i32; 4],
        reports: Box<Meters>,
        measured: Box<[Measured; 2]>,
    },
    /// The values cannot be read any more; nothing is looked at after this.
    Lost(String),
}

/// Fresh meters fed from our driver's raw values, every [`RAW_EVERY`], while
/// and only while it is not paused.
pub struct RawFeed {
    read: ReadRaw,
    meters: [Meter; 2],
    paused: Arc<AtomicBool>,
    was_paused: bool,
    /// When to look next.
    next: Duration,
    at: Option<[i32; 4]>,
    lost: Option<String>,
}

impl RawFeed {
    /// `paused` is set while the window is hidden.
    pub fn new(read: ReadRaw, paused: Arc<AtomicBool>) -> RawFeed {
        let full = (stickfix::MIN, stickfix::MAX);
        RawFeed {
            read,
            meters: [Meter::new(full, full), Meter::new(full, full)],
            paused,
            was_paused: false,
            next: Duration::ZERO,
            at: None,
            lost: None,
        }
    }

    /// When it wants to look next; never once lost.
    pub fn due(&self) -> Option<Duration> {
        self.lost.is_none().then_some(self.next)
    }

    /// Looks if it is due. A time hidden counts as readings lost: a stick
    /// is not taken as resting across it.
    pub fn tick(&mut self, now: Duration) {
        if self.lost.is_some() || now < self.next {
            return;
        }
        if self.paused.load(Ordering::Relaxed) {
            self.was_paused = true;
            self.next = now + PAUSED_LOOK;
            return;
        }
        if std::mem::take(&mut self.was_paused) {
            self.meters.iter_mut().for_each(Meter::interrupt);
        }
        self.next = now + RAW_EVERY;
        match (self.read)() {
            None => self.lost = Some("the driver no longer gives the raw stick values".into()),
            Some(Err(why)) => self.lost = Some(why),
            Some(Ok([x, y, rx, ry])) => {
                self.meters[0].feed([x, y], now);
                self.meters[1].feed([rx, ry], now);
                self.at = Some([x, y, rx, ry]);
            }
        }
    }

    pub fn raw(&self) -> Option<Raw> {
        if let Some(why) = &self.lost {
            return Some(Raw::Lost(why.clone()));
        }
        Some(Raw::Reading {
            at: self.at?,
            reports: Box::new([self.meters[0].report(), self.meters[1].report()]),
            measured: Box::new([self.meters[0].measured(), self.meters[1].measured()]),
        })
    }
}

/// Where events come from: the device, or a socket in tests.
pub trait Source: AsRawFd + Send + 'static {
    /// The whole current state.
    fn snapshot(&mut self) -> io::Result<LiveState>;
    /// Applies the waiting events. Called only when there is something to read.
    fn read(&mut self, state: &mut LiveState) -> io::Result<()>;
    /// The numbers of the stick test, from every reading.
    fn meters(&self) -> Meters {
        Meters::default()
    }
    /// How long the stick test may wait for a look without a reading.
    fn due(&self) -> Option<Duration> {
        None
    }
    /// Time passed: the stick test looks again if it is due.
    fn tick(&mut self) {}
    /// The calibration, on the uncorrected sticks.
    fn raw(&self) -> Option<Raw> {
        None
    }
    /// A second device of the same controller, read too: the keyboard input
    /// that Share comes on over Bluetooth.
    fn extra(&self) -> Option<RawFd> {
        None
    }
    /// Applies the waiting events of the second device.
    fn read_extra(&mut self, _state: &mut LiveState) -> io::Result<()> {
        Ok(())
    }
    /// The second device cannot be read any more: it is let go, and all
    /// else goes on.
    fn drop_extra(&mut self, _state: &mut LiveState) {}
}

pub struct Evdev {
    device: RawDevice,
    info: Info,
    /// Events were lost: skip up to the next report, then read it all again.
    dropped: bool,
    /// Sees every reading of the sticks, on the Sticks page.
    sticks: Option<Sticks>,
    /// Times of the stick test count from here.
    origin: Instant,
    /// The calibration.
    raw: Option<RawFeed>,
    /// The keyboard input that Share comes on over Bluetooth.
    share: Option<RawDevice>,
}

fn path(node: &str) -> String {
    format!("/dev/input/{node}")
}

impl Evdev {
    /// Read-only: `RawDevice::open` would ask for write access too.
    pub fn open(node: &str, kind: Kind) -> io::Result<Evdev> {
        let device = RawDevice::try_from(File::open(path(node))?)?;
        let ranges = device
            .get_absinfo()?
            .map(|(axis, info)| (axis.0, (info.minimum(), info.maximum())))
            .collect();
        Ok(Evdev {
            device,
            info: Info { kind, ranges },
            dropped: false,
            sticks: None,
            origin: Instant::now(),
            raw: None,
            share: None,
        })
    }

    /// Also reads Share from this input of the same controller, read-only
    /// and never grabbed. If it cannot be opened, all else works as before.
    pub fn with_share(mut self, node: Option<&str>) -> Evdev {
        let open = |node| RawDevice::try_from(File::open(path(node)).ok()?).ok();
        self.share = node.and_then(open);
        self
    }

    /// With the stick test.
    pub fn measured(mut self) -> Evdev {
        self.sticks = Some(Sticks::new(&self.info));
        self
    }

    /// With the calibration.
    pub fn calibrated(mut self, feed: RawFeed) -> Evdev {
        self.raw = Some(feed);
        self
    }

    pub fn can_rumble(&self) -> bool {
        self.device
            .supported_ff()
            .is_some_and(|ff| ff.contains(FFEffectCode::FF_RUMBLE))
    }
}

impl AsRawFd for Evdev {
    fn as_raw_fd(&self) -> RawFd {
        self.device.as_raw_fd()
    }
}

impl Source for Evdev {
    fn snapshot(&mut self) -> io::Result<LiveState> {
        let mut state = LiveState::default();
        for key in self.device.get_key_state()?.iter() {
            let KeyCode(code) = key;
            state.apply(&self.info, EV_KEY, code, 1);
        }
        let axes: Vec<_> = self.device.get_absinfo()?.collect();
        for &(axis, info) in &axes {
            state.apply(&self.info, EV_ABS, axis.0, info.value());
        }
        let value = |code| {
            axes.iter()
                .find(|a| a.0 .0 == code)
                .map_or(0, |a| a.1.value())
        };
        if let Some(share) = &self.share {
            // A keyboard that can't be read is let go by the next poll.
            let down = share
                .get_key_state()
                .is_ok_and(|keys| keys.contains(KeyCode(KEY_F12)));
            state.apply(&self.info, EV_KEY, KEY_RECORD, i32::from(down));
        }
        let raw = Sticks::codes().map(|codes| codes.map(value));
        if let Some(sticks) = &mut self.sticks {
            sticks.start(raw, self.origin.elapsed());
        }
        Ok(state)
    }

    fn read(&mut self, state: &mut LiveState) -> io::Result<()> {
        let events: Vec<_> = self
            .device
            .fetch_events()?
            .map(|e| (e.event_type().0, e.code(), e.value()))
            .collect();
        let now = self.origin.elapsed();
        let sticks = self.sticks.as_mut();
        if apply_events(state, &self.info, &mut self.dropped, sticks, now, &events) {
            *state = self.snapshot()?;
        }
        Ok(())
    }

    fn meters(&self) -> Meters {
        self.sticks
            .as_ref()
            .map(Sticks::reports)
            .unwrap_or_default()
    }

    fn due(&self) -> Option<Duration> {
        let sticks = self.sticks.as_ref().and_then(Sticks::due);
        let raw = self.raw.as_ref().and_then(RawFeed::due);
        let due = match (sticks, raw) {
            (Some(a), Some(b)) => a.min(b),
            (a, b) => a.or(b)?,
        };
        Some(due.saturating_sub(self.origin.elapsed()))
    }

    fn raw(&self) -> Option<Raw> {
        self.raw.as_ref()?.raw()
    }

    fn extra(&self) -> Option<RawFd> {
        self.share.as_ref().map(AsRawFd::as_raw_fd)
    }

    fn read_extra(&mut self, state: &mut LiveState) -> io::Result<()> {
        let Some(share) = &mut self.share else {
            return Ok(());
        };
        let events: Vec<_> = share
            .fetch_events()?
            .map(|e| (e.event_type().0, e.code(), e.value()))
            .collect();
        if apply_share(state, &self.info, &events) {
            let down = share.get_key_state()?.contains(KeyCode(KEY_F12));
            state.apply(&self.info, EV_KEY, KEY_RECORD, i32::from(down));
        }
        Ok(())
    }

    fn drop_extra(&mut self, state: &mut LiveState) {
        self.share = None;
        state.apply(&self.info, EV_KEY, KEY_RECORD, 0);
    }

    fn tick(&mut self) {
        let now = self.origin.elapsed();
        if let Some(raw) = &mut self.raw {
            raw.tick(now);
        }
        if let Some(sticks) = self
            .sticks
            .as_mut()
            .filter(|s| s.due().is_some_and(|d| d <= now))
        {
            sticks.tick(now);
        }
    }
}

/// Applies a batch of events, and gives each of them to the stick test. True
/// if events were lost and the state has to be read from the device again.
fn apply_events(
    state: &mut LiveState,
    info: &Info,
    dropped: &mut bool,
    mut sticks: Option<&mut Sticks>,
    now: Duration,
    events: &[(u16, u16, i32)],
) -> bool {
    let mut read_again = false;
    for &(kind, code, value) in events {
        if let Some(sticks) = sticks.as_deref_mut() {
            sticks.event(kind, code, value, now);
        }
        match (kind, code) {
            (EV_SYN, SYN_DROPPED) => *dropped = true,
            (EV_SYN, SYN_REPORT) if *dropped => {
                *dropped = false;
                read_again = true;
            }
            _ if !*dropped => state.apply(info, kind, code, value),
            _ => {}
        }
    }
    read_again
}

/// Share over Bluetooth: F12 of the controller's keyboard input. True if
/// events were lost and the key has to be read again.
fn apply_share(state: &mut LiveState, info: &Info, events: &[(u16, u16, i32)]) -> bool {
    let mut lost = false;
    for &(kind, code, value) in events {
        match (kind, code) {
            (EV_SYN, SYN_DROPPED) => lost = true,
            (EV_KEY, KEY_F12) => state.apply(info, EV_KEY, KEY_RECORD, value),
            _ => {}
        }
    }
    lost
}

/// `struct pollfd` of poll(2).
#[repr(C)]
struct PollFd {
    fd: RawFd,
    events: i16,
    revents: i16,
}

const POLLIN: i16 = 0x01;
/// Error, hung up, not open.
const POLL_BROKEN: i16 = 0x08 | 0x10 | 0x20;

extern "C" {
    /// From the C library std already links; std has no wrapper for it.
    fn poll(fds: *mut PollFd, count: std::ffi::c_ulong, timeout: i32) -> i32;
}

/// Sleeps until one of them has something, or `timeout` passes. A negative
/// descriptor is left out.
fn wait(fds: &mut [PollFd; 3], timeout: Option<Duration>) -> io::Result<()> {
    // Rounded up, so that a wait never ends just short of its time.
    let ms = timeout.map_or(-1, |t| t.as_micros().div_ceil(1000) as i32);
    // SAFETY: the pointer and the count describe this array, which outlives
    // the call; poll only writes the `revents` fields.
    if unsafe { poll(fds.as_mut_ptr(), 3, ms) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// At most one is on its way at a time: its size does not matter.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, PartialEq)]
pub enum Update {
    /// What is pressed, the numbers of the stick test, and of the
    /// calibration while it runs.
    State(LiveState, Meters, Option<Raw>),
    /// The device went away; the thread has ended.
    Gone,
}

/// The reading thread. Dropping it stops and joins it.
pub struct Reader {
    /// Closing this end wakes the thread.
    stop: Option<UnixStream>,
    thread: Option<JoinHandle<()>>,
}

impl Reader {
    pub fn start(
        mut source: impl Source,
        mut deliver: impl FnMut(Update) + Send + 'static,
    ) -> io::Result<Reader> {
        let (stop, wake) = UnixStream::pair()?;
        let thread = thread::Builder::new()
            .name("live-test".into())
            .spawn(move || {
                if run(&mut source, &wake, &mut deliver).is_err() {
                    deliver(Update::Gone);
                }
            })?;
        Ok(Reader {
            stop: Some(stop),
            thread: Some(thread),
        })
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.stop = None;
        if let Some(thread) = self.thread.take() {
            // A panic in the thread has already been printed.
            let _ = thread.join();
        }
    }
}

/// `Ok` when asked to stop, `Err` when the device cannot be read any more.
fn run(
    source: &mut impl Source,
    wake: &UnixStream,
    deliver: &mut impl FnMut(Update),
) -> io::Result<()> {
    let mut state = source.snapshot()?;
    let mut meters = (source.meters(), source.raw());
    let mut sent = (state.clone(), meters.clone());
    let mut sent_at = Instant::now();
    deliver(Update::State(
        state.clone(),
        meters.0.clone(),
        meters.1.clone(),
    ));
    let watch = |fd| PollFd {
        fd,
        events: POLLIN,
        revents: 0,
    };
    loop {
        // No timeout unless a state is waiting for its turn, or the stick
        // test for a look.
        let waits = state != sent.0 || meters != sent.1;
        let turn = waits.then(|| FRAME.saturating_sub(sent_at.elapsed()));
        let timeout = match (turn, source.due()) {
            (Some(turn), Some(due)) => Some(turn.min(due)),
            (turn, due) => turn.or(due),
        };
        let extra = source.extra().unwrap_or(-1);
        let mut fds = [
            watch(source.as_raw_fd()),
            watch(wake.as_raw_fd()),
            watch(extra),
        ];
        if let Err(error) = wait(&mut fds, timeout) {
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if fds[1].revents != 0 {
            return Ok(());
        }
        if fds[0].revents & POLLIN != 0 {
            source.read(&mut state)?;
        }
        if extra >= 0 {
            let read = fds[2].revents & POLLIN == 0 || source.read_extra(&mut state).is_ok();
            if !read || fds[2].revents & POLL_BROKEN != 0 {
                source.drop_extra(&mut state);
            }
        }
        // A removed device would be "ready" for ever.
        if fds[0].revents & POLL_BROKEN != 0 {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        source.tick();
        meters = (source.meters(), source.raw());
        if (state != sent.0 || meters != sent.1) && sent_at.elapsed() >= FRAME {
            sent = (state.clone(), meters.clone());
            sent_at = Instant::now();
            deliver(Update::State(
                state.clone(),
                meters.0.clone(),
                meters.1.clone(),
            ));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grip {
    Left,
    Right,
}

/// The strong motor sits in the left grip, the weak one in the right.
fn effect(grip: Grip) -> FFEffectData {
    let (strong_magnitude, weak_magnitude) = match grip {
        Grip::Left => (STRENGTH, 0),
        Grip::Right => (0, STRENGTH),
    };
    FFEffectData {
        direction: 0,
        trigger: FFTrigger::default(),
        replay: FFReplay {
            length: RUMBLE.as_millis() as u16,
            delay: 0,
        },
        kind: FFEffectKind::Rumble {
            strong_magnitude,
            weak_magnitude,
        },
    }
}

/// A playing effect. Dropping it stops it, then removes it from the device.
struct Playing {
    effect: FFEffect,
    _device: RawDevice,
}

impl Drop for Playing {
    fn drop(&mut self) {
        // Fails only when the device is already gone.
        let _ = self.effect.stop();
    }
}

/// Opens the device for writing, for this one vibration.
pub fn play(node: &str, grip: Grip) -> io::Result<Box<dyn Any>> {
    let file = OpenOptions::new().read(true).write(true).open(path(node))?;
    let mut device = RawDevice::try_from(file)?;
    let mut playing = Playing {
        effect: device.upload_ff_effect(effect(grip))?,
        _device: device,
    };
    playing.effect.play(1)?;
    Ok(Box::new(playing))
}

/// One vibration at a time.
#[derive(Default)]
pub struct Rumbler(Option<Box<dyn Any>>);

impl Rumbler {
    /// False if one is still running: the click is ignored.
    pub fn start(&mut self, play: impl FnOnce() -> io::Result<Box<dyn Any>>) -> io::Result<bool> {
        if self.0.is_some() {
            return Ok(false);
        }
        self.0 = Some(play()?);
        Ok(true)
    }

    pub fn stop(&mut self) {
        self.0 = None;
    }

    /// A vibration is running.
    pub fn playing(&self) -> bool {
        self.0.is_some()
    }
}

pub fn percent(value: f32) -> i32 {
    (value * 100.0).round() as i32
}

/// The controller is in use: a button is down, a trigger at 5 % or more, or a
/// stick 15 % or more from the middle. A stick that trembles at rest is not.
pub fn in_use(state: &LiveState) -> bool {
    let pulled = state.triggers.iter().any(|&t| t >= 0.05);
    let pushed = state.sticks.iter().any(|&[x, y]| x.hypot(y) >= 0.15);
    !state.pressed.is_empty() || pulled || pushed
}

/// From one state to the next counts as a touch: a button down or up, and any
/// change while something was or is in use, also letting it go.
pub fn touches(old: &LiveState, new: &LiveState) -> bool {
    in_use(old) || in_use(new)
}

/// What is held, in the order of the parts.
pub fn held(state: &LiveState) -> Vec<&'static str> {
    let pulled = |part| match part {
        "LT" => percent(state.triggers[0]) > 0,
        "RT" => percent(state.triggers[1]) > 0,
        _ => false,
    };
    pack::PARTS
        .into_iter()
        .chain([GUIDE])
        .filter(|&part| state.pressed.contains(part) || pulled(part))
        .collect()
}

/// The names of what is held.
pub fn names(state: &LiveState) -> Vec<&'static str> {
    held(state).into_iter().map(state::name).collect()
}

/// "Left stick: 40% right, 20% up".
pub fn stick_text(name: &str, at: [f32; 2]) -> String {
    format!("{name}: {}", stick_words(at))
}

/// "40% right, 20% up".
pub fn stick_words([x, y]: [f32; 2]) -> String {
    let ways: Vec<String> = [(x, "left", "right"), (y, "up", "down")]
        .into_iter()
        .filter(|&(v, ..)| percent(v) != 0)
        .map(|(v, low, high)| {
            let way = if v < 0.0 { low } else { high };
            format!("{}% {way}", percent(v).abs())
        })
        .collect();
    if ways.is_empty() {
        "centered".into()
    } else {
        ways.join(", ")
    }
}

/// Where the dot of a stick goes. Corners reach past 1 and are pulled in.
pub fn dot(stick: &Stick, [x, y]: [f32; 2]) -> [f32; 2] {
    let reach = stick.travel / x.hypot(y).max(1.0);
    [stick.center[0] + x * reach, stick.center[1] + y * reach]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_counts_as_use() {
        let at = |pressed: &[&'static str], sticks: [[f32; 2]; 2], triggers: [f32; 2]| LiveState {
            pressed: pressed.iter().copied().collect(),
            sticks,
            triggers,
        };
        let rest = LiveState::default();
        let trembles = at(&[], [[0.08, -0.1], [0.0, 0.12]], [0.04, 0.0]);
        assert!(!in_use(&rest) && !in_use(&trembles));
        assert!(!touches(&rest, &trembles) && !touches(&trembles, &rest));
        for used in [
            at(&["A"], [[0.0; 2]; 2], [0.0; 2]),
            at(&[GUIDE], [[0.0; 2]; 2], [0.0; 2]),
            at(&[], [[0.0; 2]; 2], [0.0, 0.05]),
            at(&[], [[0.0; 2]; 2], [0.9, 0.0]),
            at(&[], [[0.15, 0.0]; 2], [0.0; 2]),
            at(&[], [[0.0; 2], [0.0, -0.15]], [0.0; 2]),
            at(&[], [[0.0; 2], [0.11, 0.11]], [0.0; 2]),
        ] {
            assert!(in_use(&used), "{used:?}");
            // Down, a change while in use, and up again.
            assert!(touches(&trembles, &used), "{used:?}");
            assert!(touches(&used, &used), "{used:?}");
            assert!(touches(&used, &trembles), "{used:?}");
        }
    }
    use std::cell::Cell;
    use std::io::{Read, Write};
    use std::rc::Rc;
    use std::sync::mpsc::{channel, Receiver};

    /// Each byte is a new position of the left trigger.
    struct Fake(UnixStream);

    impl AsRawFd for Fake {
        fn as_raw_fd(&self) -> RawFd {
            self.0.as_raw_fd()
        }
    }

    impl Source for Fake {
        fn snapshot(&mut self) -> io::Result<LiveState> {
            Ok(LiveState::default())
        }

        fn read(&mut self, state: &mut LiveState) -> io::Result<()> {
            let mut bytes = [0; 64];
            let count = self.0.read(&mut bytes)?;
            let last = bytes[..count].last().ok_or(io::ErrorKind::UnexpectedEof)?;
            state.triggers[0] = f32::from(*last) / 255.0;
            Ok(())
        }
    }

    fn start() -> (UnixStream, Reader, Receiver<Update>) {
        let (device, fake) = UnixStream::pair().unwrap();
        let (send, updates) = channel();
        let reader = Reader::start(Fake(fake), move |u| send.send(u).unwrap()).unwrap();
        // The opening state always comes first.
        assert_eq!(
            next(&updates),
            Update::State(LiveState::default(), Meters::default(), None)
        );
        (device, reader, updates)
    }

    fn next(updates: &Receiver<Update>) -> Update {
        updates.recv_timeout(Duration::from_secs(2)).unwrap()
    }

    fn trigger(update: &Update) -> u8 {
        match update {
            Update::State(s, ..) => (s.triggers[0] * 255.0).round() as u8,
            Update::Gone => panic!("gone"),
        }
    }

    /// Like [`Fake`], with Share on a second socket: each byte is its state.
    struct WithShare {
        pad: UnixStream,
        keys: Option<UnixStream>,
    }

    fn standard() -> Info {
        Info {
            kind: Kind::Standard,
            ranges: Default::default(),
        }
    }

    impl AsRawFd for WithShare {
        fn as_raw_fd(&self) -> RawFd {
            self.pad.as_raw_fd()
        }
    }

    impl Source for WithShare {
        fn snapshot(&mut self) -> io::Result<LiveState> {
            Ok(LiveState::default())
        }

        fn read(&mut self, state: &mut LiveState) -> io::Result<()> {
            Fake(self.pad.try_clone()?).read(state)
        }

        fn extra(&self) -> Option<RawFd> {
            self.keys.as_ref().map(AsRawFd::as_raw_fd)
        }

        fn read_extra(&mut self, state: &mut LiveState) -> io::Result<()> {
            let keys = self.keys.as_mut().ok_or(io::ErrorKind::NotFound)?;
            let mut bytes = [0; 64];
            let count = keys.read(&mut bytes)?;
            let last = bytes[..count].last().ok_or(io::ErrorKind::UnexpectedEof)?;
            let events = [(EV_KEY, KEY_F12, i32::from(*last)), (EV_SYN, SYN_REPORT, 0)];
            apply_share(state, &standard(), &events);
            Ok(())
        }

        fn drop_extra(&mut self, state: &mut LiveState) {
            self.keys = None;
            state.apply(&standard(), EV_KEY, KEY_RECORD, 0);
        }
    }

    fn share(update: &Update) -> bool {
        match update {
            Update::State(s, ..) => s.pressed.contains("Share"),
            Update::Gone => panic!("gone"),
        }
    }

    #[test]
    fn share_from_the_keyboard_input() {
        let (mut pad, pad_end) = UnixStream::pair().unwrap();
        let (mut keys, keys_end) = UnixStream::pair().unwrap();
        let (send, updates) = channel();
        let source = WithShare {
            pad: pad_end,
            keys: Some(keys_end),
        };
        let reader = Reader::start(source, move |u| send.send(u).unwrap()).unwrap();
        assert!(!share(&next(&updates)));
        keys.write_all(&[1]).unwrap();
        assert!(share(&next(&updates)));
        keys.write_all(&[0]).unwrap();
        assert!(!share(&next(&updates)));
        keys.write_all(&[1]).unwrap();
        assert!(share(&next(&updates)));
        // The keyboard input vanishes: Share is let go, the rest goes on.
        drop(keys);
        assert!(!share(&next(&updates)));
        pad.write_all(&[9]).unwrap();
        let update = next(&updates);
        assert_eq!((trigger(&update), share(&update)), (9, false));
        drop(reader);
    }

    #[test]
    fn share_is_f12_alone() {
        let info = standard();
        let mut state = LiveState::default();
        assert!(!apply_share(&mut state, &info, &[(EV_KEY, KEY_F12, 1)]));
        assert!(state.pressed.contains("Share"));
        // Its other keys are no buttons of the controller.
        apply_share(&mut state, &info, &[(EV_KEY, 1, 1), (EV_KEY, 28, 1)]);
        assert_eq!(state.pressed.len(), 1);
        apply_share(&mut state, &info, &[(EV_KEY, KEY_F12, 0)]);
        assert!(state.pressed.is_empty());
        assert!(apply_share(&mut state, &info, &[(EV_SYN, SYN_DROPPED, 0)]));
        // The Elite has no Share.
        let elite = Info {
            kind: Kind::Elite2,
            ranges: Default::default(),
        };
        apply_share(&mut state, &elite, &[(EV_KEY, KEY_F12, 1)]);
        assert!(state.pressed.is_empty());
    }

    #[test]
    fn stops_in_time_without_any_input() {
        let (_device, reader, updates) = start();
        thread::sleep(Duration::from_millis(50));
        let asked = Instant::now();
        drop(reader);
        assert!(asked.elapsed() < Duration::from_millis(200));
        // Stopped, not lost: no `Gone`, and the sender is dropped.
        assert!(updates.recv_timeout(Duration::from_secs(1)).is_err());
    }

    #[test]
    fn a_removed_device_ends_it() {
        let (device, reader, updates) = start();
        drop(device);
        assert_eq!(next(&updates), Update::Gone);
        // The thread is over, so its sender is dropped.
        assert!(updates.recv_timeout(Duration::from_secs(1)).is_err());
        drop(reader);
    }

    #[test]
    fn events_are_coalesced_and_the_last_one_arrives() {
        let (mut device, reader, updates) = start();
        let began = Instant::now();
        for i in 0..200u8 {
            device.write_all(&[i]).unwrap();
            thread::sleep(Duration::from_millis(1));
        }
        let mut seen = vec![next(&updates)];
        while trigger(seen.last().unwrap()) != 199 {
            seen.push(next(&updates));
        }
        let frames = began.elapsed().as_micros() / FRAME.as_micros();
        assert!(seen.len() as u128 <= frames + 1, "{}", seen.len());
        assert!(seen.len() < 100, "{}", seen.len());
        drop(reader);
    }

    /// A stick that rests sends nothing; the test looks by itself.
    struct Resting {
        socket: UnixStream,
        due: Instant,
        rested: bool,
    }

    impl AsRawFd for Resting {
        fn as_raw_fd(&self) -> RawFd {
            self.socket.as_raw_fd()
        }
    }

    impl Source for Resting {
        fn snapshot(&mut self) -> io::Result<LiveState> {
            Ok(LiveState::default())
        }

        fn read(&mut self, _: &mut LiveState) -> io::Result<()> {
            Ok(())
        }

        fn meters(&self) -> Meters {
            let mut meters = Meters::default();
            meters[0].rests = usize::from(self.rested);
            meters
        }

        fn due(&self) -> Option<Duration> {
            (!self.rested).then(|| self.due.saturating_duration_since(Instant::now()))
        }

        fn tick(&mut self) {
            self.rested |= Instant::now() >= self.due;
        }
    }

    #[test]
    fn a_rest_is_sent_without_any_input() {
        let (_device, socket) = UnixStream::pair().unwrap();
        let (send, updates) = channel();
        let resting = Resting {
            socket,
            due: Instant::now() + Duration::from_millis(60),
            rested: false,
        };
        let began = Instant::now();
        let reader = Reader::start(resting, move |u| send.send(u).unwrap()).unwrap();
        assert!(matches!(next(&updates), Update::State(_, m, _) if m[0].rests == 0));
        assert!(matches!(next(&updates), Update::State(_, m, _) if m[0].rests == 1));
        assert!(began.elapsed() >= Duration::from_millis(60));
        // Then it sleeps.
        assert!(updates.recv_timeout(Duration::from_millis(100)).is_err());
        drop(reader);
    }

    /// A feed of made-up raw values, and how often they were read.
    fn feed(values: Arc<std::sync::Mutex<Option<[i32; 4]>>>) -> (RawFeed, Arc<AtomicBool>) {
        let paused = Arc::new(AtomicBool::new(false));
        let read: ReadRaw = Box::new(move || values.lock().unwrap().map(Ok));
        (RawFeed::new(read, paused.clone()), paused)
    }

    #[test]
    fn raw_values_every_4_ms_and_never_while_paused() {
        use crate::pack::tests::Temp;
        use crate::pc::fake::Pad;
        use controla_core::Root;
        let temp = Temp::new("raw-feed");
        let pad = Pad::new(&temp.0, 0, 43, true);
        crate::fix::fake::raw(&pad, [-120, 300, 32767, 0]);
        let root = Root::new(&temp.0);
        let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = reads.clone();
        let read: ReadRaw = Box::new(move || {
            counted.fetch_add(1, Ordering::Relaxed);
            stickfix::read_raw(&root, "gip0.0")
        });
        let paused = Arc::new(AtomicBool::new(false));
        let mut raw = RawFeed::new(read, paused.clone());
        assert_eq!(raw.raw(), None, "nothing read yet");
        assert_eq!(raw.due(), Some(Duration::ZERO));
        raw.tick(Duration::ZERO);
        let Some(Raw::Reading { at, reports, .. }) = raw.raw() else {
            panic!("{:?}", raw.raw());
        };
        assert_eq!(at, [-120, 300, 32767, 0]);
        assert_eq!(reports[0].rests, 0);
        assert_eq!(raw.due(), Some(RAW_EVERY));
        // Not before it is due.
        raw.tick(Duration::from_millis(2));
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        raw.tick(Duration::from_millis(4));
        assert_eq!(reads.load(Ordering::Relaxed), 2);
        // Hidden: nothing is read, and it looks again only now and then.
        paused.store(true, Ordering::Relaxed);
        for ms in (8..1000).step_by(4) {
            raw.tick(Duration::from_millis(ms));
        }
        assert_eq!(reads.load(Ordering::Relaxed), 2);
        assert!(raw.due().unwrap() >= Duration::from_millis(1000));
        paused.store(false, Ordering::Relaxed);
        raw.tick(Duration::from_millis(1100));
        assert_eq!(reads.load(Ordering::Relaxed), 3);
        // Another driver: lost, and never read again.
        std::fs::remove_file(pad.dir().join("sticks_raw")).unwrap();
        raw.tick(Duration::from_millis(1104));
        assert_eq!(
            raw.raw(),
            Some(Raw::Lost(
                "the driver no longer gives the raw stick values".into()
            ))
        );
        assert_eq!(raw.due(), None);
        raw.tick(Duration::from_millis(1200));
        assert_eq!(reads.load(Ordering::Relaxed), 4);
    }

    /// What a look at the raw values costs in the reading thread: read the
    /// file, feed the meters, build the numbers to compare.
    #[test]
    #[ignore = "measures"]
    fn the_cost_of_a_raw_look() {
        use crate::pack::tests::Temp;
        use crate::pc::fake::Pad;
        use controla_core::Root;
        let temp = Temp::new("raw-cost");
        let pad = Pad::new(&temp.0, 0, 43, true);
        crate::fix::fake::offer(&pad);
        let root = Root::new(&temp.0);
        let read: ReadRaw = Box::new(move || stickfix::read_raw(&root, "gip0.0"));
        let mut raw = RawFeed::new(read, Arc::new(AtomicBool::new(false)));
        let looks = 5000;
        let began = Instant::now();
        let mut last = None;
        for i in 0..looks {
            // Moving: the first stick rolls around the edge.
            let angle = i as f64 / 250.0 * std::f64::consts::TAU;
            let at = |v: f64| (v * 30000.0) as i32;
            crate::fix::fake::raw(&pad, [at(angle.cos()), at(angle.sin()), 0, 0]);
            raw.tick(RAW_EVERY * i);
            let now = raw.raw();
            if now != last {
                last = now;
            }
        }
        let each = began.elapsed() / looks;
        // Writing the made-up file is part of it: an upper bound.
        eprintln!(
            "one look {each:?}; 250 a second: {:.2} % of a core",
            each.as_secs_f64() * 250.0 * 100.0
        );
    }

    #[test]
    fn a_time_hidden_is_no_rest() {
        let values = Arc::new(std::sync::Mutex::new(Some([30000, 0, 0, 0])));
        let (mut raw, paused) = feed(values.clone());
        let ms = Duration::from_millis;
        raw.tick(ms(0));
        // Let go, then hidden at once.
        *values.lock().unwrap() = Some([0; 4]);
        raw.tick(ms(4));
        paused.store(true, Ordering::Relaxed);
        raw.tick(ms(8));
        paused.store(false, Ordering::Relaxed);
        raw.tick(ms(2000));
        let rests = |raw: &RawFeed| match raw.raw() {
            Some(Raw::Reading { reports, .. }) => reports[0].rests,
            other => panic!("{other:?}"),
        };
        assert_eq!(rests(&raw), 0);
        // Seen to hold still after that, it rests.
        for t in (2004..2700).step_by(4) {
            raw.tick(ms(t));
        }
        assert_eq!(rests(&raw), 1);
    }

    #[test]
    fn nothing_is_sent_without_a_change() {
        let (mut device, reader, updates) = start();
        for _ in 0..3 {
            device.write_all(&[0]).unwrap();
            thread::sleep(FRAME * 2);
        }
        drop(reader);
        assert_eq!(updates.try_iter().count(), 0);
    }

    #[test]
    fn lost_events_lead_to_a_new_reading() {
        let info = Info {
            kind: Kind::Elite2,
            ranges: [(0, (-100, 100)), (1, (-100, 100))].into(),
        };
        let mut state = LiveState::default();
        let mut dropped = false;
        let mut sticks = Sticks::new(&info);
        sticks.start([[0; 2]; 2], Duration::ZERO);
        let mut apply = |state: &mut LiveState, events: &[_]| {
            let now = Duration::from_millis(10);
            apply_events(state, &info, &mut dropped, Some(&mut sticks), now, events)
        };
        let press = |code| (EV_KEY, code, 1);
        // Far right, but the report of it is lost.
        let lost = [
            (EV_ABS, 0, 100),
            press(0x130),
            (EV_SYN, SYN_DROPPED, 0),
            press(0x131),
        ];
        assert!(!apply(&mut state, &lost));
        // The report that ends the gap can come in the next batch.
        let rest = [press(0x133), (EV_SYN, SYN_REPORT, 0), press(0x134)];
        assert!(apply(&mut state, &rest));
        assert_eq!(state.pressed.iter().collect::<Vec<_>>(), [&"A", &"Y"]);
        assert!(!dropped);
        // The stick test saw none of it: it waits for the new reading.
        assert_eq!(sticks.reports()[0].done, 0);
        assert_eq!(sticks.due(), None);
    }

    #[test]
    fn one_grip_at_sixty_percent() {
        let motors = |grip| match effect(grip).kind {
            FFEffectKind::Rumble {
                strong_magnitude,
                weak_magnitude,
            } => (strong_magnitude, weak_magnitude),
            _ => panic!("not a rumble"),
        };
        assert_eq!(motors(Grip::Left), (39321, 0));
        assert_eq!(motors(Grip::Right), (0, 39321));
        assert_eq!(effect(Grip::Left).replay.length, 400);
    }

    #[test]
    fn a_second_click_waits_and_stopping_ends_the_effect() {
        struct Motor(Rc<Cell<u32>>);
        impl Drop for Motor {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        let stopped = Rc::new(Cell::new(0));
        let motor = || Ok(Box::new(Motor(stopped.clone())) as Box<dyn Any>);
        let mut rumbler = Rumbler::default();
        assert!(rumbler.start(motor).unwrap());
        assert!(!rumbler.start(|| panic!("a second effect")).unwrap());
        assert_eq!(stopped.get(), 0);
        rumbler.stop();
        assert_eq!(stopped.get(), 1);
        assert!(rumbler.start(motor).unwrap());
        drop(rumbler);
        assert_eq!(stopped.get(), 2);
        let denied = || Err(io::ErrorKind::PermissionDenied.into());
        assert!(Rumbler::default().start(denied).is_err());
    }

    #[test]
    fn words_and_positions() {
        let mut state = LiveState::default();
        assert!(names(&state).is_empty());
        state.pressed.extend([GUIDE, "A", "LS"]);
        state.triggers = [0.5, 0.004];
        assert_eq!(
            names(&state),
            ["Left trigger", "Left stick press", "A", "Guide"]
        );
        assert_eq!(
            stick_text("Left stick", [0.004, 0.0]),
            "Left stick: centered"
        );
        assert_eq!(
            stick_text("Right stick", [0.4, -0.2]),
            "Right stick: 40% right, 20% up"
        );
        assert_eq!(
            stick_text("Left stick", [-1.0, 0.0]),
            "Left stick: 100% left"
        );

        let stick = Stick {
            center: [100.0, 100.0],
            travel: 10.0,
            ring: 12.0,
        };
        assert_eq!(dot(&stick, [0.0, 0.0]), [100.0, 100.0]);
        assert_eq!(dot(&stick, [0.0, -1.0]), [100.0, 90.0]);
        let [x, y] = dot(&stick, [1.0, 1.0]);
        assert!(((x - 100.0).hypot(y - 100.0) - 10.0).abs() < 0.001);
    }
}
