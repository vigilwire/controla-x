//! What the PC settings and the stick correction share: the driver's file of
//! one controller, its serial number, the files kept for the next connection
//! and putting things back after a failure. Only the helper program writes.

use crate::bluetooth;
use crate::live::connection;
use crate::pc::Driver;
use crate::write::Failure;
use crate::xone::{controller_number, DEVICES};
use crate::{Kind, Root};
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Largest file read here; the lines are far shorter.
const LIMIT: u64 = 4096;
/// Product id of the Elite Series 2.
const ELITE2: &[u8] = b"0b00";

/// One line of the driver: lower-case hex, always valid.
pub(crate) trait Line: Sized + PartialEq + fmt::Display {
    /// How it is called in a message, such as "settings".
    const NAME: &'static str;
    fn parse(text: &[u8]) -> Option<Self>;
}

/// The folder of a controller, built anew so that only numbers come from
/// outside: `gip<N>.0` of xone, or a controller on Bluetooth with our
/// driver's checks in [`bluetooth::checked_name`]. `None` for a name that is
/// no controller.
fn controller_dir(root: &Root, controller: &str) -> Option<(PathBuf, bool)> {
    if let Some(number) = controller_number(controller) {
        return Some((root.path(DEVICES).join(format!("gip{number}.0")), false));
    }
    let name = bluetooth::checked_name(root, controller)?;
    Some((root.path(bluetooth::DEVICES).join(name), true))
}

/// The driver's file of a controller; `None` for a name that is no controller.
pub(crate) fn driver_path(root: &Root, controller: &str, file: &str) -> Option<PathBuf> {
    Some(controller_dir(root, controller)?.0.join(file))
}

/// A name that [`driver_path`] takes.
pub(crate) fn is_controller(root: &Root, controller: &str) -> bool {
    controller_dir(root, controller).is_some()
}

/// Reads one line of the driver; `None` if it offers no such file.
pub(crate) fn read_line<T: Line>(
    root: &Root,
    controller: &str,
    file: &str,
) -> Option<Result<T, String>> {
    let path = driver_path(root, controller, file)?;
    match File::open(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => Some(Err(format!("cannot open the {}: {e}", T::NAME))),
        Ok(file) => Some(Device(file).read()),
    }
}

/// The driver's file of one controller, opened once: if another controller
/// takes the name, this file is gone and every read and write fails.
pub(crate) struct Device(File);

impl Device {
    /// `Ok(None)` if the driver offers no such file.
    pub(crate) fn open(
        root: &Root,
        controller: &str,
        file: &str,
        name: &str,
    ) -> Result<Option<Device>, String> {
        let path =
            driver_path(root, controller, file).ok_or("this is not the name of a controller")?;
        // Never creates a file.
        match OpenOptions::new().read(true).write(true).open(path) {
            Ok(file) => Ok(Some(Device(file))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("cannot open the {name}: {e}")),
        }
    }
}

impl<T: Line> Driver<T> for Device {
    fn read(&mut self) -> Result<T, String> {
        let error = |e: std::io::Error| format!("cannot read the {}: {e}", T::NAME);
        self.0.seek(SeekFrom::Start(0)).map_err(error)?;
        let mut bytes = Vec::new();
        (&mut self.0)
            .take(LIMIT)
            .read_to_end(&mut bytes)
            .map_err(error)?;
        T::parse(&bytes)
            .ok_or_else(|| format!("the driver gives {} that are not understood", T::NAME))
    }

    fn write(&mut self, value: &T) -> Result<(), String> {
        let text = format!("{value}\n");
        let error = |e: std::io::Error| format!("the {} were not taken: {e}", T::NAME);
        self.0.seek(SeekFrom::Start(0)).map_err(error)?;
        // Hands over the line in one piece.
        match self.0.write(text.as_bytes()) {
            Ok(n) if n == text.len() => Ok(()),
            Ok(_) => Err(format!("the {} were not taken whole", T::NAME)),
            Err(e) => Err(error(e)),
        }
    }
}

