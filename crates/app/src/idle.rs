//! The turn at rest: untouched, the controller turns by itself, slow and
//! even. This only counts the frames of the screen and says which picture of
//! the turn comes next; drawing it is left to the stage.

use std::f32::consts::TAU;
use std::time::Duration;

/// Once around takes about this long, in whole steps of screen frames. With
/// 720 pictures: 165 Hz 2 frames a picture, 8.7 s; 60 Hz 1 frame, 12 s; 120
/// and 144 Hz 2 frames, 12 and 10 s. Not 9: 120 Hz would be between two.
const ROUND: f32 = 10.0;
/// It speeds up through the blended pictures this long.
const RISE: f32 = 1.2;
/// A late frame counts as this many at most.
const LATE: u32 = 4;
/// Longer than this the window was hidden: it goes on where it was.
const AWAY: f32 = 0.25;
/// Frame gaps for the refresh of the screen.
const GAPS: usize = 31;
/// Until the screen is measured.
const GUESS: f32 = 1.0 / 60.0;
/// No screen is quicker: shorter gaps are no frames of it.
const QUICKEST: f32 = 0.002;

/// It floats up and down by this much, in picture pixels, twice a round:
/// not at all at the front and at the back.
pub const FLOAT: f32 = 12.0;

/// What is shown while it turns by itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Show {
    /// Speeding up: this angle, from the blended pictures.
    Blend(f32),
    /// The whole picture with this number.
    Whole(usize),
}

#[derive(Debug)]
struct Run {
    /// The angle shown, in pictures from yaw 0; it only grows.
    at: f64,
    /// Time since it began, while it speeds up.
    rise: f32,
    /// After the rise: the picture wanted, as a growing number, and the
    /// screen frames counted toward the next one.
    want: Option<(u64, u32)>,
    /// The first frame has no gap worth measuring.
    fresh: bool,
}

#[derive(Debug, Default)]
pub struct Idle {
    count: usize,
    gaps: Vec<f32>,
    next: usize,
    /// Time since the last frame that was counted.
    pending: f32,
    /// Screen frames for each picture, kept while the measure stays near.
    every: u32,
    run: Option<Run>,
}

