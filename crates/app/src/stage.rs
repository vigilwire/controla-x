//! The controller of the Buttons page as an object in space: its [`Body`]
//! turned and leaned, on the glow of its profile light. Plain Rust, no Slint
//! types; everything seen on the photos goes through the same [`View`].

use crate::body::{self, lifted, Body, Knot, Moves, Net, Piece, Point};
use crate::pack::Part;
use crate::turn::Frame;
use std::f32::consts::TAU;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The canvas is this much larger than the photo, for its turns and the glow.
pub const ROOM: f32 = 1.28;
/// The canvas for a photo of this many pixels: as much on both sides, so that
/// the pixels of the photo fall on those of the canvas.
pub fn room(photo: u32) -> u32 {
    photo + 2 * (photo as f32 * (ROOM - 1.0) / 2.0).round() as u32
}

/// Of the window behind it: the canvas ends in exactly this color.
pub const GROUND: [u8; 3] = [0x0b, 0x21, 0x28];
/// How far the selected part stands out, in picture pixels.
pub const LIFT: f32 = 46.0;
/// The eye is this many picture widths away.
pub const EYE: f32 = 2.65;
const THREADS: usize = 8;

/// How the controller is held. Angles in radians.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pose {
    /// 0 shows the front, half a turn the back.
    pub yaw: f32,
    pub pitch: f32,
    /// Downward, in picture pixels.
    pub drop: f32,
    /// Of the selected part, 0 to [`LIFT`].
    pub lift: f32,
    /// How much larger than straight in front, 0.1 for a tenth.
    pub near: f32,
    /// Of the left and the right trigger, 0 to 1.
    pub pull: [f32; 2],
    /// Of the left and the right stick, as [`controla_core::live::LiveState`].
    pub sticks: [[f32; 2]; 2],
    /// Which of [`SINKS`] are held, one bit each.
    pub held: u8,
}

/// The parts that go down when they are pressed.
pub const SINKS: [&str; 8] = ["LS", "RS", "A", "B", "X", "Y", "View", "Menu"];

type Matrix = [[f32; 3]; 3];

impl Pose {
    pub fn back(&self) -> bool {
        self.yaw.cos() < 0.0
    }

    pub fn view(&self, wide: f32) -> View {
        let (sy, cy) = self.yaw.sin_cos();
        // Halfway through a turn it is a little higher, farther away and
        // tilted, as if a hand turned it. Nothing of this is left at rest.
        let half = sy * sy;
        let (sp, cp) = (self.pitch + 0.2 * half).sin_cos();
        // The photos are not the same size below; it changes over on the way.
        let share = ((0.92 - cy) / 1.84).clamp(0.0, 1.0);
        View {
            yaw: [sy, cy],
            pitch: [sp, cp],
            eye: wide * EYE * (1.0 + self.near),
            away: wide * EYE + 0.3 * wide * half,
            drop: self.drop - 0.03 * wide * half,
            other: share * share * (3.0 - 2.0 * share),
        }
    }
}

/// Where the eye is, for one picture.
pub struct View {
    yaw: [f32; 2],
    pitch: [f32; 2],
    eye: f32,
    away: f32,
    drop: f32,
    /// 0 for the outline of the front photo, 1 for the one of the back.
    other: f32,
}

impl View {
    /// Turns a direction with the body.
    fn turn(&self, [x, y, z]: Point) -> Point {
        let ([sy, cy], [sp, cp]) = (self.yaw, self.pitch);
        let near = cy * z - sy * x;
        [cy * x + sy * z, cp * y - sp * near, sp * y + cp * near]
    }

    /// A place in space on the screen, from its middle, and its distance.
    pub fn see(&self, [x, y, z]: Point) -> Point {
        let ([sy, _], _) = (self.yaw, self.pitch);
        let [x, y, z] = self.turn([x, y, z]);
        let x = x - sy * body::PIVOT;
        let depth = self.away - z;
        [
            self.eye * x / depth,
            self.eye * y / depth + self.drop,
            depth,
        ]
    }

    /// The point of a photo, at a height, that is seen at a place.
    pub fn back_to(&self, size: [f32; 2], back: bool, z: f32, at: [f32; 2]) -> [f32; 2] {
        // Straight lines stay straight, so three points tell everything.
        let raw = |x: f32, y: f32| {
            let [x, y, depth] = self.see(lifted(size, back, [x, y], z, 0.0));
            [x * depth, y * depth, depth]
        };
        let (o, a, b) = (raw(0.0, 0.0), raw(1000.0, 0.0), raw(0.0, 1000.0));
        let matrix: Matrix =
            std::array::from_fn(|r| [(a[r] - o[r]) / 1000.0, (b[r] - o[r]) / 1000.0, o[r]]);
        let inverse = invert(&matrix);
        apply(&inverse, at[0] - size[0] / 2.0, at[1] - size[1] / 2.0)
    }
}

fn apply(m: &Matrix, x: f32, y: f32) -> [f32; 2] {
    let row = |r: usize| m[r][0] * x + m[r][1] * y + m[r][2];
    [row(0) / row(2), row(1) / row(2)]
}

fn invert(m: &Matrix) -> Matrix {
    // The scale does not matter: `apply` divides it away again.
    let minor = |r: usize, c: usize| {
        let (r1, r2, c1, c2) = ((r + 1) % 3, (r + 2) % 3, (c + 1) % 3, (c + 2) % 3);
        m[r1][c1] * m[r2][c2] - m[r1][c2] * m[r2][c1]
    };
    let det = m[0][0] * minor(0, 0) + m[0][1] * minor(0, 1) + m[0][2] * minor(0, 2);
    let det = if det.abs() < 1e-6 { 1e-6 } else { det };
    std::array::from_fn(|r| std::array::from_fn(|c| minor(c, r) / det))
}

/// Premultiplied RGBA pixels.
pub struct Photo {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

impl Photo {
    pub fn new(bytes: &[u8], width: u32, height: u32) -> Photo {
        let pixels = bytes.as_chunks::<4>().0.iter();
        Photo {
            width: width as usize,
            height: height as usize,
            pixels: pixels.map(|p| u32::from_le_bytes(*p)).collect(),
        }
    }

    pub fn copy(&self) -> Photo {
        Photo {
            width: self.width,
            height: self.height,
            pixels: self.pixels.clone(),
        }
    }

    /// How solid the photo is at a point of the picture, which is `wide`.
    pub fn alpha(&self, wide: f32, at: [f32; 2]) -> u32 {
        let [x, y] = at.map(|v| (v * self.width as f32 / wide) as i64);
        if x < 0 || y < 0 || x >= self.width as i64 || y >= self.height as i64 {
            return 0;
        }
        self.pixels[y as usize * self.width + x as usize] >> 24
    }

    /// The mean of the pixels up to `reach` away, 0 to 1 and premultiplied.
    pub fn average(&self, wide: f32, at: [f32; 2], reach: f32) -> [f32; 4] {
        let scale = self.width as f32 / wide;
        let range = |v: f32, limit: usize| {
            let low = ((v - reach) * scale).max(0.0) as usize;
            low..(((v + reach) * scale).ceil().max(0.0) as usize).min(limit)
        };
        let (mut sum, mut count) = ([0.0; 4], 0.0_f32);
        for y in range(at[1], self.height) {
            for x in range(at[0], self.width) {
                let pixel = self.pixels[y * self.width + x].to_le_bytes();
                (0..4).for_each(|c| sum[c] += f32::from(pixel[c]));
                count += 255.0;
            }
        }
        sum.map(|v| v / count.max(1.0))
    }

    /// Nearly black where the cap of a stick hides the photo, and around the
    /// foot of its stem.
    pub fn darken(&mut self, wide: f32, cap: [f32; 2], foot: [f32; 2], reach: f32) {
        let scale = self.width as f32 / wide;
        let range = |c: usize, limit: usize| {
            let (low, high) = (cap[c].min(foot[c]) - reach, cap[c].max(foot[c]) + reach);
            (low.max(0.0) * scale) as usize..((high.max(0.0) * scale) as usize + 1).min(limit)
        };
        for y in range(1, self.height) {
            for x in range(0, self.width) {
                let far = |to: [f32; 2]| (x as f32 / scale - to[0]).hypot(y as f32 / scale - to[1]);
                if far(cap) < reach || far(foot) < reach * 0.8 {
                    self.pixels[y * self.width + x] = 0xff16110d;
                }
            }
        }
    }

    /// Between four pixels; nothing outside. Positions in 1/256 pixels.
    #[inline(always)]
    fn at(&self, u: i32, v: i32) -> u32 {
        let (x, y) = ((u >> 8) as usize, (v >> 8) as usize);
        if u < 0 || v < 0 || x + 1 >= self.width || y + 1 >= self.height {
            return 0;
        }
        let (fx, fy) = ((u & 255) as u32, (v & 255) as u32);
        let i = y * self.width + x;
        let (top, low) = (&self.pixels[i..i + 2], &self.pixels[i + self.width..][..2]);
        mix(mix(top[0], top[1], fx), mix(low[0], low[1], fx), fy)
    }
}

#[inline(always)]
pub fn mix(a: u32, b: u32, share: u32) -> u32 {
    let rest = 256 - share;
    let even = ((a & 0xff00ff) * rest + (b & 0xff00ff) * share) >> 8 & 0xff00ff;
    let odd = ((a >> 8 & 0xff00ff) * rest + (b >> 8 & 0xff00ff) * share) & 0xff00ff00;
    even | odd
}

/// The selected part, cut out of the photo.
pub struct Cutout {
    /// `x, y, width, height` in photo pixels.
    pub area: [usize; 4],
    pub shape: Vec<u8>,
    shadow: Vec<u8>,
    /// In picture pixels.
    bounds: [f32; 4],
}

impl Cutout {
    /// Only the shape, for a part that casts no shadow.
    pub fn plain(part: &Part, photo: &Photo, picture_width: f32) -> Cutout {
        Cutout::make(part, photo, picture_width, false)
    }

    pub fn new(part: &Part, photo: &Photo, picture_width: f32) -> Cutout {
        Cutout::make(part, photo, picture_width, true)
    }

    /// Of a part that is not seen.
    pub fn none() -> Cutout {
        Cutout {
            area: [0; 4],
            shape: Vec::new(),
            shadow: Vec::new(),
            bounds: [0.0; 4],
        }
    }

    fn make(part: &Part, photo: &Photo, picture_width: f32, shadow: bool) -> Cutout {
        let scale = photo.width as f32 / picture_width;
        let soft = (9.0 * scale).max(1.0) as usize;
        let [x, y, w, h] = part.bounds().map(|v| v * scale);
        let low = |v: f32| (v as usize).saturating_sub(3 * soft);
        let (left, top) = (low(x.max(0.0)), low(y.max(0.0)));
        let end = |v: f32, limit: usize| (v.max(0.0) as usize + 3 * soft).min(limit);
        let width = end(x + w, photo.width).saturating_sub(left);
        let height = end(y + h, photo.height).saturating_sub(top);
        let mut shape = Vec::with_capacity(width * height);
        for row in 0..height {
            for column in 0..width {
                let at = |v: usize| (v as f32 + 0.5) / scale;
                let inside = part.contains(at(left + column), at(top + row));
                shape.push(if inside { 255 } else { 0 });
            }
        }
        let shadow = if shadow {
            blur(&blur(&shape, width, soft), width, soft)
        } else {
            Vec::new()
        };
        Cutout {
            area: [left, top, width, height],
            shape: blur(&shape, width, 1),
            shadow,
            bounds: part.bounds(),
        }
    }

