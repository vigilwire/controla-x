//! The `doctor` checks. They report and suggest; they never run a fix.

use crate::distro::{headers_fix, headers_package, Packages};
use crate::root::{list, read_text};
use crate::usb::{dongles, xpad_holds_a_pad, Dongle};
use crate::{Backend, BluetoothBackend, Commands, Root};
use serde::Serialize;
use std::fs;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Status {
    Ok,
    Warn,
    Fail,
    Skip,
}

/// What the first screen of the app offers, on the `driver` line only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Setup {
    /// Something of ours is missing, and there is a command for it.
    Install,
    /// Installed but not built for this kernel, with a command.
    Repair,
    /// Installed or updated: it waits for a restart.
    Restart,
}

#[derive(Clone, Debug, Serialize)]
pub struct Check {
    pub id: &'static str,
    pub status: Status,
    pub reason: String,
    /// A command to copy, or words when there is none.
    pub fix: Option<String>,
    /// Notes to read before the fix, one per line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// What to do after the fix, one per line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup: Option<Setup>,
}

/// The programs a fix that is a command starts with.
const COMMANDS: [&str; 3] = ["sudo ", "yay ", "paru "];

impl Check {
    /// The fix, if it is a command to copy and not words.
    pub fn command(&self) -> Option<&str> {
        self.fix
            .as_deref()
            .filter(|f| COMMANDS.iter().any(|c| f.starts_with(c)))
    }
}

/// Outcome of one check, before it gets its id.
struct Outcome {
    status: Status,
    reason: String,
    fix: Option<String>,
    before: Option<String>,
    after: Option<String>,
    setup: Option<Setup>,
}

fn outcome(status: Status, reason: impl Into<String>, fix: Option<String>) -> Outcome {
    Outcome {
        status,
        reason: reason.into(),
        fix,
        before: None,
        after: None,
        setup: None,
    }
}

fn ok(reason: impl Into<String>) -> Outcome {
    outcome(Status::Ok, reason, None)
}

fn skip(reason: impl Into<String>) -> Outcome {
    outcome(Status::Skip, reason, None)
}

fn warn(reason: impl Into<String>, fix: impl Into<String>) -> Outcome {
    outcome(Status::Warn, reason, Some(fix.into()))
}

fn fail(reason: impl Into<String>, fix: impl Into<String>) -> Outcome {
    outcome(Status::Fail, reason, Some(fix.into()))
}

/// An older check whose problem the `driver` line already covers: it keeps
/// its words, but neither counts nor suggests a second fix.
fn covered(o: Outcome) -> Outcome {
    match o.status {
        Status::Fail | Status::Warn => {
            // Its own hint in brackets belongs to the fix it no longer gives.
            let reason = match o.reason.rsplit_once(" (") {
                Some((words, _)) if o.reason.ends_with(')') => words,
                _ => &o.reason,
            };
            skip(format!("{reason}; see the Controla-X driver line"))
        }
        _ => o,
    }
}

pub fn doctor(root: &Root, commands: &dyn Commands) -> Vec<Check> {
    let release = read_text(&root.path("proc/sys/kernel/osrelease"))
        .filter(|r| !r.is_empty() && !r.contains(['/', '\n']) && r != "..");
    let release = release.as_deref();
    let dongles = dongles(root);
    let dongles = dongles.as_deref();
    // A controller on Bluetooth needs no dongle.
    let bluetooth = !BluetoothBackend.controllers(root).is_empty();
    let drivers = Drivers::read(root, dongles, bluetooth);
    let mut headers = headers(root, release);
    // The headers package, when the driver's command may install it.
    let headers_missing =
        (headers.status == Status::Fail).then(|| release.and_then(|r| headers_package(root, r)));
    let mut built = driver_built(root, release);
    let mut modules = modules(root, dongles, bluetooth);
    let mut binding = binding(dongles);
    if let Some(d) = &drivers {
        let xone = &d.xone;
        // Without the kernel's module folder the kernel was updated: that
        // "reboot" stays.
        let updated = release.is_some_and(|r| !root.path(&format!("usr/lib/modules/{r}")).is_dir());
        if !xone.installed && !updated {
            built = covered(built);
        }
        if !xone.ready() {
            modules = covered(modules);
            binding = covered(binding);
        } else if xone.loaded == Loaded::No && modules.status != Status::Ok {
            modules = ok("xone is not loaded: nothing is plugged in for it");
        }
    }
    let (driver, covers) = driver(root, drivers.as_ref(), headers_missing.as_ref());
    if covers.headers {
        headers = covered(headers);
    }
    let mut firmware = firmware(root, dongles);
    if covers.firmware {
        firmware = covered(firmware);
    }
    [
        ("dongle", dongle(dongles, bluetooth)),
        ("driver", driver),
        ("driver-built", built),
        ("headers", headers),
        ("modules", modules),
        ("binding", binding),
        ("firmware", firmware),
        ("secure-boot", secure_boot(root)),
        ("lockup", lockup(commands)),
    ]
    .into_iter()
    .map(|(id, o)| Check {
        id,
        status: o.status,
        reason: o.reason,
        fix: o.fix,
        before: o.before,
        after: o.after,
        setup: o.setup,
    })
    .collect()
}