/// Rises from 0 to 1, smoothly at both ends.
fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Idle {
    /// Starts at an angle, with this many pictures all the way around.
    pub fn begin(&mut self, yaw: f32, count: usize) {
        self.count = count.max(1);
        let step = TAU / self.count as f32;
        self.pending = 0.0;
        self.run = Some(Run {
            at: f64::from(yaw.rem_euclid(TAU) / step),
            rise: 0.0,
            want: None,
            fresh: true,
        });
    }

    /// Stops, and gives the angle it showed.
    pub fn end(&mut self) -> Option<f32> {
        let yaw = self.yaw();
        self.run = None;
        yaw
    }

    pub fn on(&self) -> bool {
        self.run.is_some()
    }

    /// The angle shown, 0 to a whole turn.
    pub fn yaw(&self) -> Option<f32> {
        let run = self.run.as_ref()?;
        let step = TAU / self.count as f32;
        Some((run.at.rem_euclid(self.count as f64) as f32) * step)
    }

    /// How quick it turns now, in radians a second.
    pub fn speed(&self) -> f32 {
        let run = self.run.as_ref();
        let share = run.map_or(0.0, |r| r.want.map_or(ease(r.rise / RISE), |_| 1.0));
        let full = TAU / (self.count.max(1) as f32 * self.every() as f32 * self.period());
        full * share
    }

    /// How much of the float there is: it rises with the speed.
    fn strength(&self) -> (f32, f32) {
        let Some(run) = &self.run else {
            return (0.0, 0.0);
        };
        match run.want {
            Some(_) => (1.0, 0.0),
            None => {
                let t = (run.rise / RISE).clamp(0.0, 1.0);
                let rising = if run.rise < RISE {
                    6.0 * t * (1.0 - t) / RISE
                } else {
                    0.0
                };
                (ease(t), rising)
            }
        }
    }

    /// Down by this much, in picture pixels, for the picture shown: it moves
    /// only with a new one.
    pub fn float(&self) -> f32 {
        let Some(yaw) = self.yaw() else {
            return 0.0;
        };
        -FLOAT * (2.0 * yaw).sin() * self.strength().0
    }

    /// How quick the float moves now, in picture pixels a second.
    pub fn float_speed(&self) -> f32 {
        let Some(yaw) = self.yaw() else {
            return 0.0;
        };
        let (strength, rising) = self.strength();
        let turn = 2.0 * yaw;
        -FLOAT * (2.0 * turn.cos() * self.speed() * strength + turn.sin() * rising)
    }

    /// What to show now.
    pub fn show(&self) -> Option<Show> {
        let run = self.run.as_ref()?;
        Some(match run.want {
            Some((want, _)) => Show::Whole((want % self.count as u64) as usize),
            None => Show::Blend(self.yaw()?),
        })
    }

    /// The wanted whole picture is there and shown.
    pub fn shown(&mut self) {
        if let Some(run) = &mut self.run {
            if let Some((want, _)) = run.want {
                run.at = want as f64;
            }
        }
    }

    /// The time of one screen frame: the median of the recent gaps.
    pub fn period(&self) -> f32 {
        if self.gaps.is_empty() {
            return GUESS;
        }
        let mut gaps = self.gaps.clone();
        gaps.sort_by(f32::total_cmp);
        gaps[gaps.len() / 2]
    }

    /// Screen frames for each picture, so that all steps are the same.
    pub fn every(&self) -> u32 {
        self.every.max(1)
    }

    /// A screen between two counts, as 240 Hz, does not switch to and fro.
    fn measure(&mut self) {
        let every = ROUND / self.period() / self.count.max(1) as f32;
        if self.every == 0 || (every - self.every as f32).abs() > 0.6 {
            self.every = (every.round() as u32).max(1);
        }
    }

    /// How many screen frames a gap took; 0 for one that came between two.
    fn count(&mut self, gap: f32, fresh: bool) -> u32 {
        if fresh || gap > AWAY {
            self.pending = 0.0;
            return 1;
        }
        if gap >= QUICKEST {
            if self.gaps.len() < GAPS {
                self.gaps.push(gap);
            } else {
                self.gaps[self.next] = gap;
            }
            self.next = (self.next + 1) % GAPS;
        }
        self.pending += gap;
        let frames = (self.pending / self.period() + 0.35).floor() as u32;
        if frames > 0 {
            self.pending = 0.0;
        }
        frames.min(LATE)
    }

    /// Frames still to count before the next whole picture; none before them.
    fn left(&self) -> Option<u32> {
        let (_, counted) = self.run.as_ref()?.want?;
        Some(self.every() - counted)
    }

    /// Called at the screen frame that shows a whole picture just drawn: how
    /// long to leave out the frames in between, until half a frame before
    /// the one for the next picture. `None`: frame by frame, as at 60 Hz.
    pub fn rest_for(&self) -> Option<Duration> {
        let left = self.left().filter(|&l| l > 1 && self.every() > 1)?;
        Some(Duration::from_secs_f32((left as f32 - 0.5) * self.period()))
    }

    /// Woken this long after that frame: the screen frames until the one
    /// that shows what is drawn now count, and nothing is measured. True if
    /// that is a new picture.
    pub fn woke(&mut self, since: Duration) -> bool {
        let since = since.as_secs_f32();
        let frames = if since > AWAY {
            1
        } else {
            (since / self.period()).ceil() as u32
        };
        let every = self.every();
        let Some(run) = &mut self.run else {
            return false;
        };
        let Some((want, counted)) = &mut run.want else {
            return false;
        };
        let old = *want;
        *counted += frames.clamp(1, every + LATE);
        *want += u64::from(*counted / every);
        *counted %= every;
        *want != old
    }

    /// The next frame comes after a gap that was left out: it counts as one
    /// and is not measured.
    pub fn again(&mut self) {
        if let Some(run) = &mut self.run {
            run.fresh = true;
        }
        self.pending = 0.0;
    }

    /// A frame of the screen, after this gap; true if it shows something new.
    pub fn frame(&mut self, gap: Duration) -> bool {
        let Some(fresh) = self.run.as_ref().map(|r| r.fresh) else {
            return false;
        };
        let frames = self.count(gap.as_secs_f32(), fresh);
        self.measure();
        let (period, every) = (self.period(), self.every());
        let Some(run) = &mut self.run else {
            return false;
        };
        run.fresh = false;
        if let Some((want, counted)) = &mut run.want {
            let old = *want;
            *counted += frames;
            *want += u64::from(*counted / every);
            *counted %= every;
            // Also when the last one was not there yet.
            return *want != old || run.at != *want as f64;
        }
        if frames == 0 {
            return false;
        }
        let time = frames as f32 * period;
        run.rise += time;
        // At full speed, one picture every `every` frames.
        let full = 1.0 / (every as f32 * period);
        let next = run.at + f64::from(full * ease(run.rise / RISE) * time);
        if run.rise >= RISE && next.floor() > run.at.floor() {
            // From here on whole pictures, at the same speed.
            let want = next.floor();
            let counted = ((next - want) * f64::from(every)) as u32;
            run.want = Some((want as u64, counted.min(every - 1)));
        } else {
            run.at = next;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COUNT: usize = 720;

    fn gap(ms: f64) -> Duration {
        Duration::from_secs_f64(ms / 1000.0)
    }

    /// Frames at a steady rate, a little uneven, until whole pictures come.
    fn rise(idle: &mut Idle, ms: f64) {
        for i in 0..2000 {
            let jitter = [0.0, 0.3, -0.2, 0.1][i % 4];
            idle.frame(gap(ms + jitter));
            if matches!(idle.show(), Some(Show::Whole(_))) {
                idle.shown();
                return;
            }
        }
        panic!("no whole pictures");
    }

    /// Each screen its frames a picture and time a round, and all steps the
    /// same, also with frames a little uneven.
    #[test]
    fn the_screen_decides_the_steps() {
        for (hz, every, round) in [
            (165.0, 2, 8.7),
            (60.0, 1, 12.0),
            (120.0, 2, 12.0),
            (144.0, 2, 10.0),
        ] {
            let ms = 1000.0 / hz;
            let mut idle = Idle::default();
            idle.begin(0.0, COUNT);
            rise(&mut idle, ms);
            assert_eq!(idle.every(), every, "{hz} Hz");
            let mut changes = Vec::new();
            for i in 0..400 {
                let jitter = [0.0, 0.3, -0.2, 0.1, -0.3][i % 5] * ms / 6.0;
                if idle.frame(gap(ms + jitter)) {
                    idle.shown();
                    changes.push(i);
                }
            }
            let steps = changes.windows(2).map(|w| w[1] - w[0]);
            assert!(steps.clone().all(|s| s == every as usize), "{hz} Hz");
            let seconds = COUNT as f64 * f64::from(every) / hz;
            assert!((seconds - round).abs() < 0.05, "{hz} Hz: {seconds}");
            assert!(
                (idle.speed() - TAU / seconds as f32).abs() < 0.01,
                "{hz} Hz"
            );
        }
    }

    #[test]
    fn between_two_counts_it_keeps_one() {
        let mut idle = Idle::default();
        idle.begin(0.0, COUNT);
        let ms = 1000.0 / 240.0;
        rise(&mut idle, ms);
        let every = idle.every();
        for i in 0..400 {
            idle.frame(gap(ms + [0.0, 0.05, -0.05][i % 3]));
            assert_eq!(idle.every(), every);
        }
    }

    #[test]
    fn whole_pictures_come_in_even_steps() {
        let mut idle = Idle::default();
        idle.begin(1.0, COUNT);
        let ms = 1000.0 / 165.0;
        rise(&mut idle, ms);
        let mut changes = Vec::new();
        for i in 0..300 {
            let jitter = [0.0, 0.4, -0.3, 0.2, -0.4][i % 5];
            if idle.frame(gap(ms + jitter)) {
                idle.shown();
                changes.push(i);
            }
        }
        let steps: Vec<_> = changes.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            steps.len() > 90 && steps.iter().all(|&s| s == 2),
            "{steps:?}"
        );
    }

    #[test]
    fn it_starts_gently_and_never_goes_back() {
        let mut idle = Idle::default();
        idle.begin(TAU - 0.01, COUNT);
        let ms = 1000.0 / 165.0;
        let mut angles = vec![idle.run.as_ref().unwrap().at];
        let mut first = Vec::new();
        for i in 0..2000 {
            // Late ones, one that came between two, and a long time hidden.
            let gap = match i % 97 {
                10 => gap(ms * 2.1),
                20 => gap(1500.0),
                30 => gap(ms * 0.4),
                _ => gap(ms),
            };
            if idle.frame(gap) {
                // Now and then a picture is not there yet.
                if i % 13 != 0 {
                    idle.shown();
                }
            }
            let at = idle.run.as_ref().unwrap().at;
            if i < 60 {
                first.push(at - angles.last().unwrap());
            }
            angles.push(at);
        }
        assert!(angles.windows(2).all(|w| w[1] >= w[0]));
        // Slow at first, and quicker on.
        assert!(first[1] < first[40] && first[1] < 0.01);
        // Never more than a few pictures at once, also after the long gap.
        assert!(angles.windows(2).all(|w| w[1] - w[0] <= 2.0));
        // About 2000 screen frames, one picture each 2.
        let rounds = (angles.last().unwrap() - angles[0]) / COUNT as f64;
        assert!(rounds > 1.2 && rounds < 1.45, "{rounds}");
        assert!(idle.yaw().unwrap() < TAU);
    }

    #[test]
    fn a_frame_between_two_draws_nothing_new() {
        let mut idle = Idle::default();
        idle.begin(0.0, COUNT);
        let ms = 1000.0 / 165.0;
        rise(&mut idle, ms);
        let mut drawn = 0;
        for i in 0..90 {
            // Now and then the window is woken between two screen frames.
            if i % 10 == 0 {
                drawn += usize::from(idle.frame(gap(ms * 0.4)));
                drawn += usize::from(idle.frame(gap(ms * 0.6)));
            } else {
                drawn += usize::from(idle.frame(gap(ms)));
            }
            idle.shown();
        }
        // 90 screen frames, one picture each 2.
        assert!((44..=46).contains(&drawn), "{drawn}");
    }

    /// The frames between two pictures left out, as a timer that is a
    /// little late or early would wake it: each picture still comes on its
    /// own screen frame, all steps the same, and a very late one is caught up
    /// with no drift. The time of one frame stays that.
    #[test]
    fn frames_left_out_keep_the_steps() {
        for hz in [165.0, 144.0, 120.0, 240.0] {
            let mut idle = Idle::default();
            idle.begin(0.4, COUNT);
            let period = 1.0 / hz;
            rise(&mut idle, period * 1000.0);
            let measured = idle.period();
            let every = idle.every();
            assert!(every > 1);
            // The screen frame that shows the first picture.
            let (mut slot, mut slots) = (0_u64, Vec::new());
            let mut first = None;
            for i in 0..300 {
                if let Some(rest) = idle.rest_for() {
                    // Some timers are late, a few by more than half a frame.
                    let late = [0.0, 0.0003, 0.0011, 0.0, 0.0001][i % 5];
                    let late = late + if i % 50 == 7 { 0.65 * period } else { 0.0 };
                    let woke = rest.as_secs_f64() + late;
                    assert!(idle.woke(Duration::from_secs_f64(woke)), "{hz} {i}");
                    // Drawn now, it is shown at the next screen frame.
                    slot += (woke / period).ceil() as u64;
                } else {
                    // The very next frame has it: that one is drawn, as the
                    // first after a gap that was left out.
                    idle.again();
                    assert!(idle.frame(gap(period * 1000.0)), "{hz} {i}");
                    slot += 1;
                }
                idle.shown();
                slots.push((slot, i % 50 == 7));
                let want = match idle.show() {
                    Some(Show::Whole(want)) => want,
                    other => panic!("{other:?}"),
                };
                let first = *first.get_or_insert(want + COUNT * 1000 - i - 1);
                assert_eq!((first + i + 1) % COUNT, want, "one picture each time");
            }
            // On time each picture is `every` frames after the one before;
            // after a late one the next is early by as much.
            let start = slots[0].0;
            for (n, (slot, late)) in slots.iter().enumerate() {
                let even = start + n as u64 * u64::from(every);
                assert!(*slot == even || (*late && *slot == even + 1), "{hz}: {n}");
            }
            assert_eq!(idle.period(), measured);
            assert_eq!(idle.every(), every);
        }
        // At 60 Hz each frame has a picture: nothing is left out.
        let mut idle = Idle::default();
        idle.begin(0.0, COUNT);
        rise(&mut idle, 1000.0 / 60.0);
        assert!(idle.rest_for().is_none());
    }

    #[test]
    fn it_ends_where_it_was() {
        let mut idle = Idle::default();
        assert!(!idle.frame(gap(16.0)) && idle.end().is_none());
        idle.begin(2.0, COUNT);
        for _ in 0..30 {
            idle.frame(gap(16.0));
        }
        let yaw = idle.yaw().unwrap();
        assert!(yaw > 2.0 && idle.on());
        // 60 Hz: once around in 8 s, not yet at full speed.
        assert!(idle.speed() > 0.1 && idle.speed() < TAU / 8.0);
        assert_eq!(idle.end(), Some(yaw));
        assert_eq!(idle.speed(), 0.0);
        assert!(!idle.on() && idle.show().is_none());
    }
}