    #[inline(always)]
    pub fn at(&self, mask: &[u8], u: i32, v: i32) -> u32 {
        let [left, top, width, height] = self.area;
        let x = (u >> 8) as usize;
        let y = (v >> 8) as usize;
        if u < 0 || v < 0 || x < left || y < top || x >= left + width || y >= top + height {
            return 0;
        }
        u32::from(mask[(y - top) * width + x - left])
    }
}

/// The average of the neighbors up to `reach` pixels away, in both directions.
fn blur(mask: &[u8], width: usize, reach: usize) -> Vec<u8> {
    if width == 0 {
        return Vec::new();
    }
    let height = mask.len() / width;
    let run = |from: &[u8], count: usize, length: usize, step: usize, next: usize| {
        let mut to = vec![0; from.len()];
        for line in 0..count {
            let at = |i: usize| line * next + i * step;
            for i in 0..length {
                let (a, b) = (i.saturating_sub(reach), (i + reach + 1).min(length));
                let sum: u32 = (a..b).map(|j| u32::from(from[at(j)])).sum();
                to[at(i)] = (sum / (2 * reach as u32 + 1)) as u8;
            }
        }
        to
    };
    let across = run(mask, height, width, 1, width);
    run(&across, width, height, width, 1)
}

/// The size a stage is drawn at, and its glow.
pub struct Canvas {
    pub width: usize,
    pub height: usize,
    /// The controller at rest is in the middle of this height, from the top.
    lit: usize,
    glow: Vec<u8>,
    /// No other canvas has this number.
    id: u64,
    /// The ground with the glow in its last color, kept until that changes.
    ground: Mutex<Option<Ground>>,
}

/// The finished ground: the color of the window, the glow and the noise.
struct Ground {
    /// The color of the glow it is made for, as `Scene::lamp` gives it.
    lamp: [u32; 3],
    /// Three bytes for each pixel, as the picture shows it.
    rgb: Vec<u8>,
    /// Only where a bright glow goes beyond 255: the same, not cut off, for
    /// what is laid over it.
    wide: Option<Vec<u16>>,
}

/// One row of the ground.
#[derive(Clone, Copy)]
enum Row<'a> {
    Narrow(&'a [u8]),
    Wide(&'a [u16]),
}

impl Ground {
    fn row(&self, y: usize, width: usize) -> Row<'_> {
        match &self.wide {
            Some(wide) => Row::Wide(&wide[y * width * 3..][..width * 3]),
            None => Row::Narrow(&self.rgb[y * width * 3..][..width * 3]),
        }
    }
}

impl Canvas {
    /// The glow fills `lit`, in the middle at the top. Beside and below that is
    /// only the ground.
    pub fn new([width, height]: [usize; 2], lit: [usize; 2]) -> Canvas {
        static MADE: AtomicU64 = AtomicU64::new(0);
        let smooth = |v: f32| v * v * (3.0 - 2.0 * v);
        let at = |v: usize, size: usize, lit: usize| {
            (v as f32 + 0.5 - size as f32 / 2.0) / lit as f32 * 2.0
        };
        let line = |y: usize, line: &mut [u8]| {
            let y = at(y, lit[1], lit[1]);
            for (x, glow) in line.iter_mut().enumerate() {
                let x = at(x, width, lit[0]);
                let light = (1.0 - (x * x + y * y).sqrt()).max(0.0);
                // A soft shadow on the floor below the controller.
                let floor = ((x / 0.62).powi(2) + ((y - 0.8) / 0.13).powi(2)).min(1.0);
                *glow = (smooth(light) * (0.35 + 0.65 * smooth(floor)) * 255.0) as u8;
            }
        };
        let mut glow = vec![0; width * height];
        let rows = height.div_ceil(THREADS).max(1);
        std::thread::scope(|threads| {
            for (i, part) in glow.chunks_mut((rows * width).max(1)).enumerate() {
                let line = &line;
                threads.spawn(move || {
                    let lines = part.chunks_mut(width.max(1)).enumerate();
                    lines.for_each(|(y, one)| line(i * rows + y, one));
                });
            }
        });
        Canvas {
            width,
            height,
            lit: lit[1],
            glow,
            id: MADE.fetch_add(1, Ordering::Relaxed),
            ground: Mutex::new(None),
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// The ground in a color of the glow, as the picture shows it.
    #[cfg(test)]
    pub fn ground_bytes(&self, lamp: [u32; 3]) -> Vec<u8> {
        self.ground(lamp)
            .as_ref()
            .map(|g| g.rgb.clone())
            .unwrap_or_default()
    }

    /// One pixel of the ground as the last picture was drawn on it; `None`
    /// before any, or outside.
    pub fn ground_at(&self, x: usize, y: usize) -> Option<[u8; 3]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let ground = self.ground.lock().unwrap_or_else(PoisonError::into_inner);
        let at = (y * self.width + x) * 3;
        ground
            .as_ref()
            .map(|g| [g.rgb[at], g.rgb[at + 1], g.rgb[at + 2]])
    }

    /// The ground for a color of the glow, made again only for another one.
    fn ground(&self, lamp: [u32; 3]) -> MutexGuard<'_, Option<Ground>> {
        let mut ground = self.ground.lock().unwrap_or_else(PoisonError::into_inner);
        if ground.as_ref().is_none_or(|g| g.lamp != lamp) {
            let old = ground.take();
            *ground = Some(self.make_ground(lamp, old));
        }
        ground
    }

    /// Each pixel is `(ground + lamp * glow + noise) / 4080`; with only 256
    /// glows and 16 noises that is a table, the same numbers as one by one.
    fn make_ground(&self, lamp: [u32; 3], old: Option<Ground>) -> Ground {
        let base = GROUND.map(|c| u32::from(c) * 4080);
        let table: Vec<[u16; 3]> = (0..256 * 16)
            .map(|i| {
                let (glow, noise) = ((i >> 4) as u32, DITHER[i & 15] * 255);
                std::array::from_fn(|c| ((base[c] + lamp[c] * glow + noise) / 4080) as u16)
            })
            .collect();
        let over = table.iter().flatten().any(|&v| v > 255);
        let size = self.width * self.height * 3;
        let (mut rgb, wide) = match old {
            Some(Ground { rgb, wide, .. }) => (rgb, wide),
            None => (Vec::new(), None),
        };
        rgb.resize(size, 0);
        let mut wide = over.then(|| {
            let mut wide = wide.unwrap_or_default();
            wide.resize(size, 0);
            wide
        });
        let width = self.width.max(1);
        let rows = self.height.div_ceil(THREADS).max(1);
        let table = &table;
        std::thread::scope(|threads| {
            let mut wides = wide.as_deref_mut().map(|w| w.chunks_mut(rows * width * 3));
            for (i, part) in rgb.chunks_mut(rows * width * 3).enumerate() {
                let mut wide = wides.as_mut().and_then(Iterator::next);
                let glow = &self.glow[i * rows * width..];
                threads.spawn(move || {
                    for (row, line) in part.chunks_mut(width * 3).enumerate() {
                        let y = i * rows + row;
                        let glow = &glow[row * width..][..width];
                        let noise = y % 4 * 4;
                        let pixels = line.as_chunks_mut::<3>().0.iter_mut().zip(glow);
                        for (x, (pixel, &glow)) in pixels.enumerate() {
                            let value = table[usize::from(glow) << 4 | (noise + x % 4)];
                            *pixel = value.map(|v| v.min(255) as u8);
                        }
                        if let Some(wide) = wide.as_deref_mut() {
                            let line = &mut wide[row * width * 3..][..width * 3];
                            let pixels = line.as_chunks_mut::<3>().0.iter_mut().zip(glow);
                            for (x, (pixel, &glow)) in pixels.enumerate() {
                                *pixel = table[usize::from(glow) << 4 | (noise + x % 4)];
                            }
                        }
                    }
                });
            }
        });
        Ground { lamp, rgb, wide }
    }
}

/// One picture of the stage.
pub struct Scene<'a> {
    pub canvas: &'a Canvas,
    pub body: &'a Body,
    /// The selected part: on the back or not, its name and its shape.
    pub cutout: Option<(bool, &'a str, &'a Cutout)>,
    pub pose: Pose,
    /// The color of the glow, already dimmed.
    pub glow: [f32; 3],
    /// Laid over each other in this order.
    pub turn: Vec<Around<'a>>,
}

/// A picture from the turn, for the time between the two sides.
#[derive(Clone, Copy)]
pub struct Around<'a> {
    pub frame: &'a Frame,
    /// How much of it is seen, 0 to 1.
    pub share: f32,
    /// Of its canvas and of the photo it belongs to.
    pub canvas: [f32; 2],
    pub photo: f32,
}

/// Hides the steps between two dark colors.
const DITHER: [u32; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
/// From the upper left, in front of the controller.
const LIGHT: Point = [-0.36, -0.62, 0.70];
/// Halfway between the light and the eye.
const SHINE: Point = [-0.195, -0.336, 0.921];

/// A corner of a triangle on the canvas.
#[derive(Clone, Copy, Default)]
struct Corner {
    x: f32,
    y: f32,
    /// One over the distance, place in the photo (pixels), how much of the
    /// photo is seen, and the light added to it.
    rest: [f32; 7],
}

/// What a triangle is painted with.
#[derive(Clone, Copy)]
enum Paint {
    Skin(bool),
    /// The back from its photo in full size.
    Fine,
    Cap(usize),
    /// The selected part where it has no piece of its own.
    Cut,
    Plain,
}

struct Triangle {
    corners: [Corner; 3],
    paint: Paint,
}

/// The half on the far side is a little smaller, so that it never shows
/// around the photo of the near one.
fn tuck(size: [f32; 2], at: [f32; 2], share: f32) -> [f32; 2] {
    [0, 1].map(|c| at[c] + (size[c] * [0.5, 0.45][c] - at[c]) * 0.03 * share)
}

fn dot(a: Point, b: Point) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// How bright and how shiny a surface is.
fn lit(normal: Point) -> [f32; 2] {
    [
        dot(normal, LIGHT).max(0.0),
        dot(normal, SHINE).max(0.0).powi(22),
    ]
}

/// Everything needed to put corners on the canvas.
struct Painter<'a> {
    scene: &'a Scene<'a>,
    view: View,
    /// Canvas pixels for one of the picture, and photo pixels for one.
    zoom: f32,
    grain: f32,
    /// The front comes from its larger photo.
    close: bool,
    triangles: Vec<Triangle>,
}