const DRIVERS: &str = "usr/share/controla-x/drivers";
const RULES: &str = "controla-x-xpadneo-rules";

/// Whether a kernel module is loaded, and whose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Loaded {
    No,
    Ours,
    Other,
}

impl Loaded {
    fn read(root: &Root, module: &str) -> Self {
        let dir = root.path(&format!("sys/module/{module}"));
        if !dir.is_dir() {
            return Loaded::No;
        }
        // Ours is "<version>.cx<number>"; no file or anything else is another.
        let ours = read_text(&dir.join("version")).is_some_and(|v| {
            v.split_once(".cx").is_some_and(|(head, tail)| {
                !head.is_empty()
                    && head.chars().all(|c| c.is_ascii_digit() || c == '.')
                    && !tail.is_empty()
                    && tail.chars().all(|c| c.is_ascii_digit())
            })
        });
        if ours {
            Loaded::Ours
        } else {
            Loaded::Other
        }
    }
}

/// One of our two drivers.
struct Part {
    package: &'static str,
    installed: bool,
    loaded: Loaded,
    /// DKMS made the module for the running kernel (or a restart comes first).
    built: bool,
    /// Something is connected that this driver is for.
    wanted: bool,
    /// Other people's packages pacman replaces with ours.
    replaced: bool,
    /// The installed package's version and the loaded module's.
    version: Option<String>,
    running: Option<String>,
}

