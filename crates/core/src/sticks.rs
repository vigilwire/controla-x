//! The stick test: where a stick comes to rest and how far it reaches, from
//! the raw axis values and their ranges. Plain numbers; nothing is opened
//! here and nothing is changed on the controller.
//!
//! Times are spans since any fixed moment the caller chooses.

use crate::live::{Info, ABS_RX, ABS_RY, ABS_X, ABS_Y, EV_ABS, EV_SYN, SYN_DROPPED, SYN_REPORT};
use std::collections::VecDeque;
use std::f64::consts::TAU;
use std::time::Duration;

/// The edge is measured in this many directions.
pub const DIRECTIONS: usize = 32;
/// Moving less than this, of full, it holds still...
const STILL: f64 = 0.01;
/// ...for this long...
const SETTLE: Duration = Duration::from_millis(500);
/// ...this close to the middle: it rests.
const NEAR: f64 = 0.25;
/// Pushed past this, it was let go, and its next rest counts as a new one.
const PUSHED: f64 = 0.5;
/// A stick that never holds still but keeps to one place this long rests
/// there and trembles: its middle moves less than [`STILL`] over this time,
/// and every reading lies within [`TREMBLE_BAND`] of it.
const TREMBLE_TIME: Duration = Duration::from_secs(2);
const TREMBLE_BAND: f64 = 0.08;
/// The resting places kept.
const KEEP: usize = 5;
/// Still at its resting place: no farther from it than this.
const STAYS: f64 = 0.03;
/// A direction is done past this.
const DONE: f64 = 0.70;
/// Every direction past this: it went around once, and the reach is known,
/// also on a side that never gets done.
const AROUND: f64 = 0.40;
/// Nearer to the middle, a reading tells nothing about the edge.
const AIMED: f64 = 0.05;
/// The corners reach this much farther than the sides: a square edge.
const SQUARE: f64 = 1.15;
/// How often at most the rest is looked for while readings come.
const LOOK: Duration = Duration::from_millis(50);

/// Percent off center, at most, for each word.
const CENTERED: f32 = 4.0;
const A_LITTLE: f32 = 10.0;
/// Trembling more than this, in percent, it trembles.
const TREMBLES: f32 = 2.0;
/// Reaching less than this somewhere, in percent, it falls short.
const SHORT: u32 = 90;

/// One of eight ways from the middle. Down is the way of positive y.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    Right,
    DownRight,
    Down,
    DownLeft,
    Left,
    UpLeft,
    Up,
    UpRight,
}

impl Way {
    const ALL: [Way; 8] = [
        Way::Right,
        Way::DownRight,
        Way::Down,
        Way::DownLeft,
        Way::Left,
        Way::UpLeft,
        Way::Up,
        Way::UpRight,
    ];

    /// The way nearest to a direction.
    fn of(direction: usize) -> Way {
        let per = DIRECTIONS / Way::ALL.len();
        Way::ALL[(direction + per / 2) / per % Way::ALL.len()]
    }

    pub fn word(self) -> &'static str {
        match self {
            Way::Right => "right",
            Way::DownRight => "down right",
            Way::Down => "down",
            Way::DownLeft => "down left",
            Way::Left => "left",
            Way::UpLeft => "up left",
            Way::Up => "up",
            Way::UpRight => "up right",
        }
    }
}

/// What the numbers say, in one line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Verdict {
    /// It has not come to rest yet.
    #[default]
    LetGo,
    /// It rests, but has not gone around the edge yet.
    Roll,
    Centered,
    DriftsALittle,
    Drifts,
    Trembles,
    /// Reaches only this many percent this way.
    Short(Way, u32),
}

impl Verdict {
    pub fn words(self) -> String {
        match self {
            Verdict::LetGo => "Let go of the stick".into(),
            Verdict::Roll => "Roll it around the edge".into(),
            Verdict::Centered => "Centered".into(),
            Verdict::DriftsALittle => "Drifts a little".into(),
            Verdict::Drifts => "Drifts".into(),
            Verdict::Trembles => "Trembles".into(),
            Verdict::Short(way, reach) => {
                format!("Does not reach the edge ({} {reach} %)", way.word())
            }
        }
    }
}

