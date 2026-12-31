//! The turn of the controller: pictures of it all the way around, made from
//! the same model as the photo of its front and back. Nothing of it is
//! unpacked, and no thread runs, while the controller rests.

use crate::stage::Photo;
use controla_core::Kind;
use libwebp_sys::{
    VP8StatusCode, WebPDecode, WebPDecoderConfig, WebPGetFeatures, WebPRGBABuffer, WEBP_CSP_MODE,
};
use std::collections::{HashMap, HashSet};
use std::f32::consts::{PI, TAU};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Angles in degrees; how many pictures that is follows from their count.
/// Unpacked before they are needed, in the way it turns: this far ahead.
const AHEAD: f32 = 9.0;
/// At the steady pace of the turn at rest less is enough: at about 82
/// pictures a second this is the 0.11 s it was before.
const STEADY: f32 = 4.5;
/// The nearest picture is used only this close; one laid over it closer than
/// this to it, and others are kept while they are this near.
const NEAREST: f32 = 6.0;
const BLEND: f32 = 1.875;
const KEEP: f32 = 3.0;
const THREADS: usize = 3;
/// Closer to a side than this, in radians, the photo is shown: that is less
/// than half a pixel. The photo is slow to draw at an angle, so not before.
const SIDE: f32 = 0.004;

/// One picture of the turn: where it lies on the canvas, in photo pixels.
pub struct Frame {
    pub left: f32,
    pub top: f32,
    pub photo: Photo,
}

#[derive(Default)]
struct Shelf {
    ready: HashMap<usize, Arc<Frame>>,
    busy: HashSet<usize>,
    /// Those that are still wanted; others are dropped when they are ready.
    wanted: Vec<usize>,
    /// Buffers of pictures no one holds any more, to unpack into again.
    spare: Vec<Vec<u32>>,
}

impl Shelf {
    /// A picture that goes: its buffer is used again, unless someone else
    /// still holds it.
    fn drop_frame(&mut self, frame: Arc<Frame>) {
        if let Ok(frame) = Arc::try_unwrap(frame) {
            if self.spare.len() < SPARE {
                self.spare.push(frame.photo.pixels);
            }
        }
    }
}

pub struct Turn {
    /// The controller whose pictures these are.
    kind: Kind,
    bytes: &'static [u8],
    count: usize,
    /// Of the whole canvas, and of the photo it belongs to.
    pub canvas: [f32; 2],
    pub photo: f32,
    /// Left, top, width and height of what all pictures together cover in
    /// their canvas.
    pub bounds: [f32; 4],
    shelf: Arc<Mutex<Shelf>>,
    /// The very picture for the last angle is still being unpacked.
    pub waits: bool,
    /// The last one shown, until the next is there, and its angle.
    last: Option<Arc<Frame>>,
    yaw: Option<f32>,
}

fn number(bytes: &[u8], at: usize) -> Option<usize> {
    let four = bytes.get(at..at + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(four) as usize)
}

fn lock(shelf: &Mutex<Shelf>) -> MutexGuard<'_, Shelf> {
    shelf.lock().unwrap_or_else(PoisonError::into_inner)
}

/// How far from the nearest side it is, 0 to a quarter turn.
fn away(turn: f32) -> f32 {
    let rest = turn.rem_euclid(PI);
    rest.min(PI - rest)
}

/// The head of the file, and the place of each picture in it.
const HEAD: usize = 20;
const ENTRY: usize = 20;
/// At most this many buffers of unpacked pictures wait to be used again.
const SPARE: usize = 4;

/// Of picture `i`: left, top, and its color and its alpha in the file.
fn entry(bytes: &[u8], i: usize) -> Option<(usize, usize, &[u8], &[u8])> {
    let at = HEAD.checked_add(ENTRY.checked_mul(i)?)?;
    let [left, top, from, color, alpha] = [0, 4, 8, 12, 16].map(|k| number(bytes, at + k));
    let (left, top, from, color, alpha) = (left?, top?, from?, color?, alpha?);
    let middle = from.checked_add(color)?;
    let end = middle.checked_add(alpha)?;
    Some((left, top, bytes.get(from..middle)?, bytes.get(middle..end)?))
}

fn unpack(bytes: &[u8], i: usize) -> Option<Frame> {
    unpack_into(bytes, i, Vec::new())
}

