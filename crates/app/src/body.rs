//! The shape of the controller: a closed body with the front photo on one
//! side and the back photo on the other. The depths were taken from photos
//! of a controller at an angle. Lengths are picture pixels, measured from the
//! middle of the picture; `z` grows toward the one who looks at the front.

use crate::pack::{Pack, Part, Side};
use crate::stage::{mix, over, Cutout, Photo, Pose, SINKS};
use std::collections::HashMap;

/// Columns of the net that is laid over each photo.
const COLUMNS: usize = 150;
/// Points around the rim where the two halves meet, for each of its pieces.
const RIM: usize = 40;
/// It turns around the middle of its thickness, which is behind the rim.
pub const PIVOT: f32 = -70.0;

pub type Point = [f32; 3];

/// One place on the net.
pub struct Knot {
    pub at: [f32; 2],
    /// Where the photo is surely solid, for all views but the one straight on.
    pub inner: [f32; 2],
    pub z: f32,
    pub normal: Point,
    /// The color around it, without any detail.
    pub soft: Point,
    /// The way to the rim of the other half. The two photos were taken from
    /// different places, so their outlines are not the same.
    pub shift: [f32; 2],
    /// On the photo or at its outline.
    pub used: bool,
}

pub struct Net {
    pub columns: usize,
    pub rows: usize,
    pub cell: f32,
    pub knots: Vec<Knot>,
}

/// Something that stands out of a photo.
pub struct Piece {
    pub back: bool,
    pub name: String,
    pub outline: Vec<[f32; 2]>,
    pub top: f32,
    /// How deep its edge goes.
    pub edge: f32,
    /// Sticks have a cap on a thinner stem.
    pub stem: Option<f32>,
    pub cutout: Cutout,
}

pub struct Body {
    pub size: [f32; 2],
    pub nets: [Net; 2],
    /// Points on the front and on the back, going around.
    pub rim: Vec<[(Point, [f32; 2], Point); 2]>,
    pub pieces: Vec<Piece>,
    /// Front and back at the size on screen, dark where a piece stands.
    pub photos: [Photo; 2],
    pub bases: [Photo; 2],
    /// The back in full size, for where it is drawn out by a tilt.
    pub fine: Photo,
    /// The front, larger than on screen, for when it comes closer.
    pub close: Option<Close>,
    heights: HashMap<(bool, String), f32>,
    /// The left and the right trigger in `bases` and in `fine`.
    slides: Vec<Slide>,
    /// How far they are pulled in the photos now.
    pulled: [f32; 2],
    /// Points of the rim that belong to a trigger.
    pub loose: Vec<bool>,
}

/// A trigger in a photo: it slides down behind the shell.
struct Slide {
    right: bool,
    fine: bool,
    shape: Cutout,
    behind: Cutout,
    /// The pixels of the photo around it, as taken.
    before: Vec<u32>,
}

/// How far a trigger moves, in picture pixels.
const TRAVEL: f32 = 36.0;

impl Slide {
    /// Puts the trigger `pull`, 0 to 1, down into the photo.
    fn paint(&self, photo: &mut Photo, wide: f32, pull: f32) {
        let scale = photo.width as f32 / wide;
        let way = TRAVEL * pull * scale;
        let [left, top, width, height] = self.shape.area;
        let (rows, share) = (way as usize, (way.fract() * 256.0) as u32);
        // Only the trigger, as it was.
        let own = |x: usize, y: Option<usize>| {
            let Some(y) = y else { return 0 };
            let i = y * width + x;
            mix(0, self.before[i], full(u32::from(self.shape.shape[i])))
        };
        let near = (9.0 * scale).max(1.0) as usize;
        for y in 0..height {
            for x in 0..width {
                let i = y * width + x;
                let inside = u32::from(self.shape.shape[i]);
                if inside == 0 {
                    continue;
                }
                let seen = |y: usize| {
                    let at = |v: usize| (v as i32) << 8;
                    self.behind.at(&self.behind.shape, at(left + x), at(y))
                };
                // Black plastic, a little lighter along its upper edge.
                let light = if seen((top + y).saturating_sub(near / 2)) < 128 {
                    0xff3c3937
                } else {
                    0xff1b1816
                };
                let dark = mix(0, light, full(seen(top + y)));
                let moved = mix(
                    own(x, y.checked_sub(rows)),
                    own(x, y.checked_sub(rows + 1)),
                    share,
                );
                // It goes into the shell: darker toward the rim.
                let below = (1..=near).map(|k| (y + k).min(height - 1) * width + x);
                let open: u32 = below.map(|i| u32::from(self.shape.shape[i])).sum();
                let deep = (255 - open / near as u32) as f32 * (pull * 4.0).min(1.0) * 0.6;
                let moved = mix(moved, moved & 0xff000000, deep as u32);
                let to = &mut photo.pixels[(top + y) * photo.width + left + x];
                *to = mix(self.before[i], over(moved, dark), full(inside));
            }
        }
    }
}