impl Painter<'_> {
    fn corner(&self, at: Point, uv: [f32; 2], seen: f32, add: Point) -> Corner {
        let [x, y, depth] = self.view.see(at);
        let canvas = self.scene.canvas;
        let uv = uv.map(|v| v * self.grain - 0.5);
        Corner {
            x: x * self.zoom + canvas.width as f32 / 2.0,
            y: y * self.zoom + canvas.lit as f32 / 2.0,
            rest: [1.0 / depth, uv[0], uv[1], seen, add[0], add[1], add[2]],
        }
    }

    /// Two triangles; nothing if it is seen from behind.
    fn square(&mut self, mut four: [Corner; 4], paint: Paint) {
        let body = self.scene.body;
        let larger = match (paint, &body.close) {
            (Paint::Fine, _) => Some(&body.fine),
            (Paint::Skin(false), Some(close)) if self.close => Some(&close.base),
            (Paint::Cap(i), Some(close)) if self.close && !body.pieces[i].back => {
                Some(&close.photo)
            }
            _ => None,
        };
        if let Some(photo) = larger {
            let more = photo.width as f32 / body.photos[0].width as f32;
            for corner in &mut four {
                for v in &mut corner.rest[1..3] {
                    *v = (*v + 0.5) * more - 0.5;
                }
            }
        }
        let [a, b, c, d] = four;
        for corners in [[a, b, c], [a, c, d]] {
            let [a, b, c] = corners;
            if (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x) > 0.0 {
                self.triangles.push(Triangle { corners, paint });
            }
        }
    }

    /// A square of a photo. Drawn larger than the photo is, it needs the one
    /// in full size, or it is blurred.
    fn skin(&mut self, four: [Corner; 4], back: bool) {
        let area = |at: [[f32; 2]; 4]| {
            let [a, b, c, d] = at;
            ((c[0] - a[0]) * (d[1] - b[1]) - (c[1] - a[1]) * (d[0] - b[0])).abs()
        };
        let shown = area(four.map(|c| [c.x, c.y]));
        let photo = area(four.map(|c| [c.rest[1], c.rest[2]]));
        if !back || shown < photo * 1.15 {
            self.square(four, Paint::Skin(back));
            return;
        }
        self.square(four, Paint::Fine);
    }

    /// The light on a surface now, against the one in the photo.
    fn shade(&self, normal: Point, before: Point) -> [f32; 2] {
        let (now, then) = (lit(self.view.turn(normal)), lit(before));
        let more = now[0] - then[0];
        let light = 1.0 + if more > 0.0 { 0.35 } else { 0.85 } * more;
        [light.max(0.3), (now[1] - then[1]).max(0.0) * 80.0]
    }

    fn net(&mut self, net: &Net, back: bool) {
        let [_, cy] = self.view.yaw;
        if (if back { -cy } else { cy }) < -0.75 {
            return;
        }
        let mut corners = vec![Corner::default(); net.knots.len()];
        let part = net.knots.len().div_ceil(THREADS);
        let chunks = corners.chunks_mut(part).zip(net.knots.chunks(part));
        std::thread::scope(|threads| {
            for (corners, knots) in chunks {
                let painter = &*self;
                threads.spawn(move || painter.corners(knots, back, corners));
            }
        });
        for y in 0..net.rows - 1 {
            for x in 0..net.columns - 1 {
                let i = y * net.columns + x;
                let four = [i, i + 1, i + net.columns + 1, i + net.columns];
                if four.iter().all(|&i| net.knots[i].used) {
                    self.skin(four.map(|i| corners[i]), back);
                }
            }
        }
    }

    fn corners(&self, knots: &[Knot], back: bool, corners: &mut [Corner]) {
        let [sy, _] = self.view.yaw;
        let share = if back {
            1.0 - self.view.other
        } else {
            self.view.other
        };
        let turned = (sy.abs() * 2.2).min(1.0);
        // Tilted, too, the outline is cut by the shape and not by the photo,
        // whose soft edge would be drawn out. Leaning is too little for that.
        let tilted = (self.view.pitch[0].abs() - 0.14) * 7.0;
        let solid = (turned * 2.5).max(tilted).clamp(0.0, 1.0);
        let size = self.scene.body.size;
        for (corner, knot) in corners.iter_mut().zip(knots).filter(|(_, k)| k.used) {
            *corner = {
                let at = [0, 1].map(|c| knot.at[c] + knot.shift[c] * share);
                let at = tuck(size, at, share);
                let place = lifted(size, back, at, knot.z, 0.0);
                let [nx, ny, nz] = knot.normal;
                let normal = if back { [-nx, ny, -nz] } else { knot.normal };
                let [light, shine] = self.shade(normal, knot.normal);
                // On its steep sides the photo would be drawn out to stripes.
                // The round back has more to show before that than the flat front.
                let (from, over) = if back { (0.12, 0.6) } else { (0.06, 0.34) };
                let steep = ((1.0 - nz - from) / over).clamp(0.0, 1.0);
                let steep = steep * steep * (3.0 - 2.0 * steep) * turned;
                let add = knot
                    .soft
                    .map(|c| c * steep * light + shine * (1.0 - 0.6 * steep));
                let uv = [0, 1].map(|c| knot.at[c] + (knot.inner[c] - knot.at[c]) * solid);
                self.corner(place, uv, light * (1.0 - steep), add)
            };
        }
    }

    /// The side between the two halves.
    fn rim(&mut self) {
        let body = self.scene.body;
        let share = [self.view.other, 1.0 - self.view.other];
        let count = body.rim.len();
        // Straight on, the far edge lies right behind the near one. Only made
        // smaller, it would look out where the outline bends inward.
        let straight = 1.0 - ((1.0 - self.view.yaw[1].abs()) / 0.05).min(1.0);
        let places: Vec<[Point; 2]> = body
            .rim
            .iter()
            .map(|pair| {
                [0, 1].map(|i| {
                    let (at, shift, _) = pair[i];
                    let flat = [0, 1].map(|c| at[c] + shift[c] * share[i]);
                    let flat = tuck(body.size, flat, share[i]);
                    let near = pair[1 - i].0;
                    let behind = [body.size[0] - near[0], near[1]];
                    let hidden = straight * share[i];
                    let flat = [0, 1].map(|c| flat[c] + (behind[c] - flat[c]) * hidden);
                    lifted(body.size, i == 1, flat, at[2], 0.0)
                })
            })
            .collect();
        let mut line = Vec::with_capacity(count);
        for i in 0..count {
            let (before, after) = (places[(i + count - 1) % count], places[(i + 1) % count]);
            let (dx, dy) = (after[0][0] - before[0][0], after[0][1] - before[0][1]);
            let long = dx.hypot(dy).max(0.01);
            let normal = [dy / long, -dx / long, 0.0];
            let [light, shine] = self.shade(normal, [0.0, 0.0, 1.0]);
            line.push([0, 1].map(|half| {
                let color = body.rim[i][half].2.map(|c| c * light + shine * 0.4);
                self.corner(places[i][half], [0.0; 2], 0.0, color)
            }));
        }
        for i in 0..count {
            // A pulled trigger is no longer there.
            if body.loose[i] && self.scene.pose.pull != [0.0; 2] {
                continue;
            }
            let (a, b) = (line[i], line[(i + 1) % count]);
            self.square([b[0], a[0], a[1], b[1]], Paint::Plain);
        }
    }

    /// A piece: its walls, and its face with the photo.
    fn piece(&mut self, i: usize, piece: &Piece) {
        let body = self.scene.body;
        let selected = self.scene.cutout;
        let chosen = selected.is_some_and(|s| s.0 == piece.back && s.1 == piece.name);
        let lift = if chosen { self.scene.pose.lift } else { 0.0 };
        let count = piece.outline.len();
        let middle = piece.middle();
        let moves = body.moves(&self.scene.pose, piece);
        // Walls stay a little behind the outline: straight on nobody sees them.
        let ring = |size: f32, down: f32| -> Vec<Point> {
            let points = piece.outline.iter();
            let near = |p: &[f32; 2]| {
                let [x, y] = [p[0] - middle[0], p[1] - middle[1]];
                let inner = 1.0 - 1.5 / x.hypot(y).max(3.0);
                let at = [middle[0] + x * inner * size, middle[1] + y * inner * size];
                moves.point(lifted(body.size, piece.back, at, piece.top, lift - down))
            };
            points.map(near).collect()
        };
        let area: f32 = (0..count)
            .map(|i| (piece.outline[i], piece.outline[(i + 1) % count]))
            .map(|(a, b)| a[0] * b[1] - a[1] * b[0])
            .sum();
        let mut rings = vec![ring(1.0, 0.0), ring(1.0, piece.edge)];
        if let Some(deep) = piece.stem {
            rings.extend([ring(0.62, piece.edge + 10.0), ring(0.62, deep + lift)]);
        }
        for pair in rings.windows(2) {
            let corners: Vec<[Corner; 2]> = (0..count)
                .map(|i| {
                    let (a, b) = (pair[0][(i + count - 1) % count], pair[0][(i + 1) % count]);
                    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
                    let long = dx.hypot(dy).max(0.01) * if area < 0.0 { -1.0 } else { 1.0 };
                    let outward = if piece.back { -1.0 } else { 1.0 };
                    let normal = [dy / long * outward, -dx / long * outward, 0.0];
                    let [light, shine] = lit(self.view.turn(moves.way(normal)));
                    let gray = 13.0 + 26.0 * light + 50.0 * shine;
                    let color = [gray, gray * 0.95, gray * 0.95];
                    [0, 1].map(|r| self.corner(pair[r][i], [0.0; 2], 0.0, color))
                })
                .collect();
            for i in 0..count {
                let (mut a, mut b) = (corners[i], corners[(i + 1) % count]);
                if area < 0.0 {
                    std::mem::swap(&mut a, &mut b);
                }
                self.square([b[0], a[0], a[1], b[1]], Paint::Plain);
            }
        }
        let paint = Paint::Cap(i);
        self.face(&piece.outline, piece.back, piece.top, lift, paint, &moves);
    }

    /// The part of the photo inside an outline, at one height.
    fn face(
        &mut self,
        outline: &[[f32; 2]],
        back: bool,
        top: f32,
        lift: f32,
        paint: Paint,
        moves: &Moves,
    ) {
        const PARTS: usize = 6;
        let low = [0, 1].map(|c| outline.iter().map(|p| p[c]).fold(f32::MAX, f32::min) - 4.0);
        let high = [0, 1].map(|c| outline.iter().map(|p| p[c]).fold(f32::MIN, f32::max) + 4.0);
        let normal = [0.0, 0.0, if back { -1.0 } else { 1.0 }];
        let [light, shine] = self.shade(moves.way(normal), [0.0, 0.0, 1.0]);
        let corner = |i: usize, j: usize| {
            let share = [i, j].map(|v| v as f32 / PARTS as f32);
            let at = [0, 1].map(|c| low[c] + (high[c] - low[c]) * share[c]);
            let place = moves.point(lifted(self.scene.body.size, back, at, top, lift));
            self.corner(place, at, light, [shine * 0.5; 3])
        };
        let mut squares = Vec::with_capacity(PARTS * PARTS);
        for j in 0..PARTS {
            for i in 0..PARTS {
                squares.push([
                    corner(i, j),
                    corner(i + 1, j),
                    corner(i + 1, j + 1),
                    corner(i, j + 1),
                ]);
            }
        }
        for square in squares {
            self.square(square, paint);
        }
    }
}

