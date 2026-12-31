//! Small pictures of the controller's buttons for the list beside it: black
//! glossy domes in a thin metal ring, as the real ones are. Sticks, D-pad and
//! paddles come from the photo itself.

use crate::pack::{Pack, Part, Side};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

/// Height of every picture, with room for the shadow.
const HIGH: f32 = 38.0;
/// Samples per pixel and direction.
const FINE: usize = 3;

type Rgb = [f32; 3];

/// A photo at its full size, premultiplied.
struct Source {
    pixels: SharedPixelBuffer<Rgba8Pixel>,
    /// Photo pixels per picture unit.
    scale: f32,
}

impl Source {
    fn new(image: &Image, side: &Side) -> Option<Source> {
        let pixels = image.to_rgba8_premultiplied()?;
        let scale = pixels.width() as f32 / side.size[0] as f32;
        Some(Source { pixels, scale })
    }

    fn at(&self, [x, y]: [f32; 2]) -> Rgb {
        let (width, height) = (self.pixels.width() as usize, self.pixels.height() as usize);
        let place = |v: f32, limit: usize| ((v * self.scale).max(0.0) as usize).min(limit - 1);
        let p = self.pixels.as_slice()[place(y, height) * width + place(x, width)];
        [p.r, p.g, p.b].map(f32::from)
    }
}

enum Shape<'a> {
    /// Half width, half height and the four corners from the top left on.
    Dome([f32; 2], [f32; 4]),
    /// A round piece of the photo: middle and radius.
    Round([f32; 2], f32),
    Outline(&'a Part),
    Empty,
}

/// What is drawn on top.
#[derive(Clone, Copy, PartialEq)]
enum Sign {
    No,
    View,
    Menu,
    Share,
    Arrow([f32; 2]),
}

/// The text on a button; the others have a sign or nothing.
pub fn mark(name: &str) -> &'static str {
    match name {
        "A" => "A",
        "B" => "B",
        "X" => "X",
        "Y" => "Y",
        "LB" => "LB",
        "RB" => "RB",
        "LT" => "LT",
        "RT" => "RT",
        "LS" => "LS",
        "RS" => "RS",
        _ => "",
    }
}

/// The color of its letters, as on an Xbox.
pub fn ink(name: &str) -> u32 {
    match name {
        "A" => 0x7ed957,
        "B" => 0xff6259,
        "X" => 0x55adff,
        "Y" => 0xffcc3e,
        _ => 0xf4f9fa,
    }
}

/// The picture of one button, `scale` screen pixels to a layout pixel.
pub fn picture(name: &str, pack: &Pack, photos: [&Image; 2], scale: f32) -> Image {
    let round = Shape::Dome([15.5; 2], [15.5; 4]);
    let arrow = |x: f32, y: f32| Sign::Arrow([x, y]);
    let part = |back: bool| {
        let side = if back { &pack.back } else { &pack.front };
        side.parts.get(name)
    };
    let (shape, sign) = match name {
        "LB" => (Shape::Dome([23.0, 11.5], [11.5, 6.0, 6.0, 8.0]), Sign::No),
        "RB" => (Shape::Dome([23.0, 11.5], [6.0, 11.5, 8.0, 6.0]), Sign::No),
        "LT" => (Shape::Dome([17.0, 15.5], [15.0, 11.0, 6.0, 8.0]), Sign::No),
        "RT" => (Shape::Dome([17.0, 15.5], [11.0, 15.0, 8.0, 6.0]), Sign::No),
        "View" => (round, Sign::View),
        "Menu" => (round, Sign::Menu),
        "Share" => (Shape::Dome([17.0, 10.0], [10.0; 4]), Sign::Share),
        "None" => (Shape::Empty, Sign::No),
        "Up" => (pad(pack), arrow(0.0, -1.0)),
        "Down" => (pad(pack), arrow(0.0, 1.0)),
        "Left" => (pad(pack), arrow(-1.0, 0.0)),
        "Right" => (pad(pack), arrow(1.0, 0.0)),
        "LS" | "RS" => match part(false).map(Part::bounds) {
            Some([x, y, w, h]) => {
                let middle = [x + w / 2.0, y + h / 2.0];
                // Without what is seen of the shell beside it.
                (Shape::Round(middle, w.min(h) * 0.46), Sign::No)
            }
            None => (round, Sign::No),
        },
        "P1" | "P2" | "P3" | "P4" => match part(true) {
            Some(part) => (Shape::Outline(part), Sign::No),
            None => (round, Sign::No),
        },
        _ => (round, Sign::No),
    };
    let back = matches!(shape, Shape::Outline(_));
    let side = if back { &pack.back } else { &pack.front };
    let source = match shape {
        Shape::Round(..) | Shape::Outline(_) => Source::new(photos[usize::from(back)], side),
        _ => None,
    };
    draw(&shape, sign, source.as_ref(), scale)
}