/// The serial number of a controller: 1 to 32 ASCII letters and digits, as it
/// becomes a file name. Never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct Serial(String);

impl Serial {
    /// From the bytes of `uniq`, with at most one newline at the end.
    pub fn new(bytes: &[u8]) -> Option<Serial> {
        let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        let fits = (1..=32).contains(&bytes.len()) && bytes.iter().all(u8::is_ascii_alphanumeric);
        fits.then(|| Serial(String::from_utf8_lossy(bytes).into_owned()))
    }
}

impl Serial {
    /// The key of a controller on Bluetooth, from its address in `uniq`:
    /// six pairs of hex digits with colons, kept as `bt-` and the twelve
    /// digits in lower case. A serial number has letters and digits only, so
    /// the two never meet.
    pub fn address(bytes: &[u8]) -> Option<Serial> {
        let bytes = bytes.strip_suffix(b"\n").unwrap_or(bytes);
        let text = std::str::from_utf8(bytes).ok()?;
        let pairs: Vec<&str> = text.split(':').collect();
        let plain = pairs.len() == 6
            && pairs
                .iter()
                .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()));
        plain.then(|| Serial(format!("bt-{}", pairs.concat().to_ascii_lowercase())))
    }
}

impl fmt::Debug for Serial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Serial(..)")
    }
}

/// At most `LIMIT` bytes of a file; `None` if it does not exist.
fn read_raw(path: &Path) -> Result<Option<Vec<u8>>, ErrorKind> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.kind()),
    };
    let mut bytes = Vec::new();
    file.take(LIMIT)
        .read_to_end(&mut bytes)
        .map_err(|e| e.kind())?;
    Ok(Some(bytes))
}

/// What the input device of a controller says, if it has exactly one.
pub(crate) struct Pad {
    pub(crate) input: String,
    /// `None` when it is not known: no product on the input device.
    kind: Option<Kind>,
    uniq: Option<Vec<u8>>,
    /// On Bluetooth: `uniq` is the address.
    bluetooth: bool,
}

/// Over Bluetooth the gamepad among the input devices, over xone the only one.
pub(crate) fn pad(root: &Root, controller: &str) -> Option<Pad> {
    let (dir, bluetooth) = controller_dir(root, controller)?;
    let input = connection(root, controller);
    if !is_connection(&input) {
        return None;
    }
    let dir = dir.join("input").join(&input);
    let file = |name| read_raw(&dir.join(name)).ok().flatten();
    // Over Bluetooth the input device says 028e, or 0b00 for an Elite with
    // newer xpadneo: only the checked folder name tells an Elite.
    let kind = if bluetooth {
        bluetooth::kind(controller)
    } else {
        file("id/product").map(|p| match p.strip_suffix(b"\n").unwrap_or(&p) {
            ELITE2 => Kind::Elite2,
            _ => Kind::Standard,
        })
    };
    Some(Pad {
        kind,
        uniq: file("uniq"),
        input,
        bluetooth,
    })
}

impl Pad {
    pub(crate) fn is_elite(&self) -> bool {
        self.kind == Some(Kind::Elite2)
    }

    /// Known to be a controller without paddles.
    pub(crate) fn without_paddles(&self) -> bool {
        self.kind == Some(Kind::Standard)
    }

    /// `Ok(None)` without a serial number, an error for one that cannot be a
    /// file name.
    pub(crate) fn serial(&self) -> Result<Option<Serial>, String> {
        let key = if self.bluetooth {
            Serial::address
        } else {
            Serial::new
        };
        match self.uniq.as_deref() {
            None | Some(b"") | Some(b"\n") => Ok(None),
            Some(uniq) => key(uniq)
                .map(Some)
                .ok_or_else(|| "the serial number of the controller cannot be used".into()),
        }
    }
}