/// Picture `i`, unpacked into `pixels`, a buffer that is used again.
fn unpack_into(bytes: &[u8], i: usize, pixels: Vec<u32>) -> Option<Frame> {
    if i >= number(bytes, 4)? {
        return None;
    }
    let canvas = [number(bytes, 8)?, number(bytes, 12)?];
    let (left, top, color, alpha) = entry(bytes, i)?;
    let room = [canvas[0].checked_sub(left)?, canvas[1].checked_sub(top)?];
    Some(Frame {
        left: left as f32,
        top: top as f32,
        photo: decode(color, alpha, room, pixels)?,
    })
}

/// A still WebP picture without alpha, no larger than `room`, unpacked by
/// libwebp into `pixels`, with its alpha from `alpha` and premultiplied.
/// `None` for anything else.
fn decode(color: &[u8], alpha: &[u8], room: [usize; 2], mut pixels: Vec<u32>) -> Option<Photo> {
    let mut config = WebPDecoderConfig::new().ok()?;
    // SAFETY: the pointer and length are those of `color`, which is only
    // read; the answer goes into `config`, which is ours.
    let status = unsafe { WebPGetFeatures(color.as_ptr(), color.len(), &mut config.input) };
    let input = &config.input;
    if status != VP8StatusCode::VP8_STATUS_OK || input.has_alpha != 0 || input.has_animation != 0 {
        return None;
    }
    let width = usize::try_from(input.width).ok()?;
    let height = usize::try_from(input.height).ok()?;
    if width == 0 || height == 0 || width > room[0] || height > room[1] {
        return None;
    }
    let count = width.checked_mul(height)?;
    let size = count.checked_mul(4)?;
    let stride = i32::try_from(width.checked_mul(4)?).ok()?;
    // Every pixel is written by libwebp: what was there before stays only
    // until then.
    pixels.resize(count, 0);
    config.output.colorspace = WEBP_CSP_MODE::MODE_RGBA;
    config.output.is_external_memory = 1;
    config.output.u.RGBA = WebPRGBABuffer {
        rgba: pixels.as_mut_ptr().cast(),
        stride,
        size,
    };
    // SAFETY: as above for `color`. The output is told to be `pixels`, with
    // its own length in bytes, and libwebp writes nothing beyond that; it
    // outlives the call, and as the memory is external there is nothing for
    // libwebp to free.
    let status = unsafe { WebPDecode(color.as_ptr(), color.len(), &mut config) };
    if status != VP8StatusCode::VP8_STATUS_OK {
        return None;
    }
    lay_alpha(alpha, &mut pixels)?;
    Some(Photo {
        width,
        height,
        pixels,
    })
}

/// Lays the alpha over the colors, which are solid: runs over all pixels,
/// row after row. A byte has the kind in its top two bits (0 clear, 1 full,
/// 2 as they are, and then that many alpha bytes) and the length less one in
/// the others; 63 means 64 and the u16 that follows. The lengths add up to
/// exactly all pixels.
fn lay_alpha(runs: &[u8], pixels: &mut [u32]) -> Option<()> {
    let (mut at, mut i) = (0_usize, 0_usize);
    while let Some(&head) = runs.get(i) {
        i += 1;
        let length = match usize::from(head & 63) {
            63 => {
                let two = runs.get(i..i + 2)?;
                i += 2;
                64 + usize::from(u16::from_le_bytes([two[0], two[1]]))
            }
            n => n + 1,
        };
        let part = pixels.get_mut(at..at.checked_add(length)?)?;
        at += length;
        match head >> 6 {
            0 => part.fill(0),
            1 => {}
            2 => {
                let alpha = runs.get(i..i.checked_add(length)?)?;
                i += length;
                for (pixel, &alpha) in part.iter_mut().zip(alpha) {
                    *pixel = premultiply(*pixel, u32::from(alpha));
                }
            }
            _ => return None,
        }
    }
    (at == pixels.len()).then_some(())
}

/// A solid color, seen this much.
#[inline(always)]
fn premultiply(pixel: u32, alpha: u32) -> u32 {
    let part = |shift: u32| (((pixel >> shift & 255) * alpha + 127) / 255) << shift;
    alpha << 24 | part(0) | part(8) | part(16)
}