impl Scene<'_> {
    fn triangles(&self) -> Vec<Triangle> {
        let mut painter = Painter {
            scene: self,
            view: self.pose.view(self.body.size[0]),
            zoom: self.body.photos[0].width as f32 / self.body.size[0],
            grain: self.body.photos[0].width as f32 / self.body.size[0],
            close: self.close(),
            triangles: Vec::with_capacity(40_000),
        };
        for back in [true, false] {
            painter.net(&self.body.nets[usize::from(back)], back);
        }
        painter.rim();
        // Of the other side nothing looks out below while this one is shown.
        let facing = painter.view.yaw[1];
        let shown = |p: &Piece| {
            if p.back {
                facing < 0.85
            } else {
                facing > -0.85
            }
        };
        for (i, piece) in self.body.pieces.iter().enumerate().filter(|p| shown(p.1)) {
            painter.piece(i, piece);
        }
        if let Some((back, name, cutout)) = self.cutout.filter(|_| self.pose.lift > 0.0) {
            let own = |p: &Piece| p.back == back && p.name == name;
            if !self.body.pieces.iter().any(own) {
                let [x, y, w, h] = cutout.bounds;
                let outline = [[x, y], [x + w, y + h]];
                let top = self.body.height(back, name);
                let lift = self.pose.lift;
                painter.face(&outline, back, top, lift, Paint::Cut, &Moves::default());
            }
        }
        painter.triangles
    }

    /// Where something of this size and place in the canvas of the turn lies
    /// on this canvas.
    fn place(&self, at: [f32; 2], size: [usize; 2], canvas: [f32; 2], photo: f32) -> Place {
        self.place_at(at, size, canvas, photo, self.pose.drop)
    }

    /// The same, as if it were this far down.
    fn place_at(
        &self,
        at: [f32; 2],
        size: [usize; 2],
        canvas: [f32; 2],
        photo: f32,
        drop: f32,
    ) -> Place {
        let own = self.body.photos[0].width as f32 / photo * (1.0 + self.pose.near);
        let first = at[0] - canvas[0] / 2.0;
        let middle = self.canvas.width as f32 / 2.0;
        let column = |u: f32| ((u * own + middle).max(0.0) as usize).min(self.canvas.width);
        let end = first + size[0] as f32 + 2.0;
        Place {
            own,
            first,
            columns: [column(first - 1.0), column(end)],
            middle: [middle, self.canvas.lit as f32 / 2.0],
            down: drop * self.body.photos[0].width as f32 / self.body.size[0],
            half: canvas[1] / 2.0,
            top: at[1],
            height: size[1],
        }
    }

    /// What is the same for each row of a picture of the turn.
    fn layer<'b>(&self, around: &'b Around) -> Layer<'b> {
        let photo = &around.frame.photo;
        let (frame, size) = (around.frame, [photo.width, photo.height]);
        let place = self.place([frame.left, frame.top], size, around.canvas, around.photo);
        let across = (place.columns[0]..place.columns[1])
            .map(|x| {
                let u = (x as f32 + 0.5 - place.middle[0]) / place.own - place.first;
                let u = ((u - 0.5) * 256.0) as i32;
                let column = (u >> 8) as usize;
                if u < 0 || column + 1 >= photo.width {
                    (NONE, 0)
                } else {
                    (column as u32, (u & 255) as u32)
                }
            })
            .collect();
        Layer {
            photo,
            share: (around.share * 256.0) as u32,
            across,
            place,
        }
    }

    /// Whole pictures of the turn: then nothing else is seen on the ground.
    pub fn whole(&self) -> bool {
        self.turn.iter().any(|t| t.share >= 1.0)
    }

    /// The color of the glow as the ground is made with it.
    pub fn lamp(&self) -> [u32; 3] {
        self.glow.map(|c| (c * 16.0) as u32)
    }

    /// The part of the canvas, as x, y, width and height, that pictures of
    /// the turn within `bounds` (left, top, width, height in the canvas of the
    /// turn) can cover, anywhere between the two drops `downs`.
    pub fn covers(
        &self,
        bounds: [f32; 4],
        canvas: [f32; 2],
        photo: f32,
        downs: [f32; 2],
    ) -> [usize; 4] {
        let [left, top, width, height] = bounds;
        let size = [width, height].map(|v| v.max(0.0).ceil() as usize);
        let place = |drop| self.place_at([left, top], size, canvas, photo, drop);
        let [x, end] = place(downs[0]).columns;
        let rows = downs.map(|d| place(d).rows(self.canvas.height));
        let rows = rows.iter().filter(|r| r[0] < r[1]);
        let [y, low] = rows.fold([usize::MAX, 0], |a, r| [a[0].min(r[0]), a[1].max(r[1])]);
        let y = y.min(low);
        [x, y, end - x, low - y]
    }

    /// Fills `out`, which has three bytes for each pixel of the canvas.
    pub fn draw(&self, out: &mut [u8]) {
        let Canvas { width, height, .. } = *self.canvas;
        // Nothing of the body is seen under a whole picture of the turn.
        if self.whole() {
            return self.part_by([0, 0, width, height], out, TURN_THREADS);
        }
        let straight = self.pose.yaw.sin().abs() < 1e-4 && self.pose.pitch.abs() < 1e-4;
        self.general(out, &self.triangles(), straight);
    }

    /// Only the ground, three bytes for each pixel of the canvas.
    pub fn ground_into(&self, out: &mut [u8]) {
        if let Some(ground) = &*self.canvas.ground(self.lamp()) {
            out.copy_from_slice(&ground.rgb);
        }
    }

    /// One part of the picture, x, y, width and height, into `out`, which
    /// has three bytes for each of its pixels. Only for whole pictures of the
    /// turn: they are on the ground, and nothing else is.
    pub fn part(&self, at: [usize; 4], out: &mut [u8]) {
        self.part_by(at, out, TURN_THREADS);
    }

    /// Boxes of the picture, each x, y, width and height, into their bytes,
    /// three for each of its pixels: the same as [`Scene::draw`] gives
    /// there. For thumbs that moved.
    pub fn draw_boxes(&self, boxes: Vec<([usize; 4], &mut [u8])>) {
        let triangles = self.triangles();
        for (at, out) in boxes {
            self.draw_box(&triangles, at, out);
        }
    }

    fn draw_box(&self, triangles: &[Triangle], at: [usize; 4], out: &mut [u8]) {
        let [left, top, wide, high] = at;
        let Canvas { width, height, .. } = *self.canvas;
        let (right, end) = ((left + wide).min(width), (top + high).min(height));
        if left >= right || top >= end {
            return;
        }
        // With a pixel around it: edges are smoothed with their neighbours.
        let first = top.saturating_sub(1);
        let last = (end + 1).min(height);
        let columns = [left.saturating_sub(1), (right + 1).min(width)];
        let mut colors = vec![0_u32; (last - first) * width];
        let mut depths = vec![0.0_f32; (last - first) * width];
        for triangle in triangles {
            self.fill(triangle, first, width, columns, &mut colors, &mut depths);
        }
        for layer in self.turn.iter().map(|a| self.layer(a)) {
            let lines = colors.chunks_mut(width).enumerate();
            lines.for_each(|(y, line)| lay(&layer, first + y, 0, line));
        }
        let ground = self.canvas.ground(self.lamp());
        let Some(ground) = &*ground else {
            return;
        };
        let straight = self.pose.yaw.sin().abs() < 1e-4 && self.pose.pitch.abs() < 1e-4;
        for (row, line) in out.chunks_mut(wide * 3).take(end - top).enumerate() {
            let y = top + row;
            let line = &mut line[..(right - left) * 3];
            let row = ground.row(y, width);
            self.line(
                y,
                first,
                [left, right],
                line,
                &colors,
                &depths,
                straight,
                row,
            );
        }
    }

    /// The box of the canvas, x, y, width and height, in which a stick is
    /// drawn however it leans, with the pixels around it that its edges
    /// smooth. `None` without such a stick.
    pub fn stick_box(&self, stick: usize) -> Option<[usize; 4]> {
        let name = SINKS.get(stick)?;
        let pieces = self.body.pieces.iter().enumerate();
        let mut pieces = pieces.filter(|(_, p)| !p.back && p.name == *name && p.stem.is_some());
        let (i, piece) = pieces.next()?;
        let mut bounds = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        let ways = (0..16).map(|k| k as f32 * TAU / 16.0);
        let ways = ways.map(|a| [a.cos(), a.sin()]).chain([[0.0; 2]]);
        for way in ways {
            let mut pose = self.pose;
            pose.sticks[stick] = way;
            let scene = Scene {
                pose,
                turn: Vec::new(),
                ..*self
            };
            let mut painter = Painter {
                scene: &scene,
                view: pose.view(self.body.size[0]),
                zoom: self.body.photos[0].width as f32 / self.body.size[0],
                grain: self.body.photos[0].width as f32 / self.body.size[0],
                close: scene.close(),
                triangles: Vec::new(),
            };
            painter.piece(i, piece);
            for corner in painter.triangles.iter().flat_map(|t| t.corners) {
                bounds = [
                    bounds[0].min(corner.x),
                    bounds[1].min(corner.y),
                    bounds[2].max(corner.x),
                    bounds[3].max(corner.y),
                ];
            }
        }
        if bounds[0] > bounds[2] {
            return None;
        }
        let Canvas { width, height, .. } = *self.canvas;
        let [x, y] = [bounds[0], bounds[1]].map(|v| (v - 3.0).floor().max(0.0) as usize);
        let right = ((bounds[2] + 3.0).ceil().max(0.0) as usize).min(width);
        let end = ((bounds[3] + 3.0).ceil().max(0.0) as usize).min(height);
        (x < right && y < end).then(|| [x, y, right - x, end - y])
    }

    /// The pictures of the turn on the ground: no triangles, no depth. Only
    /// the box they cover is laid together; the rest is the ground as it is.
    fn part_by(&self, at: [usize; 4], out: &mut [u8], threads: usize) {
        let width = self.canvas.width;
        let [left, top, wide, high] = at;
        let ground = self.canvas.ground(self.lamp());
        let Some(ground) = &*ground else {
            return;
        };
        let layers: Vec<_> = self.turn.iter().map(|a| self.layer(a)).collect();
        let columns = layers.iter().map(|l| l.place.columns);
        let [from, to] = columns.fold([width, 0], |a, b| [a[0].min(b[0]), a[1].max(b[1])]);
        let rows = layers.iter().map(|l| l.place.rows(self.canvas.height));
        let rows = rows.filter(|r| r[0] < r[1]);
        let [first, end] = rows.fold([usize::MAX, 0], |a, b| [a[0].min(b[0]), a[1].max(b[1])]);
        let [from, to] = [from, to.max(from)].map(|x| x.clamp(left, left + wide));
        let work = |band: usize, part: &mut [u8]| {
            let mut colors = vec![0_u32; to - from];
            for (row, line) in part.chunks_mut(wide * 3).enumerate() {
                let y = top + band + row;
                let rgb = &ground.rgb[(y * width + left) * 3..][..wide * 3];
                if y < first || y >= end || from == to {
                    line.copy_from_slice(rgb);
                    continue;
                }
                colors.fill(0);
                for layer in &layers {
                    lay(layer, y, from, &mut colors);
                }
                let (before, rest) = line.split_at_mut((from - left) * 3);
                let (inside, after) = rest.split_at_mut((to - from) * 3);
                before.copy_from_slice(&rgb[..before.len()]);
                after.copy_from_slice(&rgb[rgb.len() - after.len()..]);
                match ground.row(y, width) {
                    Row::Narrow(g) => compose(inside, &colors, &g[from * 3..]),
                    Row::Wide(g) => compose(inside, &colors, &g[from * 3..]),
                }
            }
        };
        let out = &mut out[..wide * high * 3];
        let rows = high.div_ceil(threads.max(1)).max(1);
        if threads <= 1 || wide == 0 {
            return work(0, out);
        }
        std::thread::scope(|scope| {
            for (i, part) in out.chunks_mut(rows * wide * 3).enumerate() {
                let work = &work;
                scope.spawn(move || work(i * rows, part));
            }
        });
    }

    /// The body from its triangles, and over it what there is of the turn.
    fn general(&self, out: &mut [u8], triangles: &[Triangle], still: bool) {
        let Canvas { width, height, .. } = *self.canvas;

        let rows = height.div_ceil(THREADS).max(1);
        let mut bins: [Vec<u32>; THREADS] = Default::default();
        for (i, triangle) in triangles.iter().enumerate() {
            let y = triangle.corners.map(|c| c.y);
            let low = y[0].min(y[1]).min(y[2]).max(0.0) as usize / rows;
            let high = y[0].max(y[1]).max(y[2]).max(0.0) as usize / rows;
            for bin in &mut bins[low.min(THREADS - 1)..=high.min(THREADS - 1)] {
                bin.push(i as u32);
            }
        }
        let layers: Vec<_> = self.turn.iter().map(|a| self.layer(a)).collect();
        let mut colors = vec![0_u32; width * height];
        let mut depths = vec![0.0_f32; width * height];
        std::thread::scope(|threads| {
            let bands = colors
                .chunks_mut(rows * width)
                .zip(depths.chunks_mut(rows * width));
            for (i, ((colors, depths), bin)) in bands.zip(&bins).enumerate() {
                let layers = &layers;
                threads.spawn(move || {
                    for &t in bin {
                        let all = [0, width];
                        self.fill(&triangles[t as usize], i * rows, width, all, colors, depths);
                    }
                    for layer in layers {
                        let lines = colors.chunks_mut(width).enumerate();
                        lines.for_each(|(y, line)| lay(layer, i * rows + y, 0, line));
                    }
                });
            }
        });
        let ground = self.canvas.ground(self.lamp());
        let Some(ground) = &*ground else {
            return;
        };
        std::thread::scope(|threads| {
            for (i, part) in out.chunks_mut(rows * width * 3).enumerate() {
                let (colors, depths) = (&colors, &depths);
                threads.spawn(move || {
                    for (row, line) in part.chunks_mut(width * 3).enumerate() {
                        let y = i * rows + row;
                        let (all, row) = ([0, width], ground.row(y, width));
                        self.line(y, 0, all, line, colors, depths, still, row);
                    }
                });
            }
        });
    }

    /// So near that the photo at the size on screen would be blurred.
    fn close(&self) -> bool {
        self.pose.near > 0.12 && self.body.close.is_some()
    }

    /// Paints the rows of one thread, from the row `first` on, within the
    /// columns `columns`.
    fn fill(
        &self,
        t: &Triangle,
        first: usize,
        width: usize,
        columns: [usize; 2],
        colors: &mut [u32],
        depths: &mut [f32],
    ) {
        let [a, b, c] = t.corners;
        let last = first + depths.len() / width;
        let low = a.y.min(b.y).min(c.y);
        let high = a.y.max(b.y).max(c.y);
        let top = ((low - 0.5).ceil().max(first as f32)) as usize;
        let end = ((high - 0.5).ceil().clamp(0.0, last as f32)) as usize;
        if top >= end {
            return;
        }
        // Wholly beside the columns.
        let (left, right) = (a.x.min(b.x).min(c.x), a.x.max(b.x).max(c.x));
        if right < columns[0] as f32 - 1.0 || left > columns[1] as f32 + 1.0 {
            return;
        }
        let area = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
        if area < 1e-4 {
            return;
        }
        let slope: [[f32; 2]; 7] = std::array::from_fn(|i| {
            let (p, q) = (b.rest[i] - a.rest[i], c.rest[i] - a.rest[i]);
            [
                (p * (c.y - a.y) - q * (b.y - a.y)) / area,
                (q * (b.x - a.x) - p * (c.x - a.x)) / area,
            ]
        });
        // Shared edges give the same number from both sides, so that no pixel
        // is painted twice or left out.
        let cross = |p: Corner, q: Corner, y: f32| {
            let (p, q) = if (p.y, p.x) < (q.y, q.x) {
                (p, q)
            } else {
                (q, p)
            };
            p.x + (y - p.y) * (q.x - p.x) / (q.y - p.y)
        };
        let close = self.body.close.as_ref().filter(|_| self.close());
        let shade = ((self.pose.lift / LIFT).clamp(0.0, 1.0) * 170.0) as u32;
        let grain = self.body.photos[0].width as f32 / self.body.size[0];
        let fall = (self.pose.lift * 0.35 * grain * 256.0) as i32;
        for row in top..end {
            let y = row as f32 + 0.5;
            let (mut left, mut right) = (f32::MAX, f32::MIN);
            for (p, q) in [(a, b), (b, c), (c, a)] {
                if (p.y <= y) != (q.y <= y) {
                    let x = cross(p, q, y);
                    left = left.min(x);
                    right = right.max(x);
                }
            }
            let begin = (left - 0.5).ceil().max(0.0) as usize;
            let from = begin.max(columns[0]);
            let to = ((right - 0.5).ceil().clamp(0.0, width as f32) as usize).min(columns[1]);
            if from >= to {
                continue;
            }
            let (dx, dy) = (begin as f32 + 0.5 - a.x, y - a.y);
            let mut now: [f32; 7] =
                std::array::from_fn(|i| a.rest[i] + slope[i][0] * dx + slope[i][1] * dy);
            // Step by step from where the row begins, as without columns: the
            // same sums give the same colors.
            for _ in begin..from {
                for i in 0..7 {
                    now[i] += slope[i][0];
                }
            }
            let start = (row - first) * width;
            let line = colors[start + from..start + to].iter_mut();
            for (color, depth) in line.zip(&mut depths[start + from..start + to]) {
                let near = now[0];
                let [_, u, v, seen, add @ ..] = now;
                for i in 0..7 {
                    now[i] += slope[i][0];
                }
                let front = near > *depth;
                if !front && *color >= 0xff000000 {
                    continue;
                }
                let (u, v) = ((u * 256.0) as i32, (v * 256.0) as i32);
                let pixel = match t.paint {
                    Paint::Plain => 0xff000000,
                    Paint::Fine => self.body.fine.at(u, v),
                    Paint::Skin(false) if close.is_some() => close.map_or(0, |c| c.base.at(u, v)),
                    Paint::Skin(back) => {
                        let mut pixel = self.body.bases[usize::from(back)].at(u, v);
                        if let Some((_, _, cutout)) =
                            self.cutout.filter(|c| c.0 == back && shade > 0)
                        {
                            let dark = (cutout.at(&cutout.shadow, u, v - fall) * shade) >> 8;
                            if dark > 0 {
                                // Darker, but no more see-through.
                                pixel = mix(pixel, pixel & 0xff000000, dark);
                            }
                        }
                        pixel
                    }
                    Paint::Cap(i) => {
                        let piece = &self.body.pieces[i];
                        let (cutout, photo) = match close.filter(|_| !piece.back) {
                            Some(close) => (&close.cutouts[i], &close.photo),
                            None => (&piece.cutout, &self.body.photos[usize::from(piece.back)]),
                        };
                        let shape = cutout.at(&cutout.shape, u, v);
                        mix(0, photo.at(u, v), shape + (shape >> 7))
                    }
                    Paint::Cut => self.cutout.map_or(0, |(back, _, cutout)| {
                        let shape = cutout.at(&cutout.shape, u, v);
                        mix(
                            0,
                            self.body.photos[usize::from(back)].at(u, v),
                            shape + (shape >> 7),
                        )
                    }),
                };
                let alpha = pixel >> 24;
                if alpha == 0 {
                    continue;
                }
                let share = alpha as f32 / 255.0;
                let part = |shift: u32, add: f32| {
                    let own = (pixel >> shift & 255) as f32;
                    ((own * seen + add * share + 0.5) as u32).min(alpha) << shift
                };
                let own = alpha << 24 | part(0, add[0]) | part(8, add[1]) | part(16, add[2]);
                *color = if front {
                    over(own, *color)
                } else {
                    over(*color, own)
                };
                if front && alpha > 127 {
                    *depth = near;
                }
            }
        }
    }

    /// One line of the finished picture: the glow, and the body on it.
    /// One row `y`, from the column `columns[0]` on, into `line`; `colors`
    /// and `depths` begin at the row `first`.
    #[allow(clippy::too_many_arguments)]
    fn line(
        &self,
        y: usize,
        first: usize,
        columns: [usize; 2],
        line: &mut [u8],
        colors: &[u32],
        depths: &[f32],
        still: bool,
        ground: Row,
    ) {
        let Canvas { width, height, .. } = *self.canvas;
        let ground = |x: usize| match ground {
            Row::Narrow(g) => [0, 1, 2].map(|i| u32::from(g[x * 3 + i])),
            Row::Wide(g) => [0, 1, 2].map(|i| u32::from(g[x * 3 + i])),
        };
        let eye = self.body.size[0] * EYE;
        // Steps in depth larger than this are edges.
        let step = 9.0 / (eye * eye);
        let pixels = line.as_chunks_mut::<3>().0.iter_mut();
        for (x, pixel) in (columns[0]..columns[1]).zip(pixels) {
            let at = (y - first) * width + x;
            let mut seen = colors[at];
            if !still && x > 0 && y > 0 && x + 1 < width && y + 1 < height {
                let around = [at - 1, at + 1, at - width, at + width];
                let green = |i: usize| colors[i] >> 8 & 255;
                let edge = |&i: &usize| {
                    (depths[i] - depths[at]).abs() > step || green(i).abs_diff(green(at)) > 56
                };
                if around.iter().any(edge) {
                    // Smooth where one thing ends before another, or a dark
                    // side meets the shell.
                    let far = [
                        at - width - 1,
                        at - width + 1,
                        at + width - 1,
                        at + width + 1,
                    ];
                    let sum = |shift: u32| {
                        let get = |i: usize| colors[i] >> shift & 255;
                        let near: u32 = around.iter().map(|&i| get(i)).sum();
                        let far: u32 = far.iter().map(|&i| get(i)).sum();
                        ((get(at) * 4 + near * 2 + far + 8) / 16) << shift
                    };
                    seen = sum(0) | sum(8) | sum(16) | sum(24);
                }
            }
            put(pixel, seen, || ground(x));
        }
    }
}