/// `input` followed by digits only.
pub(crate) fn is_connection(text: &str) -> bool {
    text.strip_prefix("input")
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The checks of a save: the driver's file opened first, so that the checks
/// after it are about the same controller; then the connection the change
/// was made on, and the serial number the change is kept by.
pub(crate) fn open_for_save<T: Line>(
    root: &Root,
    controller: &str,
    connection: &str,
    file: &str,
    offers_none: &str,
    elite_too: bool,
) -> Result<(Device, Serial), Failure> {
    let refused = |why: &str| Failure::Refused(why.into());
    if !is_connection(connection) {
        return Err(refused("this is not the name of a connection"));
    }
    let device = Device::open(root, controller, file, T::NAME)
        .map_err(Failure::Refused)?
        .ok_or_else(|| refused(offers_none))?;
    let pad = pad(root, controller).filter(|p| p.input == connection);
    let pad = pad.ok_or_else(|| refused("another controller is connected by now"))?;
    if !elite_too && !pad.without_paddles() {
        return Err(refused("this is not a controller without paddles"));
    }
    let serial = pad
        .serial()
        .map_err(Failure::Refused)?
        .ok_or_else(|| refused("the controller gives no serial number"))?;
    Ok((device, serial))
}

/// Writes `after` to the driver and keeps it, or removes the kept file for
/// `None`; on a failure both go back as they were.
pub(crate) fn save_kept<T: Line>(
    driver: &mut impl Driver<T>,
    kept: &Kept,
    before: &T,
    after: &T,
    keep: bool,
) -> Result<(), Failure> {
    let old = kept.read().map_err(Failure::Refused)?;
    let new = keep.then(|| format!("{after}\n").into_bytes());
    let why = match kept.put(new.as_deref()) {
        Err((why, false)) => return Err(Failure::Refused(why)),
        Err((why, true)) => why,
        Ok(()) => match driver.write(after).and_then(|()| driver.read()) {
            Ok(now) if now == *after => return Ok(()),
            Ok(_) => "the driver holds something else than was written".into(),
            Err(why) => why,
        },
    };
    put_back(driver, before, Some((kept, old.as_deref())), why)
}

/// Gives the driver what is kept; nothing kept is no failure.
pub(crate) fn restore_kept<T: Line>(
    driver: &mut impl Driver<T>,
    kept: &Kept,
    damaged: &str,
) -> Result<(), Failure> {
    let Some(bytes) = kept.read().map_err(Failure::Refused)? else {
        return Ok(());
    };
    let wanted = T::parse(&bytes).ok_or_else(|| Failure::Refused(damaged.into()))?;
    let before = driver.read().map_err(Failure::Refused)?;
    if before == wanted {
        return Ok(());
    }
    let why = match driver.write(&wanted).and_then(|()| driver.read()) {
        Ok(now) if now == wanted => return Ok(()),
        Ok(_) => "the driver holds something else than was written".into(),
        Err(why) => why,
    };
    put_back(driver, &before, None, why)
}

/// Puts back what the driver and the kept file held, and says whether that is
/// confirmed by reading both again.
fn put_back<T: PartialEq>(
    driver: &mut impl Driver<T>,
    before: &T,
    kept: Option<(&Kept, Option<&[u8]>)>,
    why: String,
) -> Result<(), Failure> {
    // An error does not say whether the value was taken.
    let mut confirmed = driver.write(before).is_ok();
    confirmed &= driver.read().is_ok_and(|now| now == *before);
    if let Some((kept, old)) = kept {
        confirmed &= kept.put(old).is_ok();
        confirmed &= kept.read().is_ok_and(|now| now.as_deref() == old);
    }
    if confirmed {
        Err(Failure::PutBack(why))
    } else {
        Err(Failure::Damaged(why))
    }
}

/// The kept file of one controller. Its folders and the file itself are never
/// followed when they are symlinks.
pub(crate) struct Kept {
    folder: PathBuf,
    file: PathBuf,
    temporary: PathBuf,
}

impl Kept {
    /// `folder` below the root, such as `etc/controla-x/controllers`.
    pub(crate) fn new(root: &Root, folder: &str, serial: &Serial) -> Kept {
        let folder = root.path(folder);
        Kept {
            file: folder.join(&serial.0),
            // A dot is never part of a serial.
            temporary: folder.join(format!(".{}.new", serial.0)),
            folder,
        }
    }

    /// The two folders of ours: whether they exist, and never a symlink.
    fn folders(&self) -> Result<[(PathBuf, bool); 2], String> {
        let parent = self.folder.parent().ok_or("the folder has no parent")?;
        let check = |path: &Path| match fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_dir() => Ok((path.to_path_buf(), true)),
            Ok(_) => Err("the folder of the kept settings is not a plain folder".to_string()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok((path.to_path_buf(), false)),
            Err(e) => Err(format!("cannot look at the kept settings: {}", e.kind())),
        };
        Ok([check(parent)?, check(&self.folder)?])
    }

    /// The bytes kept, as they are; `None` if there are none.
    pub(crate) fn read(&self) -> Result<Option<Vec<u8>>, String> {
        let [_, (_, folder)] = self.folders()?;
        if !folder {
            return Ok(None);
        }
        let meta = match fs::symlink_metadata(&self.file) {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot look at the kept settings: {}", e.kind())),
        };
        if !meta.file_type().is_file() {
            return Err("the kept settings are not a plain file".into());
        }
        if meta.len() >= LIMIT {
            return Err("the kept settings are too large".into());
        }
        let file = File::open(&self.file)
            .map_err(|e| format!("cannot open the kept settings: {}", e.kind()))?;
        // The same file that was looked at, not one put there since.
        let opened = file
            .metadata()
            .map_err(|e| format!("cannot look at the kept settings: {}", e.kind()))?;
        if (opened.dev(), opened.ino()) != (meta.dev(), meta.ino()) {
            return Err("the kept settings changed while being read".into());
        }
        let mut bytes = Vec::new();
        file.take(LIMIT)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("cannot read the kept settings: {}", e.kind()))?;
        Ok(Some(bytes))
    }

    /// Keeps these bytes, or removes the file for `None`. On failure, whether
    /// anything was changed.
    pub(crate) fn put(&self, bytes: Option<&[u8]>) -> Result<(), (String, bool)> {
        let unchanged = |why: String| (why, false);
        let folders = self.folders().map_err(unchanged)?;
        let Some(bytes) = bytes else {
            if !folders[1].1 {
                return Ok(());
            }
            match fs::remove_file(&self.file) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
                Err(e) => {
                    return Err(unchanged(format!(
                        "cannot remove the kept settings: {}",
                        e.kind()
                    )))
                }
            }
            return sync(&self.folder).map_err(|why| (why, true));
        };
        for (folder, exists) in folders {
            if !exists {
                make_folder(&folder).map_err(unchanged)?;
            }
        }
        self.write_temporary(bytes).map_err(|why| {
            let _ = fs::remove_file(&self.temporary);
            unchanged(why)
        })?;
        if let Err(e) = fs::rename(&self.temporary, &self.file) {
            let _ = fs::remove_file(&self.temporary);
            return Err(unchanged(format!("cannot keep the settings: {}", e.kind())));
        }
        sync(&self.folder).map_err(|why| (why, true))
    }

    fn write_temporary(&self, bytes: &[u8]) -> Result<(), String> {
        let error = |e: std::io::Error| format!("cannot keep the settings: {}", e.kind());
        match fs::remove_file(&self.temporary) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(error(e)),
            _ => {}
        }
        // A new file only: a symlink put in its place makes this fail.
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.temporary)
            .map_err(error)?;
        file.set_permissions(fs::Permissions::from_mode(0o644))
            .map_err(error)?;
        file.write_all(bytes).map_err(error)?;
        file.sync_all().map_err(error)
    }
}

fn make_folder(folder: &Path) -> Result<(), String> {
    let error =
        |e: std::io::Error| format!("cannot make the folder of the kept settings: {}", e.kind());
    DirBuilder::new()
        .mode(0o755)
        .create(folder)
        .map_err(error)?;
    // The caller's umask must not decide who may read it.
    fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).map_err(error)
}

fn sync(folder: &Path) -> Result<(), String> {
    File::open(folder)
        .and_then(|f| f.sync_all())
        .map_err(|e| format!("cannot keep the settings: {}", e.kind()))
}
