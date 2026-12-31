//! The backup file, the only thing the app itself ever writes, and saving to
//! the controller through the helper program. No Slint types.

use controla_core::backup::Backup;
use controla_core::stored::{self, Profiles, Stored};
use controla_core::write::{edited, Edit, Failure, HELPER};
use controla_core::Root;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// Below the user's data folder.
const FOLDER: &str = "controla-x/backups";

/// Profile pages in a full backup.
const PAGES: usize = 12;

/// `<date>-<time>-UTC`, the file name of a backup made now.
pub fn now() -> String {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    stamp(since.map_or(0, |d| d.as_secs()))
}

/// Seconds since 1970 as `2026-01-31-235959-UTC`.
fn stamp(seconds: u64) -> String {
    let (mut days, rest) = (seconds / 86400, seconds % 86400);
    let leap = |y: u64| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let mut year = 1970;
    while days >= 365 + u64::from(leap(year)) {
        days -= 365 + u64::from(leap(year));
        year += 1;
    }
    let february = 28 + u64::from(leap(year));
    let mut month = 1;
    for length in [31, february, 31, 30, 31, 30, 31, 31, 30, 31, 30] {
        if days < length {
            break;
        }
        days -= length;
        month += 1;
    }
    format!(
        "{year}-{month:02}-{:02}-{:02}{:02}{:02}-UTC",
        days + 1,
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}

/// A backup's name as its time and its number within that second.
fn parts(name: &str) -> (&str, u32) {
    let (stamp, rest) = name.split_once("-UTC").unwrap_or((name, ""));
    (stamp, rest.trim_start_matches('-').parse().unwrap_or(1))
}

/// The time in the name of a backup, in the user's own time zone.
fn local_time(name: &str) -> Option<String> {
    let (stamp, number) = name.contains("-UTC").then(|| parts(name))?;
    let mut words = stamp.splitn(4, '-');
    let mut next = || words.next()?.parse::<i32>().ok();
    let (year, month, day, clock) = (next()?, next()?, next()?, next()?);
    let month_name = |m: i32| {
        let names = "JanFebMarAprMayJunJulAugSepOctNovDec";
        names.get(usize::try_from(m).ok()? * 3..)?.get(..3)
    };
    // SAFETY: all zero is a valid `tm`, and both calls only use the values
    // they are handed.
    let local = unsafe {
        let mut time: libc::tm = std::mem::zeroed();
        time.tm_year = year.checked_sub(1900)?;
        time.tm_mon = month.checked_sub(1)?;
        time.tm_mday = day;
        time.tm_hour = clock / 10000;
        time.tm_min = clock / 100 % 100;
        time.tm_sec = clock % 100;
        let seconds = libc::timegm(&mut time);
        if libc::localtime_r(&seconds, &mut time).is_null() {
            return None;
        }
        time
    };
    let number = match number {
        1 => String::new(),
        n => format!(" ({n})"),
    };
    Some(format!(
        "{} {} {}, {:02}:{:02}:{:02}{number}",
        local.tm_mday,
        month_name(local.tm_mon)?,
        local.tm_year + 1900,
        local.tm_hour,
        local.tm_min,
        local.tm_sec
    ))
}

/// Far more than a backup needs.
const LARGEST: u64 = 64 * 1024;

/// The readable backups for a controller model, newest first: when each was
/// made and what it holds. With more than `most`, the oldest one takes the
/// last place, as it shows how everything was in the beginning.
pub fn list(data_home: &Path, model: &str, most: usize) -> Vec<(String, Profiles)> {
    let Ok(folder) = fs::read_dir(data_home.join(FOLDER)) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = folder.flatten().map(|f| f.path()).collect();
    files.retain(|f| f.extension().is_some_and(|e| e == "json"));
    let name = |f: &PathBuf| {
        f.file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    files.sort_by(|a, b| parts(&name(a)).cmp(&parts(&name(b))));
    files.reverse();
    let mut found: Vec<(String, Profiles)> = files
        .iter()
        .filter_map(|path| {
            let info = fs::metadata(path).ok()?;
            if !info.is_file() || info.len() > LARGEST {
                return None;
            }
            let backup = Backup::from_json(&fs::read_to_string(path).ok()?).ok()?;
            let profiles = Profiles::from_backup(&backup)?;
            let name = path.file_stem()?.to_str()?;
            let name = local_time(name).unwrap_or_else(|| name.chars().take(40).collect());
            (backup.controller_model == model).then_some((name, profiles))
        })
        .collect();
    if found.len() > most && most > 0 {
        let oldest = found.pop();
        found.truncate(most - 1);
        found.extend(oldest);
    }
    found
}

/// Writes a new file below `data_home`, reads it back and compares it. The
/// error is a sentence for the screen.
pub fn write(data_home: &Path, stamp: &str, backup: &Backup) -> Result<PathBuf, String> {
    if backup.pages.len() != PAGES {
        return Err("not all profile pages are there".into());
    }
    let text = backup.to_json().map_err(|e| e.to_string())?;
    let folder = data_home.join(FOLDER);
    fs::create_dir_all(&folder).map_err(|e| format!("cannot create the backup folder: {e}"))?;
    let path = folder.join(format!("{stamp}.json"));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| match e.kind() {
            io::ErrorKind::AlreadyExists => {
                "a backup with this time already exists, try again".into()
            }
            _ => format!("cannot create the file: {e}"),
        })?;
    let written = file
        .write_all(text.as_bytes())
        .and_then(|()| file.sync_all())
        .map_err(|e| format!("cannot write the file: {e}"))
        .and_then(|()| check(&path, backup));
    // Only the file made just now is ever removed.
    if written.is_err() {
        let _ = fs::remove_file(&path);
    }
    written.map(|()| path)
}

/// How the helper ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ran {
    Saved,
    /// The password window was closed.
    Cancelled,
    /// Wrong password, or this user may not.
    NotAllowed,
    Failed(Failure),
    /// It did not run as it should; what it did is not known.
    Broken(String),
}

