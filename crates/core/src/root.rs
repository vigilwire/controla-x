use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Largest text file we read; sysfs and proc entries are far smaller.
const LIMIT: u64 = 1 << 20;

/// Path prefix for every system read: `/` in real life, a fake tree in tests.
#[derive(Clone, Debug)]
pub struct Root(PathBuf);

impl Root {
    pub fn new(prefix: impl Into<PathBuf>) -> Self {
        Root(prefix.into())
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }

    /// Entry names of a folder, sorted; `None` if it cannot be listed.
    pub(crate) fn list(&self, relative: &str) -> Option<Vec<String>> {
        list(&self.path(relative))
    }
}

pub(crate) fn list(dir: &Path) -> Option<Vec<String>> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .collect();
    names.sort();
    Some(names)
}

/// Trimmed file content. Bad UTF-8 is replaced and control characters are
/// dropped, so the text is safe to print.
pub(crate) fn read_text(path: &Path) -> Option<String> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(LIMIT)
        .read_to_end(&mut bytes)
        .ok()?;
    let text: String = String::from_utf8_lossy(&bytes)
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .collect();
    Some(text.trim().to_string())
}

/// Name of the driver bound to a sysfs device folder.
pub(crate) fn driver_name(device: &Path) -> Option<String> {
    let target = fs::read_link(device.join("driver")).ok()?;
    let name = target.file_name()?.to_string_lossy();
    Some(name.chars().filter(|c| !c.is_control()).collect())
}