/// The width and height of a WebP picture, from its head alone.
fn size(packed: &[u8]) -> Option<[usize; 2]> {
    let mut config = WebPDecoderConfig::new().ok()?;
    // SAFETY: the pointer and length are those of `packed`, which is only
    // read; the answer goes into `config`, which is ours.
    let status = unsafe { WebPGetFeatures(packed.as_ptr(), packed.len(), &mut config.input) };
    let input = &config.input;
    (status == VP8StatusCode::VP8_STATUS_OK)
        .then(|| [input.width, input.height].map(usize::try_from))
        .and_then(|[w, h]| Some([w.ok()?, h.ok()?]))
}

/// What all pictures together cover in their canvas: left, top, width and
/// height. One that cannot be read counts as the whole canvas.
fn bounds(bytes: &[u8], count: usize, canvas: [usize; 2]) -> [f32; 4] {
    let one = |i: usize| {
        let (left, top, color, _) = entry(bytes, i)?;
        let [w, h] = size(color)?;
        Some([left, top, left.checked_add(w)?, top.checked_add(h)?])
    };
    let whole = [0, 0, canvas[0], canvas[1]];
    let all = (0..count).map(|i| one(i).unwrap_or(whole));
    let [left, top, right, low] = all.fold([usize::MAX, usize::MAX, 0, 0], |a, b| {
        [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ]
    });
    let [right, low] = [right.max(left), low.max(top)];
    [left, top, right - left, low - top].map(|v| v as f32)
}

fn built_in_bytes(kind: Kind) -> &'static [u8] {
    match kind {
        Kind::Elite2 => include_bytes!("../pictures/builtin/turn.bin"),
        Kind::Standard => include_bytes!("../pictures/builtin/turn-standard.bin"),
    }
}

impl Turn {
    /// The turn that belongs to the built-in pictures of a kind.
    pub fn built_in(kind: Kind) -> Option<Turn> {
        Turn::new(kind, built_in_bytes(kind))
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    fn new(kind: Kind, bytes: &'static [u8]) -> Option<Turn> {
        let head = [4, 8, 12, 16].map(|at| number(bytes, at));
        let [Some(count), Some(width), Some(height), Some(photo)] = head else {
            return None;
        };
        (bytes.starts_with(b"XBT2") && count > 0 && photo > 0).then(|| Turn {
            kind,
            bytes,
            count,
            canvas: [width as f32, height as f32],
            photo: photo as f32,
            bounds: bounds(bytes, count, [width, height]),
            shelf: Arc::default(),
            waits: false,
            last: None,
            yaw: None,
        })
    }

    /// Whether an angle is shown by the pictures of the turn.
    pub fn between(yaw: f32) -> bool {
        away(yaw) > SIDE
    }

    /// The angle of the picture nearest to one: at rest there is no other in it.
    pub fn sharp(&self, yaw: f32) -> f32 {
        let step = TAU / self.count as f32;
        (yaw / step).round() * step
    }

    /// How many pictures an angle in degrees is.
    fn pictures(&self, degrees: f32) -> f32 {
        degrees / 360.0 * self.count as f32
    }

    /// The pictures for an angle, the second laid over the first, and how much
    /// of each is seen, 0 to 1. `from` is the angle that counts for how much of
    /// the photo is left; `forward` is the way it goes.
    pub fn look(&mut self, from: f32, yaw: f32, forward: bool) -> Vec<(Arc<Frame>, f32)> {
        let between = Turn::between(from);
        // Quick, it passes most of them: then only some are unpacked.
        let step = TAU / self.count as f32;
        // In degrees a frame; and each picture used is about this far from
        // the next: 0.75, 1.5, 3 or 6 degrees.
        let speed = self
            .yaw
            .replace(yaw)
            .map_or(0.0, |old| (yaw - old).abs())
            .to_degrees();
        let apart: f32 = match speed {
            ..1.125 => 0.75,
            ..2.25 => 1.5,
            ..4.5 => 3.0,
            _ => 6.0,
        };
        let every = (self.pictures(apart).floor() as usize).max(1);
        let place = yaw.rem_euclid(TAU) / step;
        let found = self.fetch(place, forward, every);
        self.waits = between && found.as_ref().is_none_or(|f| f.0 > 0.51);
        if let Some((_, frame, next)) = found {
            self.last = Some(Arc::clone(&frame));
            if between {
                return [(frame, 1.0)].into_iter().chain(next).collect();
            }
        } else if self.last.is_none() && away(from) > 0.15 {
            // Near a side the photo does until then; farther it is worth a wait.
            let nearest = place.round() as usize % self.count;
            self.last = unpack(self.bytes, nearest).map(Arc::new);
        }
        let last = self.last.clone().filter(|_| between);
        last.map(|frame| (frame, 1.0)).into_iter().collect()
    }

    /// How many pictures there are all the way around.
    pub fn count(&self) -> usize {
        self.count
    }

    /// The one picture `i`, unblended, also at the two sides; the next ones in
    /// that direction are unpacked ahead. `None` while it is still to come.
    pub fn whole(&mut self, i: usize, forward: bool) -> Option<Arc<Frame>> {
        if i >= self.count {
            return None;
        }
        let next = |k: usize| {
            let k = k % self.count;
            (i + if forward { k } else { self.count - k }) % self.count
        };
        let wanted = (0..self.pictures(STEADY).round() as usize)
            .map(next)
            .collect();
        let found = self.want(wanted, i as f32).ready.get(&i).cloned();
        self.waits = found.is_none();
        // No speed is measured from here, and `look` can go on from it.
        self.yaw = None;
        if found.is_some() {
            self.last.clone_from(&found);
        }
        found
    }

    /// From the place to a picture, the short way around.
    fn way(&self, place: f32, i: usize) -> f32 {
        let half = self.count as f32 / 2.0;
        (i as f32 - place + half).rem_euclid(self.count as f32) - half
    }

    /// Takes the pictures that are wanted now, drops the others that are not
    /// near the place, and unpacks what is missing.
    fn want(&self, wanted: Vec<usize>, place: f32) -> MutexGuard<'_, Shelf> {
        let mut shelf = lock(&self.shelf);
        shelf.wanted = wanted;
        // Those that are there already may still be the nearest.
        let wanted = std::mem::take(&mut shelf.wanted);
        let near = self.pictures(KEEP);
        let keep = |i: &usize| wanted.contains(i) || self.way(place, *i).abs() <= near;
        let gone: Vec<_> = shelf.ready.extract_if(|i, _| !keep(i)).collect();
        for (_, frame) in gone {
            shelf.drop_frame(frame);
        }
        while shelf.busy.len() < THREADS {
            let open = |i: &&usize| !shelf.ready.contains_key(i) && !shelf.busy.contains(i);
            let Some(&i) = wanted.iter().find(open) else {
                break;
            };
            shelf.busy.insert(i);
            self.start(i);
        }
        shelf.wanted = wanted;
        shelf
    }