/// Pictures of the turn are drawn by this many threads.
const TURN_THREADS: usize = 2;
/// Beside the photo.
const NONE: u32 = u32::MAX;

/// Where a picture of the turn lies on the canvas.
struct Place {
    /// Canvas pixels for one of the picture, and its left edge from the middle.
    own: f32,
    first: f32,
    /// The columns of the canvas it lies on.
    columns: [usize; 2],
    middle: [f32; 2],
    /// How far it is moved down, in canvas pixels; half the height of the
    /// canvas of the turn, and the top and height of the picture in it.
    down: f32,
    half: f32,
    top: f32,
    height: usize,
}

impl Place {
    /// The row in the picture for a row of the canvas, in 1/256 pixels.
    #[inline(always)]
    fn row(&self, y: usize) -> i32 {
        let v = (y as f32 + 0.5 - self.middle[1] - self.down) / self.own + self.half;
        ((v - self.top - 0.5) * 256.0) as i32
    }

    fn inside(&self, v: i32) -> bool {
        v >= -256 && v < (self.height as i32) << 8
    }

    /// The rows of a canvas this high that it lies on.
    fn rows(&self, height: usize) -> [usize; 2] {
        let mut inside = (0..height).filter(|&y| self.inside(self.row(y)));
        let first = inside.next();
        let last = inside.next_back().or(first);
        match (first, last) {
            (Some(first), Some(last)) => [first, last + 1],
            _ => [0, 0],
        }
    }
}

/// A picture of the turn on the canvas, with what is the same for each row:
/// for each column of the canvas the column in the photo and how much of the
/// next one, in 1/256.
struct Layer<'a> {
    photo: &'a Photo,
    share: u32,
    across: Vec<(u32, u32)>,
    place: Place,
}

/// Lays a picture of the turn over one row of the body, or over the part of
/// it that starts at the column `left`.
fn lay(layer: &Layer, y: usize, left: usize, colors: &mut [u32]) {
    let Layer {
        photo,
        share,
        place,
        ..
    } = layer;
    let (photo, share) = (*photo, *share);
    let v = place.row(y);
    // The columns where the picture is; beside it there is nothing.
    let [from, to] = place
        .columns
        .map(|x| x.clamp(left, left + colors.len()) - left);
    let (from, to) = if place.inside(v) { (from, to) } else { (0, 0) };
    if share < 256 {
        let (before, rest) = colors.split_at_mut(from);
        let beside = before.iter_mut().chain(&mut rest[to - from..]);
        beside
            .filter(|c| **c != 0)
            .for_each(|c| *c = mix(*c, 0, share));
    }
    if from == to {
        return;
    }
    let across = &layer.across[from + left - place.columns[0]..][..to - from];
    let colors = &mut colors[from..to];
    let width = photo.width;
    let row = (v >= 0)
        .then_some((v >> 8) as usize)
        .filter(|r| r + 1 < photo.height);
    let Some(row) = row else {
        // Above or below the photo: nothing is seen.
        for color in colors {
            *color = if share == 256 {
                0
            } else {
                mix(*color, 0, share)
            };
        }
        return;
    };
    let fy = (v & 255) as u32;
    let top = &photo.pixels[row * width..][..width];
    let low = &photo.pixels[(row + 1) * width..][..width];
    let seen = |(x, fx): (u32, u32)| {
        if x == NONE {
            return 0;
        }
        let x = x as usize;
        let (top, low) = (&top[x..][..2], &low[x..][..2]);
        mix(mix(top[0], top[1], fx), mix(low[0], low[1], fx), fy)
    };
    if share == 256 {
        for (color, &at) in colors.iter_mut().zip(across) {
            *color = seen(at);
        }
    } else {
        for (color, &at) in colors.iter_mut().zip(across) {
            *color = mix(*color, seen(at), share);
        }
    }
}

/// Colors over a part of a row of the ground.
fn compose<T: Copy + Into<u32>>(line: &mut [u8], colors: &[u32], ground: &[T]) {
    let pixels = line.as_chunks_mut::<3>().0.iter_mut().zip(colors);
    for ((pixel, &seen), ground) in pixels.zip(ground.as_chunks::<3>().0) {
        put(pixel, seen, || ground.map(Into::into));
    }
}

/// One pixel of the finished picture: a premultiplied color over the ground.
#[inline(always)]
fn put(pixel: &mut [u8; 3], seen: u32, ground: impl FnOnce() -> [u32; 3]) {
    let through = 255 - (seen >> 24);
    if through == 0 {
        let [r, g, b, _] = seen.to_le_bytes();
        *pixel = [r, g, b];
        return;
    }
    let ground = ground();
    for (i, value) in pixel.iter_mut().enumerate() {
        let own = (seen >> (8 * i)) & 255;
        *value = (own + ground[i] * through / 255).min(255) as u8;
    }
}

/// One premultiplied color over another.
#[inline(always)]
pub fn over(top: u32, low: u32) -> u32 {
    let rest = 255 - (top >> 24);
    if rest == 0 || low == 0 {
        return top;
    }
    let part = |shift: u32| {
        let sum = (top >> shift & 255) + ((low >> shift & 255) * rest + 127) / 255;
        sum.min(255) << shift
    };
    part(0) | part(8) | part(16) | part(24)
}

/// Pulled to its target and slowed on the way.
#[derive(Clone, Copy, Debug, Default)]
pub struct Spring {
    pub now: f32,
    pub target: f32,
    speed: f32,
}

impl Spring {
    pub fn at(now: f32, target: f32) -> Spring {
        Spring {
            now,
            target,
            speed: 0.0,
        }
    }

    /// On its way already, this quick.
    pub fn moving(now: f32, target: f32, speed: f32) -> Spring {
        Spring { now, target, speed }
    }

    pub fn speed(&self) -> f32 {
        self.speed
    }

    pub fn jump(&mut self) {
        *self = Spring::at(self.target, self.target);
    }