/// 0 to 255 as 0 to 256.
fn full(share: u32) -> u32 {
    share + (share >> 7)
}

pub struct Close {
    pub photo: Photo,
    /// Dark where a stick stands.
    pub base: Photo,
    /// In the order of the pieces.
    pub cutouts: Vec<Cutout>,
}

impl Piece {
    pub fn middle(&self) -> [f32; 2] {
        let count = self.outline.len() as f32;
        [0, 1].map(|c| self.outline.iter().map(|p| p[c]).sum::<f32>() / count)
    }
}

/// How a piece is moved by a thumb: down, and a stick around its foot.
#[derive(Default)]
pub struct Moves {
    down: f32,
    foot: Point,
    /// The way it leans, and the sine and the cosine of how far.
    lean: Option<([f32; 2], f32, f32)>,
}

/// How far a stick leans at most, in radians.
const LEAN: f32 = 0.33;

impl Moves {
    /// Turns a direction.
    pub fn way(&self, [x, y, z]: Point) -> Point {
        let Some(([dx, dy], sin, cos)) = self.lean else {
            return [x, y, z];
        };
        let along = x * dx + y * dy;
        let new = along * cos + z * sin;
        [
            x + (new - along) * dx,
            y + (new - along) * dy,
            z * cos - along * sin,
        ]
    }

    pub fn point(&self, [x, y, z]: Point) -> Point {
        let [fx, fy, fz] = self.foot;
        let [x, y, z] = self.way([x - fx, y - fy, z - fz]);
        [x + fx, y + fy, z + fz - self.down]
    }
}

/// How far a part stands out and how thick its edge is.
fn raise(name: &str) -> Option<(f32, f32)> {
    Some(match name {
        "LS" | "RS" => (92.0, 30.0),
        "A" | "B" | "X" | "Y" => (15.0, 15.0),
        "View" | "Menu" => (7.0, 7.0),
        "P1" | "P3" => (26.0, 14.0),
        "P2" | "P4" => (34.0, 14.0),
        _ => return None,
    })
}