    /// A thread is still unpacking, for measuring.
    #[cfg(test)]
    pub fn unpacking(&self) -> bool {
        !lock(&self.shelf).busy.is_empty()
    }

    /// It rests: all pictures go.
    pub fn rest(&mut self) {
        self.waits = false;
        self.last = None;
        self.yaw = None;
        let mut shelf = lock(&self.shelf);
        shelf.ready = HashMap::new();
        shelf.wanted = Vec::new();
        shelf.spare = Vec::new();
    }

    /// How far the nearest one is, that one, and what to lay over it: the next
    /// one on the other side of the place, and how much of it.
    #[allow(clippy::type_complexity)]
    fn fetch(
        &self,
        place: f32,
        forward: bool,
        every: usize,
    ) -> Option<(f32, Arc<Frame>, Option<(Arc<Frame>, f32)>)> {
        let count = self.count as i32;
        let (low, every) = (place as i32 / every as i32 * every as i32, every as i32);
        let along = |k: i32| {
            let i = if forward { k } else { 1 - k };
            (low + i * every).rem_euclid(count) as usize
        };
        let way = |i: usize| self.way(place, i);
        let ahead = self.pictures(AHEAD).round() as i32;
        let [nearest, blend] = [NEAREST, BLEND].map(|d| self.pictures(d));
        let shelf = self.want((0..ahead).map(along).collect(), place);
        let ready = &shelf.ready;
        let all = || ready.iter().map(|(i, frame)| (way(*i), frame));
        let near = |a: &(f32, _), b: &(f32, _)| a.0.abs().total_cmp(&b.0.abs());
        let (to, frame) = all().filter(|f| f.0.abs() <= nearest).min_by(near)?;
        let beyond = all().filter(|f| f.0 * to < 0.0 && (f.0 - to).abs() < blend);
        // Too little of it is only a blur.
        let next = beyond
            .min_by(near)
            .filter(|_| to.abs() > 0.04)
            .map(|(other, frame)| (Arc::clone(frame), to.abs() / (to - other).abs()));
        Some((to.abs(), Arc::clone(frame), next))
    }