    /// One step in time; false once it rests. `rate` is how quick it is, and
    /// `near` what counts as arrived.
    pub fn step(&mut self, seconds: f32, rate: f32, near: f32) -> bool {
        // Small steps, so that a late frame never makes it jump about.
        let parts = (seconds * 250.0).ceil().clamp(1.0, 25.0);
        let part = (seconds / parts).min(0.004);
        for _ in 0..parts as usize {
            let pull = (self.target - self.now) * rate * rate;
            self.speed += (pull - 1.6 * rate * self.speed) * part;
            self.now += self.speed * part;
        }
        if (self.target - self.now).abs() < near && self.speed.abs() < near * rate {
            self.jump();
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack;
    use controla_core::Kind;
    use std::f32::consts::PI;

    const SIZE: [f32; 2] = [1200.0, 922.0];

    fn photo(name: &str, width: u32) -> Photo {
        let path = format!("{}/pictures/builtin/{name}", env!("CARGO_MANIFEST_DIR"));
        let image = slint::Image::load_from_path(path.as_ref()).unwrap();
        let pixels = image.to_rgba8_premultiplied().unwrap();
        let from = [pixels.width(), pixels.height()];
        let to = [width, width * from[1] / from[0]];
        let bytes = pixels.as_bytes();
        Photo::new(&pack::shrink(bytes, from, to), to[0], to[1])
    }

    fn body(width: u32) -> Body {
        body_of(Kind::Elite2, width)
    }

    fn body_of(kind: Kind, width: u32) -> Body {
        let pack = pack::built_in(kind);
        let (front, back) = (&pack.front.image, &pack.back.image);
        Body::new(
            &pack,
            [photo(front, width), photo(back, width)],
            photo(back, 1200),
        )
    }

    fn picture(body: &Body, pose: Pose, name: &str) -> (usize, usize, Vec<u8>) {
        glowing(body, pose, name, [16.0, 90.0, 84.0])
    }

    fn glowing(body: &Body, pose: Pose, name: &str, glow: [f32; 3]) -> (usize, usize, Vec<u8>) {
        let photo = &body.photos[0];
        let [w, h] = [photo.width, photo.height].map(|v| room(v as u32) as usize);
        let canvas = Canvas::new([w, h], [w, h]);
        let pack = pack::built_in(Kind::Elite2);
        let back = pose.back();
        let side = if back { &pack.back } else { &pack.front };
        let cutout = side.parts.get(name);
        let cutout = cutout.map(|p| Cutout::new(p, &body.photos[usize::from(back)], SIZE[0]));
        let mut out = vec![0; w * h * 3];
        let scene = Scene {
            canvas: &canvas,
            body,
            cutout: cutout.as_ref().map(|c| (back, name, c)),
            pose,
            glow,
            turn: Vec::new(),
        };
        scene.draw(&mut out);
        (w, h, out)
    }

    /// From nearby the front comes from a larger photo and looks the same, and
    /// what thumbs move is what changes.
    #[test]
    fn closer_and_with_thumbs_on_it() {
        let mut body = body(600);
        let pose = Pose {
            near: 0.4,
            ..Pose::default()
        };
        let (width, _, small) = picture(&body, pose, "");
        body.closer(&pack::built_in(Kind::Elite2), photo("front.png", 900));
        let (_, _, large) = picture(&body, pose, "");
        let apart = |a: &[u8], b: &[u8]| {
            let sum: u32 = a
                .iter()
                .zip(b)
                .map(|(a, b)| u32::from(a.abs_diff(*b)))
                .sum();
            sum as f32 / a.len() as f32
        };
        assert!(apart(&small, &large) < 4.0, "{}", apart(&small, &large));

        let pushed = Pose {
            sticks: [[-1.0, 0.0], [0.0; 2]],
            held: 1 << SINKS.iter().position(|n| *n == "A").unwrap(),
            ..Pose::default()
        };
        let still = picture(&body, Pose::default(), "").2;
        let moved = picture(&body, pushed, "").2;
        let pack = pack::built_in(Kind::Elite2);
        let height = still.len() / 3 / width;
        let change = |name: &str| {
            let [x, y, w, h] = pack.front.parts[name].bounds();
            let at = |v: f32, all: usize, full: f32| {
                ((v - full / 2.0) / 2.0 + all as f32 / 2.0) as usize
            };
            let (from, to) = (at(x, width, SIZE[0]), at(x + w, width, SIZE[0]));
            let rows = at(y, height, SIZE[1])..at(y + h, height, SIZE[1]);
            let cut = |all: &[u8]| -> Vec<u8> {
                let row = |r: usize| all[(r * width + from) * 3..(r * width + to) * 3].to_vec();
                rows.clone().flat_map(row).collect()
            };
            apart(&cut(&still), &cut(&moved))
        };
        assert!(change("LS") > 3.0 && change("A") > 0.3);
        assert_eq!([change("RS"), change("B")], [0.0; 2]);
        // The cap goes the way the thumb goes, and further down on that side.
        let middle = body
            .pieces
            .iter()
            .find(|p| p.name == "LS")
            .unwrap()
            .middle();
        let at = |pose: &Pose| body.project(pose, false, "LS", 0.0, middle);
        assert!(at(&pushed)[0] < at(&Pose::default())[0] - 8.0);
    }

    /// Straight on, both sides are the photos, whatever shape is below.
    #[test]
    fn at_rest_it_is_the_photo() {
        for kind in [Kind::Elite2, Kind::Standard] {
            at_rest_for(kind);
        }
    }

    fn at_rest_for(kind: Kind) {
        let body = body_of(kind, 600);
        for yaw in [0.0, PI] {
            let pose = Pose {
                yaw,
                ..Pose::default()
            };
            let (w, h, out) = picture(&body, pose, "");
            let photo = &body.photos[usize::from(yaw > 1.0)];
            let (left, top) = ((w - photo.width) / 2, (h - photo.height) / 2);
            let (mut off, mut solid, mut far) = (0_u64, 0_u64, 0_u64);
            let mut map = vec![0_u8; w * h];
            // Nothing of the far half may look out around the photo.
            let bare = |x: usize, y: usize| {
                let (x, y) = (x as i32 - left as i32, y as i32 - top as i32);
                (-2..=2).all(|dy| {
                    (-2..=2).all(|dx| {
                        let (x, y) = (x + dx, y + dy);
                        let inside = (0..photo.width as i32).contains(&x)
                            && (0..photo.height as i32).contains(&y);
                        !inside || photo.pixels[y as usize * photo.width + x as usize] >> 24 == 0
                    })
                })
            };
            let (mut outside, mut peeks) = (0_u64, 0_u64);
            for y in 1..h - 1 {
                for x in 1..w - 1 {
                    if bare(x, y) {
                        // The glow is smooth: a jump is something drawn there.
                        let at = y * w + x;
                        let jump = |to: usize| {
                            (0..3).any(|c| out[at * 3 + c].abs_diff(out[to * 3 + c]) > 10)
                        };
                        outside += 1;
                        let peek = jump(at + 1) || jump(at + w);
                        peeks += u64::from(peek);
                    }
                }
            }
            println!("{kind:?} yaw {yaw:.1}: {peeks} of {outside} outside are not the glow");
            assert!(peeks < 12, "yaw {yaw}: {peeks}");
            for y in 0..photo.height {
                for x in 0..photo.width {
                    let pixel = photo.pixels[y * photo.width + x].to_le_bytes();
                    let at = (y + top) * w + x + left;
                    if pixel[3] == 255 {
                        let worst = (0..3).map(|c| pixel[c].abs_diff(out[at * 3 + c])).max();
                        let worst = worst.unwrap();
                        map[at] = worst;
                        solid += 1;
                        off += u64::from(worst);
                        far += u64::from(worst > 40);
                    }
                }
            }
            let shots = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/shots");
            let mut file = format!("P5\n{w} {h}\n255\n").into_bytes();
            file.extend(map);
            let _ = std::fs::write(format!("{shots}/off-{}.pgm", yaw as u8), file);
            println!(
                "yaw {yaw:.1}: off by {:.2} on average, {far} of {solid} far off",
                off as f32 / solid as f32
            );
            assert!(
                off < solid * 3 && far * 200 < solid,
                "yaw {yaw}: {off} {far} {solid}"
            );
        }
    }

    /// The way the pictures of the turn were drawn before they were laid
    /// together only in their box, kept to compare with.
    mod old {
        use super::*;

        fn columns(scene: &Scene, around: &Around) -> (f32, f32, [usize; 2]) {
            let own = scene.body.photos[0].width as f32 / around.photo * (1.0 + scene.pose.near);
            let first = around.frame.left - around.canvas[0] / 2.0;
            let middle = scene.canvas.width as f32 / 2.0;
            let place = |u: f32| ((u * own + middle).max(0.0) as usize).min(scene.canvas.width);
            let end = first + around.frame.photo.width as f32 + 2.0;
            (own, first, [place(first - 1.0), place(end)])
        }

        fn turned(scene: &Scene, y: usize, around: &Around, left: usize, colors: &mut [u32]) {
            let photo = &around.frame.photo;
            let (own, first, columns) = columns(scene, around);
            let share = (around.share * 256.0) as u32;
            let down = scene.pose.drop * scene.body.photos[0].width as f32 / scene.body.size[0];
            let middle = [scene.canvas.width, scene.canvas.lit].map(|v| v as f32 / 2.0);
            let v = (y as f32 + 0.5 - middle[1] - down) / own + around.canvas[1] / 2.0;
            let v = ((v - around.frame.top - 0.5) * 256.0) as i32;
            let [from, to] = columns.map(|x| x.clamp(left, left + colors.len()) - left);
            let inside = v >= -256 && v < (photo.height as i32) << 8;
            let (from, to) = if inside { (from, to) } else { (0, 0) };
            if share < 256 {
                let (before, rest) = colors.split_at_mut(from);
                let beside = before.iter_mut().chain(&mut rest[to - from..]);
                beside
                    .filter(|c| **c != 0)
                    .for_each(|c| *c = mix(*c, 0, share));
            }
            for (x, color) in (left + from..).zip(&mut colors[from..to]) {
                let u = (x as f32 + 0.5 - middle[0]) / own - first;
                let u = ((u - 0.5) * 256.0) as i32;
                let seen = if u < -256 { 0 } else { photo.at(u, v) };
                *color = if share == 256 {
                    seen
                } else {
                    mix(*color, seen, share)
                };
            }
        }

        fn ground<'a>(scene: &'a Scene, y: usize) -> impl Fn(usize) -> [u32; 3] + 'a {
            let width = scene.canvas.width;
            let lamp = scene.glow.map(|c| (c * 16.0) as u32);
            let ground = GROUND.map(|c| u32::from(c) * 4080);
            let glow = &scene.canvas.glow[y * width..][..width];
            move |x| {
                let noise = DITHER[y % 4 * 4 + x % 4] * 255;
                let glow = u32::from(glow[x]);
                std::array::from_fn(|i| (ground[i] + lamp[i] * glow + noise) / 4080)
            }
        }

        /// The whole canvas, the pictures of the turn on the ground.
        pub fn pictures(scene: &Scene) -> Vec<u8> {
            let Canvas { width, height, .. } = *scene.canvas;
            let mut out = vec![0; width * height * 3];
            let columns = scene.turn.iter().map(|a| columns(scene, a).2);
            let [from, to] = columns.fold([width, 0], |a, b| [a[0].min(b[0]), a[1].max(b[1])]);
            let to = to.max(from);
            let mut colors = vec![0_u32; to - from];
            for (y, line) in out.chunks_mut(width * 3).enumerate() {
                colors.fill(0);
                for around in &scene.turn {
                    turned(scene, y, around, from, &mut colors);
                }
                let ground = ground(scene, y);
                for (x, pixel) in line.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                    let seen = x.checked_sub(from).and_then(|x| colors.get(x));
                    put(pixel, seen.map_or(0, |c| *c), || ground(x));
                }
            }
            out
        }
    }

    /// The pictures of the turn drawn the new way, whole, in parts, by any
    /// number of threads, give the very bytes of the old way; for both kinds,
    /// at several angles, zooms, glows, places and blends.
    #[test]
    fn pictures_of_the_turn_are_drawn_as_before() {
        let own = [made(40.0, 30.0, 301, 207, 1), made(33.0, 51.0, 355, 190, 2)];
        // A light so bright that the ground goes beyond 255, and none.
        let glows = [[14.0, 52.0, 74.0], [400.0, 30.0, 255.0], [0.0; 3]];
        let [mut checked, mut shown] = [0; 2];
        for kind in [Kind::Elite2, Kind::Standard] {
            let mut turn = crate::turn::Turn::built_in(kind).unwrap();
            let count = turn.count();
            let real: Vec<_> = [0, 37, count / 4 + 3, count / 2 + 11, count - 5]
                .into_iter()
                .map(|i| loop {
                    if let Some(frame) = turn.whole(i, true) {
                        break frame;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                })
                .collect();
            for width in [301, 703] {
                let body = body_of(kind, width);
                let photo = &body.photos[0];
                let lit = [photo.width, photo.height].map(|p| room(p as u32) as usize);
                let canvas = Canvas::new([lit[0] + 6, lit[1] + 31], lit);
                for (k, (near, drop)) in [(0.0, 0.0), (0.13, 21.0), (-0.1, -400.0)]
                    .iter()
                    .enumerate()
                {
                    let pose = Pose {
                        near: *near,
                        drop: *drop,
                        ..Pose::default()
                    };
                    let shot = |f: usize, share| Around {
                        frame: &real[f],
                        share,
                        canvas: turn.canvas,
                        photo: turn.photo,
                    };
                    let made_up = |f: usize, share| Around {
                        frame: &own[f],
                        share,
                        canvas: [420.0, 330.0],
                        photo: 400.0,
                    };
                    let sets = [
                        vec![shot(k, 1.0)],
                        vec![shot(k + 1, 1.0), shot(k + 2, 0.45)],
                        vec![shot(4, 0.3), shot(k, 1.0)],
                        vec![made_up(0, 1.0), made_up(1, 0.6)],
                        vec![shot(k + 2, 0.7)],
                        Vec::new(),
                    ];
                    for (set, turn_of) in sets.into_iter().enumerate() {
                        for glow in glows {
                            let scene = Scene {
                                canvas: &canvas,
                                body: &body,
                                cutout: None,
                                pose,
                                glow,
                                turn: turn_of.clone(),
                            };
                            let before = old::pictures(&scene);
                            let what = format!("{kind:?} {width} pose {k} set {set} {glow:?}");
                            let mut all = vec![7; before.len()];
                            if scene.whole() {
                                scene.draw(&mut all);
                            } else {
                                scene.general(&mut all, &[], true);
                            }
                            assert!(all == before, "{what}");
                            if !scene.whole() {
                                continue;
                            }
                            let [w, h] = [canvas.width, canvas.height];
                            for threads in [1, 2, 3, 8] {
                                let at = [w / 5, h / 7, w - w / 5 - 3, h / 2 + 5];
                                let mut part = vec![9; at[2] * at[3] * 3];
                                scene.part_by(at, &mut part, threads);
                                let rows = before.chunks(w * 3).skip(at[1]).take(at[3]);
                                let cut = rows.flat_map(|r| &r[at[0] * 3..(at[0] + at[2]) * 3]);
                                assert!(cut.copied().eq(part.iter().copied()), "{what} {threads}");
                            }
                            // Beside the box it covers there is only the ground.
                            let bounds = |a: &Around| {
                                let p = &a.frame.photo;
                                [a.frame.left, a.frame.top, p.width as f32, p.height as f32]
                            };
                            let mut ground = vec![0; before.len()];
                            scene.ground_into(&mut ground);
                            shown += usize::from(ground != before);
                            for a in &scene.turn {
                                let [x, y, bw, bh] =
                                    scene.covers(bounds(a), a.canvas, a.photo, [pose.drop; 2]);
                                for (row, (old, ground)) in
                                    before.chunks(w * 3).zip(ground.chunks(w * 3)).enumerate()
                                {
                                    if row < y || row >= y + bh {
                                        assert!(
                                            scene.turn.len() > 1 || old == ground,
                                            "{what} {row}"
                                        );
                                    } else if scene.turn.len() == 1 {
                                        assert_eq!(old[..x * 3], ground[..x * 3], "{what}");
                                        let end = (x + bw) * 3;
                                        assert_eq!(old[end..], ground[end..], "{what}");
                                    }
                                }
                            }
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert!(checked > 50 && shown > 50, "{checked} {shown}");
    }

    /// While it floats, all of it stays on the canvas, at both ends of the
    /// float: in the largest zoom and in the smallest window with the stage,
    /// also on a page that has it lower.
    #[test]
    fn the_float_is_never_cut_off() {
        // The smallest: a window 740 wide and the stage 200 high.
        for zoom in [200.0 / 922.0, 0.95 * 390.0 / 1200.0, 0.8] {
            for kind in [Kind::Elite2, Kind::Standard] {
                let pack = pack::built_in(kind);
                let pixels = pack.front.size.map(|s| (s as f32 * zoom).round() as u32);
                let body = body_of(kind, pixels[0]);
                let lit = pixels.map(|p| room(p) as usize);
                let canvas = Canvas::new(lit, lit);
                let turn = crate::turn::Turn::built_in(kind).unwrap();
                let scene = Scene {
                    canvas: &canvas,
                    body: &body,
                    cutout: None,
                    pose: Pose::default(),
                    glow: [0.0; 3],
                    turn: Vec::new(),
                };
                for base in [0.0, 20.0] {
                    let float = crate::idle::FLOAT;
                    let downs = [base - float, base + float];
                    let [_, y, _, h] = scene.covers(turn.bounds, turn.canvas, turn.photo, downs);
                    assert!(
                        y > 0 && y + h < lit[1],
                        "{kind:?} {zoom} {base}: {y} {h} {lit:?}"
                    );
                }
            }
        }
    }

    /// A made-up picture of the turn: every pixel differs, so that a shift of
    /// one or a rounding changes the bytes. Solid, partly seen and empty.
    fn made(left: f32, top: f32, width: usize, height: usize, seed: u32) -> Frame {
        let pixel = |i: usize| {
            let v = (i as u32 ^ seed).wrapping_mul(0x9e37_79b1);
            let alpha = match v >> 29 {
                0 => 0,
                1 => v >> 8 & 255,
                _ => 255,
            };
            let color = |shift: u32| ((v >> shift & 255) * alpha / 255) << shift;
            alpha << 24 | color(0) | color(8) | color(16)
        };
        Frame {
            left,
            top,
            photo: Photo {
                width,
                height,
                pixels: (0..width * height).map(pixel).collect(),
            },
        }
    }

    /// Where one whole picture of the turn covers everything, the short way
    /// gives the very bytes of the general one.
    #[test]
    fn a_whole_picture_is_drawn_the_same_the_short_way() {
        let body = body(400);
        let own = [
            made(40.0, 30.0, 301, 207, 1),
            made(33.0, 51.0, 355, 190, 2),
            made(0.0, 0.0, 420, 330, 3),
        ];
        let turn = crate::turn::Turn::built_in(Kind::Elite2).unwrap();
        let real = |yaw: f32| {
            let mut t = crate::turn::Turn::built_in(Kind::Elite2).unwrap();
            t.look(yaw, yaw, true).remove(0).0
        };
        let real = [real(0.7), real(1.6), real(4.0)];
        // The size of the canvas and of its lit part.
        let sizes = [
            ([512, 394], [512, 394]),
            ([701, 397], [430, 330]),
            ([233, 181], [233, 160]),
            ([900, 5], [300, 4]),
        ];
        // How near and how far down.
        let poses = [(0.0, 0.0), (0.11, 14.0), (0.9, -60.0), (-0.2, 900.0)];
        let mut seen = 0;
        for (size, lit) in sizes {
            let canvas = Canvas::new(size, lit);
            for (near, drop) in poses {
                let pose = Pose {
                    near,
                    drop,
                    yaw: 1.1,
                    pitch: 0.1,
                    ..Pose::default()
                };
                let made_up =
                    |f: usize| -> (&Frame, [f32; 2], f32) { (&own[f], [420.0, 330.0], 400.0) };
                let shot =
                    |f: usize| -> (&Frame, [f32; 2], f32) { (&real[f], turn.canvas, turn.photo) };
                let layers = [
                    vec![(made_up(0), 1.0)],
                    vec![(made_up(2), 1.0)],
                    vec![(made_up(0), 1.0), (made_up(1), 0.3)],
                    vec![(made_up(0), 1.0), (made_up(1), 0.999)],
                    vec![(made_up(1), 0.6), (made_up(0), 1.0)],
                    vec![(made_up(0), 1.0), (made_up(1), 1.0)],
                    vec![(shot(0), 1.0)],
                    vec![(shot(1), 1.0), (shot(2), 0.45)],
                ];
                for (i, layers) in layers.into_iter().enumerate() {
                    let around = |((frame, canvas, photo), share)| Around {
                        frame,
                        share,
                        canvas,
                        photo,
                    };
                    let scene = Scene {
                        canvas: &canvas,
                        body: &body,
                        cutout: None,
                        pose,
                        glow: [16.0, 90.0, 84.0],
                        turn: layers.into_iter().map(around).collect(),
                    };
                    let mut short = vec![1; size[0] * size[1] * 3];
                    let mut long = vec![2; short.len()];
                    scene.draw(&mut short);
                    scene.general(&mut long, &[], true);
                    let wrong = short.iter().zip(&long).filter(|(a, b)| a != b).count();
                    assert_eq!(wrong, 0, "{size:?} near {near} drop {drop} layers {i}");
                    seen += usize::from(short.chunks(3).any(|p| p[0] > 140));
                }
            }
        }
        assert!(seen > 40, "{seen}");
    }

    fn poses() -> Vec<Pose> {
        let mut all = Vec::new();
        for yaw in [0.0, 0.2, -0.2, PI, PI + 0.2, PI - 0.2] {
            for pitch in [-0.13, 0.0, 0.13] {
                let (drop, lift) = (12.0, LIFT);
                all.push(Pose {
                    yaw,
                    pitch,
                    drop,
                    lift,
                    ..Pose::default()
                });
            }
        }
        all
    }

    /// Every part is found where it is drawn, however the body is held.
    #[test]
    fn a_click_finds_the_part_it_is_drawn_on() {
        let pack = pack::built_in(Kind::Elite2);
        let body = body(400);
        for pose in poses() {
            let back = pose.back();
            let side = if back { &pack.back } else { &pack.front };
            for (name, part) in &side.parts {
                let (left, right, y) = part.edges(0.5);
                let middle = [(left + right) / 2.0, y];
                if side.hit(middle[0], middle[1]) != Some(name) {
                    continue; // it is bent around its middle, or another lies over it
                }
                let seen = body.project(&pose, back, name, 0.0, middle);
                let view = pose.view(SIZE[0]);
                let found = view.back_to(SIZE, back, body.height(back, name), seen);
                let off = (found[0] - middle[0]).hypot(found[1] - middle[1]);
                assert!(off < 0.3, "{pose:?} {name}: {found:?} {middle:?}");
                // A high one may stand in front of a smaller one.
                let hit = body.hit(&pose, side, back, seen);
                assert!(hit.is_some(), "{pose:?} {name}");
                if body.pieces.iter().any(|p| p.name == *name) {
                    assert_eq!(hit, Some(name.as_str()), "{pose:?}");
                }
            }
        }
    }

    /// The marks are put where the drawing has the parts: a white cap on a
    /// black body is seen where `project` says.
    #[test]
    fn the_picture_and_the_marks_agree() {
        let pack = pack::built_in(Kind::Elite2);
        for (back, name) in [(false, "RS"), (false, "A"), (true, "P2")] {
            let side = if back { &pack.back } else { &pack.front };
            let part = &side.parts[name];
            let [x, y, w, h] = part.bounds();
            let mut photos = [photo("front.png", 600), photo("back.png", 600)];
            for photo in &mut photos {
                photo.pixels.iter_mut().for_each(|p| *p &= 0xff000000);
            }
            let area = &mut photos[usize::from(back)];
            let spots = (0..area.pixels.len()).map(|i| (i % 600, i / 600));
            let mut middle = ([0.0_f32; 2], 0.0_f32);
            for (px, py) in spots.collect::<Vec<_>>() {
                let at = [px as f32 * 2.0 + 1.0, py as f32 * 2.0 + 1.0];
                let near =
                    (at[0] - x - w / 2.0).abs() < w / 2.0 && (at[1] - y - h / 2.0).abs() < h / 2.0;
                if near && part.contains(at[0], at[1]) {
                    area.pixels[py * 600 + px] = 0xffffffff;
                    middle = ([middle.0[0] + at[0], middle.0[1] + at[1]], middle.1 + 1.0);
                }
            }
            let middle = middle.0.map(|m| m / middle.1);
            let fine = photos[1].copy();
            let mut body = Body::new(&pack, photos, fine);
            // Only the part itself, not the photo below it.
            for base in body.bases.iter_mut().chain([&mut body.fine]) {
                base.pixels.iter_mut().for_each(|p| *p &= 0xff000000);
            }
            for pose in poses().into_iter().filter(|p| p.back() == back) {
                let (w, h, out) = picture(&body, pose, name);
                let (mut sum, mut count) = ([0.0; 2], 0.0);
                for (i, p) in out.as_chunks::<3>().0.iter().enumerate() {
                    if p[0] > 150 {
                        sum = [sum[0] + (i % w) as f32 + 0.5, sum[1] + (i / w) as f32 + 0.5];
                        count += 1.0;
                    }
                }
                let seen = [
                    (sum[0] / count - w as f32 / 2.0) * 2.0 + SIZE[0] / 2.0,
                    (sum[1] / count - h as f32 / 2.0) * 2.0 + SIZE[1] / 2.0,
                ];
                let said = body.project(&pose, back, name, pose.lift, middle);
                let off = (seen[0] - said[0]).hypot(seen[1] - said[1]);
                assert!(off < 6.0, "{name} {pose:?}: {seen:?} {said:?}");
            }
        }
    }

    #[test]
    fn the_canvas_ends_in_the_color_of_the_window() {
        let body = body(300);
        for yaw in [0.0_f32, 0.8, 1.6, PI] {
            let (w, h, out) = picture(
                &body,
                Pose {
                    yaw,
                    ..Pose::default()
                },
                "",
            );
            for (i, p) in out.as_chunks::<3>().0.iter().enumerate() {
                let (x, y) = (i % w, i / w);
                if x == 0 || y == 0 || x == w - 1 || y == h - 1 {
                    assert_eq!(*p, GROUND, "{yaw}: {x} {y}");
                }
            }
        }
    }

    #[test]
    fn springs_come_to_rest() {
        for seconds in [0.001, 0.016, 0.5] {
            let mut spring = Spring::at(0.0, 1.0);
            let mut steps = 0;
            while spring.step(seconds, 11.0, 0.001) {
                steps += 1;
                assert!(steps < 3000 && spring.now < 1.2, "{seconds}: {spring:?}");
            }
            assert_eq!(spring.now, 1.0);
        }
    }

    /// CPU time of the whole process, all its threads, in ms.
    fn process_ms() -> f64 {
        let mut time = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `time` is a valid place for the answer, and nothing else is
        // touched.
        let done = unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut time) };
        assert_eq!(done, 0);
        time.tv_sec as f64 * 1e3 + time.tv_nsec as f64 / 1e6
    }

    /// Mean and slowest.
    fn spread(times: &[f64]) -> (f64, f64) {
        let mean = times.iter().sum::<f64>() / times.len().max(1) as f64;
        (mean, times.iter().copied().fold(0.0, f64::max))
    }

    /// 200 pictures of the turn one after the other, as it turns by itself: the
    /// CPU time of the process for each, split into unpacking and drawing.
    /// Run it alone, nothing else measures then:
    /// `cargo test --release -p controla-app speed_of_turning -- --ignored --nocapture`
    #[test]
    #[ignore = "measures"]
    fn speed_of_turning() {
        // In a window of 1180 x 860 the stage is 740 wide: a zoom of 0.95 *
        // 740 / 1200. The largest zoom is 0.8.
        let zooms = [0.95 * 740.0 / 1200.0, 0.8];
        // As the app does it: the ground is kept, the box of the turn drawn.
        println!("kind      zoom  canvas     box        threads  unpack cpu  draw cpu (max)  draw wall (95%, max)");
        for kind in [Kind::Elite2, Kind::Standard] {
            let pack = pack::built_in(kind);
            for zoom in zooms {
                let pixels = pack.front.size.map(|s| (s as f32 * zoom).round() as u32);
                let body = body_of(kind, pixels[0]);
                let lit = pixels.map(|p| room(p) as usize);
                let canvas = Canvas::new(lit, lit);
                let mut turn = crate::turn::Turn::built_in(kind).unwrap();
                let mut out = Vec::new();
                let counts = [1, 2, 4, 8];
                let mut unpack = Vec::new();
                let mut times = counts.map(|_| (Vec::new(), Vec::new()));
                let mut at = [0; 4];
                let mut glowing = (Vec::new(), Vec::new());
                let mut whole = vec![0; lit[0] * lit[1] * 3];
                for i in 0..200 {
                    let before = process_ms();
                    let frame = loop {
                        if let Some(frame) = turn.whole(i, true) {
                            break frame;
                        }
                        std::thread::sleep(std::time::Duration::from_micros(200));
                    };
                    // Those unpacked ahead count for this one, too.
                    while turn.unpacking() {
                        std::thread::sleep(std::time::Duration::from_micros(200));
                    }
                    unpack.push(process_ms() - before);
                    let scene = Scene {
                        canvas: &canvas,
                        body: &body,
                        cutout: None,
                        pose: Pose {
                            yaw: i as f32 / turn.count() as f32 * 2.0 * PI,
                            ..Pose::default()
                        },
                        glow: [14.0, 52.0, 74.0],
                        turn: vec![Around {
                            frame: &frame,
                            share: 1.0,
                            canvas: turn.canvas,
                            photo: turn.photo,
                        }],
                    };
                    at = scene.covers(turn.bounds, turn.canvas, turn.photo, [0.0; 2]);
                    out.resize(at[2] * at[3] * 3, 0);
                    // In another order each time: the first finds the picture
                    // less in the cache.
                    for k in 0..counts.len() {
                        let k = (k + i) % counts.len();
                        let (threads, (cpu, wall)) = (&counts[k], &mut times[k]);
                        let (start, clock) = (process_ms(), std::time::Instant::now());
                        scene.part_by(at, &mut out, *threads);
                        wall.push(clock.elapsed().as_secs_f64() * 1e3);
                        // A thread's time counts once it has quite ended.
                        std::thread::sleep(std::time::Duration::from_micros(300));
                        cpu.push(process_ms() - start);
                        std::hint::black_box(&out);
                    }
                    let scene = Scene {
                        glow: [14.0 + (i % 50) as f32 * 0.2, 52.0, 74.0],
                        ..scene
                    };
                    let (start, clock) = (process_ms(), std::time::Instant::now());
                    scene.ground_into(&mut whole);
                    scene.part(at, &mut out);
                    glowing.1.push(clock.elapsed().as_secs_f64() * 1e3);
                    std::thread::sleep(std::time::Duration::from_micros(300));
                    glowing.0.push(process_ms() - start);
                    std::hint::black_box((&out, &whole));
                }
                // While the glow changes, the ground is made again for each
                // picture and given to the window whole.
                let (cpu, wall) = &glowing;
                let (cpu, mut wall) = (spread(cpu), wall.clone());
                wall.sort_by(f64::total_cmp);
                println!(
                    "{:<9} {zoom:.2}  glow changes, {TURN_THREADS} threads: cpu {:.2} ({:.2}), wall {:.2} ({:.2}, {:.2})",
                    format!("{kind:?}"),
                    cpu.0,
                    cpu.1,
                    spread(&wall).0,
                    wall[wall.len() * 95 / 100],
                    wall[wall.len() - 1],
                );
                for (threads, (cpu, wall)) in counts.iter().zip(&mut times) {
                    let (cpu, mut wall) = (spread(cpu), wall.clone());
                    wall.sort_by(f64::total_cmp);
                    println!(
                        "{:<9} {zoom:.2}  {:>4}x{:<4}  {:>4}x{:<4}  {threads}        {:>6.2}      {:>5.2} ({:>5.2})   {:>5.2} ({:>5.2}, {:>5.2})",
                        format!("{kind:?}"),
                        lit[0],
                        lit[1],
                        at[2],
                        at[3],
                        spread(&unpack).0,
                        cpu.0,
                        cpu.1,
                        spread(&wall).0,
                        wall[wall.len() * 95 / 100],
                        wall[wall.len() - 1],
                    );
                }
            }
        }
    }

    /// The boxes of the thumbs, drawn alone and laid on the picture of
    /// before, give the same bytes as the whole picture.
    #[test]
    fn thumbs_alone_give_the_whole_picture() {
        let body = body(703);
        let photo = &body.photos[0];
        let [w, h] = [photo.width, photo.height].map(|v| room(v as u32) as usize);
        let canvas = Canvas::new([w, h], [w, h]);
        let scene = |sticks| Scene {
            canvas: &canvas,
            body: &body,
            cutout: None,
            pose: Pose {
                sticks,
                ..Pose::default()
            },
            glow: [16.0, 90.0, 84.0],
            turn: Vec::new(),
        };
        let mut before = vec![0; w * h * 3];
        scene([[0.0; 2]; 2]).draw(&mut before);
        let boxes = [0, 1].map(|stick| scene([[0.0; 2]; 2]).stick_box(stick).unwrap());
        for sticks in [
            [[0.7, -0.7], [-1.0, 0.2]],
            [[0.0, 1.0], [0.05, 0.0]],
            [[-0.3, -0.9], [1.0, 1.0]],
        ] {
            let now = scene(sticks);
            let mut whole = vec![0; w * h * 3];
            now.draw(&mut whole);
            assert_ne!(whole, before);
            let mut laid = before.clone();
            let mut parts = boxes.map(|[_, _, bw, bh]| vec![0; bw * bh * 3]);
            let both = boxes.into_iter().zip(parts.iter_mut());
            now.draw_boxes(both.map(|(at, part)| (at, &mut part[..])).collect());
            for (stick, [x, y, bw, bh]) in boxes.into_iter().enumerate() {
                // The same box wherever the stick is.
                assert_eq!(now.stick_box(stick), Some([x, y, bw, bh]));
                assert!(bw * bh * 10 < w * h, "{bw}x{bh}");
                let part = &parts[stick];
                for row in 0..bh {
                    let at = ((y + row) * w + x) * 3;
                    laid[at..at + bw * 3].copy_from_slice(&part[row * bw * 3..][..bw * 3]);
                }
            }
            assert!(laid == whole, "{sticks:?}");
        }
    }

    /// `cargo test --release -p controla-app speed_of_the_stage -- --ignored --nocapture`
    #[test]
    #[ignore = "measures"]
    fn speed_of_the_stage() {
        for width in [703, 727, 1200] {
            let start = std::time::Instant::now();
            let photos = [photo("front.png", width), photo("back.png", width)];
            let loaded = start.elapsed();
            let fine = photos[1].copy();
            let pack = pack::built_in(Kind::Elite2);
            let body = Body::new(&pack, photos, fine);
            let built = start.elapsed() - loaded;
            let mut times: Vec<f64> = (0..200)
                .map(|i| {
                    let yaw = i as f32 / 200.0 * PI;
                    let start = std::time::Instant::now();
                    let canvas = &picture(
                        &body,
                        Pose {
                            yaw,
                            lift: LIFT,
                            ..Pose::default()
                        },
                        "",
                    );
                    std::hint::black_box(canvas);
                    start.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            times.sort_by(f64::total_cmp);
            println!("photo {width}: body built in {built:.1?}; with a new canvas median {:.1} ms, slowest {:.1} ms", times[100], times[199]);
        }
    }

    /// `POSES="name yaw pitch red green blue,..."` in degrees, for mockups.
    #[test]
    #[ignore = "writes pictures"]
    fn poses_for_mockups() {
        let body = body(1200);
        for line in std::env::var("POSES").unwrap_or_default().split(',') {
            let mut words = line.split_whitespace();
            let Some(name) = words.next() else { continue };
            let mut number = || words.next().unwrap().parse::<f32>().unwrap();
            let [yaw, pitch] = [number(), number()].map(f32::to_radians);
            let glow = [number(), number(), number()];
            let pose = Pose {
                yaw,
                pitch,
                ..Pose::default()
            };
            let (w, h, out) = glowing(&body, pose, "", glow);
            let mut file = format!("P6\n{w} {h}\n255\n").into_bytes();
            file.extend(out);
            let shots = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/shots");
            std::fs::write(format!("{shots}/pose-{name}.ppm"), file).unwrap();
        }
    }

    /// Single angles at full size.
    #[test]
    #[ignore = "writes pictures"]
    fn sheet_of_large_ones() {
        let body = body(1100);
        for (yaw, pitch, name) in [
            (45.0_f32, 0.0, ""),
            (30.0, 0.0, ""),
            (60.0, 0.0, ""),
            (120.0, 0.0, ""),
            (75.0, 0.0, ""),
            (140.0, 0.0, ""),
            (12.0, 7.0, "RS"),
            (190.0, -7.0, "P2"),
            (12.0, 7.0, "LB"),
        ] {
            let lift = if name.is_empty() { 0.0 } else { LIFT };
            let pose = Pose {
                yaw: yaw.to_radians(),
                pitch: f32::to_radians(pitch),
                drop: 0.0,
                lift,
                ..Pose::default()
            };
            let (w, h, out) = picture(&body, pose, name);
            let mut file = format!("P6\n{w} {h}\n255\n").into_bytes();
            file.extend(out);
            let shots = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/shots");
            std::fs::write(format!("{shots}/big-{yaw}{name}.ppm"), file).unwrap();
        }
    }

    /// Many angles on one sheet, to look at.
    #[test]
    #[ignore = "writes pictures"]
    fn sheet_of_angles() {
        let body = body(560);
        let mut rows = Vec::new();
        let angles = [
            [0.0_f32, 12.0, 25.0, 45.0],
            [60.0, 75.0, 90.0, 105.0],
            [120.0, 140.0, 160.0, 180.0],
            [-25.0, -45.0, 200.0, 225.0],
        ];
        let (mut wide, mut high) = (0, 0);
        for row in angles {
            let pictures = row.map(|yaw| {
                let pose = Pose {
                    yaw: yaw.to_radians(),
                    ..Pose::default()
                };
                picture(&body, pose, "")
            });
            (wide, high) = (pictures[0].0 * 4, high + pictures[0].1);
            for y in 0..pictures[0].1 {
                for (w, _, p) in &pictures {
                    rows.extend_from_slice(&p[y * w * 3..(y + 1) * w * 3]);
                }
            }
        }
        let mut file = format!("P6\n{wide} {high}\n255\n").into_bytes();
        file.extend(rows);
        let shots = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/shots");
        std::fs::create_dir_all(shots).unwrap();
        std::fs::write(format!("{shots}/angles.ppm"), file).unwrap();
    }
}