impl Part {
    fn read(
        root: &Root,
        packages: &Packages,
        (package, module, others): (&'static str, &str, [&str; 2]),
        wanted: bool,
    ) -> Self {
        Part {
            package,
            installed: packages.has(package),
            loaded: Loaded::read(root, module),
            built: built(root, module),
            wanted,
            replaced: others.iter().any(|o| packages.has(o)),
            version: packages.version(package).map(String::from),
            running: read_text(&root.path(&format!("sys/module/{module}/version"))),
        }
    }

    /// Installed, and in use or not needed now.
    fn ready(&self) -> bool {
        self.installed && (self.loaded == Loaded::Ours || self.loaded == Loaded::No && !self.wanted)
    }

    /// Installed, but there is no module a restart could load.
    fn unbuilt(&self) -> bool {
        self.installed && !self.built && (self.loaded != Loaded::Ours || self.outdated())
    }

    /// Ours runs, but another version than the one installed: older or
    /// newer. Not if either version cannot be read.
    fn outdated(&self) -> bool {
        self.installed
            && self.loaded == Loaded::Ours
            && matches!((&self.version, &self.running), (Some(v), Some(r)) if v != r)
    }
}

/// The module file where DKMS puts it. True as well if that cannot be told:
/// no kernel version, or its folder is gone after a kernel update.
fn built(root: &Root, module: &str) -> bool {
    let release = read_text(&root.path("proc/sys/kernel/osrelease"))
        .filter(|r| !r.is_empty() && !r.contains(['/', '\n']) && r != "..");
    let Some(release) = release else { return true };
    let dir = root.path(&format!("usr/lib/modules/{release}"));
    let file = format!("{module}.ko");
    !dir.is_dir()
        || list(&dir.join("updates/dkms"))
            .unwrap_or_default()
            .iter()
            .any(|n| {
                n.strip_prefix(&file)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
            })
}

struct Drivers {
    packages: Packages,
    xone: Part,
    xpadneo: Part,
}

impl Drivers {
    /// `None` without pacman.
    fn read(root: &Root, dongles: Option<&[Dongle]>, bluetooth: bool) -> Option<Self> {
        let packages = Packages::read(root)?;
        let cable = dongles.is_some_and(|d| !d.is_empty()) || xpad_holds_a_pad(root);
        let xone = (
            "controla-x-xone-dkms",
            "xone_gip",
            ["xone-dkms", "xone-dkms-git"],
        );
        let xpadneo = (
            "controla-x-xpadneo-dkms",
            "hid_xpadneo",
            ["xpadneo-dkms", "xpadneo-dkms-git"],
        );
        Some(Drivers {
            xone: Part::read(root, &packages, xone, cable),
            xpadneo: Part::read(root, &packages, xpadneo, bluetooth),
            packages,
        })
    }
}

const ANSWER_Y: &str = "pacman asks to remove your other Xbox driver: answer y.";
const NOT_BUILT: &str = "The Controla-X driver is installed, but not built for this kernel";
const HEADERS_FIRST: &str =
    "Install the kernel headers first (the line about them), then check again";
const THEN: &str = "Then restart.";
const RESTART_ONE: &str = "Restart to use the driver that is already installed.";
const FIRMWARE: &str = "For the adapter and the cable, first install xone-dongle-firmware \
                        from the AUR (Microsoft's firmware, not included here)";
const DOWNLOAD: &str = "Microsoft's firmware for the adapter is downloaded from Microsoft.";
const FIRMWARE_PACKAGE: &str = "xone-dongle-firmware";
/// Without an AUR helper: the AUR's own way, in a new empty folder.
const AUR_BY_HAND: &str = "sudo pacman -S --needed base-devel git && cd \"$(mktemp -d)\" && \
                           git clone -q https://aur.archlinux.org/xone-dongle-firmware.git && \
                           cd xone-dongle-firmware && makepkg -si";

/// How to get the firmware from the AUR here.
fn firmware_command(root: &Root) -> String {
    match ["yay", "paru"]
        .into_iter()
        .find(|helper| root.path(&format!("usr/bin/{helper}")).exists())
    {
        Some(helper) => format!("{helper} -S --needed {FIRMWARE_PACKAGE}"),
        None => AUR_BY_HAND.into(),
    }
}

/// Other lines whose fix the driver's command does.
#[derive(Default)]
struct Parts {
    headers: bool,
    firmware: bool,
}

/// The `driver` line, and which other lines its command covers.
/// `headers` is `None` while they are there, `Some(None)` when missing but
/// no package can be named.
fn driver(
    root: &Root,
    drivers: Option<&Drivers>,
    headers: Option<&Option<String>>,
) -> (Outcome, Parts) {
    let Some(d) = drivers else {
        return (
            skip("the Controla-X driver is for Arch and Omarchy so far"),
            Parts::default(),
        );
    };
    // The command for the headers; `Err` when they are missing without one.
    let headers = match headers {
        None => Ok(None),
        Some(Some(package)) => Ok(Some(format!("sudo pacman -S --needed {package}"))),
        Some(None) => Err(()),
    };
    let (xone, xpadneo) = (&d.xone, &d.xpadneo);
    let (status, reason) = match (xone.installed, xpadneo.installed) {
        (true, true) if xone.unbuilt() || xpadneo.unbuilt() => {
            let mut o = outcome(Status::Warn, NOT_BUILT, None);
            let Ok(install) = headers else {
                o.fix = Some(HEADERS_FIRST.into());
                return (o, Parts::default());
            };
            let parts_in = Parts {
                headers: install.is_some(),
                firmware: false,
            };
            let parts: Vec<String> = install
                .into_iter()
                .chain(["sudo dkms autoinstall".into()])
                .collect();
            o.fix = Some(parts.join(" && "));
            o.after = Some(THEN.into());
            o.setup = Some(Setup::Repair);
            return (o, parts_in);
        }
        (true, true) if !(xone.ready() && xpadneo.ready()) => {
            let reason = "The Controla-X driver is installed. Restart to use it.";
            return (restart(reason), Parts::default());
        }
        (true, true) if xone.outdated() || xpadneo.outdated() => {
            let reason = "The Controla-X driver was updated. Restart to use the new version.";
            return (restart(reason), Parts::default());
        }
        (true, true) => {
            let used = [xone, xpadneo].iter().any(|p| p.loaded == Loaded::Ours);
            let o = ok(if used {
                "The Controla-X driver is in use"
            } else {
                "The Controla-X driver is installed"
            });
            return (o, Parts::default());
        }
        (false, false) if xone.loaded != Loaded::No || xpadneo.loaded != Loaded::No => (
            Status::Warn,
            "Another Xbox driver is in use: some settings cannot be changed",
        ),
        (false, false) => (Status::Fail, "The Controla-X driver is not installed"),
        (false, true) => (
            Status::Warn,
            "The Controla-X driver for the adapter and the cable is not installed",
        ),
        (true, false) => (
            Status::Warn,
            "The Controla-X driver for Bluetooth is not installed",
        ),
    };
    let mut o = outcome(status, reason, None);
    // Words instead of a command; the one already installed still waits.
    let waiting = [xone, xpadneo]
        .iter()
        .any(|p| p.installed && (!p.ready() || p.outdated()));
    let words = |mut o: Outcome, text: &str| {
        o.fix = Some(text.into());
        o.after = waiting.then(|| RESTART_ONE.into());
        (o, Parts::default())
    };
    let Ok(install_headers) = headers else {
        return words(o, HEADERS_FIRST);
    };
    let no_firmware = !xone.installed && !d.packages.has(FIRMWARE_PACKAGE);
    // Only a controller on Bluetooth, and its driver missing: that alone,
    // without the firmware.
    let bluetooth_alone = no_firmware && xpadneo.wanted && !xone.wanted && !xpadneo.installed;
    let offer: Vec<&Part> = [xone, xpadneo]
        .into_iter()
        .filter(|p| !p.installed && !(bluetooth_alone && p.package == xone.package))
        .collect();
    let mut names: Vec<&str> = offer.iter().map(|p| p.package).collect();
    let bluetooth = offer.iter().any(|p| p.package == xpadneo.package);
    if bluetooth && !d.packages.has("xpadneo") && !d.packages.has(RULES) {
        names.push(RULES);
    }
    if !names.iter().all(|n| one_file(root, n)) {
        return words(
            o,
            "The driver files are missing: install the Controla-X package again, \
             then check again",
        );
    }
    let files: Vec<String> = names
        .iter()
        .map(|n| format!("/{DRIVERS}/{n}-*.pkg.tar.zst"))
        .collect();
    let firmware = no_firmware && !bluetooth_alone;
    let with_headers = install_headers.is_some();
    let parts: Vec<String> = install_headers
        .into_iter()
        .chain(firmware.then(|| firmware_command(root)))
        .chain([format!("sudo pacman -U {}", files.join(" "))])
        .collect();
    o.fix = Some(parts.join(" && "));
    let mut before = Vec::new();
    if firmware {
        before.push(DOWNLOAD);
    }
    if offer.iter().any(|p| p.replaced) {
        before.push(ANSWER_Y);
    }
    o.before = (!before.is_empty()).then(|| before.join("\n"));
    let mut after = vec![THEN];
    if bluetooth_alone {
        after.push(FIRMWARE);
    }
    o.after = Some(after.join("\n"));
    // One of ours is there and nothing connected wants the other: the
    // health line offers it, but no first screen asks for it.
    let unwanted = offer.iter().all(|p| !p.wanted);
    let one_there = xone.installed || xpadneo.installed;
    o.setup = (!(one_there && unwanted)).then_some(Setup::Install);
    let covers = Parts {
        headers: with_headers,
        firmware,
    };
    (o, covers)
}

fn restart(reason: &str) -> Outcome {
    let mut o = outcome(Status::Warn, reason, None);
    o.setup = Some(Setup::Restart);
    o
}

/// Exactly one package file of this name, so the pattern in the command
/// finds just it.
fn one_file(root: &Root, name: &str) -> bool {
    let prefix = format!("{name}-");
    let found = root
        .list(DRIVERS)
        .unwrap_or_default()
        .into_iter()
        .filter(|f| {
            f.strip_prefix(&prefix)
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
                && f.ends_with(".pkg.tar.zst")
                && root.path(DRIVERS).join(f).is_file()
        })
        .count();
    found == 1
}

fn dongle(dongles: Option<&[Dongle]>, bluetooth: bool) -> Outcome {
    match dongles {
        None => skip("cannot list USB devices"),
        Some([]) if bluetooth => ok("no wireless dongle plugged in; a controller is on Bluetooth"),
        // Nothing to fix: many people have no dongle at all.
        Some([]) => skip("no wireless dongle plugged in (fine with a cable or Bluetooth)"),
        Some(found) => {
            let ids: Vec<_> = found
                .iter()
                .map(|d| format!("045e:{}", d.product))
                .collect();
            ok(format!("wireless dongle plugged in ({})", ids.join(", ")))
        }
    }
}

/// Looks for `xone_gip.ko*`, without following links (`build`, `source`).
fn has_module(dir: &Path, top: bool) -> bool {
    list(dir).unwrap_or_default().iter().any(|name| {
        let path = dir.join(name);
        let Ok(meta) = fs::symlink_metadata(&path) else {
            return false;
        };
        if meta.is_dir() {
            !(top && (name == "build" || name == "source")) && has_module(&path, false)
        } else {
            name.strip_prefix("xone_gip.ko")
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
        }
    })
}

fn driver_built(root: &Root, release: Option<&str>) -> Outcome {
    let Some(release) = release else {
        return skip("cannot read the running kernel version");
    };
    let dir = root.path(&format!("usr/lib/modules/{release}"));
    if has_module(&dir, true) {
        ok(format!("xone is built for kernel {release}"))
    } else if !dir.is_dir() {
        fail(
            format!("no module folder for the running kernel {release}"),
            "reboot if you just updated the kernel; if not, reinstall xone",
        )
    } else {
        fail(
            format!("xone is not built for kernel {release} (install xone if you never did)"),
            "sudo dkms autoinstall",
        )
    }
}

fn headers(root: &Root, release: Option<&str>) -> Outcome {
    let Some(release) = release else {
        return skip("cannot read the running kernel version");
    };
    // `build` is a link to the headers; a dangling one counts as missing.
    if root
        .path(&format!("usr/lib/modules/{release}/build"))
        .exists()
    {
        ok("kernel headers are installed")
    } else {
        fail(
            format!("kernel headers for {release} are missing"),
            headers_fix(root, release),
        )
    }
}

fn modules(root: &Root, dongles: Option<&[Dongle]>, bluetooth: bool) -> Outcome {
    let Some(text) = read_text(&root.path("proc/modules")) else {
        return skip("cannot read the list of loaded modules");
    };
    let loaded = |name: &str| {
        text.lines()
            .any(|l| l.split_whitespace().next() == Some(name))
    };
    let missing: Vec<&str> = ["xone_gip", "xone_dongle"]
        .into_iter()
        .filter(|m| !loaded(m))
        .collect();
    if missing.is_empty() {
        return ok("xone_gip and xone_dongle are loaded");
    }
    let reason = format!("not loaded: {}", missing.join(", "));
    let fix = missing
        .iter()
        .map(|m| format!("sudo modprobe {m}"))
        .collect::<Vec<_>>()
        .join(" && ");
    // A cable user without a dongle does not need the dongle module, and a
    // controller on Bluetooth needs neither.
    let no_dongle = dongles.is_some_and(<[Dongle]>::is_empty);
    if no_dongle && bluetooth {
        ok(format!("{reason} (a controller is on Bluetooth)"))
    } else if no_dongle && missing == ["xone_dongle"] {
        ok(format!("{reason} (only the dongle needs it)"))
    } else {
        fail(reason, fix)
    }
}

fn binding(dongles: Option<&[Dongle]>) -> Outcome {
    let bound: Vec<&Option<String>> = dongles
        .unwrap_or_default()
        .iter()
        .filter_map(|d| d.driver.as_ref())
        .collect();
    if bound.is_empty() {
        return skip("no dongle interface to look at");
    }
    match bound.iter().find(|d| d.as_deref() != Some("xone-dongle")) {
        None => ok("dongle is handled by xone-dongle"),
        Some(None) => fail(
            "dongle has no driver bound to it (after the fix, unplug it and plug it back)",
            "sudo modprobe xone_dongle",
        ),
        Some(Some(other)) => {
            let reason = format!("dongle was taken by the driver {other}");
            if other == "mt76x2u" || other == "xpad" {
                fail(
                    format!("{reason} (reboot after the fix)"),
                    format!(
                        "echo 'blacklist {other}' | sudo tee /etc/modprobe.d/controla-x-blacklist.conf"
                    ),
                )
            } else {
                fail(
                    reason,
                    format!("release the dongle from {other}, then unplug it and plug it back"),
                )
            }
        }
    }
}

fn firmware(root: &Root, dongles: Option<&[Dongle]>) -> Outcome {
    let found = dongles.unwrap_or_default();
    if found.is_empty() {
        return skip("no dongle plugged in, so no firmware to look for");
    }
    for dongle in found {
        let file = format!("xone_dongle_{}.bin", dongle.product);
        let present = ["", ".zst", ".xz"].iter().any(|ext| {
            root.path(&format!("usr/lib/firmware/{file}{ext}"))
                .is_file()
        });
        if !present {
            return fail(
                format!("firmware file /usr/lib/firmware/{file} is missing"),
                "install the xone dongle firmware package for your distribution, \
                 then unplug the dongle and plug it back",
            );
        }
    }
    ok("dongle firmware file is present")
}

fn secure_boot(root: &Root) -> Outcome {
    let dir = "sys/firmware/efi/efivars";
    let value = root
        .list(dir)
        .unwrap_or_default()
        .iter()
        .find(|n| n.starts_with("SecureBoot-"))
        .and_then(|n| fs::read(root.path(dir).join(n)).ok())
        .and_then(|bytes| bytes.last().copied());
    match value {
        Some(0) => ok("Secure Boot is off"),
        Some(1) => warn(
            "Secure Boot is on: modules must be signed",
            "sign the xone modules (see your distribution's Secure Boot guide) \
             or turn Secure Boot off in the firmware setup",
        ),
        _ => skip("cannot read the Secure Boot state"),
    }
}

fn lockup(commands: &dyn Commands) -> Outcome {
    let (mut lines, mut invalid, mut timeout) = (0u64, 0u64, false);
    let mut recovered = false;
    let read = commands.lines(
        "journalctl",
        &["-k", "-b", "--no-pager", "-o", "cat"],
        &mut |line| {
            // journalctl's own notes ("-- No entries --") are not log lines.
            if !line.starts_with("-- ") {
                lines += 1;
            }
            if line.contains("process failed: -22") {
                invalid += 1;
                recovered = false;
            }
            if line.contains("xone") && line.contains("failed: -110") {
                timeout = true;
                recovered = false;
            }
            // A controller that registers after the last error means it works again.
            if line.starts_with("input: ") && line.contains("/gip") {
                recovered = true;
            }
        },
    );
    // Without permission journalctl can succeed and print nothing.
    if !read || lines == 0 {
        return skip("cannot read the kernel log");
    }
    if (invalid >= 20 || timeout) && recovered {
        warn(
            "the dongle had errors since the last boot, but a controller connected after that",
            "nothing to do now; if it comes back, use another USB port",
        )
    } else if invalid >= 20 || timeout {
        fail(
            "the kernel log shows the dongle locked up",
            "unplug the dongle for 10 seconds and plug it into another USB port \
             (a reboot does not help)",
        )
    } else {
        ok("no dongle lock-up in the kernel log")
    }
}
