//! Picture packs: `layout.json` and PNG files. Plain Rust, no Slint types.
//! Positions are in picture pixels.

use controla_core::Kind;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The layout of the built-in pack for a kind; `ui/app.slint` embeds the
/// pictures. Only an Elite has profile lights; the others have Share there.
fn built_in_layout(kind: Kind) -> &'static str {
    match kind {
        Kind::Elite2 => include_str!("../pictures/builtin/layout.json"),
        Kind::Standard => include_str!("../pictures/builtin/layout-standard.json"),
    }
}

const MAX_LAYOUT: u64 = 1 << 20;
const MAX_SIDE: u32 = 4096;
/// Far more than a 4096 px PNG needs.
const MAX_PICTURE: u64 = 80 << 20;

/// The part names the window knows. Others in a pack are ignored.
pub const PARTS: [&str; 21] = [
    "LT", "LB", "View", "LS", "Up", "Left", "Right", "Down", "RT", "RB", "Menu", "Y", "X", "B",
    "A", "RS", "Share", "P1", "P2", "P3", "P4",
];

#[derive(Debug, Deserialize)]
pub struct Pack {
    format: u32,
    pub front: Side,
    pub back: Side,
}

#[derive(Debug, Deserialize)]
pub struct Side {
    pub image: String,
    pub size: [u32; 2],
    pub parts: BTreeMap<String, Part>,
    #[serde(default)]
    pub sticks: BTreeMap<String, Stick>,
    /// `x, y, width, height` of the three profile lights.
    #[serde(default)]
    pub lights: Vec<[f32; 4]>,
    /// The triggers as seen from behind, `LT` and `RT`, down to the shell.
    /// They give when pulled; they cannot be clicked.
    #[serde(default)]
    pub triggers: BTreeMap<String, Part>,
    /// The dark parts that are seen where a trigger was, once it is pulled.
    #[serde(default)]
    pub behind: BTreeMap<String, Part>,
}

/// Where the live test draws a stick: the dot moves `travel` from `center`,
/// inside a ring of radius `ring`.
#[derive(Debug, Deserialize)]
pub struct Stick {
    pub center: [f32; 2],
    pub travel: f32,
    pub ring: f32,
}

#[derive(Debug, Deserialize)]
pub struct Part {
    #[serde(default)]
    circle: Option<[f32; 3]>,
    #[serde(default)]
    polygon: Option<Vec<[f32; 2]>>,
    pub label: Option<String>,
    pub label_at: Option<[f32; 2]>,
    #[serde(default)]
    pub tab: bool,
}

impl Part {
    /// `x, y, width, height` around the shape.
    pub fn bounds(&self) -> [f32; 4] {
        if let Some([x, y, r]) = self.circle {
            return [x - r, y - r, 2.0 * r, 2.0 * r];
        }
        let points = self.polygon.as_deref().unwrap_or_default();
        let mut low = [f32::MAX; 2];
        let mut high = [f32::MIN; 2];
        for p in points {
            for i in 0..2 {
                low[i] = low[i].min(p[i]);
                high[i] = high[i].max(p[i]);
            }
        }
        [low[0], low[1], high[0] - low[0], high[1] - low[1]]
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        if let Some([cx, cy, r]) = self.circle {
            return (x - cx).powi(2) + (y - cy).powi(2) <= r * r;
        }
        // Odd number of edges to the left means inside.
        let left = self.crossings(y).into_iter().filter(|&c| c < x).count();
        left % 2 == 1
    }

    /// Where the outline crosses the horizontal line at `y`.
    fn crossings(&self, y: f32) -> Vec<f32> {
        let points = self.polygon.as_deref().unwrap_or_default();
        let next = points.iter().cycle().skip(1);
        points
            .iter()
            .zip(next)
            .filter(|(a, b)| (a[1] > y) != (b[1] > y))
            .map(|(a, b)| a[0] + (y - a[1]) / (b[1] - a[1]) * (b[0] - a[0]))
            .collect()
    }