/// The numbers of one stick, rounded as they are shown: they change only
/// when what is shown changes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    /// How far the resting place lies from the middle, in percent of full,
    /// one decimal. The middle of the kept resting places.
    pub off: Option<f32>,
    /// How far the kept resting places lie apart, in percent, one decimal;
    /// known from two on.
    pub apart: Option<f32>,
    /// How much it trembles while resting, in percent, one decimal: the most
    /// of the kept resting places.
    pub tremble: Option<f32>,
    /// Resting places kept, up to five.
    pub rests: usize,
    /// One bit for each direction past 70 %. Bit 0 points right, the next
    /// ones go on towards down.
    pub done: u32,
    /// Once it went all the way around: the least reach and its way, in whole
    /// percent of full.
    pub least: Option<(u32, Way)>,
    /// The average reach, in whole percent.
    pub average: Option<u32>,
    /// The edge is round, not square.
    pub round: Option<bool>,
    /// It has come to rest near the middle, was not pushed since, and is
    /// still where it came to rest, or trembles around it.
    pub resting: bool,
    pub verdict: Verdict,
    /// How often it went all the way around past 40 %.
    pub laps: u32,
}

impl Report {
    /// How many directions are done.
    pub fn directions(&self) -> u32 {
        self.done.count_ones()
    }
}

/// Readings over a time.
struct Window {
    median: [f64; 2],
    /// The farthest of them from the median.
    spread: f64,
    mean: [f64; 2],
    around_mean: f64,
}

#[derive(Clone, Copy, Debug)]
struct Rest {
    at: [f64; 2],
    tremble: f64,
}

/// Measures one stick from every reading of it.
#[derive(Clone, Debug)]
pub struct Meter {
    /// Lowest and highest value of x and y.
    axes: [(i32, i32); 2],
    /// Readings of the last [`TREMBLE_TIME`], and the one before, which
    /// still held at its start. Each holds until the next one.
    history: VecDeque<(Duration, [f64; 2])>,
    /// Since when it is near the middle.
    near_since: Option<Duration>,
    /// Pushed since the last rest. True at the start: a stick that is
    /// already let go rests too.
    pushed: bool,
    rests: VecDeque<Rest>,
    reach: [f64; DIRECTIONS],
    looked: Option<Duration>,
    /// Lowest and highest raw value fed on x and y.
    seen: Option<[(i32, i32); 2]>,
    /// One bit for each direction past 40 % in this lap, and the laps done.
    lap: u32,
    laps: u32,
}

/// What a calibration is made from, in raw values as they were fed.
#[derive(Clone, Debug, PartialEq)]
pub struct Measured {
    /// Lowest and highest value of x and y that the axes can give.
    pub range: [(i32, i32); 2],
    /// The resting places kept, the oldest first.
    pub rests: Vec<[f64; 2]>,
    /// How far it trembled at the most at one of them.
    pub tremble: f64,
    /// Lowest and highest value fed on x and y.
    pub seen: Option<[(i32, i32); 2]>,
    /// It went around the edge once in every direction.
    pub around: bool,
}

impl Meter {
    pub fn new(x: (i32, i32), y: (i32, i32)) -> Meter {
        Meter {
            axes: [x, y],
            history: VecDeque::new(),
            near_since: None,
            pushed: true,
            rests: VecDeque::new(),
            reach: [0.0; DIRECTIONS],
            looked: None,
            seen: None,
            lap: 0,
            laps: 0,
        }
    }

    /// The numbers a calibration is made from.
    pub fn measured(&self) -> Measured {
        let half = |axis: usize| {
            let (low, high) = self.axes[axis];
            (f64::from(high) - f64::from(low)) / 2.0
        };
        let raw = |axis: usize, share: f64| {
            let (low, high) = self.axes[axis];
            (f64::from(high) + f64::from(low)) / 2.0 + share * half(axis)
        };
        let rests = self.rests.iter();
        Measured {
            range: self.axes,
            rests: rests.map(|r| [raw(0, r.at[0]), raw(1, r.at[1])]).collect(),
            tremble: self.rests.iter().map(|r| r.tremble).fold(0.0, f64::max)
                * half(0).max(half(1)),
            seen: self.seen,
            around: self.reach.iter().all(|&r| r >= AROUND),
        }
    }

    /// Everything measured is forgotten.
    pub fn start_over(&mut self) {
        *self = Meter::new(self.axes[0], self.axes[1]);
    }

    /// Where a raw value lies, -1 to 1 from the middle of its range. Zero for
    /// a range without width.
    fn share(&self, axis: usize, value: i32) -> f64 {
        let (low, high) = self.axes[axis];
        let half = (f64::from(high) - f64::from(low)) / 2.0;
        if half <= 0.0 {
            return 0.0;
        }
        let middle = (f64::from(high) + f64::from(low)) / 2.0;
        ((f64::from(value) - middle) / half).clamp(-1.0, 1.0)
    }