/// Runs the helper for a controller. Tests put their own in its place.
pub type Runner = Arc<dyn Fn(&str, &[Edit]) -> Ran + Send + Sync>;

/// Asks for the password, every time, and waits for the save to end.
pub fn run_helper(controller: &str, edits: &[Edit]) -> Ran {
    let output = Command::new("/usr/bin/pkexec")
        .arg("--disable-internal-agent")
        .arg(Path::new("/").join(HELPER))
        .arg(controller)
        .args(edits.iter().map(Edit::to_string))
        .stdin(Stdio::null())
        .output();
    match output {
        Ok(output) => ran(output.status.code(), &output.stderr),
        Err(error) => Ran::Broken(format!("the password window cannot be opened: {error}")),
    }
}

pub(crate) fn ran(status: Option<i32>, stderr: &[u8]) -> Ran {
    let text = String::from_utf8_lossy(stderr);
    let line = text.lines().next().unwrap_or_default();
    let why: String = line.chars().filter(|c| !c.is_control()).take(200).collect();
    match status {
        Some(0) => Ran::Saved,
        Some(126) => Ran::Cancelled,
        Some(127) => Ran::NotAllowed,
        Some(status) => Failure::from_status(status, why).map_or_else(
            || Ran::Broken(format!("the helper ended with {status}")),
            Ran::Failed,
        ),
        None => Ran::Broken("the helper was stopped".into()),
    }
}

/// One save.
pub struct Job {
    pub root: Root,
    pub data_home: Option<PathBuf>,
    pub home: Option<PathBuf>,
    pub controller: String,
    pub model: String,
    pub firmware: String,
    /// What the window shows as stored.
    pub stored: Profiles,
    pub edits: Vec<Edit>,
}

/// How a save that went well ends, here and on the other pages.
pub const SAVED: &str = "Saved and checked.";
/// The user stopped it at the password.
pub const CANCELLED: &str = "Cancelled, nothing was saved.";

/// How a save ended is something to say at once: it did not go through, and
/// not because the user stopped it.
pub fn alarming(outcome: &str) -> bool {
    !outcome.is_empty() && outcome != SAVED && outcome != CANCELLED
}