    /// Outermost left and right points of the outline at `share` of its height.
    /// The line from a list entry ends on one of them.
    pub fn edges(&self, share: f32) -> (f32, f32, f32) {
        let [x, y, w, h] = self.bounds();
        let at = y + h * share;
        if self.circle.is_some() {
            return (x, x + w, y + h / 2.0);
        }
        let crossings = self.crossings(at);
        let left = crossings.iter().copied().fold(f32::MAX, f32::min);
        let right = crossings.iter().copied().fold(f32::MIN, f32::max);
        if left > right {
            (x, x + w, at)
        } else {
            (left, right, at)
        }
    }

    /// SVG path of the outline.
    pub fn path(&self) -> String {
        if let Some([x, y, r]) = self.circle {
            let (l, h) = (x - r, x + r);
            return format!("M{l} {y}A{r} {r} 0 1 0 {h} {y}A{r} {r} 0 1 0 {l} {y}Z");
        }
        let mut path = String::new();
        for (i, [x, y]) in self.polygon.iter().flatten().enumerate() {
            let command = if i == 0 { 'M' } else { 'L' };
            path.push_str(&format!("{command}{x} {y}"));
        }
        path.push('Z');
        path
    }

    /// The points around the shape.
    pub fn outline(&self) -> Vec<[f32; 2]> {
        match self.circle {
            Some([x, y, r]) => (0..48)
                .map(|i| (i as f32 / 48.0 * std::f32::consts::TAU).sin_cos())
                .map(|(sin, cos)| [x + r * cos, y + r * sin])
                .collect(),
            None => self.polygon.clone().unwrap_or_default(),
        }
    }

    /// The outline with every point moved by `place`.
    pub fn path_through(&self, place: impl Fn([f32; 2]) -> [f32; 2]) -> String {
        let mut path = String::new();
        for (i, point) in self.outline().into_iter().enumerate() {
            let [x, y] = place(point);
            let command = if i == 0 { 'M' } else { 'L' };
            path.push_str(&format!("{command}{x:.1} {y:.1}"));
        }
        path.push('Z');
        path
    }

    fn valid(&self) -> bool {
        let shape = match (&self.circle, &self.polygon) {
            (Some(c), None) => finite(c) && c[2] > 0.0,
            (None, Some(p)) => p.len() >= 3 && p.iter().all(|p| finite(p)),
            _ => false,
        };
        shape && self.label_at.is_none_or(|p| finite(&p))
    }
}

/// Also keeps numbers small enough to stay finite in later arithmetic.
fn finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.abs() <= 1e6)
}

impl Side {
    /// The part under a point. The smallest wins where shapes overlap.
    pub fn hit(&self, x: f32, y: f32) -> Option<&str> {
        self.parts
            .iter()
            .filter(|(_, part)| part.contains(x, y))
            .min_by(|a, b| area(a.1).total_cmp(&area(b.1)))
            .map(|(name, _)| name.as_str())
    }

    fn check(&mut self) -> Result<(), String> {
        if self.image.is_empty() || self.image.contains('/') || self.image.contains("..") {
            return Err(format!("image name {:?} is not allowed", self.image));
        }
        if self.size.iter().any(|&s| s == 0 || s > MAX_SIDE) {
            return Err(format!("size must be 1 to {MAX_SIDE} pixels a side"));
        }
        self.parts.retain(|name, _| PARTS.contains(&name.as_str()));
        if let Some((name, _)) = self.parts.iter().find(|(_, p)| !p.valid()) {
            return Err(format!("part {name} has a bad shape"));
        }
        if self
            .triggers
            .values()
            .chain(self.behind.values())
            .any(|p| !p.valid())
        {
            return Err("a trigger has a bad shape".into());
        }
        let sticks_ok = self
            .sticks
            .values()
            .all(|s| finite(&s.center) && finite(&[s.travel, s.ring]));
        if !sticks_ok || !self.lights.iter().all(|l| finite(l)) {
            return Err("a stick or light has a bad number".into());
        }
        Ok(())
    }
}