    /// One whole reading: both axes as they are at `now`.
    pub fn feed(&mut self, [x, y]: [i32; 2], now: Duration) {
        let seen = self.seen.get_or_insert([(x, x), (y, y)]);
        for (side, value) in seen.iter_mut().zip([x, y]) {
            *side = (side.0.min(value), side.1.max(value));
        }
        let at = [self.share(0, x), self.share(1, y)];
        let far = at[0].hypot(at[1]);
        if far > NEAR {
            self.near_since = None;
        } else {
            self.near_since.get_or_insert(now);
        }
        if far > PUSHED {
            self.pushed = true;
        }
        if far > AIMED {
            let turn = at[1].atan2(at[0]).rem_euclid(TAU) / TAU;
            let direction = (turn * DIRECTIONS as f64).round() as usize % DIRECTIONS;
            self.reach[direction] = self.reach[direction].max(far);
            if far >= AROUND {
                self.lap |= 1 << direction;
                if self.lap == u32::MAX {
                    self.lap = 0;
                    self.laps += 1;
                }
            }
        }
        self.history.push_back((now, at));
        let start = now.saturating_sub(TREMBLE_TIME);
        while self.history.get(1).is_some_and(|next| next.0 <= start) {
            self.history.pop_front();
        }
        if self
            .looked
            .is_none_or(|looked| now.saturating_sub(looked) >= LOOK)
        {
            self.look(now);
        }
    }

    /// Readings were lost, or it was read from the start again: the time it
    /// held still begins again. What it measured stays.
    pub fn interrupt(&mut self) {
        self.history.clear();
        self.near_since = None;
        self.looked = None;
    }

    /// When it may come to rest if no reading comes until then; `None` once
    /// it rests or while it is far from the middle.
    pub fn due(&self) -> Option<Duration> {
        if !self.pushed {
            return None;
        }
        let since = self.near_since?;
        let last = self.history.back().map_or(since, |h| h.0);
        let due = since.max(last) + SETTLE;
        // Already looked at then: no wakeups for ever.
        (self.looked.is_none_or(|looked| looked < due)).then_some(due)
    }

    /// Time passed without a reading.
    pub fn tick(&mut self, now: Duration) {
        self.look(now);
    }

    fn look(&mut self, now: Duration) {
        self.looked = Some(now);
        let Some(since) = self.near_since.filter(|_| self.pushed) else {
            return;
        };
        let near = now.saturating_sub(since);
        if near >= SETTLE {
            if let Some(still) = self.window(now - SETTLE, now) {
                if still.spread < STILL {
                    return self.rest(still.median, still.spread);
                }
            }
        }
        // Trembling, its middle is the mean: the median jumps between the
        // places it trembles to.
        if near >= TREMBLE_TIME {
            let Some(all) = self.window(now - TREMBLE_TIME, now) else {
                return;
            };
            let parts = (TREMBLE_TIME.as_millis() / SETTLE.as_millis()) as u32;
            let steady = (0..parts).all(|i| {
                let from = now - TREMBLE_TIME + SETTLE * i;
                self.window(from, from + SETTLE)
                    .is_some_and(|part| distance(part.mean, all.mean) < STILL)
            });
            if steady && all.around_mean < TREMBLE_BAND {
                self.rest(all.mean, all.around_mean);
            }
        }
    }

    fn rest(&mut self, at: [f64; 2], tremble: f64) {
        self.pushed = false;
        self.rests.push_back(Rest { at, tremble });
        if self.rests.len() > KEEP {
            self.rests.pop_front();
        }
    }

    /// The readings from `from` to `to`, each counted for as long as it held.
    fn window(&self, from: Duration, to: Duration) -> Option<Window> {
        let mut held: Vec<([f64; 2], f64)> = Vec::new();
        for (i, &(at, place)) in self.history.iter().enumerate() {
            let next = self.history.get(i + 1).map_or(to, |n| n.0);
            let (begin, end) = (at.max(from), next.min(to));
            if end > begin {
                held.push((place, (end - begin).as_secs_f64()));
            }
        }
        if held.is_empty() {
            // Only one at its very end: it is all there is.
            let last = self.history.iter().rev().find(|h| h.0 <= to)?;
            held.push((last.1, 1.0));
        }
        let median = [0, 1].map(|axis| weighted_median(&mut held, axis));
        let total: f64 = held.iter().map(|h| h.1).sum();
        let mean = [0, 1].map(|axis| held.iter().map(|h| h.0[axis] * h.1).sum::<f64>() / total);
        let farthest = |from: [f64; 2]| {
            let far = held.iter().map(|h| distance(h.0, from));
            far.fold(0.0, f64::max)
        };
        Some(Window {
            median,
            spread: farthest(median),
            mean,
            around_mean: farthest(mean),
        })
    }

    fn resting(&self) -> bool {
        let last = self.rests.back().zip(self.history.back());
        let stays = last.is_some_and(|(rest, now)| distance(rest.at, now.1) <= STAYS);
        !self.pushed && self.near_since.is_some() && stays
    }