/// What the window shows afterwards.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub text: String,
    pub backup: Option<String>,
    /// What the controller holds now, if it was read again.
    pub profiles: Option<Profiles>,
}

/// Reads, backs up, saves and reads again. Takes as long as the user needs
/// for the password.
pub fn perform(job: &Job, run: &Runner) -> Report {
    let mut report = Report {
        text: String::new(),
        backup: None,
        profiles: None,
    };
    let now = match stored::read(&job.root, &job.controller) {
        Stored::Read(now) => *now,
        Stored::Failed(why) => {
            report.text = format!("Nothing was saved: {why}.");
            return report;
        }
        Stored::NotSupported => {
            report.text = "Nothing was saved: the driver no longer offers the profiles.".into();
            return report;
        }
    };
    if now.slots != job.stored.slots {
        report.text = "Nothing was saved: the controller's settings have changed since they \
                       were read. The window now shows the new ones."
            .into();
        report.profiles = Some(now);
        return report;
    }
    let backup = now
        .backup(&job.model, &job.firmware)
        .map_err(|e| e.to_string())
        .and_then(|backup| {
            let home = job.data_home.as_deref();
            write_free(
                home.ok_or("no home folder to keep it in")?,
                &self::now(),
                &backup,
            )
        });
    let path = match backup {
        Ok(path) => tilde(&path, job.home.as_deref()),
        Err(why) => {
            report.text = format!("Nothing was saved, because the backup failed: {why}.");
            return report;
        }
    };
    report.backup = Some(format!("Backup from before the save: {path}"));
    let ran = run(&job.controller, &job.edits);
    match ran {
        Ran::Cancelled => {
            report.text = CANCELLED.into();
            return report;
        }
        Ran::NotAllowed => {
            report.text = "Nothing was saved: the password was not accepted.".into();
            return report;
        }
        _ => {}
    }
    let after = stored::read(&job.root, &job.controller);
    let expected = edited(&job.stored, &job.edits);
    let right = matches!(&after, Stored::Read(p) if p.slots == expected.slots);
    let same = matches!(&after, Stored::Read(p) if p.slots == job.stored.slots);
    report.text = match ran {
        Ran::Saved if right => SAVED.into(),
        Ran::Saved => "The save was reported as done, but the check in this window failed. \
             Click Read again. The backup is named on the Buttons page."
            .into(),
        Ran::Failed(Failure::Refused(why)) => format!("Nothing was saved: {why}."),
        Ran::Failed(Failure::PutBack(why)) if same => {
            format!("Not saved: {why}. Your old settings are back.")
        }
        Ran::Failed(failure) => format!(
            "Saving failed: {}. Some settings may have changed. The backup is named on the Buttons page.",
            failure.why()
        ),
        Ran::Broken(why) if same => format!("Nothing was saved: {why}."),
        Ran::Broken(why) => {
            format!("Saving failed: {why}. Some settings may have changed. The backup is named on the Buttons page.")
        }
        Ran::Cancelled | Ran::NotAllowed => String::new(),
    };
    if let Stored::Read(after) = after {
        report.profiles = Some(*after);
    }
    report
}

/// Like [`write`], under the next free name if two fall into one second.
fn write_free(data_home: &Path, stamp: &str, backup: &Backup) -> Result<PathBuf, String> {
    let folder = data_home.join(FOLDER);
    let free = (1..100)
        .map(|n| match n {
            1 => stamp.to_string(),
            n => format!("{stamp}-{n}"),
        })
        .find(|name| !folder.join(format!("{name}.json")).exists());
    write(data_home, &free.ok_or("too many backups at once")?, backup)
}

/// The file holds exactly what is in memory.
fn check(path: &Path, backup: &Backup) -> Result<(), String> {
    let text = fs::read_to_string(path).map_err(|e| format!("cannot read the file back: {e}"))?;
    match Backup::from_json(&text) {
        Ok(read) if read == *backup => Ok(()),
        _ => Err("the file does not read back as written".into()),
    }
}