impl Body {
    pub fn new(pack: &Pack, photos: [Photo; 2], fine: Photo) -> Body {
        let behind = &pack.back;
        let size = pack.front.size.map(|s| s as f32);
        let mut nets = std::thread::scope(|threads| {
            let other = threads.spawn(|| Net::new(&fine, size, true));
            let front = Net::new(&photos[0], size, false);
            [front, other.join().expect("the net of the back")]
        });
        let rim = join(&mut nets, &photos, &fine, size);
        let mut heights = HashMap::new();
        let mut pieces = Vec::new();
        let mut bases = photos.each_ref().map(Photo::copy);
        for (back, side) in [(false, &pack.front), (true, behind)] {
            let i = usize::from(back);
            for (name, part) in &side.parts {
                let outline = part.outline();
                let count = outline.len() as f32;
                let middle = [0, 1].map(|k| outline.iter().map(|p| p[k]).sum::<f32>() / count);
                let below = nets[i].height(middle);
                let mut top = if part.tab { 0.0 } else { below };
                if let Some((up, edge)) = raise(name).filter(|_| !part.tab) {
                    let around = outline.iter().map(|p| nets[i].height(*p));
                    top = around.fold(below, f32::max) + up;
                    let cutout = Cutout::plain(part, &photos[i], size[0]);
                    let stem = matches!(name.as_str(), "LS" | "RS");
                    if stem {
                        // What the cap hides, and where the stem stands below.
                        let factor = (eye_at(size) - top) / (eye_at(size) - below);
                        let foot =
                            [0, 1].map(|k| (middle[k] - size[k] / 2.0) * factor + size[k] / 2.0);
                        let reach = part.bounds()[2] / 2.0;
                        bases[i].darken(size[0], middle, foot, reach - 4.0);
                    }
                    pieces.push(Piece {
                        back,
                        name: name.clone(),
                        outline,
                        top,
                        edge,
                        stem: stem.then_some(top - below + 6.0),
                        cutout,
                    });
                }
                heights.insert((back, name.clone()), top);
            }
        }
        let mut slides = Vec::new();
        for (name, right) in [("LT", false), ("RT", true)] {
            let shapes = behind.triggers.get(name).zip(behind.behind.get(name));
            let Some((shape, below)) = shapes else {
                continue;
            };
            for (photo, is_fine) in [(&bases[1], false), (&fine, true)] {
                let shape = Cutout::plain(shape, photo, size[0]);
                let [left, top, width, height] = shape.area;
                let rows = (top..top + height).map(|y| y * photo.width + left);
                let before = rows.flat_map(|i| &photo.pixels[i..i + width]);
                slides.push(Slide {
                    right,
                    fine: is_fine,
                    before: before.copied().collect(),
                    behind: Cutout::plain(below, photo, size[0]),
                    shape,
                });
            }
        }
        let loose = rim.iter().map(|pair| {
            let [x, y, _] = pair[1].0;
            behind.triggers.values().any(|t| t.contains(x, y))
        });
        let loose = loose.collect();
        Body {
            slides,
            pulled: [0.0; 2],
            loose,
            size,
            nets,
            rim,
            pieces,
            photos,
            bases,
            fine,
            close: None,
            heights,
        }
    }

    /// Takes the front photo in a larger size.
    pub fn closer(&mut self, pack: &Pack, photo: Photo) {
        let mut base = photo.copy();
        let cutouts = self.pieces.iter().map(|piece| {
            if piece.back {
                return Cutout::none();
            }
            let part = &pack.front.parts[&piece.name];
            if piece.stem.is_some() {
                let (middle, foot, reach) = self.hidden(piece, part);
                base.darken(self.size[0], middle, foot, reach);
            }
            Cutout::plain(part, &photo, self.size[0])
        });
        let cutouts = cutouts.collect();
        self.close = Some(Close {
            photo,
            base,
            cutouts,
        });
    }

    /// What the cap of a stick hides, and where its stem stands below.
    fn hidden(&self, piece: &Piece, part: &Part) -> ([f32; 2], [f32; 2], f32) {
        let middle = piece.middle();
        let below = piece.top + 6.0 - piece.stem.unwrap_or_default();
        let factor = (eye_at(self.size) - piece.top) / (eye_at(self.size) - below);
        let foot = [0, 1].map(|k| (middle[k] - self.size[k] / 2.0) * factor + self.size[k] / 2.0);
        (middle, foot, part.bounds()[2] / 2.0 - 4.0)
    }

    pub fn moves(&self, pose: &Pose, piece: &Piece) -> Moves {
        let Some(i) = SINKS.iter().position(|n| *n == piece.name) else {
            return Moves::default();
        };
        let held = pose.held >> i & 1 == 1;
        let down = if !held {
            0.0
        } else if piece.stem.is_some() {
            14.0
        } else {
            piece.edge * 0.75
        };
        let mut moves = Moves {
            down,
            ..Moves::default()
        };
        if let (Some(stem), Some([x, y])) = (piece.stem, pose.sticks.get(i)) {
            let far = x.hypot(*y);
            if far > 0.0 {
                moves.foot = lifted(self.size, false, piece.middle(), piece.top - stem, 0.0);
                let (sin, cos) = (far.min(1.0) * LEAN).sin_cos();
                moves.lean = Some(([x / far, y / far], sin, cos));
            }
        }
        moves
    }

    /// Pulls the left and the right trigger, 0 to 1.
    pub fn pull(&mut self, pull: [f32; 2]) {
        for slide in &self.slides {
            let i = usize::from(slide.right);
            if pull[i] == self.pulled[i] {
                continue;
            }
            let photo = if slide.fine {
                &mut self.fine
            } else {
                &mut self.bases[1]
            };
            slide.paint(photo, self.size[0], pull[i]);
        }
        self.pulled = pull;
    }