    /// Unpacks one, and then others that are wanted, on a thread of its own.
    fn start(&self, first: usize) {
        let (bytes, shelf) = (self.bytes, Arc::clone(&self.shelf));
        std::thread::spawn(move || {
            let mut i = first;
            let mut pixels = lock(&shelf).spare.pop().unwrap_or_default();
            loop {
                let frame = unpack_into(bytes, i, pixels);
                let mut shelf = lock(&shelf);
                shelf.busy.remove(&i);
                let Some(frame) = frame else { return };
                if shelf.wanted.contains(&i) {
                    shelf.ready.insert(i, Arc::new(frame));
                } else {
                    shelf.drop_frame(Arc::new(frame));
                }
                let open = |i: &&usize| !shelf.ready.contains_key(i) && !shelf.busy.contains(i);
                let Some(&next) = shelf.wanted.iter().find(open) else {
                    return;
                };
                shelf.busy.insert(next);
                pixels = shelf.spare.pop().unwrap_or_default();
                i = next;
            }
        });
    }
}

/// Its threads stop after the picture they are on, and keep nothing.
impl Drop for Turn {
    fn drop(&mut self) {
        self.rest();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Each kind has its own pictures, and the same tests.
    const KINDS: [Kind; 2] = [Kind::Elite2, Kind::Standard];

    fn each(test: impl Fn(Turn)) {
        for kind in KINDS {
            let turn = Turn::built_in(kind).unwrap();
            assert_eq!(turn.kind(), kind);
            test(turn);
        }
    }

    fn wait(turn: &mut Turn, angle: f32) -> (Arc<Frame>, f32) {
        for _ in 0..2000 {
            if let Some(found) = turn.look(angle, angle, true).into_iter().next() {
                return found;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no picture at {angle}");
    }

    #[test]
    fn every_picture_unpacks_and_lies_on_the_canvas() {
        each(|turn| {
            for i in 0..turn.count {
                let frame = unpack(turn.bytes, i).unwrap();
                let [w, h] = turn.canvas;
                assert!(frame.left + frame.photo.width as f32 <= w, "{i}");
                assert!(frame.top + frame.photo.height as f32 <= h, "{i}");
            }
            assert!(unpack(turn.bytes, turn.count).is_none());
        });
    }

    #[test]
    fn the_bounds_hold_every_picture_and_no_more() {
        each(|turn| {
            let [left, top, width, height] = turn.bounds;
            let [mut right, mut low] = [0.0_f32; 2];
            for i in 0..turn.count {
                let frame = unpack(turn.bytes, i).unwrap();
                let [w, h] = [frame.photo.width, frame.photo.height].map(|v| v as f32);
                assert!(frame.left >= left && frame.top >= top, "{i}");
                assert!(
                    frame.left + w <= left + width && frame.top + h <= top + height,
                    "{i}"
                );
                right = right.max(frame.left + w);
                low = low.max(frame.top + h);
            }
            assert_eq!([right, low], [left + width, top + height]);
        });
    }

    /// The color and alpha of one picture, and the size it unpacks to.
    fn packed(turn: &Turn, i: usize) -> (&'static [u8], &'static [u8], [usize; 2]) {
        let (_, _, color, alpha) = entry(turn.bytes, i).unwrap();
        let photo = unpack(turn.bytes, i).unwrap().photo;
        (color, alpha, [photo.width, photo.height])
    }

    /// Unpacked into a buffer that is used again, with something in it.
    fn check(color: &[u8], alpha: &[u8], size: [usize; 2]) -> Option<Photo> {
        let photo = decode(color, alpha, size, vec![0x1234_5678; 333])?;
        assert!(photo.width <= size[0] && photo.height <= size[1]);
        assert_eq!(photo.pixels.len(), photo.width * photo.height);
        Some(photo)
    }

    #[test]
    fn cut_and_changed_bytes_never_crash() {
        each(|turn| {
            let (color, alpha, size) = packed(&turn, 60);
            assert!(check(color, alpha, size).is_some());
            assert!(check(color, alpha, [size[0] - 1, size[1]]).is_none());
            assert!(check(color, alpha, [size[0], size[1] - 1]).is_none());
            let lengths = |all: &[u8]| {
                let len = all.len();
                (0..len)
                    .step_by(211)
                    .chain(len.saturating_sub(20)..len)
                    .collect::<Vec<_>>()
            };
            for length in lengths(color) {
                assert!(check(&color[..length], alpha, size).is_none(), "{length}");
            }
            for length in lengths(alpha) {
                assert!(check(color, &alpha[..length], size).is_none(), "{length}");
            }
            // Anything after the runs is wrong too.
            let longer = [alpha, &[0x40]].concat();
            assert!(check(color, &longer, size).is_none());
            for at in (0..16).chain((16..color.len()).step_by(97)) {
                for change in [0x01, 0x80, 0xff] {
                    let mut bad = color.to_vec();
                    bad[at] ^= change;
                    // Some still unpack, to other colors: then within the limits.
                    check(&bad, alpha, size);
                }
            }
            // Other kinds, lengths and long runs: refused, or within the
            // limits, and never more than the pixels.
            let solid = decode(color, &full(size[0] * size[1]), size, Vec::new()).unwrap();
            for at in (0..alpha.len()).step_by(alpha.len() / 997 + 1) {
                for change in [0x01, 0x3f, 0x40, 0x80, 0xc0, 0xff] {
                    let mut bad = alpha.to_vec();
                    bad[at] ^= change;
                    let mut pixels = solid.pixels.clone();
                    if lay_alpha(&bad, &mut pixels).is_some() {
                        assert_eq!(pixels.len(), solid.pixels.len());
                    }
                }
            }
            for wild in [
                [0xff, 0xff, 0xff],
                [0xbf, 0xff, 0xff],
                [0x7f, 0xff, 0xff],
                [0xc0, 0, 0],
            ] {
                assert!(check(color, &wild, size).is_none());
            }
            let mut bad = color.to_vec();
            bad[0] = b'X';
            assert!(check(&bad, alpha, size).is_none());
        });
    }

    /// Runs of full alpha for this many pixels.
    fn full(mut count: usize) -> Vec<u8> {
        let mut runs = Vec::new();
        while count > 0 {
            let length = count.min(64 + 0xffff);
            if length >= 64 {
                let rest = (length - 64) as u16;
                runs.extend([0x7f, rest.to_le_bytes()[0], rest.to_le_bytes()[1]]);
            } else {
                runs.push(0x40 | (length - 1) as u8);
            }
            count -= length;
        }
        runs
    }

    /// The alpha: clear, full and as given, in short and long runs.
    #[test]
    fn the_runs_of_the_alpha() {
        let solid = |c: u32| 0xff00_0000 | c;
        let mut pixels = vec![solid(0x00ff_8040); 3 + 2 + 100 + 1];
        // 3 clear, 2 as given, 100 full (64 + 36), and one more as given.
        let runs = [
            vec![0x02],
            vec![0x81, 255, 128],
            vec![0x7f, 36, 0],
            vec![0x80, 0],
        ]
        .concat();
        assert!(lay_alpha(&runs, &mut pixels).is_some());
        assert_eq!(pixels[..3], [0; 3]);
        assert_eq!(pixels[3], solid(0x00ff_8040));
        assert_eq!(pixels[4], 0x8080_4020);
        assert!(pixels[5..105].iter().all(|&p| p == solid(0x00ff_8040)));
        assert_eq!(pixels[105], 0);
        // One too few or too many, and a kind that is none.
        assert!(lay_alpha(&runs[..runs.len() - 2], &mut pixels.clone()).is_none());
        assert!(lay_alpha(&[&runs[..], &[0x40]].concat(), &mut pixels.clone()).is_none());
        assert!(lay_alpha(&[0xc0; 106], &mut pixels.clone()).is_none());
        assert!(lay_alpha(&[0x7f, 0xff], &mut pixels.clone()).is_none());
    }

    #[test]
    fn spare_buffers_are_only_those_no_one_holds() {
        let mut shelf = Shelf::default();
        let frame = Arc::new(unpack(Turn::built_in(Kind::Elite2).unwrap().bytes, 5).unwrap());
        let held = Arc::clone(&frame);
        shelf.drop_frame(frame);
        assert!(shelf.spare.is_empty());
        shelf.drop_frame(held);
        assert_eq!(shelf.spare.len(), 1);
    }

    #[test]
    fn pictures_that_do_not_fit_the_canvas_are_refused() {
        each(|turn| {
            // The canvas made small, and a picture moved far beside it.
            for (at, value) in [(8, 10), (12, 10), (20, u32::MAX), (24, 100_000)] {
                let mut bytes = turn.bytes.to_vec();
                bytes[at..at + 4].copy_from_slice(&u32::to_le_bytes(value));
                assert!(unpack(&bytes, 0).is_none(), "{at}");
            }
        });
    }

    #[test]
    fn a_broken_file_gives_no_turn() {
        for kind in KINDS {
            assert!(Turn::new(kind, b"").is_none());
            assert!(Turn::new(kind, b"XBT2").is_none());
            assert!(Turn::new(kind, b"XBTN").is_none());
            assert!(Turn::new(kind, &[0; 64]).is_none());
        }
    }

    #[test]
    fn takes_over_between_the_sides_only() {
        each(takes_over);
    }

    fn takes_over(mut turn: Turn) {
        for side in [0.0, PI, TAU] {
            assert!(turn.look(side, side, true).is_empty());
        }
        // At once, and then until its own picture is there.
        assert_eq!(turn.look(1.5, 1.5, true)[0].1, 1.0);
        for _ in 0..2000 {
            if !turn.waits {
                // Between two pictures there is some of both, on one just that.
                let both = |turn: &mut Turn, yaw| turn.look(yaw, yaw, true).len();
                let (one, step) = (turn.sharp(1.5), TAU / turn.count as f32);
                assert!((one - 1.5).abs() <= step);
                std::thread::sleep(Duration::from_millis(400));
                assert_eq!(both(&mut turn, one), 1);
                std::thread::sleep(Duration::from_millis(400));
                assert_eq!(both(&mut turn, one + step * 0.4), 2);
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
            turn.look(1.5, 1.5, true);
        }
        panic!("its own picture never came");
    }

    /// Those ahead, and those kept near on both sides.
    fn most(turn: &Turn) -> usize {
        (turn.pictures(AHEAD) + turn.pictures(2.0 * KEEP)).round() as usize + 1
    }

    #[test]
    fn steady_and_ahead_are_as_many_as_before() {
        each(|turn| {
            assert_eq!(turn.count(), 720);
            // 9 pictures at 82 a second, as 6 at 55 before.
            assert_eq!(turn.pictures(STEADY).round(), 9.0);
            assert_eq!(turn.pictures(AHEAD).round(), 18.0);
            assert_eq!(most(&turn), 31);
        });
    }

    #[test]
    fn keeps_few_and_nothing_at_rest() {
        each(|mut turn| {
            for i in 0..30 {
                wait(&mut turn, 0.4 + i as f32 * 0.08);
                assert!(lock(&turn.shelf).ready.len() <= most(&turn));
            }
            turn.rest();
            // Those on their way end by themselves.
            let busy = |turn: &Turn| !lock(&turn.shelf).busy.is_empty();
            for _ in 0..2000 {
                if !busy(&turn) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(!busy(&turn) && lock(&turn.shelf).ready.is_empty());
        });
    }

    fn whole(turn: &mut Turn, i: usize, forward: bool) -> Arc<Frame> {
        for _ in 0..2000 {
            let found = turn.whole(i, forward);
            assert_eq!(turn.waits, found.is_none());
            if let Some(frame) = found {
                return frame;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no picture {i}");
    }

    /// Until no thread unpacks any more.
    fn done(turn: &Turn) {
        for _ in 0..2000 {
            if lock(&turn.shelf).busy.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("still unpacking");
    }

    #[test]
    fn a_whole_picture_is_just_that_one() {
        each(|mut turn| {
            let count = turn.count();
            assert_eq!(count, number(turn.bytes, 4).unwrap());
            assert!(turn.whole(count, true).is_none() && lock(&turn.shelf).busy.is_empty());
            // At the two sides, too, and next to where the numbers start again.
            for i in [0, count / 2, 77, count - 1] {
                let (frame, own) = (whole(&mut turn, i, true), unpack(turn.bytes, i).unwrap());
                assert_eq!((frame.left, frame.top), (own.left, own.top), "{i}");
                assert!(frame.photo.pixels == own.photo.pixels, "{i}");
            }
        });
    }

    #[test]
    fn the_next_whole_pictures_are_unpacked_ahead() {
        each(|mut turn| {
            let count = turn.count();
            for (i, forward) in [(count - 3, true), (2, false)] {
                turn.rest();
                done(&turn);
                whole(&mut turn, i, forward);
                done(&turn);
                let mut ready: Vec<_> = lock(&turn.shelf).ready.keys().copied().collect();
                let mut next: Vec<_> = (0..9)
                    .map(|k| (i + if forward { k } else { count - k }) % count)
                    .collect();
                ready.sort_unstable();
                next.sort_unstable();
                assert_eq!(ready, next, "{forward}");
            }
            for i in 0..60 {
                whole(&mut turn, i, true);
                assert!(lock(&turn.shelf).ready.len() <= most(&turn));
            }
            // What it showed last is there when the pointer takes over.
            assert!(!turn.look(1.5, 1.5, true).is_empty());
            turn.rest();
            done(&turn);
            assert!(lock(&turn.shelf).ready.is_empty() && turn.last.is_none());
        });
    }

    /// Another controller is shown: the pictures on their way are dropped,
    /// and nothing more is unpacked for this one.
    #[test]
    fn a_turn_that_goes_keeps_nothing() {
        each(|mut turn| {
            turn.look(1.5, 1.5, true);
            let shelf = Arc::clone(&turn.shelf);
            assert!(!lock(&shelf).busy.is_empty());
            drop(turn);
            for _ in 0..2000 {
                if lock(&shelf).busy.is_empty() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let shelf = lock(&shelf);
            assert!(shelf.busy.is_empty() && shelf.wanted.is_empty());
            assert!(shelf.ready.is_empty());
        });
    }

    /// How much of the photo the picture covers where the photo is solid, and
    /// the other way around: a picture laid on its photo.
    fn overlap(turn: &Turn, i: usize, name: &str) -> f32 {
        let path = format!("{}/pictures/builtin/{name}", env!("CARGO_MANIFEST_DIR"));
        let image = slint::Image::load_from_path(path.as_ref()).unwrap();
        let photo = image.to_rgba8_premultiplied().unwrap();
        let (width, height) = (photo.width() as i32, photo.height() as i32);
        let solid = |x: i32, y: i32| {
            (0..width).contains(&x)
                && (0..height).contains(&y)
                && photo.as_slice()[(y * width + x) as usize].a > 128
        };
        let frame = unpack(turn.bytes, i).unwrap();
        // The canvas lies around the middle of the photo; the photo is
        // larger than the one the pictures belong to.
        let scale = width as f32 / turn.photo;
        let own_height = height as f32 / scale;
        let left = frame.left - (turn.canvas[0] - turn.photo) / 2.0;
        let top = frame.top - (turn.canvas[1] - own_height) / 2.0;
        let [mut both, mut either] = [0_u32; 2];
        for y in 0..frame.photo.height {
            for x in 0..frame.photo.width {
                let own = frame.photo.pixels[y * frame.photo.width + x] >> 24 > 128;
                let at = |v: usize, from: f32| ((v as f32 + 0.5 + from) * scale) as i32;
                let there = solid(at(x, left), at(y, top));
                both += u32::from(own && there);
                either += u32::from(own || there);
            }
        }
        both as f32 / either as f32
    }

    #[test]
    fn the_sides_of_the_turn_lie_on_the_photos() {
        for (kind, [front, back]) in [
            (Kind::Elite2, ["front.png", "back.png"]),
            (Kind::Standard, ["front-standard.png", "back-standard.png"]),
        ] {
            let turn = Turn::built_in(kind).unwrap();
            let half = turn.count() / 2;
            let [a, b] = [overlap(&turn, 0, front), overlap(&turn, half, back)];
            println!("{kind:?}: front {a:.4}, back {b:.4}");
            assert!(a > 0.97 && b > 0.97, "{kind:?}: {a} {b}");
        }
    }

    /// `cargo test --release -p controla-app speed_of_unpacking -- --ignored --nocapture`
    #[test]
    #[ignore = "measures"]
    fn speed_of_unpacking() {
        let turn = Turn::built_in(Kind::Elite2).unwrap();
        let mut times: Vec<f64> = (0..turn.count)
            .step_by(4)
            .map(|i| {
                let start = std::time::Instant::now();
                assert!(unpack(turn.bytes, i).is_some());
                start.elapsed().as_secs_f64() * 1e3
            })
            .collect();
        times.sort_by(f64::total_cmp);
        let last = times.len() - 1;
        println!(
            "unpack: median {:.2}, slowest {:.2} ms",
            times[last / 2],
            times[last]
        );
    }
}