/// The four directions together are the whole pad.
fn pad(pack: &Pack) -> Shape<'static> {
    let parts = ["Up", "Down", "Left", "Right"].map(|n| pack.front.parts.get(n));
    let [Some(up), Some(down), Some(left), Some(right)] = parts.map(|p| p.map(Part::bounds)) else {
        return Shape::Dome([15.5; 2], [15.5; 4]);
    };
    let (top, bottom) = (up[1], down[1] + down[3]);
    let (start, end) = (left[0], right[0] + right[2]);
    let middle = [(start + end) / 2.0, (top + bottom) / 2.0];
    Shape::Round(middle, (bottom - top).min(end - start) / 2.0)
}

fn draw(shape: &Shape, sign: Sign, source: Option<&Source>, scale: f32) -> Image {
    // The paddles are scaled to fit, all by the same rule.
    let (half, fit) = match shape {
        Shape::Dome(half, _) => (*half, 1.0),
        Shape::Round(_, r) => ([16.0; 2], r / 16.0),
        Shape::Outline(part) => {
            let [_, _, w, h] = part.bounds();
            let fit = (w / 46.0).max(h / 30.0);
            ([w / fit / 2.0, h / fit / 2.0], fit)
        }
        Shape::Empty => ([15.0; 2], 1.0),
    };
    let wide = 2.0 * half[0] + 6.0;
    let [width, height] = [wide, HIGH].map(|v| (v * scale).round().max(1.0) as usize);
    let middle = [
        width as f32 / scale / 2.0,
        height as f32 / scale / 2.0 - 1.0,
    ];

    // How deep a point is inside; below zero it is outside.
    let depth = |[x, y]: [f32; 2]| match shape {
        Shape::Dome(half, corners) => {
            let corner = corners[match (x < 0.0, y < 0.0) {
                (true, true) => 0,
                (false, true) => 1,
                (false, false) => 2,
                (true, false) => 3,
            }];
            let out = [x.abs() - half[0] + corner, y.abs() - half[1] + corner];
            let far = out[0].max(0.0).hypot(out[1].max(0.0));
            corner - far - out[0].max(out[1]).min(0.0)
        }
        Shape::Round(..) => 16.0 - x.hypot(y),
        Shape::Outline(part) => {
            let [left, top, w, h] = part.bounds();
            let at = [left + w / 2.0 + x * fit, top + h / 2.0 + y * fit];
            if part.contains(at[0], at[1]) {
                1.0
            } else {
                -9.0
            }
        }
        Shape::Empty => {
            let ring = 1.0 - (x.hypot(y) - 11.0).abs();
            let bar = 1.0 - ((x - y) * std::f32::consts::FRAC_1_SQRT_2).abs();
            if x.hypot(y) < 11.0 {
                ring.max(bar)
            } else {
                ring
            }
        }
    };
    let color = |at: [f32; 2], deep: f32| -> Rgb {
        let [x, y] = at;
        match shape {
            Shape::Dome(half, _) => {
                let slope = [
                    depth([x - 1.5, y]) - depth([x + 1.5, y]),
                    depth([x, y - 1.5]) - depth([x, y + 1.5]),
                ]
                .map(|v| v / 3.0);
                dome(slope, deep, half[0].min(half[1]))
            }
            Shape::Round(center, _) => {
                let photo = source.map_or([20.0; 3], |s| {
                    s.at([center[0] + x * fit, center[1] + y * fit])
                });
                // Its edge turns away from the light.
                let edge = (deep / 2.5).clamp(0.0, 1.0);
                let light = 0.55 + 0.6 * edge;
                photo.map(|c| c * light + 4.0)
            }
            Shape::Outline(part) => {
                let [left, top, w, h] = part.bounds();
                let from = [left + w / 2.0 + x * fit, top + h / 2.0 + y * fit];
                // Black on a dark box: a little lighter, and lit from above.
                let lit = !part.contains(from[0], from[1] - 1.3 * fit);
                let photo = source.map_or([20.0; 3], |s| s.at(from));
                photo.map(|c| c * 1.15 + if lit { 78.0 } else { 14.0 })
            }
            Shape::Empty => [196.0, 213.0, 217.0],
        }
    };

    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(width as u32, height as u32);
    for (i, pixel) in pixels.make_mut_slice().iter_mut().enumerate() {
        let mut sum = [0.0_f32; 4];
        for n in 0..FINE * FINE {
            let inner =
                |v: usize, part: usize| (v as f32 + (part as f32 + 0.5) / FINE as f32) / scale;
            let at = [
                inner(i % width, n % FINE) - middle[0],
                inner(i / width, n / FINE) - middle[1],
            ];
            let deep = depth(at);
            let (rgb, alpha) = if deep > 0.0 {
                let shown = signed(sign, at).unwrap_or_else(|| color(at, deep));
                (shown, 1.0)
            } else if matches!(shape, Shape::Empty | Shape::Outline(_)) {
                ([0.0; 3], 0.0)
            } else {
                // Its shadow, a little below.
                let near = depth([at[0], at[1] - 1.6]);
                ([0.0; 3], 0.5 * (1.0 + near / 3.0).clamp(0.0, 1.0))
            };
            for c in 0..3 {
                sum[c] += rgb[c].clamp(0.0, 255.0) * alpha;
            }
            sum[3] += alpha * 255.0;
        }
        let [r, g, b, a] = sum.map(|v| (v / (FINE * FINE) as f32).round() as u8);
        *pixel = Rgba8Pixel { r, g, b, a };
    }
    Image::from_rgba8_premultiplied(pixels)
}