    pub fn height(&self, back: bool, name: &str) -> f32 {
        let key = (back, name.to_string());
        self.heights.get(&key).copied().unwrap_or(0.0)
    }

    /// Where a point of a part appears on the screen, in picture pixels.
    pub fn project(
        &self,
        pose: &Pose,
        back: bool,
        name: &str,
        lift: f32,
        at: [f32; 2],
    ) -> [f32; 2] {
        let view = pose.view(self.size[0]);
        let point = lifted(self.size, back, at, self.height(back, name), lift);
        let own = |p: &&Piece| p.back == back && p.name == name;
        let piece = self.pieces.iter().find(own);
        let point = piece.map_or(point, |p| self.moves(pose, p).point(point));
        let [x, y, _] = view.see(point);
        [x + self.size[0] / 2.0, y + self.size[1] / 2.0]
    }

    /// The part that is seen at a place. The smallest wins, as on the photo.
    pub fn hit<'a>(
        &self,
        pose: &Pose,
        side: &'a Side,
        back: bool,
        at: [f32; 2],
    ) -> Option<&'a str> {
        let view = pose.view(self.size[0]);
        let inside = side.parts.iter().filter(|(name, part)| {
            let z = self.height(back, name);
            let [x, y] = view.back_to(self.size, back, z, at);
            part.contains(x, y)
        });
        let area = |name: &str| {
            let [_, _, w, h] = side.parts[name].bounds();
            w * h
        };
        inside
            .map(|(name, _)| name.as_str())
            .min_by(|a, b| area(a).total_cmp(&area(b)))
    }
}

fn eye_at(size: [f32; 2]) -> f32 {
    size[0] * crate::stage::EYE
}

/// A point of a photo at its place in space. The photos show things closer to
/// the eye larger, which is taken back here: seen straight on, everything is
/// exactly where the photo has it, however high it stands.
pub fn lifted(size: [f32; 2], back: bool, at: [f32; 2], z: f32, lift: f32) -> Point {
    let near = 1.0 - z / eye_at(size);
    let (x, y) = (
        (at[0] - size[0] / 2.0) * near,
        (at[1] - size[1] / 2.0) * near,
    );
    if back {
        [-x, y, -z - lift]
    } else {
        [x, y, z + lift]
    }
}