/// The path with the home folder as `~`.
pub fn tilde(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|home| path.strip_prefix(home).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// A made-up controller: page files like the driver's, and a helper that
/// changes them without root.
#[cfg(test)]
pub mod fake {
    use super::*;
    use crate::real::sample;
    use controla_core::write::{save, Pages};
    use std::os::unix::fs::PermissionsExt;

    pub struct Files(pub PathBuf);

    impl Files {
        /// All of it below `root`, for the controller `gip0.0`.
        pub fn new(root: &Path) -> Files {
            let dir = root.join("sys/bus/xone-gip/devices/gip0.0/profiles");
            fs::create_dir_all(&dir).unwrap();
            let mut files = Files(dir);
            let mut mapping = sample::mapping();
            mapping[0] = 0x10;
            for page in 0x20..=0x2b_u8 {
                let data: &[u8] = if page % 2 == 0 {
                    &mapping
                } else {
                    &sample::curves()
                };
                files.write(page, data).unwrap();
            }
            let helper = root.join(HELPER);
            fs::create_dir_all(helper.parent().unwrap()).unwrap();
            fs::write(&helper, "").unwrap();
            fs::set_permissions(&helper, fs::Permissions::from_mode(0o755)).unwrap();
            files
        }

        fn path(&self, page: u8) -> PathBuf {
            self.0.join(format!("page_{page:02x}"))
        }

        pub fn data(&self, page: u8) -> Vec<u8> {
            let text = fs::read_to_string(self.path(page)).unwrap();
            let byte = |i: usize| u8::from_str_radix(&text[i..i + 2], 16).unwrap();
            (6..text.trim_end().len()).step_by(2).map(byte).collect()
        }

        /// The helper, working on these files.
        pub fn helper(&self) -> Runner {
            let dir = self.0.clone();
            Arc::new(move |_, edits| match save(&mut Files(dir.clone()), edits) {
                Ok(()) => Ran::Saved,
                Err(failure) => Ran::Failed(failure),
            })
        }
    }

    impl Pages for Files {
        fn read(&mut self, page: u8) -> Result<Vec<u8>, String> {
            Ok(self.data(page))
        }

        fn write(&mut self, page: u8, data: &[u8]) -> Result<(), String> {
            let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
            let text = format!("00{page:02x}{:02x}{hex}\n", data.len());
            fs::write(self.path(page), text).map_err(|e| e.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::tests::Temp;

    fn backup() -> Backup {
        let mut b = Backup::new("Pad", "1.2");
        for page in 0x20..=0x2b_u8 {
            let len = if page % 2 == 0 { 56 } else { 43 };
            b.insert_page(page, &vec![page; len]).unwrap();
        }
        b
    }

    #[test]
    fn utc_names() {
        for (seconds, name) in [
            (0, "1970-01-01-000000-UTC"),
            (951_827_696, "2000-02-29-123456-UTC"),
            (1_704_067_199, "2023-12-31-235959-UTC"),
            (1_709_251_200, "2024-03-01-000000-UTC"),
            (4_107_542_400, "2100-03-01-000000-UTC"),
        ] {
            assert_eq!(stamp(seconds), name);
        }
    }

    #[test]
    fn writes_reads_back_and_never_overwrites() {
        let t = Temp::new("save-ok");
        let path = write(&t.0, "one", &backup()).unwrap();
        assert_eq!(path, t.0.join("controla-x/backups/one.json"));
        let text = fs::read_to_string(&path).unwrap();
        assert_eq!(Backup::from_json(&text).unwrap(), backup());

        fs::write(&path, "kept").unwrap();
        let error = write(&t.0, "one", &backup()).unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        assert_eq!(fs::read_to_string(&path).unwrap(), "kept");
    }

    #[test]
    fn a_partial_or_different_file_is_not_accepted() {
        let t = Temp::new("save-partial");
        let mut partial = backup();
        partial.pages.remove("2b");
        assert!(write(&t.0, "one", &partial).is_err());
        assert!(!t.0.join("controla-x").exists());

        let path = t.0.join("other.json");
        fs::write(&path, partial.to_json().unwrap()).unwrap();
        assert!(check(&path, &backup()).is_err());
        fs::write(&path, "{").unwrap();
        assert!(check(&path, &backup()).is_err());
    }

    #[test]
    fn errors_are_sentences() {
        let t = Temp::new("save-error");
        fs::write(t.0.join("controla-x"), "in the way").unwrap();
        let error = write(&t.0, "one", &backup()).unwrap_err();
        assert!(
            error.starts_with("cannot create the backup folder: "),
            "{error}"
        );
    }

    #[test]
    fn home_becomes_a_tilde() {
        let home = Path::new("/h");
        assert_eq!(tilde(Path::new("/h/a/b"), Some(home)), "~/a/b");
        assert_eq!(tilde(Path::new("/x/b"), Some(home)), "/x/b");
        assert_eq!(tilde(Path::new("/x/b"), None), "/x/b");
    }

    use super::fake::Files;
    use controla_core::profile::{Button, Paddle};
    use controla_core::write::{Pages, Part, Value};

    fn job(temp: &Temp) -> Job {
        let root = Root::new(&temp.0);
        let Stored::Read(stored) = stored::read(&root, "gip0.0") else {
            panic!("the made-up files cannot be read");
        };
        Job {
            root,
            data_home: Some(temp.0.join("data")),
            home: Some(temp.0.clone()),
            controller: "gip0.0".into(),
            model: "Test".into(),
            firmware: "1".into(),
            stored: *stored,
            edits: vec![Edit {
                slot: 1,
                part: Part::Paddle(Paddle::RightInner),
                from: Value::Button(Button::A),
                to: Value::Button(Button::Y),
            }],
        }
    }

    fn backups(temp: &Temp) -> Vec<Backup> {
        let Ok(list) = fs::read_dir(temp.0.join("data").join(FOLDER)) else {
            return Vec::new();
        };
        list.map(|f| Backup::from_json(&fs::read_to_string(f.unwrap().path()).unwrap()).unwrap())
            .collect()
    }

    #[test]
    fn a_save_makes_a_backup_first() {
        let temp = Temp::new("save-perform");
        let files = Files::new(&temp.0);
        let old = files.data(0x22);
        let job = job(&temp);
        let report = perform(&job, &files.helper());
        assert_eq!(report.text, "Saved and checked.");
        assert!(!alarming(&report.text));
        assert_eq!(files.data(0x22)[1], 0x07);
        let kept = backups(&temp);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].page(0x22), Some(old));
        let now = report.profiles.unwrap();
        assert_eq!(now.slots, edited(&job.stored, &job.edits).slots);
        assert!(report.backup.unwrap().contains("~/data/controla-x/"));
    }

    #[test]
    fn nothing_runs_when_something_is_wrong_before() {
        let temp = Temp::new("save-before");
        let mut files = Files::new(&temp.0);
        let never: Runner = Arc::new(|_, _| panic!("the helper must not run"));
        let mut job = job(&temp);

        let mut other = files.data(0x24);
        other[44] = 5;
        files.write(0x24, &other).unwrap();
        let report = perform(&job, &never);
        assert!(report.text.contains("have changed since"), "{report:?}");
        assert!(report.profiles.is_some());
        assert!(backups(&temp).is_empty());

        job.stored = report.profiles.unwrap();
        job.data_home = None;
        let report = perform(&job, &never);
        assert!(report.text.contains("backup failed"), "{report:?}");

        fs::remove_dir_all(&files.0).unwrap();
        let report = perform(&job, &never);
        assert!(report.text.starts_with("Nothing was saved"), "{report:?}");
    }

    #[test]
    fn every_ending_is_told_as_it_is() {
        let temp = Temp::new("save-end");
        let files = Files::new(&temp.0);
        let job = job(&temp);
        let told = |ran: Ran| {
            let helper: Runner = Arc::new(move |_, _| ran.clone());
            perform(&job, &helper).text
        };
        assert_eq!(told(Ran::Cancelled), "Cancelled, nothing was saved.");
        assert!(told(Ran::NotAllowed).contains("password was not accepted"));
        // It claims to have saved, but the files say otherwise.
        assert!(told(Ran::Saved).contains("check in this window failed"));
        let failed = |f: fn(String) -> Failure| told(Ran::Failed(f("no answer".into())));
        assert_eq!(failed(Failure::Refused), "Nothing was saved: no answer.");
        assert!(failed(Failure::PutBack).contains("old settings are back"));
        assert!(failed(Failure::Damaged).contains("may have changed. The backup"));
        assert_eq!(told(Ran::Broken("x".into())), "Nothing was saved: x.");
        // Said at once is each ending but the good one and the user's own.
        assert!(!alarming(&told(Ran::Cancelled)) && !alarming(""));
        for ran in [Ran::NotAllowed, Ran::Saved, Ran::Broken("x".into())] {
            assert!(alarming(&told(ran)));
        }
        assert!(alarming(&failed(Failure::Damaged)));
        // The second to last answers with another page than before.
        let mut late = Files(files.0.clone());
        let helper: Runner = Arc::new(move |_, _| {
            let mut page = late_data(&files.0);
            page[1] = 0;
            Files(files.0.clone()).write(0x20, &page).unwrap();
            Ran::Failed(Failure::PutBack("no answer".into()))
        });
        assert!(perform(&job, &helper).text.contains("may have changed"));
        assert_eq!(late.read(0x20).unwrap()[1], 0);
    }

    fn late_data(dir: &Path) -> Vec<u8> {
        Files(dir.into()).data(0x20)
    }

    #[test]
    fn the_exit_status_of_pkexec_and_the_helper() {
        assert_eq!(ran(Some(0), b""), Ran::Saved);
        assert_eq!(ran(Some(126), b"dismissed"), Ran::Cancelled);
        assert_eq!(ran(Some(127), b""), Ran::NotAllowed);
        assert_eq!(
            ran(Some(12), b"gone\nmore"),
            Ran::Failed(Failure::Damaged("gone".into()))
        );
        assert!(matches!(ran(Some(101), b"panic"), Ran::Broken(_)));
        assert!(matches!(ran(None, b""), Ran::Broken(_)));
    }

    #[test]
    fn the_list_of_backups() {
        let temp = Temp::new("save-list");
        let _files = Files::new(&temp.0);
        assert!(list(&temp.0, "Test", 3).is_empty());
        let stored = job(&temp).stored;
        let backup = stored.backup("Test", "1").unwrap();
        for hour in 10..15 {
            write(&temp.0, &format!("2026-01-02-{hour}0304-UTC"), &backup).unwrap();
        }
        let other = stored.backup("Other", "1").unwrap();
        write(&temp.0, "2026-01-03-000000-UTC", &other).unwrap();
        let folder = temp.0.join(FOLDER);
        fs::write(folder.join("2026-01-04-000000-UTC.json"), "{}").unwrap();
        fs::create_dir(folder.join("folder.json")).unwrap();
        let names = |most| -> Vec<String> {
            let list = list(&temp.0, "Test", most);
            list.into_iter().map(|b| b.0).collect()
        };
        let time = |hour| local_time(&format!("2026-01-02-{hour}0304-UTC")).unwrap();
        assert_eq!(names(9), [14, 13, 12, 11, 10].map(time));
        assert_eq!(names(3), [14, 13, 10].map(time));
        assert_eq!(list(&temp.0, "Test", 9)[0].1.slots, stored.slots);
        for number in [2, 10] {
            let name = format!("2026-01-02-140304-UTC-{number}");
            write(&temp.0, &name, &backup).unwrap();
        }
        let same_second = names(9);
        assert!(same_second[0].ends_with(":04 (10)") && same_second[1].ends_with(":04 (2)"));
        assert_eq!(same_second[2], time(14));
        assert!(time(12).contains("2026, ") && time(12).ends_with(":03:04"));
        assert_eq!(local_time("my own copy"), None);
    }

    #[test]
    fn two_backups_in_one_second() {
        let temp = Temp::new("save-twice");
        Files::new(&temp.0);
        let backup = job(&temp).stored.backup("Test", "1").unwrap();
        let first = write_free(&temp.0, "now", &backup).unwrap();
        let second = write_free(&temp.0, "now", &backup).unwrap();
        assert!(first.ends_with("now.json") && second.ends_with("now-2.json"));
    }
}