fn area(part: &Part) -> f32 {
    let [_, _, w, h] = part.bounds();
    w * h
}

pub fn parse(json: &str) -> Result<Pack, String> {
    let mut pack: Pack = serde_json::from_str(json).map_err(|e| e.to_string())?;
    if pack.format != 1 {
        return Err(format!("unknown format {}", pack.format));
    }
    pack.front.check()?;
    pack.back.check()?;
    Ok(pack)
}

pub fn built_in(kind: Kind) -> Pack {
    // A test parses the same text, so this cannot fail in a shipped build.
    parse(built_in_layout(kind)).expect("built-in layout is valid")
}

/// Reads and checks a pack folder, including the header of both pictures.
pub fn load(dir: &Path) -> Result<Pack, String> {
    let layout = read_file(&dir.join("layout.json"), MAX_LAYOUT)?;
    let text = String::from_utf8(layout).map_err(|_| "layout.json is not UTF-8")?;
    let pack = parse(&text)?;
    for side in [&pack.front, &pack.back] {
        let size = png_size(&dir.join(&side.image))?;
        if size != side.size {
            return Err(format!(
                "{} is {}x{}, layout.json says {}x{}",
                side.image, size[0], size[1], side.size[0], side.size[1]
            ));
        }
    }
    Ok(pack)
}

fn open(path: &Path, limit: u64) -> Result<File, String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // Checked first: opening a pipe would hang.
    let meta = fs::metadata(path).map_err(|e| format!("{name}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{name} is not a file"));
    }
    if meta.len() > limit {
        return Err(format!("{name} is too large"));
    }
    File::open(path).map_err(|e| format!("{name}: {e}"))
}

fn read_file(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    open(path, limit)?
        .take(limit)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

/// Width and height from the header, before anything is decoded.
fn png_size(path: &Path) -> Result<[u32; 2], String> {
    let mut head = [0u8; 24];
    open(path, MAX_PICTURE)?
        .read_exact(&mut head)
        .map_err(|_| "picture is not a PNG")?;
    if &head[..8] != b"\x89PNG\r\n\x1a\n" || &head[12..16] != b"IHDR" {
        return Err("picture is not a PNG".into());
    }
    let number =
        |at: usize| u32::from_be_bytes([head[at], head[at + 1], head[at + 2], head[at + 3]]);
    let size = [number(16), number(20)];
    if size.iter().any(|&s| s > MAX_SIDE) {
        return Err(format!("picture is over {MAX_SIDE} pixels"));
    }
    Ok(size)
}

pub fn folder_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Elite2 => "elite2",
        Kind::Standard => "standard",
    }
}

/// `$XDG_DATA_HOME`, or `~/.local/share`. Relative paths are ignored.
pub fn data_home(xdg: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    xdg.filter(|p| p.is_absolute()).or_else(|| {
        home.filter(|p| p.is_absolute())
            .map(|h| h.join(".local/share"))
    })
}

/// The user's pack for this kind: `None` if there is none, or an error if it
/// is broken.
pub fn user_pack(data_home: &Path, kind: Kind) -> Option<Result<(Pack, PathBuf), String>> {
    let dir = data_home
        .join("controla-x/pictures")
        .join(folder_name(kind));
    dir.exists()
        .then(|| load(&dir).map(|pack| (pack, dir.clone())))
}