impl Net {
    fn new(photo: &Photo, size: [f32; 2], back: bool) -> Net {
        let cell = size[0] / COLUMNS as f32;
        let (columns, rows) = (COLUMNS + 1, (size[1] / cell).ceil() as usize + 1);
        let place = |i: usize| [(i % columns) as f32 * cell, (i / columns) as f32 * cell];
        let count = columns * rows;
        let inside: Vec<bool> = (0..count)
            .map(|i| photo.alpha(size[0], place(i)) > 127)
            .collect();

        // How far the outline is from a knot inside, toward each neighbor.
        let steps = [-1, 1, -(columns as isize), columns as isize];
        let arms = |i: usize| {
            steps.map(|step| {
                let to = i.saturating_add_signed(step);
                if inside[to] {
                    return 1.0;
                }
                let (a, b) = (place(i), place(to));
                let on = |s: f32| [a[0] + (b[0] - a[0]) * s, a[1] + (b[1] - a[1]) * s];
                let solid =
                    (1..16).take_while(|&k| photo.alpha(size[0], on(k as f32 / 16.0)) > 127);
                ((solid.count() as f32 + 0.5) / 16.0).max(0.08)
            })
        };
        let core: Vec<(usize, [f32; 4])> = (columns + 1..count - columns - 1)
            .filter(|&i| inside[i])
            .map(|i| (i, arms(i)))
            .collect();
        // A skin blown up over the outline: round where it is narrow.
        let mut full = vec![0.0_f32; count];
        for _ in 0..260 {
            for &(i, [l, r, t, b]) in &core {
                let across = full[i - 1] / (l * (l + r)) + full[i + 1] / (r * (l + r));
                let down = full[i - columns] / (t * (t + b)) + full[i + columns] / (b * (t + b));
                let new = (across + down + 1.0) / (1.0 / (l * r) + 1.0 / (t * b));
                full[i] += 1.85 * (new - full[i]);
            }
        }
        let height = |i: usize, full: f32| {
            let round = full.max(0.0).sqrt() * cell;
            let (steep, most) = if back {
                let x = (place(i)[0] / size[0] - 0.5) / 0.2;
                (1.45, 190.0 - 45.0 * (-x * x).exp())
            } else {
                (0.6, 50.0)
            };
            let up = round * steep;
            up / (1.0 + (up / most).powi(4)).powf(0.25)
        };
        let soft = soften(photo, size[0], columns, rows, cell);
        let around = |i: usize| {
            let (x, y) = ((i % columns) as i32, (i / columns) as i32);
            let all = (-1..=1).flat_map(move |dy| (-1..=1).map(move |dx| (x + dx, y + dy)));
            let there =
                all.filter(|&(x, y)| x >= 0 && y >= 0 && x < columns as i32 && y < rows as i32);
            there.map(|(x, y)| y as usize * columns + x as usize)
        };
        // Outside it goes on below zero, for the slopes at the outline.
        let mut below = full.clone();
        for i in (0..count).filter(|&i| !inside[i]) {
            let near: Vec<f32> = around(i).filter(|&k| inside[k]).map(|k| full[k]).collect();
            below[i] = -near.iter().sum::<f32>() / near.len().max(1) as f32;
        }
        let knots: Vec<Knot> = (0..count)
            .map(|i| {
                let (x, y) = (i % columns, i / columns);
                let (l, r) = (x.saturating_sub(1), (x + 1).min(columns - 1));
                let (t, b) = (y.saturating_sub(1), (y + 1).min(rows - 1));
                let dx = (below[y * columns + l] - below[y * columns + r]) / 2.0;
                let dy = (below[t * columns + x] - below[b * columns + x]) / 2.0;
                let mut knot = Knot {
                    at: place(i),
                    inner: place(i),
                    z: 0.0,
                    normal: [0.0, 0.0, 1.0],
                    soft: soft[i],
                    shift: [0.0; 2],
                    used: inside[i],
                };
                if inside[i] {
                    knot.z = height(i, full[i]);
                    let step = full[i] * 0.02 + 0.001;
                    let rate = (height(i, full[i] + step) - knot.z) / step / cell;
                    let long = ((dx * dx + dy * dy) * rate * rate + 1.0).sqrt();
                    knot.normal = [dx * rate / long, dy * rate / long, 1.0 / long];
                } else if around(i).any(|k| inside[k]) {
                    // The last knots are drawn in to the outline itself.
                    if let Some(at) = nearest(photo, size[0], knot.at, 1.6 * cell) {
                        let away = [knot.at[0] - at[0], knot.at[1] - at[1]];
                        let long = away[0].hypot(away[1]).max(0.01);
                        knot.at = [0, 1].map(|c| at[c] + away[c] / long * 1.6);
                        knot.inner = [0, 1].map(|c| at[c] - away[c] / long * 3.0);
                        let flat = dx.hypot(dy).max(0.001);
                        knot.normal = [dx / flat, dy / flat, 0.02];
                        knot.used = true;
                    }
                }
                knot
            })
            .collect();
        // Evens out the slopes: at the outline the knots are not in line.
        let mut knots = knots;
        for _ in 0..12 {
            let old: Vec<Point> = knots.iter().map(|k| k.normal).collect();
            for i in (0..count).filter(|&i| knots[i].used).collect::<Vec<_>>() {
                let near = around(i).filter(|&k| knots[k].used);
                let sum = near.fold(old[i], |s, k| std::array::from_fn(|c| s[c] + old[k][c]));
                let long = (sum[0] * sum[0] + sum[1] * sum[1] + sum[2] * sum[2]).sqrt();
                knots[i].normal = sum.map(|v| v / long.max(0.001));
            }
        }
        Net {
            columns,
            rows,
            cell,
            knots,
        }
    }

    /// The four knots around a point and their shares.
    fn around(&self, at: [f32; 2]) -> [(usize, f32); 4] {
        let x = (at[0] / self.cell).clamp(0.0, self.columns as f32 - 1.01);
        let y = (at[1] / self.cell).clamp(0.0, self.rows as f32 - 1.01);
        let (fx, fy) = (x.fract(), y.fract());
        let i = y as usize * self.columns + x as usize;
        [
            (i, (1.0 - fx) * (1.0 - fy)),
            (i + 1, fx * (1.0 - fy)),
            (i + self.columns, (1.0 - fx) * fy),
            (i + self.columns + 1, fx * fy),
        ]
    }