    pub fn report(&self) -> Report {
        let tenth = |v: f64| ((v * 1000.0).round() / 10.0) as f32;
        let whole = |v: f64| (v.min(1.0) * 100.0).round() as u32;
        let rests: Vec<_> = self.rests.iter().collect();
        let off = (!rests.is_empty()).then(|| {
            let middle = [0, 1].map(|axis| median(rests.iter().map(|r| r.at[axis]).collect()));
            tenth(middle[0].hypot(middle[1]))
        });
        let apart = (rests.len() > 1).then(|| {
            let pairs = rests
                .iter()
                .flat_map(|a| rests.iter().map(move |b| distance(a.at, b.at)));
            tenth(pairs.fold(0.0, f64::max))
        });
        let tremble =
            (!rests.is_empty()).then(|| tenth(rests.iter().map(|r| r.tremble).fold(0.0, f64::max)));
        let done = (0..DIRECTIONS)
            .filter(|&d| self.reach[d] > DONE)
            .fold(0, |bits, d| bits | 1 << d);
        let around = self.reach.iter().all(|&r| r >= AROUND);
        let least = around.then(|| {
            let (direction, &reach) = self
                .reach
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.total_cmp(b.1))
                .unwrap_or((0, &0.0));
            (whole(reach), Way::of(direction))
        });
        let average = around.then(|| {
            let capped = self.reach.iter().map(|r| r.min(1.0));
            whole(capped.sum::<f64>() / DIRECTIONS as f64)
        });
        let round = around.then(|| {
            let per = DIRECTIONS / 8;
            let at = |first: usize| {
                let ways = (first..DIRECTIONS).step_by(2 * per);
                ways.map(|d| self.reach[d]).sum::<f64>() / 4.0
            };
            let (sides, corners) = (at(0), at(per));
            sides > 0.0 && corners / sides < SQUARE
        });
        let mut report = Report {
            off,
            apart,
            tremble,
            rests: rests.len(),
            done,
            least,
            average,
            round,
            resting: self.resting(),
            verdict: Verdict::LetGo,
            laps: self.laps,
        };
        report.verdict = verdict(&report);
        report
    }
}

/// The worst first: what is wrong at rest needs no roll around the edge.
fn verdict(report: &Report) -> Verdict {
    let Some(off) = report.off else {
        return Verdict::LetGo;
    };
    if report.tremble.is_some_and(|t| t > TREMBLES) {
        return Verdict::Trembles;
    }
    if off > A_LITTLE {
        return Verdict::Drifts;
    }
    let Some((least, way)) = report.least else {
        return Verdict::Roll;
    };
    if least < SHORT {
        return Verdict::Short(way, least);
    }
    if off > CENTERED {
        return Verdict::DriftsALittle;
    }
    Verdict::Centered
}

fn distance(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    match values.len() {
        0 => 0.0,
        n if n % 2 == 1 => values[n / 2],
        n => (values[n / 2 - 1] + values[n / 2]) / 2.0,
    }
}

/// The value of one axis that half the time lies below.
fn weighted_median(held: &mut [([f64; 2], f64)], axis: usize) -> f64 {
    held.sort_by(|a, b| a.0[axis].total_cmp(&b.0[axis]));
    let half = held.iter().map(|h| h.1).sum::<f64>() / 2.0;
    let mut sum = 0.0;
    for h in held.iter() {
        sum += h.1;
        if sum >= half {
            return h.0[axis];
        }
    }
    held.last().map_or(0.0, |h| h.0[axis])
}

/// Both sticks of a controller, fed with its input events. A reading is
/// whole at each report of the kernel: x is never paired with an old y.
#[derive(Clone, Debug)]
pub struct Sticks {
    raw: [[i32; 2]; 2],
    moved: [bool; 2],
    /// Events were lost: nothing counts until it is read from the start.
    lost: bool,
    meters: [Meter; 2],
}

/// Axis codes of the left and right stick.
const CODES: [[u16; 2]; 2] = [[ABS_X, ABS_Y], [ABS_RX, ABS_RY]];

impl Sticks {
    /// An axis the device does not have stays in the middle.
    pub fn new(info: &Info) -> Sticks {
        let range = |code| info.ranges.get(&code).copied().unwrap_or((0, 0));
        let meter = |[x, y]: [u16; 2]| Meter::new(range(x), range(y));
        Sticks {
            raw: [[0; 2]; 2],
            moved: [false; 2],
            lost: true,
            meters: CODES.map(meter),
        }
    }