/// Glossy black plastic: a band of light near the top, a faint one from below,
/// and the metal ring around it. `slope` points outward, `deep` is the way to
/// the edge.
fn dome(slope: [f32; 2], deep: f32, half: f32) -> Rgb {
    const RING: f32 = 1.3;
    if deep < RING {
        let light = 118.0 + 62.0 * -slope[1];
        return [light * 0.93, light, light * 1.03];
    }
    let round = 1.0 - ((deep - RING) / (half - RING).max(1.0)).clamp(0.0, 1.0);
    let [nx, ny] = slope.map(|s| s * round);
    let bell = |v: f32, wide: f32| (-(v / wide) * (v / wide)).exp();
    let top = bell(ny + 0.66, 0.15) * bell(nx, 0.5);
    let below = bell(ny - 0.86, 0.16) * bell(nx, 0.6);
    let base = 17.0 + 16.0 * (-ny).max(0.0);
    [
        base + 165.0 * top + 10.0 * below,
        base + 1.0 + 170.0 * top + 34.0 * below,
        base + 4.0 + 174.0 * top + 42.0 * below,
    ]
}

/// The color of a sign where it covers this point.
fn signed(sign: Sign, [x, y]: [f32; 2]) -> Option<Rgb> {
    const LIGHT: Rgb = [244.0, 249.0, 250.0];
    let inside = |cx: f32, cy: f32, w: f32, h: f32| (x - cx).abs() < w && (y - cy).abs() < h;
    let frame = |cx: f32, cy: f32, w: f32, h: f32| {
        inside(cx, cy, w, h) && !inside(cx, cy, w - 1.4, h - 1.4)
    };
    let hit = match sign {
        Sign::No => false,
        Sign::Menu => [-4.2, 0.0, 4.2]
            .iter()
            .any(|&line| inside(0.0, line, 6.2, 0.9)),
        Sign::View => {
            frame(1.8, 1.6, 4.4, 4.0) || frame(-1.8, -1.8, 4.4, 4.0) && !inside(1.8, 1.6, 5.4, 5.0)
        }
        Sign::Share => {
            let tip = y > -6.0 && y < -2.6 && x.abs() < y + 6.0;
            let tray = frame(0.0, 2.0, 5.0, 3.6) && !inside(0.0, -1.6, 2.2, 1.4);
            tip || tray || inside(0.0, -1.2, 0.75, 3.4)
        }
        Sign::Arrow([ax, ay]) => {
            // `along` runs to the tip, `across` to its sides.
            let (along, across) = (x * ax + y * ay, (x * ay - y * ax).abs());
            let arrow = |grow: f32| {
                along > 4.6 - grow && across < (12.6 + 1.4 * grow - along) * 0.8 && along < 13.5
            };
            if arrow(1.3) && !arrow(0.0) {
                return Some([8.0, 14.0, 17.0]);
            }
            arrow(0.0)
        }
    };
    hit.then_some(LIGHT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack;
    use controla_core::Kind;

    fn photos() -> [Image; 2] {
        ["front.png", "back.png"].map(|name| {
            let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/pictures/builtin/");
            Image::load_from_path(format!("{dir}{name}").as_ref()).unwrap()
        })
    }

    /// Every button has its own picture, solid in the middle and clear at the
    /// corners, and as high as the others.
    #[test]
    fn every_button_has_a_picture() {
        let [front, back] = photos();
        let pack = pack::built_in(Kind::Elite2);
        let mut seen: Vec<(Vec<u8>, &str)> = Vec::new();
        for name in pack::PARTS.into_iter().chain(["None"]) {
            let image = picture(name, &pack, [&front, &back], 1.0);
            let pixels = image.to_rgba8_premultiplied().unwrap();
            assert_eq!(pixels.height(), HIGH as u32, "{name}");
            assert!(pixels.width() <= 54, "{name}");
            assert!(pixels.as_slice().iter().any(|p| p.a == 255), "{name}");
            assert!(pixels.as_slice()[0].a < 20, "{name}");
            let look = (pixels.as_bytes().to_vec(), mark(name));
            assert!(!seen.contains(&look), "{name} looks like another");
            seen.push(look);
        }
    }

    #[test]
    #[ignore = "writes a picture"]
    fn sheet_of_caps() {
        let [front, back] = photos();
        let pack = pack::built_in(Kind::Elite2);
        let (scale, cell) = (4.0, [240, 160]);
        let names: Vec<_> = pack::PARTS.into_iter().chain(["None"]).collect();
        let rows = names.len().div_ceil(8);
        let mut sheet = vec![[21_u8, 50, 59]; 8 * cell[0] * rows * cell[1]];
        for (n, name) in names.iter().enumerate() {
            let image = picture(name, &pack, [&front, &back], scale);
            let pixels = image.to_rgba8_premultiplied().unwrap();
            for (i, p) in pixels.as_slice().iter().enumerate() {
                let (x, y) = (i % pixels.width() as usize, i / pixels.width() as usize);
                let at = (n / 8 * cell[1] + y) * 8 * cell[0] + n % 8 * cell[0] + x;
                let under = sheet[at].map(|c| u32::from(c) * (255 - u32::from(p.a)) / 255);
                let over = [p.r, p.g, p.b];
                sheet[at] = std::array::from_fn(|c| (under[c] + u32::from(over[c])) as u8);
            }
        }
        let mut file = format!("P6\n{} {}\n255\n", 8 * cell[0], rows * cell[1]).into_bytes();
        file.extend(sheet.concat());
        let shots = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/shots");
        std::fs::write(format!("{shots}/caps.ppm"), file).unwrap();
    }
}