    pub fn height(&self, at: [f32; 2]) -> f32 {
        let around = self.around(at).into_iter();
        around.map(|(i, share)| self.knots[i].z * share).sum()
    }

    fn soft(&self, at: [f32; 2]) -> Point {
        let around = self.around(at);
        std::array::from_fn(|c| around.iter().map(|&(i, s)| self.knots[i].soft[c] * s).sum())
    }
}

/// The solid pixel of the photo that is closest to a point outside.
fn nearest(photo: &Photo, wide: f32, at: [f32; 2], reach: f32) -> Option<[f32; 2]> {
    let steps = (reach * 3.0) as i32;
    let mut best = (reach * reach, None);
    for y in -steps..=steps {
        for x in -steps..=steps {
            let (dx, dy) = (x as f32 / 3.0, y as f32 / 3.0);
            let far = dx * dx + dy * dy;
            let to = [at[0] + dx, at[1] + dy];
            if far < best.0 && photo.alpha(wide, to) > 127 {
                best = (far, Some(to));
            }
        }
    }
    best.1
}

/// The colors of the photo without detail, carried on past its outline.
fn soften(photo: &Photo, wide: f32, columns: usize, rows: usize, cell: f32) -> Vec<Point> {
    let mut colors: Vec<[f32; 4]> = (0..columns * rows)
        .map(|i| {
            let at = [(i % columns) as f32 * cell, (i / columns) as f32 * cell];
            photo.average(wide, at, cell / 2.0)
        })
        .collect();
    for _ in 0..10 {
        let old = colors.clone();
        for y in 0..rows {
            for x in 0..columns {
                let (l, r) = (x.saturating_sub(1), (x + 1).min(columns - 1));
                let (t, b) = (y.saturating_sub(1), (y + 1).min(rows - 1));
                let at = [
                    y * columns + l,
                    y * columns + r,
                    t * columns + x,
                    b * columns + x,
                ];
                colors[y * columns + x] = std::array::from_fn(|c| {
                    (at.iter().map(|&i| old[i][c]).sum::<f32>() + old[y * columns + x][c]) / 5.0
                });
            }
        }
    }
    let plain = |c: &[f32; 4]| std::array::from_fn(|i| c[i] * 255.0 / c[3].max(0.02));
    colors
        .iter()
        .map(plain)
        .map(|c: Point| c.map(|v| v.min(255.0)))
        .map(side)
        .collect()
}

/// The clear shell seen from its side: one deep teal on both halves, as in the
/// photos taken at an angle. Dark parts and gray ones keep their own color.
fn side(color: Point) -> Point {
    const SHELL: Point = [7.0, 74.0, 90.0];
    let clear = ((color[2] - color[0] - 8.0) / 40.0).clamp(0.0, 1.0) * 0.7;
    // A little of the brightness below stays, or it would look painted.
    let bright = (color[1] / 90.0).clamp(0.6, 1.3);
    std::array::from_fn(|c| color[c] * 0.85 * (1.0 - clear) + SHELL[c] * bright * clear)
}