    /// The whole state, read from the device: at the start, and after
    /// events were lost.
    pub fn start(&mut self, raw: [[i32; 2]; 2], now: Duration) {
        self.raw = raw;
        self.moved = [false; 2];
        self.lost = false;
        for (meter, raw) in self.meters.iter_mut().zip(raw) {
            meter.interrupt();
            meter.feed(raw, now);
        }
    }

    /// One input event. After lost events nothing counts until [`start`].
    ///
    /// [`start`]: Sticks::start
    pub fn event(&mut self, kind: u16, code: u16, value: i32, now: Duration) {
        match (kind, code) {
            (EV_SYN, SYN_DROPPED) => {
                self.lost = true;
                self.moved = [false; 2];
            }
            _ if self.lost => {}
            (EV_SYN, SYN_REPORT) => {
                for stick in 0..2 {
                    if std::mem::take(&mut self.moved[stick]) {
                        self.meters[stick].feed(self.raw[stick], now);
                    }
                }
            }
            (EV_ABS, _) => {
                for (stick, codes) in CODES.iter().enumerate() {
                    if let Some(axis) = codes.iter().position(|&c| c == code) {
                        self.raw[stick][axis] = value;
                        self.moved[stick] = true;
                    }
                }
            }
            _ => {}
        }
    }

    /// The axis codes it reads, for the whole state of the device.
    pub fn codes() -> [[u16; 2]; 2] {
        CODES
    }

    /// Time passed without an event.
    pub fn tick(&mut self, now: Duration) {
        if !self.lost {
            self.meters.iter_mut().for_each(|m| m.tick(now));
        }
    }

    /// When to call [`tick`] if no event comes.
    ///
    /// [`tick`]: Sticks::tick
    pub fn due(&self) -> Option<Duration> {
        if self.lost {
            return None;
        }
        self.meters.iter().filter_map(Meter::due).min()
    }

    pub fn start_over(&mut self) {
        self.meters.iter_mut().for_each(Meter::start_over);
    }