/// Area average of premultiplied RGBA pixels, for a smooth smaller picture.
/// The target must not be larger than the source.
pub fn shrink(source: &[u8], from: [u32; 2], to: [u32; 2]) -> Vec<u8> {
    let [fw, fh] = from.map(|v| v as usize);
    let [tw, th] = to.map(|v| v as usize);
    let mut out = Vec::with_capacity(tw * th * 4);
    for ty in 0..th {
        let (top, bottom) = (ty * fh / th, ((ty + 1) * fh).div_ceil(th));
        for tx in 0..tw {
            let (left, right) = (tx * fw / tw, ((tx + 1) * fw).div_ceil(tw));
            let mut sum = [0u32; 4];
            for y in top..bottom {
                let row = &source[(y * fw + left) * 4..(y * fw + right) * 4];
                for pixel in row.as_chunks::<4>().0 {
                    for (s, &v) in sum.iter_mut().zip(pixel) {
                        *s += u32::from(v);
                    }
                }
            }
            let count = ((bottom - top) * (right - left)) as u32;
            out.extend(sum.map(|s| ((s + count / 2) / count) as u8));
        }
    }
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A fresh folder below the system temp folder, removed on drop.
    pub struct Temp(pub PathBuf);

    impl Temp {
        pub fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("controla-x-pack-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Temp(dir)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Only the header matters here.
    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes
    }

    fn layout(image: &str, size: u32) -> String {
        let side = format!(
            r#"{{"image":"{image}","size":[{size},{size}],
                "parts":{{"A":{{"circle":[5,5,2]}}}}}}"#
        );
        format!(r#"{{"format":1,"front":{side},"back":{side}}}"#)
    }

    fn part(json: &str) -> Part {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn built_in_packs_are_valid() {
        check_built_in(&built_in(Kind::Elite2), 3, false, true);
        check_built_in(&built_in(Kind::Standard), 0, true, false);
    }

    /// Only an Elite has paddles, and only on its back.
    fn check_built_in(pack: &Pack, lights: usize, share: bool, paddles: bool) {
        for name in PARTS.iter().filter(|n| **n != "Share") {
            let paddle = name.starts_with('P');
            assert_eq!(pack.front.parts.contains_key(*name), !paddle, "{name}");
            assert_eq!(
                pack.back.parts.contains_key(*name),
                paddle && paddles,
                "{name}"
            );
        }
        assert_eq!(pack.back.parts.is_empty(), !paddles);
        // Both have their triggers drawn from behind.
        for name in ["LT", "RT"] {
            assert!(pack.back.triggers.contains_key(name), "{name}");
            assert!(pack.back.behind.contains_key(name), "{name}");
        }
        assert_eq!(pack.front.lights.len(), lights);
        assert_eq!(pack.front.parts.contains_key("Share"), share);
        for side in [&pack.front, &pack.back] {
            let file = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("pictures/builtin")
                .join(&side.image);
            assert_eq!(png_size(&file).unwrap(), side.size);
        }
    }

    #[test]
    fn every_part_is_hit_at_its_middle() {
        check_hits(&built_in(Kind::Elite2));
        check_hits(&built_in(Kind::Standard));
    }

    fn check_hits(pack: &Pack) {
        for side in [&pack.front, &pack.back] {
            for (name, part) in &side.parts {
                // A point inside, also for the curved shapes.
                let (l, r, y) = part.edges(0.5);
                let inside = (0..50)
                    .map(|i| l + (r - l) * (i as f32 + 0.5) / 50.0)
                    .find(|&x| part.contains(x, y))
                    .unwrap();
                assert_eq!(side.hit(inside, y), Some(name.as_str()));
            }
        }
        assert_eq!(pack.front.hit(1.0, 1.0), None);
    }

    #[test]
    fn circle_and_polygon_hits() {
        let circle = part(r#"{"circle":[10,10,5]}"#);
        assert!(circle.contains(10.0, 14.9));
        assert!(!circle.contains(14.0, 14.0));
        // An L shape: the notch is outside.
        let l = part(r#"{"polygon":[[0,0],[2,0],[2,8],[10,8],[10,10],[0,10]]}"#);
        assert!(l.contains(1.0, 5.0));
        assert!(l.contains(8.0, 9.0));
        assert!(!l.contains(8.0, 5.0));
        assert_eq!(l.bounds(), [0.0, 0.0, 10.0, 10.0]);
        assert_eq!(l.edges(0.5), (0.0, 2.0, 5.0));
        assert_eq!(circle.edges(0.9), (5.0, 15.0, 10.0));
    }

    #[test]
    fn loads_a_good_pack_and_refuses_bad_ones() {
        let t = Temp::new("load");
        let write = |name: &str, data: &[u8]| fs::write(t.0.join(name), data).unwrap();
        assert!(load(&t.0).is_err());
        write("p.png", &png(16, 16));
        write("layout.json", layout("p.png", 16).as_bytes());
        assert!(load(&t.0).is_ok());

        for (bad, why) in [
            (layout("../p.png", 16), "not allowed"),
            (layout("a/p.png", 16), "not allowed"),
            (layout("..", 16), "not allowed"),
            (layout("p.png", 5000), "4096"),
            (layout("p.png", 0), "4096"),
            (layout("p.png", 32), "layout.json says"),
            (layout("gone.png", 16), "gone.png"),
            (
                layout("p.png", 16).replace("\"format\":1", "\"format\":2"),
                "format",
            ),
            (
                layout("p.png", 16).replace("[5,5,2]", "[5,5,-2]"),
                "bad shape",
            ),
            (layout("p.png", 16).replace("[5,5,2]", "[5,5,1e39]"), ""),
            (
                layout("p.png", 16).replace("\"circle\":[5,5,2]", "\"polygon\":[[1,1]]"),
                "bad shape",
            ),
            ("{".into(), ""),
        ] {
            write("layout.json", bad.as_bytes());
            let error = load(&t.0).unwrap_err();
            assert!(error.contains(why), "{why}: {error}");
        }

        write("layout.json", layout("p.png", 16).as_bytes());
        write("p.png", &png(5000, 16));
        assert!(load(&t.0).unwrap_err().contains("4096"));
        write("p.png", b"not a picture, but long enough to read");
        assert!(load(&t.0).unwrap_err().contains("PNG"));

        write("p.png", &png(16, 16));
        let mut big = layout("p.png", 16).into_bytes();
        big.resize(MAX_LAYOUT as usize + 1, b' ');
        write("layout.json", &big);
        assert!(load(&t.0).unwrap_err().contains("too large"));
    }

    #[test]
    fn looks_up_by_kind() {
        let t = Temp::new("lookup");
        assert!(user_pack(&t.0, Kind::Elite2).is_none());
        let dir = t.0.join("controla-x/pictures/elite2");
        fs::create_dir_all(&dir).unwrap();
        // The folder is there but broken: an error to report.
        assert!(user_pack(&t.0, Kind::Elite2).unwrap().is_err());
        fs::write(dir.join("p.png"), png(16, 16)).unwrap();
        fs::write(dir.join("layout.json"), layout("p.png", 16)).unwrap();
        assert!(user_pack(&t.0, Kind::Elite2).unwrap().is_ok());
        assert!(user_pack(&t.0, Kind::Standard).is_none());
    }

    #[test]
    fn data_home_falls_back() {
        let p = |s: &str| Some(PathBuf::from(s));
        assert_eq!(data_home(p("/x"), p("/h")), p("/x"));
        assert_eq!(data_home(p(""), p("/h")), p("/h/.local/share"));
        assert_eq!(data_home(None, p("/h")), p("/h/.local/share"));
        assert_eq!(data_home(None, None), None);
    }

    #[test]
    fn shrinks_by_averaging() {
        // 2x2 to 1x1.
        let source = [0, 0, 0, 0, 100, 0, 0, 255, 0, 200, 0, 255, 0, 0, 40, 255u8];
        assert_eq!(shrink(&source, [2, 2], [1, 1]), [25, 50, 10, 191]);
        assert_eq!(shrink(&source, [2, 2], [2, 2]), source);
        assert_eq!(shrink(&[9; 3 * 3 * 4], [3, 3], [2, 2]), [9; 2 * 2 * 4]);
    }
}