/// Finds which points of the two outlines belong together, and tells every
/// knot how to follow.
fn join(
    nets: &mut [Net; 2],
    photos: &[Photo; 2],
    fine: &Photo,
    size: [f32; 2],
) -> Vec<[(Point, [f32; 2], Point); 2]> {
    let front = around(&photos[0], size, false);
    let back = around(fine, size, true);
    if front.len() != back.len() || front.is_empty() {
        return Vec::new();
    }
    let mirror = |[x, y]: [f32; 2]| [size[0] - x, y];
    for (net, from, to) in [(0, &front, &back), (1, &back, &front)] {
        let pairs: Vec<_> = from.iter().zip(to).step_by(3).collect();
        for knot in &mut nets[net].knots {
            let (mut sum, mut all) = ([0.0; 2], 0.0);
            for (a, b) in &pairs {
                let b = mirror(**b);
                let far = (knot.at[0] - a[0]).powi(2) + (knot.at[1] - a[1]).powi(2);
                let share = 1.0 / (far + 30.0).powi(2);
                sum = [
                    sum[0] + (b[0] - a[0]) * share,
                    sum[1] + (b[1] - a[1]) * share,
                ];
                all += share;
            }
            knot.shift = sum.map(|s| s / all);
        }
    }
    let count = front.len();
    let point = |net: usize, line: &[[f32; 2]], i: usize| {
        // A little inside, where the photo is solid.
        let (a, b) = (line[(i + count - 1) % count], line[(i + 1) % count]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let long = dx.hypot(dy).max(0.01);
        let turn = if net == 0 { 1.0 } else { -1.0 };
        let normal = [dy / long * turn, -dx / long * turn];
        let at = [line[i][0] - normal[0] * 2.0, line[i][1] - normal[1] * 2.0];
        let z = 1.0;
        let place = nets[net].around(at);
        let shift = [0, 1].map(|c| {
            place
                .iter()
                .map(|&(k, s)| nets[net].knots[k].shift[c] * s)
                .sum()
        });
        let inner = [line[i][0] - normal[0] * 16.0, line[i][1] - normal[1] * 16.0];
        // A darker line, as where the two shells meet.
        (
            [at[0], at[1], z],
            shift,
            nets[net].soft(inner).map(|c| c * 0.8),
        )
    };
    (0..count)
        .map(|i| [point(0, &front, i), point(1, &back, i)])
        .collect()
}

/// The outline of a photo, clockwise on the front, with the same number of
/// points between the same places: top, side, end of the grip, and between
/// the grips. The back is walked the other way around.
fn around(photo: &Photo, size: [f32; 2], back: bool) -> Vec<[f32; 2]> {
    let step = size[0] / 400.0;
    let (columns, rows) = (402_i32, (size[1] / step) as i32 + 2);
    let solid = |x: i32, y: i32| {
        let inside = x > 0 && y > 0 && x < columns && y < rows;
        inside && photo.alpha(size[0], [(x - 1) as f32 * step, (y - 1) as f32 * step]) > 127
    };
    let Some(start) = (0..rows).find(|&y| solid(columns / 2, y)) else {
        return Vec::new();
    };
    const WAYS: [(i32, i32); 8] = [
        (1, 0),
        (1, 1),
        (0, 1),
        (-1, 1),
        (-1, 0),
        (-1, -1),
        (0, -1),
        (1, -1),
    ];
    let (mut x, mut y, mut way) = (columns / 2, start, 0_usize);
    let mut line = Vec::new();
    for _ in 0..6000 {
        line.push([(x - 1) as f32 * step, (y - 1) as f32 * step]);
        let turn = (0..8).map(|i| (way + 5 + i) % 8);
        let Some(next) = turn
            .into_iter()
            .find(|&w| solid(x + WAYS[w].0, y + WAYS[w].1))
        else {
            return Vec::new();
        };
        way = next;
        (x, y) = (x + WAYS[way].0, y + WAYS[way].1);
        if (x, y) == (columns / 2, start) {
            break;
        }
    }
    let half = size[0] / 2.0;
    let best = |rate: &dyn Fn([f32; 2]) -> f32| {
        let all = line.iter().enumerate();
        all.max_by(|a, b| rate(*a.1).total_cmp(&rate(*b.1)))
            .map_or(0, |b| b.0)
    };
    let right = best(&|p| p[0]);
    let right_end = best(&|p| if p[0] > half { p[1] } else { 0.0 });
    let bottom = best(&|p| p[1] - (p[0] - half).abs() * 4.0);
    let left_end = best(&|p| if p[0] < half { p[1] } else { 0.0 });
    let left = best(&|p| -p[0]);
    let marks = [0, right, right_end, bottom, left_end, left, line.len()];
    if marks.windows(2).any(|m| m[0] >= m[1]) {
        return Vec::new();
    }
    let mut even = Vec::with_capacity(6 * RIM);
    for m in marks.windows(2) {
        for i in 0..RIM {
            let at = m[0] as f32 + (m[1] - m[0]) as f32 * i as f32 / RIM as f32;
            let near = |k: i32| line[(at as i32 + k).rem_euclid(line.len() as i32) as usize];
            // Over a few points, as the walk goes in steps.
            let sum = (-2..=2)
                .map(near)
                .fold([0.0; 2], |s, p| [s[0] + p[0], s[1] + p[1]]);
            even.push(sum.map(|s| s / 5.0));
        }
    }
    if back {
        even[1..].reverse();
    }
    even
}