    pub fn reports(&self) -> [Report; 2] {
        [self.meters[0].report(), self.meters[1].report()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Kind;
    use std::collections::BTreeMap;

    const FULL: (i32, i32) = (-32768, 32767);
    /// A real controller sends about this often while a stick moves.
    const STEP: Duration = Duration::from_millis(4);

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Raw values of a place, -1 to 1, in a range.
    fn raw((low, high): (i32, i32), at: f64) -> i32 {
        let middle = (f64::from(low) + f64::from(high)) / 2.0;
        let half = (f64::from(high) - f64::from(low)) / 2.0;
        (middle + at * half).round() as i32
    }

    /// Feeds a path from `from` for `long`, a reading each step.
    struct Hand {
        meter: Meter,
        now: Duration,
        range: (i32, i32),
    }

    impl Hand {
        fn new(range: (i32, i32)) -> Hand {
            Hand {
                meter: Meter::new(range, range),
                now: Duration::ZERO,
                range,
            }
        }

        fn at(&mut self, [x, y]: [f64; 2]) {
            let r = self.range;
            self.meter.feed([raw(r, x), raw(r, y)], self.now);
        }

        fn path(&mut self, long: Duration, place: impl Fn(f64) -> [f64; 2]) {
            let end = self.now + long;
            let start = self.now;
            while self.now < end {
                let share = (self.now - start).as_secs_f64() / long.as_secs_f64();
                self.at(place(share));
                self.now += STEP;
            }
        }

        /// Still at one place: one reading, then silence, as from a device.
        fn hold(&mut self, place: [f64; 2], long: Duration) {
            self.at(place);
            let end = self.now + long;
            while let Some(due) = self.meter.due().filter(|&d| d <= end) {
                self.now = due;
                self.meter.tick(due);
            }
            self.now = end;
        }

        /// Out to the edge one way, and let go at a place.
        fn flick(&mut self, angle: f64, rest: [f64; 2]) {
            self.path(ms(200), |s| {
                let far = (s * 2.0).min(1.0);
                [angle.cos() * far, angle.sin() * far]
            });
            self.hold(rest, ms(800));
        }

        /// Around the edge, with how far it reaches each way.
        fn roll(&mut self, turns: f64, long: Duration, edge: impl Fn(f64) -> f64) {
            self.path(long, |s| {
                let angle = s * turns * TAU;
                let far = edge(angle);
                [angle.cos() * far, angle.sin() * far]
            });
        }

        fn report(&self) -> Report {
            self.meter.report()
        }
    }

    fn assert_finite(report: &Report) {
        for v in [report.off, report.apart, report.tremble]
            .into_iter()
            .flatten()
        {
            assert!(v.is_finite(), "{report:?}");
        }
    }

    #[test]
    fn a_perfect_stick() {
        let mut hand = Hand::new(FULL);
        assert_eq!(hand.report().verdict, Verdict::LetGo);
        assert_eq!(hand.report().verdict.words(), "Let go of the stick");
        hand.hold([0.0, 0.0], ms(600));
        let report = hand.report();
        assert_eq!((report.off, report.rests), (Some(0.0), 1));
        assert!(report.resting);
        assert_eq!(report.verdict.words(), "Roll it around the edge");
        hand.roll(2.0, ms(2000), |_| 1.0);
        hand.hold([0.0, 0.0], ms(600));
        let report = hand.report();
        assert_eq!(report.directions(), 32);
        assert_eq!(report.done, u32::MAX);
        assert_eq!(report.least.map(|l| l.0), Some(100));
        assert_eq!((report.average, report.round), (Some(100), Some(true)));
        assert_eq!(report.verdict, Verdict::Centered);
        assert_eq!(report.verdict.words(), "Centered");
        assert_eq!((report.rests, report.apart), (2, Some(0.0)));
        // Once it rests, nothing wakes it up.
        assert_eq!(hand.meter.due(), None);
        assert_finite(&report);
    }

    #[test]
    fn laps_around_the_edge() {
        let mut hand = Hand::new(FULL);
        hand.roll(0.9, ms(900), |_| 0.5);
        assert_eq!(hand.report().laps, 0);
        hand.roll(1.0, ms(1000), |_| 0.5);
        assert_eq!(hand.report().laps, 1);
        hand.roll(1.2, ms(1200), |_| 0.5);
        assert_eq!(hand.report().laps, 2);
        // Not past 40 %: no lap.
        let mut hand = Hand::new(FULL);
        hand.roll(3.0, ms(3000), |_| 0.35);
        assert_eq!(hand.report().laps, 0);
        hand.meter.start_over();
        assert_eq!(hand.report().laps, 0);
    }

    #[test]
    fn off_center() {
        let cases = [
            ([0.03, 0.0], 3.0, Verdict::Centered),
            ([0.048, -0.064], 8.0, Verdict::DriftsALittle),
            ([0.0, 0.15], 15.0, Verdict::Drifts),
        ];
        for (place, off, verdict) in cases {
            let mut hand = Hand::new(FULL);
            hand.hold(place, ms(600));
            hand.roll(2.0, ms(2000), |_| 1.0);
            hand.hold(place, ms(600));
            let report = hand.report();
            assert_eq!(report.off, Some(off), "{place:?}");
            assert_eq!(report.verdict, verdict, "{place:?}");
        }
        // A strong drift needs no roll to be told.
        let mut hand = Hand::new(FULL);
        hand.hold([0.2, 0.0], ms(600));
        assert_eq!(hand.report().verdict.words(), "Drifts");
    }

    #[test]
    fn five_resting_places_and_how_far_apart() {
        let mut hand = Hand::new(FULL);
        let places = [0.0, 0.01, 0.02, 0.03, 0.04, 0.05, 0.06];
        for (i, &x) in places.iter().enumerate() {
            hand.flick(i as f64, [x, 0.0]);
        }
        let report = hand.report();
        // The first two are gone: 0.02 to 0.06 are kept.
        assert_eq!(report.rests, 5);
        assert_eq!(report.apart, Some(4.0));
        assert_eq!(report.off, Some(4.0));
        assert!(hand.report().resting);
        // Held off its place, it is not at rest, also within a quarter.
        hand.hold([0.2, 0.0], ms(800));
        assert!(!hand.report().resting);
        // Let go but not pushed past half way: no new place.
        hand.path(ms(200), |s| [0.4 * s, 0.0]);
        hand.hold([0.3, 0.0], ms(800));
        hand.hold([0.06, 0.0], ms(800));
        assert_eq!(hand.report().apart, Some(4.0));
        assert!(hand.report().resting);
    }

    #[test]
    fn far_from_the_middle_it_does_not_rest() {
        let mut hand = Hand::new(FULL);
        hand.hold([0.3, 0.0], ms(3000));
        assert_eq!(hand.report().verdict, Verdict::LetGo);
        assert_eq!(hand.meter.due(), None);
        assert!(!hand.report().resting);
    }

    #[test]
    fn a_stick_held_still_by_hand_is_not_a_rest_while_it_moves() {
        let mut hand = Hand::new(FULL);
        // Slowly pushed: it never holds still for half a second.
        hand.path(ms(3000), |s| [0.2 * s, 0.0]);
        assert_eq!(hand.report().rests, 0);
    }

    #[test]
    fn trembling() {
        let mut hand = Hand::new(FULL);
        // Jumps back and forth by 3 % around one place, never still.
        let mut i = 0u32;
        let end = hand.now + ms(2600);
        while hand.now < end {
            let shake = if i % 2 == 0 { 0.03 } else { -0.03 };
            hand.at([0.02 + shake, 0.0]);
            hand.now += STEP * 3;
            i += 1;
        }
        let report = hand.report();
        assert_eq!(report.rests, 1, "{report:?}");
        assert_eq!(report.tremble, Some(3.0));
        assert_eq!(report.off, Some(2.0));
        assert_eq!(report.verdict.words(), "Trembles");
        // A calm one trembles less than one percent.
        let mut calm = Hand::new(FULL);
        let end = calm.now + ms(700);
        while calm.now < end {
            let shake = if calm.now.as_millis() % 8 == 0 {
                0.002
            } else {
                -0.002
            };
            calm.at([shake, 0.0]);
            calm.now += STEP;
        }
        let report = calm.report();
        assert_eq!(report.rests, 1);
        assert!(report.tremble.unwrap() <= 0.4, "{report:?}");
        assert_ne!(report.verdict, Verdict::Trembles);
    }

    #[test]
    fn short_on_one_side() {
        let mut hand = Hand::new(FULL);
        hand.hold([0.0, 0.0], ms(600));
        // 85 % at the left, the full way elsewhere.
        let edge = |angle: f64| 1.0 - 0.15 * angle.cos().min(0.0).abs().powi(4);
        hand.roll(2.0, ms(2000), edge);
        let report = hand.report();
        assert_eq!(report.least, Some((85, Way::Left)));
        assert_eq!(
            report.verdict.words(),
            "Does not reach the edge (left 85 %)"
        );
        // Short, but the rest is the worse news.
        let mut hand = Hand::new(FULL);
        hand.hold([0.0, 0.12], ms(600));
        hand.roll(2.0, ms(2000), edge);
        assert_eq!(hand.report().verdict, Verdict::Drifts);
    }

    #[test]
    fn a_side_never_done_still_ends_the_roll() {
        let mut hand = Hand::new(FULL);
        hand.hold([0.0, 0.0], ms(600));
        // Only 60 % up: those directions are never done.
        let edge = |angle: f64| 1.0 - 0.4 * angle.sin().min(0.0).abs().powi(4);
        hand.roll(2.0, ms(2000), edge);
        let report = hand.report();
        assert!(report.directions() < 32);
        // Up was not met exactly in each direction.
        let (least, way) = report.least.unwrap();
        assert!((60..=62).contains(&least) && way == Way::Up, "{report:?}");
        assert_eq!(report.verdict, Verdict::Short(Way::Up, least));
        assert_eq!(
            report.verdict.words(),
            format!("Does not reach the edge (up {least} %)")
        );
    }

    #[test]
    fn square_and_round_reach() {
        let mut round = Hand::new(FULL);
        round.roll(1.0, ms(2000), |_| 1.0);
        assert_eq!(round.report().round, Some(true));
        // A square edge: the corners reach past 1 on both axes.
        let mut square = Hand::new(FULL);
        square.roll(1.0, ms(2000), |angle| {
            1.0 / angle.cos().abs().max(angle.sin().abs())
        });
        let report = square.report();
        assert_eq!(report.round, Some(false));
        // Past full counts as full.
        assert_eq!((report.least.unwrap().0, report.average), (100, Some(100)));
    }

    #[test]
    fn axes_from_zero_as_over_bluetooth() {
        let range = (0, 65535);
        let mut hand = Hand::new(range);
        assert_eq!(raw(range, 0.0), 32768);
        hand.hold([0.0, 0.0], ms(600));
        assert_eq!(hand.report().off, Some(0.0));
        let mut hand = Hand::new(range);
        hand.hold([-0.05, 0.0], ms(600));
        hand.roll(2.0, ms(2000), |_| 1.0);
        let report = hand.report();
        assert_eq!(report.off, Some(5.0));
        assert_eq!(report.least.map(|l| l.0), Some(100));
        assert_eq!(report.verdict, Verdict::DriftsALittle);
    }

    #[test]
    fn only_one_axis_moved() {
        let info = Info {
            kind: Kind::Standard,
            ranges: BTreeMap::from([(ABS_X, FULL), (ABS_Y, FULL), (ABS_RX, FULL), (ABS_RY, FULL)]),
        };
        let mut sticks = Sticks::new(&info);
        sticks.start([[0, 0], [0, 0]], ms(0));
        // Only x changes: y keeps its last value, also in the reading.
        sticks.event(EV_ABS, ABS_Y, 3000, ms(10));
        sticks.event(EV_SYN, SYN_REPORT, 0, ms(10));
        for i in 0..200 {
            let t = ms(20 + i * 4);
            sticks.event(EV_ABS, ABS_X, 32767, t);
            sticks.event(EV_SYN, SYN_REPORT, 0, t);
        }
        let report = &sticks.reports()[0];
        // Right was reached; up and down never.
        assert!(report.done & 1 == 1, "{report:?}");
        assert_eq!(report.directions(), 1);
        // The right stick was never touched.
        let right = &sticks.reports()[1];
        assert_eq!(right.done, 0);
        let mut later = ms(820);
        while let Some(due) = sticks.due() {
            later = due;
            sticks.tick(due);
        }
        assert!(later < ms(2000));
        assert_eq!(sticks.reports()[1].off, Some(0.0));
    }

    #[test]
    fn a_slow_roll() {
        let mut hand = Hand::new(FULL);
        hand.hold([0.0, 0.0], ms(600));
        // Twenty seconds for one turn, a reading now and then.
        let start = hand.now;
        while hand.now < start + Duration::from_secs(20) {
            let angle = (hand.now - start).as_secs_f64() / 20.0 * TAU;
            hand.at([angle.cos() * 0.97, angle.sin() * 0.97]);
            hand.now += ms(40);
        }
        let report = hand.report();
        assert_eq!(report.directions(), 32);
        assert_eq!(report.least.map(|l| l.0), Some(97));
        assert_eq!(report.verdict, Verdict::Centered);
    }

    #[test]
    fn lost_events_leave_no_half_reading() {
        let info = Info {
            kind: Kind::Elite2,
            ranges: BTreeMap::from([(ABS_X, FULL), (ABS_Y, FULL), (ABS_RX, FULL), (ABS_RY, FULL)]),
        };
        let mut sticks = Sticks::new(&info);
        // Nothing counts before the first whole state.
        sticks.event(EV_ABS, ABS_X, 32767, ms(0));
        sticks.event(EV_SYN, SYN_REPORT, 0, ms(0));
        assert_eq!(sticks.reports()[0].done, 0);
        sticks.start([[0, 0], [0, 0]], ms(1));
        // Up and to the right, but y is lost: x alone would point right.
        sticks.event(EV_ABS, ABS_X, 32767, ms(10));
        sticks.event(EV_SYN, SYN_DROPPED, 0, ms(10));
        sticks.event(EV_ABS, ABS_Y, -32768, ms(10));
        sticks.event(EV_SYN, SYN_REPORT, 0, ms(10));
        // Still lost until it is read again, also in the next batch.
        sticks.event(EV_ABS, ABS_X, 32767, ms(14));
        sticks.event(EV_SYN, SYN_REPORT, 0, ms(14));
        assert_eq!(sticks.reports()[0].done, 0);
        assert_eq!(sticks.due(), None);
        // Read again: one whole reading, up and right.
        sticks.start([[32767, -32768], [0, 0]], ms(20));
        let done = sticks.reports()[0].done;
        assert_eq!(done, 1 << 28, "{done:b}");
        // The time it held still begins again after the gap.
        sticks.start([[0, 0], [0, 0]], ms(30));
        assert_eq!(sticks.due(), Some(ms(530)));
    }

    #[test]
    fn start_over_forgets_everything() {
        let mut hand = Hand::new(FULL);
        hand.hold([0.05, 0.0], ms(600));
        hand.roll(1.0, ms(1000), |_| 1.0);
        hand.meter.start_over();
        assert_eq!(hand.report(), Report::default());
    }

    #[test]
    fn never_nan() {
        // No width, one value, values outside the range, all at one time.
        for range in [(0, 0), (5, 5), (10, -10), (i32::MIN, i32::MAX), (0, 1)] {
            let mut meter = Meter::new(range, range);
            assert_finite(&meter.report());
            for value in [i32::MIN, -1, 0, 1, i32::MAX] {
                meter.feed([value, value], ms(0));
                meter.feed([value, -value.saturating_add(1)], ms(0));
            }
            meter.tick(ms(0));
            meter.tick(ms(5000));
            let report = meter.report();
            assert_finite(&report);
            for _ in 0..3 {
                if let Some(due) = meter.due() {
                    meter.tick(due);
                }
            }
            assert_finite(&meter.report());
        }
        // Time that goes back does no harm.
        let mut meter = Meter::new(FULL, FULL);
        meter.feed([100, 100], ms(900));
        meter.feed([30000, 0], ms(100));
        meter.tick(ms(50));
        assert_finite(&meter.report());
    }

    #[test]
    fn the_ways() {
        assert_eq!(Way::of(0), Way::Right);
        assert_eq!(Way::of(31), Way::Right);
        assert_eq!(Way::of(8), Way::Down);
        assert_eq!(Way::of(16), Way::Left);
        assert_eq!(Way::of(24), Way::Up);
        assert_eq!(Way::of(28), Way::UpRight);
    }
}
