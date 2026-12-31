mod common;

use common::{Fake, FakeCommands, RELEASE};
use controla_core::{doctor, AllBackends, Backend, Check, Setup, Status};
use std::fs;

const NOT_INSTALLED: &str = "The Controla-X driver is not installed";
const OTHER: &str = "Another Xbox driver is in use: some settings cannot be changed";
const NO_BLUETOOTH: &str = "The Controla-X driver for Bluetooth is not installed";
const NO_CABLE: &str = "The Controla-X driver for the adapter and the cable is not installed";
const RESTART: &str = "The Controla-X driver is installed. Restart to use it.";
const IN_USE: &str = "The Controla-X driver is in use";
const INSTALLED: &str = "The Controla-X driver is installed";
const UPDATED: &str = "The Controla-X driver was updated. Restart to use the new version.";
const NOT_ARCH: &str = "the Controla-X driver is for Arch and Omarchy so far";
const ANSWER_Y: &str = "pacman asks to remove your other Xbox driver: answer y.";
const THEN: &str = "Then restart.";
const RESTART_ONE: &str = "Restart to use the driver that is already installed.";
const FIRMWARE: &str = "For the adapter and the cable, first install xone-dongle-firmware \
                        from the AUR (Microsoft's firmware, not included here)";

const DOWNLOAD: &str = "Microsoft's firmware for the adapter is downloaded from Microsoft.";
const YAY: &str = "yay -S --needed xone-dongle-firmware";
const PARU: &str = "paru -S --needed xone-dongle-firmware";
const AUR: &str = "sudo pacman -S --needed base-devel git && cd \"$(mktemp -d)\" && \
                   git clone -q https://aur.archlinux.org/xone-dongle-firmware.git && \
                   cd xone-dongle-firmware && makepkg -si";
const HEADERS: &str = "sudo pacman -S --needed linux-headers";
const HEADERS_FIRST: &str =
    "Install the kernel headers first (the line about them), then check again";
const FILES_MISSING: &str = "The driver files are missing: install the Controla-X package again, \
                             then check again";

const DIR: &str = "/usr/share/controla-x/drivers";
const XONE: &str = "/usr/share/controla-x/drivers/controla-x-xone-dkms-*.pkg.tar.zst";
const XPADNEO: &str = "/usr/share/controla-x/drivers/controla-x-xpadneo-dkms-*.pkg.tar.zst";
const RULES: &str = "/usr/share/controla-x/drivers/controla-x-xpadneo-rules-*.pkg.tar.zst";

fn checks(f: &Fake) -> Vec<Check> {
    doctor(&f.root(), &FakeCommands::quiet())
}

fn check(f: &Fake, id: &str) -> Check {
    checks(f).into_iter().find(|c| c.id == id).unwrap()
}

fn driver(f: &Fake) -> Check {
    check(f, "driver")
}

fn fix(c: &Check) -> &str {
    c.fix.as_deref().unwrap_or("")
}

fn before(c: &Check) -> Vec<&str> {
    c.before
        .as_deref()
        .map(|b| b.lines().collect())
        .unwrap_or_default()
}

fn after(c: &Check) -> Vec<&str> {
    c.after
        .as_deref()
        .map(|b| b.lines().collect())
        .unwrap_or_default()
}

/// The packages the command installs from our files, as written in it: its
/// last part.
fn offered(c: &Check) -> Vec<&str> {
    let command = fix(c);
    assert!(!command.contains('\n'), "{command}");
    let rest = match command.rsplit_once(" && sudo pacman -U ") {
        Some((_, rest)) => rest,
        None => match command.strip_prefix("sudo pacman -U ") {
            Some(rest) => rest,
            None => return Vec::new(),
        },
    };
    let files: Vec<&str> = rest.split(' ').collect();
    for file in &files {
        assert!(
            file.starts_with(DIR) && file.ends_with(".pkg.tar.zst"),
            "{file}"
        );
    }
    files
}

fn remove(f: &Fake, p: &str) {
    let path = f.path(p);
    if path.is_dir() {
        fs::remove_dir_all(path).unwrap();
    } else {
        fs::remove_file(path).unwrap();
    }
}

fn unpack(f: &Fake, folder: &str) {
    remove(f, &format!("var/lib/pacman/local/{folder}"));
}

/// Neither of our drivers installed, nothing loaded.
fn fresh(f: &Fake) {
    unpack(f, "controla-x-xone-dkms-0.6.2.cx1-1");
    unpack(f, "controla-x-xpadneo-dkms-0.10.6.cx1-1");
    remove(f, "sys/module");
    remove(f, &format!("usr/lib/modules/{RELEASE}/updates"));
    f.write("proc/modules", "");
    remove(f, "sys/bus/usb/devices/1-2:1.0/driver");
}

/// A Series X on a cable, held by the kernel's xpad.
fn cable_on_xpad(f: &Fake) {
    f.usb("3-1", "045e", "0b12", Some("xpad"));
}

/// A Series X on Bluetooth, held by `driver`.
fn on_bluetooth(f: &Fake, driver: &str) {
    let d = f.hid(
        "0005:045E:0B13.0012",
        Some(driver),
        "0005:0000045E:0000028E",
        "Xbox Wireless Controller",
    );
    f.hid_input(&d, 31, common::GAMEPAD_KEYS, Some(21));
}

fn no_fail_and_no_fix(f: &Fake, ids: &[&str]) {
    for c in checks(f).into_iter().filter(|c| ids.contains(&c.id)) {
        assert_ne!(c.status, Status::Fail, "{}: {}", c.id, c.reason);
        assert!(c.fix.is_none(), "{}: {:?}", c.id, c.fix);
        // No hint left that belongs to another fix.
        for hint in ["install xone", "after the fix"] {
            assert!(!c.reason.contains(hint), "{}: {}", c.id, c.reason);
        }
    }
}

#[test]
fn ours_in_use() {
    let f = Fake::healthy();
    let c = driver(&f);
    assert_eq!((c.status, c.reason.as_str()), (Status::Ok, IN_USE));
    assert!(c.fix.is_none() && c.before.is_none() && c.after.is_none());
    // Ours on Bluetooth too.
    on_bluetooth(&f, "xpadneo");
    f.module("hid_xpadneo", Some("0.10.6.cx1"));
    assert_eq!(driver(&f).reason, IN_USE);
}

#[test]
fn nothing_connected_is_fine() {
    let f = Fake::healthy();
    remove(&f, "sys/module");
    remove(&f, "sys/bus/usb/devices/1-2");
    remove(&f, "sys/bus/usb/devices/1-2:1.0");
    f.write("proc/modules", "");
    let c = driver(&f);
    assert_eq!((c.status, c.reason.as_str()), (Status::Ok, INSTALLED));
    // Nothing is plugged in, so xone not being loaded is no problem.
    assert_ne!(check(&f, "modules").status, Status::Fail);
    assert!(checks(&f).iter().all(|c| c.status != Status::Fail));
}

#[test]
fn not_installed_and_nothing_to_talk_to() {
    let f = Fake::healthy();
    fresh(&f);
    let c = driver(&f);
    assert_eq!((c.status, c.reason.as_str()), (Status::Fail, NOT_INSTALLED));
    // Omarchy has "xpadneo": no rules package.
    assert_eq!(fix(&c), format!("sudo pacman -U {XONE} {XPADNEO}"));
    assert!(before(&c).is_empty());
    assert_eq!(after(&c), [THEN]);
    assert_eq!(c.setup, Some(Setup::Install));
    // The old checks do not add a second, other fix.
    no_fail_and_no_fix(&f, &["driver-built", "modules", "binding"]);
}

#[test]
fn another_driver_runs() {
    let f = Fake::healthy();
    fresh(&f);
    f.package("xone-dkms-git", "0.6.0.r6-1");
    f.package("xpadneo-dkms-git", "0.10.5.r3-1");
    f.module("xone_gip", Some("0.6.0.r6"));
    let c = driver(&f);
    assert_eq!((c.status, c.reason.as_str()), (Status::Warn, OTHER));
    assert_eq!(offered(&c), [XONE, XPADNEO]);
    assert_eq!(before(&c), [ANSWER_Y]);
    assert_eq!(after(&c), [THEN]);
    assert_eq!(c.setup, Some(Setup::Install));
    // Only the Bluetooth one runs: still another driver.
    remove(&f, "sys/module");
    f.module("hid_xpadneo", Some("v0.10.5"));
    assert_eq!(driver(&f).reason, OTHER);
}

#[test]
fn other_peoples_packages_ask_for_y() {
    for name in [
        "xone-dkms",
        "xone-dkms-git",
        "xpadneo-dkms",
        "xpadneo-dkms-git",
    ] {
        let f = Fake::healthy();
        fresh(&f);
        f.package(name, "1.0-1");
        assert!(before(&driver(&f)).contains(&ANSWER_Y), "{name}");
    }
    // Only for the driver the command replaces.
    let f = Fake::healthy();
    f.package("xone-dkms", "0.6.0-1");
    unpack(&f, "controla-x-xpadneo-dkms-0.10.6.cx1-1");
    let c = driver(&f);
    assert_eq!(c.reason, NO_BLUETOOTH);
    assert!(!before(&c).contains(&ANSWER_Y));
    // Names that only begin alike are other packages.
    let f = Fake::healthy();
    fresh(&f);
    f.package("xone-dkms-gitlab", "1-1");
    f.package("xpadneo-dkms-extra", "1-1");
    assert!(!before(&driver(&f)).contains(&ANSWER_Y));
}

#[test]
fn plain_arch_gets_the_rules() {
    let f = Fake::healthy();
    fresh(&f);
    unpack(&f, "xpadneo-0.10.5-2");
    unpack(&f, "linux-omarchy-xpadneo-1:7.3.11-2");
    assert_eq!(offered(&driver(&f)), [XONE, XPADNEO, RULES]);
    // xpadneo-dkms is not "xpadneo".
    f.package("xpadneo-dkms", "0.10.5-1");
    let c = driver(&f);
    assert_eq!(offered(&c), [XONE, XPADNEO, RULES]);
    assert_eq!(before(&c), [ANSWER_Y]);
    // Our rules already there stand in for "xpadneo".
    f.package("controla-x-xpadneo-rules", "0.10.6.cx1-1");
    assert_eq!(offered(&driver(&f)), [XONE, XPADNEO]);
    // The kernel's module package is not "xpadneo" either.
    unpack(&f, "controla-x-xpadneo-rules-0.10.6.cx1-1");
    f.package("linux-omarchy-xpadneo", "1:7.3.11-2");
    assert_eq!(offered(&driver(&f)), [XONE, XPADNEO, RULES]);
}

#[test]
fn one_of_the_two() {
    let f = Fake::healthy();
    unpack(&f, "controla-x-xpadneo-dkms-0.10.6.cx1-1");
    let c = driver(&f);
    assert_eq!((c.status, c.reason.as_str()), (Status::Warn, NO_BLUETOOTH));
    assert_eq!(fix(&c), format!("sudo pacman -U {XPADNEO}"));
    assert!(before(&c).is_empty());
    assert_eq!(after(&c), [THEN]);
    // Nothing on Bluetooth wants it: the line offers it, no first screen.
    assert!(c.setup.is_none());
    on_bluetooth(&f, "xpadneo");
    assert_eq!(driver(&f).setup, Some(Setup::Install));
    // Without the firmware it is the same: xone is not offered.
    unpack(&f, "xone-dongle-firmware-2.0.0-1");
    assert_eq!(fix(&driver(&f)), format!("sudo pacman -U {XPADNEO}"));

    let f = Fake::healthy();
    unpack(&f, "controla-x-xone-dkms-0.6.2.cx1-1");
    remove(&f, "sys/module");
    let c = driver(&f);
    assert_eq!((c.status, c.reason.as_str()), (Status::Warn, NO_CABLE));
    assert_eq!(fix(&c), format!("sudo pacman -U {XONE}"));
    assert!(before(&c).is_empty());
    // Without the firmware: that first.
    unpack(&f, "xone-dongle-firmware-2.0.0-1");
    let c = driver(&f);
    assert_eq!(fix(&c), format!("{AUR} && sudo pacman -U {XONE}"));
    assert_eq!(before(&c), [DOWNLOAD]);
    assert_eq!(after(&c), [THEN]);
}

#[test]
fn bluetooth_only_has_no_fail() {
    let f = Fake::healthy();
    unpack(&f, "controla-x-xone-dkms-0.6.2.cx1-1");
    unpack(&f, "xone-dongle-firmware-2.0.0-1");
    remove(&f, "sys/module");
    remove(&f, &format!("usr/lib/modules/{RELEASE}/updates"));
    remove(&f, "sys/bus/usb/devices/1-2");
    remove(&f, "sys/bus/usb/devices/1-2:1.0");
    f.write("proc/modules", "");
    for connected in [false, true] {
        if connected {
            on_bluetooth(&f, "xpadneo");
            f.module("hid_xpadneo", Some("0.10.6.cx1"));
        }
        for c in checks(&f) {
            assert_ne!(c.status, Status::Fail, "{connected} {}: {}", c.id, c.reason);
        }
        let c = driver(&f);
        assert_eq!((c.status, c.reason.as_str()), (Status::Warn, NO_CABLE));
        // The Bluetooth driver is there: the rest comes with the firmware.
        assert_eq!(fix(&c), format!("{AUR} && sudo pacman -U {XONE}"));
        assert_eq!(before(&c), [DOWNLOAD]);
        assert_eq!(after(&c), [THEN]);
        // Nothing on the adapter or the cable wants it: no first screen.
        assert!(c.setup.is_none());
    }
    f.usb("1-2", "045e", "02fe", None);
    assert_eq!(driver(&f).setup, Some(Setup::Install));
}

#[test]
fn restart_needed() {
    // Another xone still loaded.
    let f = Fake::healthy();
    f.module("xone_gip", Some("0.6.0.r6"));
    remove(&f, "sys/bus/usb/devices/1-2:1.0/driver");
    f.link(
        "sys/bus/usb/devices/1-2:1.0/driver",
        "../../../drivers/mt76x2u",
    );
    let c = driver(&f);
    assert_eq!((c.status, c.reason.as_str()), (Status::Warn, RESTART));
    assert!(c.fix.is_none() && c.before.is_none() && c.after.is_none());
    assert_eq!(c.setup, Some(Setup::Restart));
    // The restart fixes these too: no second fix.
    remove(&f, "sys/bus/usb/devices/1-2:1.0/driver");
    f.link(
        "sys/bus/usb/devices/1-2:1.0/driver",
        "../../../drivers/xpad",
    );
    f.write("proc/modules", "");
    no_fail_and_no_fix(&f, &["modules", "binding"]);
    // Not built for this kernel: a restart does not help, so that stays.
    remove(&f, &format!("usr/lib/modules/{RELEASE}/updates"));
    let c = check(&f, "driver-built");
    assert_eq!(c.status, Status::Fail);
    assert!(fix(&c).contains("dkms autoinstall"));

    // Nothing loaded, but the kernel's xpad holds a pad on the cable.
    let f = Fake::healthy();
    remove(&f, "sys/module");
    remove(&f, "sys/bus/usb/devices/1-2");
    remove(&f, "sys/bus/usb/devices/1-2:1.0");
    cable_on_xpad(&f);
    assert_eq!(driver(&f).reason, RESTART);
    // xpad with another maker's pad is no reason.
    let f = Fake::healthy();
    remove(&f, "sys/module");
    remove(&f, "sys/bus/usb/devices/1-2");
    remove(&f, "sys/bus/usb/devices/1-2:1.0");
    f.usb("3-1", "046d", "c21d", Some("xpad"));
    assert_eq!(driver(&f).reason, INSTALLED);

    // A controller on Bluetooth with the kernel's own xpadneo, or none.
    let f = Fake::healthy();
    on_bluetooth(&f, "xpadneo");
    f.module("hid_xpadneo", Some("0.10.5"));
    assert_eq!(driver(&f).reason, RESTART);
    remove(&f, "sys/module/hid_xpadneo");
    assert_eq!(driver(&f).reason, RESTART);
}

#[test]
fn a_missing_package_comes_before_restart() {
    let f = Fake::healthy();
    unpack(&f, "controla-x-xpadneo-dkms-0.10.6.cx1-1");
    f.module("xone_gip", Some("0.6.0.r6"));
    let c = driver(&f);
    assert_eq!(c.reason, NO_BLUETOOTH);
    assert_eq!(after(&c), [THEN]);
}

#[test]
fn malformed_versions_are_not_ours() {
    for version in [
        Some(""),
        Some("0.6.0.cx"),
        Some("cx1"),
        Some("0.6.2.cx1 extra"),
        Some("\u{1}\u{2}.cx1"),
        None,
    ] {
        let f = Fake::healthy();
        f.module("xone_gip", None);
        if let Some(v) = version {
            f.write("sys/module/xone_gip/version", v);
        } else {
            remove(&f, "sys/module/xone_gip/version");
        }
        assert_eq!(driver(&f).reason, RESTART, "{version:?}");
    }
    let f = Fake::healthy();
    f.write(
        "sys/module/xone_gip/version",
        [0xff, 0xfe, b'.', b'c', b'x'],
    );
    assert_eq!(driver(&f).reason, RESTART);
    // A broken pacman folder name is no package.
    let f = Fake::healthy();
    fresh(&f);
    f.package("controla-x-xone-dkms", "");
    f.mkdir("var/lib/pacman/local/-0.6.2.cx1-1");
    f.write(
        "var/lib/pacman/local/controla-x-xpadneo-dkms-0.10.6.cx1-1",
        "",
    );
    assert_eq!(driver(&f).reason, NOT_INSTALLED);
}

#[test]
fn not_arch_is_skipped_and_the_rest_as_before() {
    let f = Fake::healthy();
    fresh(&f);
    remove(&f, "var/lib/pacman");
    f.write("etc/os-release", "ID=fedora\n");
    let c = driver(&f);
    assert_eq!((c.status, c.reason.as_str()), (Status::Skip, NOT_ARCH));
    assert!(c.fix.is_none() && c.setup.is_none());
    assert_eq!(check(&f, "driver-built").status, Status::Fail);
    assert_eq!(check(&f, "modules").status, Status::Fail);
    assert!(fix(&check(&f, "modules")).contains("sudo modprobe"));
}

#[test]
fn headers_first() {
    let f = Fake::healthy();
    fresh(&f);
    f.write(&format!("usr/lib/modules/{RELEASE}/pkgbase"), "linux\n");
    remove(&f, &format!("usr/lib/modules/{RELEASE}/build"));
    let c = driver(&f);
    assert_eq!(c.status, Status::Fail);
    // One command: the headers first, so DKMS can build the driver.
    assert_eq!(
        fix(&c),
        format!("{HEADERS} && sudo pacman -U {XONE} {XPADNEO}")
    );
    assert!(c.before.is_none());
    assert_eq!(after(&c), [THEN]);
    assert_eq!(c.setup, Some(Setup::Install));
    // So the headers line asks for nothing of its own.
    let headers = check(&f, "headers");
    assert_eq!(headers.status, Status::Skip);
    assert!(headers.fix.is_none(), "{:?}", headers.fix);
    assert!(headers.reason.ends_with("see the Controla-X driver line"));

    // A package that cannot be named: words, as before, and the headers line
    // keeps its own.
    remove(&f, &format!("usr/lib/modules/{RELEASE}/pkgbase"));
    let c = driver(&f);
    assert_eq!(fix(&c), HEADERS_FIRST);
    assert!(c.before.is_none() && c.after.is_none() && c.setup.is_none());
    assert_eq!(check(&f, "headers").status, Status::Fail);
}

#[test]
fn the_headers_line_alone() {
    // Our drivers work: the headers line keeps its own command.
    let f = Fake::healthy();
    f.write(&format!("usr/lib/modules/{RELEASE}/pkgbase"), "linux\n");
    remove(&f, &format!("usr/lib/modules/{RELEASE}/build"));
    assert_eq!(driver(&f).reason, IN_USE);
    let headers = check(&f, "headers");
    assert_eq!(headers.status, Status::Fail);
    assert_eq!(
        fix(&headers),
        "sudo pacman -S linux-headers && sudo dkms autoinstall"
    );
    // Without dkms yet there is nothing to build: the headers alone.
    unpack(&f, "dkms-3.4.5-1");
    assert_eq!(fix(&check(&f, "headers")), "sudo pacman -S linux-headers");
}

#[test]
fn words_only_still_say_restart() {
    // Bluetooth installed, not restarted yet.
    let f = Fake::healthy();
    unpack(&f, "controla-x-xone-dkms-0.6.2.cx1-1");
    unpack(&f, "xone-dongle-firmware-2.0.0-1");
    remove(&f, "sys/module");
    remove(&f, "sys/bus/usb/devices/1-2");
    remove(&f, "sys/bus/usb/devices/1-2:1.0");
    on_bluetooth(&f, "xpadneo");
    f.module("hid_xpadneo", Some("0.10.5"));
    // With a command, its own "Then restart." covers it.
    assert_eq!(after(&driver(&f)), [THEN]);
    // Words only: our files are gone.
    remove(
        &f,
        "usr/share/controla-x/drivers/controla-x-xone-dkms-0.6.2.cx1-1-any.pkg.tar.zst",
    );
    let c = driver(&f);
    assert_eq!((c.reason.as_str(), fix(&c)), (NO_CABLE, FILES_MISSING));
    assert_eq!(after(&c), [RESTART_ONE]);
    assert!(c.setup.is_none());
    // In use already: nothing to restart.
    f.module("hid_xpadneo", Some("0.10.6.cx1"));
    assert!(driver(&f).after.is_none());
}

#[test]
fn a_kernel_update_keeps_its_reboot() {
    let f = Fake::healthy();
    fresh(&f);
    remove(&f, &format!("usr/lib/modules/{RELEASE}"));
    let c = check(&f, "driver-built");
    assert_eq!(c.status, Status::Fail);
    assert!(fix(&c).contains("reboot"));
}

#[test]
fn no_firmware() {
    let f = Fake::healthy();
    fresh(&f);
    unpack(&f, "xone-dongle-firmware-2.0.0-1");
    let c = driver(&f);
    assert_eq!(c.reason, NOT_INSTALLED);
    // Neither yay nor paru: the AUR by hand.
    assert_eq!(fix(&c), format!("{AUR} && sudo pacman -U {XONE} {XPADNEO}"));
    assert_eq!(before(&c), [DOWNLOAD]);
    assert_eq!(after(&c), [THEN]);
    assert_eq!(c.setup, Some(Setup::Install));
    // With paru, and with yay, which comes first.
    f.write("usr/bin/paru", "");
    let c = driver(&f);
    assert_eq!(
        fix(&c),
        format!("{PARU} && sudo pacman -U {XONE} {XPADNEO}")
    );
    assert_eq!(before(&c), [DOWNLOAD]);
    f.write("usr/bin/yay", "");
    assert_eq!(
        fix(&driver(&f)),
        format!("{YAY} && sudo pacman -U {XONE} {XPADNEO}")
    );
    remove(&f, "usr/bin/paru");
    assert_eq!(
        fix(&driver(&f)),
        format!("{YAY} && sudo pacman -U {XONE} {XPADNEO}")
    );
    // The firmware there: no part for it.
    f.package("xone-dongle-firmware", "2.0.0-1");
    let c = driver(&f);
    assert_eq!(fix(&c), format!("sudo pacman -U {XONE} {XPADNEO}"));
    assert!(before(&c).is_empty());
}

#[test]
fn no_firmware_and_only_bluetooth() {
    // Only a controller on Bluetooth: its driver alone, as before.
    let f = Fake::healthy();
    fresh(&f);
    unpack(&f, "xone-dongle-firmware-2.0.0-1");
    remove(&f, "sys/bus/usb/devices/1-2");
    remove(&f, "sys/bus/usb/devices/1-2:1.0");
    on_bluetooth(&f, "xpadneo");
    let c = driver(&f);
    assert_eq!(c.reason, NOT_INSTALLED);
    assert_eq!(fix(&c), format!("sudo pacman -U {XPADNEO}"));
    assert!(before(&c).is_empty());
    assert_eq!(after(&c), [THEN, FIRMWARE]);
    assert_eq!(c.setup, Some(Setup::Install));
    // With the headers too.
    f.write(&format!("usr/lib/modules/{RELEASE}/pkgbase"), "linux\n");
    remove(&f, &format!("usr/lib/modules/{RELEASE}/build"));
    assert_eq!(
        fix(&driver(&f)),
        format!("{HEADERS} && sudo pacman -U {XPADNEO}")
    );
    // Also something on the cable: both, with the firmware.
    f.usb("1-2", "045e", "02fe", None);
    assert_eq!(
        fix(&driver(&f)),
        format!("{HEADERS} && {AUR} && sudo pacman -U {XONE} {XPADNEO}")
    );
    // Nothing connected at all: both too.
    let f = Fake::healthy();
    fresh(&f);
    unpack(&f, "xone-dongle-firmware-2.0.0-1");
    remove(&f, "sys/bus/usb/devices/1-2");
    remove(&f, "sys/bus/usb/devices/1-2:1.0");
    assert_eq!(
        fix(&driver(&f)),
        format!("{AUR} && sudo pacman -U {XONE} {XPADNEO}")
    );
}

/// Everything at once: the longest command there is.
#[test]
fn headers_firmware_rules_and_another_driver() {
    let f = Fake::healthy();
    fresh(&f);
    unpack(&f, "xone-dongle-firmware-2.0.0-1");
    unpack(&f, "xpadneo-0.10.5-2");
    unpack(&f, "linux-omarchy-xpadneo-1:7.3.11-2");
    f.package("xone-dkms", "0.6.0-1");
    f.module("xone_gip", Some("0.6.0"));
    f.write(&format!("usr/lib/modules/{RELEASE}/pkgbase"), "linux\n");
    remove(&f, &format!("usr/lib/modules/{RELEASE}/build"));
    let c = driver(&f);
    assert_eq!((c.status, c.reason.as_str()), (Status::Warn, OTHER));
    assert_eq!(
        fix(&c),
        format!("{HEADERS} && {AUR} && sudo pacman -U {XONE} {XPADNEO} {RULES}")
    );
    assert_eq!(before(&c), [DOWNLOAD, ANSWER_Y]);
    assert_eq!(after(&c), [THEN]);
    assert_eq!(c.setup, Some(Setup::Install));
    assert!(check(&f, "headers").fix.is_none());
}

/// Only the checked headers package comes from this system.
#[test]
fn nothing_strange_reaches_the_command() {
    let hostile = [
        "linux;rm -rf ~",
        "linux && reboot",
        "$(reboot)",
        "`reboot`",
        "linux headers",
        "-Syu",
        "--overwrite=*",
        ".",
        "",
        "linux\u{1b}[2J",
        "linux'",
        "linux\"",
        "linux|tee",
        "linux>x",
    ];
    for pkgbase in hostile {
        let f = Fake::healthy();
        fresh(&f);
        unpack(&f, "xone-dongle-firmware-2.0.0-1");
        f.write(&format!("usr/lib/modules/{RELEASE}/pkgbase"), pkgbase);
        remove(&f, &format!("usr/lib/modules/{RELEASE}/build"));
        let c = driver(&f);
        assert_eq!(fix(&c), HEADERS_FIRST, "{pkgbase:?}");
        assert!(c.setup.is_none(), "{pkgbase:?}");
    }
    // A strange kernel release: no folder for it can be read, so no package.
    for release in [
        "7.0'$(reboot)",
        "7.0 && reboot",
        "7.0;reboot",
        "../../etc",
        "-x",
    ] {
        let f = Fake::healthy();
        fresh(&f);
        f.write("proc/sys/kernel/osrelease", format!("{release}\n"));
        f.write(&format!("usr/lib/modules/{RELEASE}/pkgbase"), "linux\n");
        let c = driver(&f);
        for word in [release, "reboot", "etc"] {
            assert!(!fix(&c).contains(word), "{release:?}: {}", fix(&c));
        }
        // In its own folder with a good pkgbase: only that name comes in.
        if !release.contains('/') {
            f.write(&format!("usr/lib/modules/{release}/pkgbase"), "linux\n");
            let c = driver(&f);
            assert_eq!(
                fix(&c),
                format!("{HEADERS} && sudo pacman -U {XONE} {XPADNEO}"),
                "{release:?}"
            );
        }
    }
    // A good name with its line end is fine.
    let f = Fake::healthy();
    fresh(&f);
    f.write(&format!("usr/lib/modules/{RELEASE}/pkgbase"), "linux-zen\n");
    remove(&f, &format!("usr/lib/modules/{RELEASE}/build"));
    assert!(fix(&driver(&f)).starts_with("sudo pacman -S --needed linux-zen-headers && "));
}

#[test]
fn setup_for_each_state() {
    // Ours in use, and installed with nothing connected: nothing to set up.
    let f = Fake::healthy();
    assert!(driver(&f).setup.is_none());
    // Updated, waiting for the restart.
    outdated(&f, "controla-x-xone-dkms", "0.6.2.cx1", "0.6.2.cx2");
    assert_eq!(driver(&f).setup, Some(Setup::Restart));
    // Not built: a command repairs it.
    remove(
        &f,
        &format!("usr/lib/modules/{RELEASE}/updates/dkms/xone_gip.ko.zst"),
    );
    assert_eq!(driver(&f).setup, Some(Setup::Repair));
    // Words only: no setup.
    remove(&f, &format!("usr/lib/modules/{RELEASE}/build"));
    assert!(driver(&f).setup.is_none());
    // Only the driver line has one.
    let f = Fake::healthy();
    fresh(&f);
    for c in checks(&f) {
        assert_eq!(c.setup.is_some(), c.id == "driver", "{}", c.id);
    }
}

#[test]
fn setup_in_the_json_only_when_there_is_one() {
    let f = Fake::healthy();
    let text = serde_json::to_string(&checks(&f)).unwrap();
    assert!(!text.contains("setup"), "{text}");
    fresh(&f);
    let c = driver(&f);
    let text = serde_json::to_string(&c).unwrap();
    assert!(text.contains(r#""setup":"install""#), "{text}");
}

#[test]
fn without_the_files_words_only() {
    for file in [
        "controla-x-xone-dkms-0.6.2.cx1-1",
        "controla-x-xpadneo-dkms-0.10.6.cx1-1",
    ] {
        let f = Fake::healthy();
        fresh(&f);
        remove(
            &f,
            &format!("usr/share/controla-x/drivers/{file}-any.pkg.tar.zst"),
        );
        let c = driver(&f);
        assert_eq!(c.reason, NOT_INSTALLED);
        assert!(!fix(&c).is_empty() && !fix(&c).contains("sudo"), "{file}");
        assert!(c.before.is_none() && c.after.is_none());
    }
    // The rules package counts only when it is offered.
    let f = Fake::healthy();
    fresh(&f);
    remove(
        &f,
        "usr/share/controla-x/drivers/controla-x-xpadneo-rules-0.10.6.cx1-1-any.pkg.tar.zst",
    );
    assert_eq!(offered(&driver(&f)), [XONE, XPADNEO]);
    unpack(&f, "xpadneo-0.10.5-2");
    assert!(!fix(&driver(&f)).contains("sudo"));
}

#[test]
fn cable_pad_on_the_kernels_xpad() {
    // Plain Arch, nothing of ours: the app lists no controller...
    let f = Fake::healthy();
    fresh(&f);
    remove(&f, "sys/bus/usb/devices/1-2");
    remove(&f, "sys/bus/usb/devices/1-2:1.0");
    cable_on_xpad(&f);
    assert!(AllBackends.controllers(&f.root()).is_empty());
    // ...and the health list says what to do.
    let c = driver(&f);
    assert_eq!((c.status, c.reason.as_str()), (Status::Fail, NOT_INSTALLED));
    assert_eq!(offered(&c), [XONE, XPADNEO]);
    no_fail_and_no_fix(&f, &["driver-built", "modules", "binding"]);
}

/// Our Bluetooth driver did not build: the kernel's own copy is loaded, and
/// a restart would not change that.
#[test]
fn not_built_is_not_a_restart() {
    const NOT_BUILT: &str = "The Controla-X driver is installed, but not built for this kernel";
    let f = Fake::healthy();
    on_bluetooth(&f, "xpadneo");
    f.module("hid_xpadneo", Some("0.10.5"));
    assert_eq!(driver(&f).reason, RESTART, "built: a restart helps");

    let dkms = format!("usr/lib/modules/{RELEASE}/updates/dkms");
    remove(&f, &format!("{dkms}/hid_xpadneo.ko.zst"));
    // Omarchy's own copy has another name and another place.
    f.write(
        &format!("usr/lib/modules/{RELEASE}/extramodules/hid-xpadneo.ko.zst"),
        "",
    );
    let c = driver(&f);
    assert_eq!((c.status, c.reason.as_str()), (Status::Warn, NOT_BUILT));
    assert_eq!(fix(&c), "sudo dkms autoinstall");
    assert_eq!(after(&c), [THEN]);
    assert_eq!(c.setup, Some(Setup::Repair));

    // Also with nothing connected, before anybody misses it.
    remove(&f, "sys/module/hid_xpadneo");
    remove(&f, "sys/bus/hid/devices");
    assert_eq!(driver(&f).reason, NOT_BUILT);

    // Without the headers it cannot be built: those first.
    remove(&f, &format!("usr/lib/modules/{RELEASE}/build"));
    let c = driver(&f);
    assert_eq!(c.reason, NOT_BUILT);
    assert!(fix(&c).starts_with("Install the kernel headers first"));
    assert!(c.setup.is_none());
    // With a package to name: in the same command.
    f.write(&format!("usr/lib/modules/{RELEASE}/pkgbase"), "linux\n");
    let c = driver(&f);
    assert_eq!(fix(&c), format!("{HEADERS} && sudo dkms autoinstall"));
    assert_eq!(after(&c), [THEN]);
    assert_eq!(c.setup, Some(Setup::Repair));
    assert!(check(&f, "headers").fix.is_none());
    remove(&f, &format!("usr/lib/modules/{RELEASE}/pkgbase"));

    // The kernel was updated and its old folder is gone: a restart comes first.
    remove(&f, &format!("usr/lib/modules/{RELEASE}"));
    assert_ne!(driver(&f).reason, NOT_BUILT);
}

/// Since xone 0.6.2 the kernel's xpad may run beside it: old Xbox 360 pads
/// stay on xpad. That is no fault while xone holds the controllers.
#[test]
fn xpad_beside_xone_is_fine() {
    let f = Fake::healthy();
    f.write(
        "proc/modules",
        "xone_gip 1 1 xone_dongle, Live 0x0\nxone_dongle 1 0 - Live 0x0\n\
         xone_wired 1 0 - Live 0x0\nxpad 1 0 - Live 0x0\n",
    );
    f.module("xpad", None);
    f.module("xone_wired", Some("0.6.2.cx1"));
    f.gip(0, 0, "xone-dongle", "5.23.6.0");
    f.gip(1, 0, "xone-wired", "5.23.6.0");
    // An old Xbox 360 pad on a cable, on xpad as it should be.
    f.usb("3-1", "045e", "028e", Some("xpad"));
    assert_eq!(AllBackends.controllers(&f.root()).len(), 2);
    for c in checks(&f) {
        assert!(
            matches!(c.status, Status::Ok | Status::Skip),
            "{}: {}",
            c.id,
            c.reason
        );
        assert!(c.fix.is_none(), "{}: {:?}", c.id, c.fix);
    }
    assert_eq!(driver(&f).reason, IN_USE);
}

/// From the first versions of our drivers to the newer ones: before the
/// restart the old modules still run, which the driver line says; it asks
/// for nothing.
#[test]
fn the_update_from_the_old_drivers_works() {
    let f = Fake::healthy();
    on_bluetooth(&f, "xpadneo");
    unpack(&f, "controla-x-xone-dkms-0.6.2.cx1-1");
    unpack(&f, "controla-x-xpadneo-dkms-0.10.6.cx1-1");
    let steps: [(&str, &str, &str, &str, Status, &str); 3] = [
        // The old ones installed and running.
        (
            "0.6.0.cx1-1",
            "0.10.5.cx1-1",
            "0.6.0.cx1",
            "0.10.5.cx1",
            Status::Ok,
            IN_USE,
        ),
        // Updated, not restarted yet: the old modules still run.
        (
            "0.6.2.cx1-1",
            "0.10.6.cx1-1",
            "0.6.0.cx1",
            "0.10.5.cx1",
            Status::Warn,
            UPDATED,
        ),
        // Restarted.
        (
            "0.6.2.cx1-1",
            "0.10.6.cx1-1",
            "0.6.2.cx1",
            "0.10.6.cx1",
            Status::Ok,
            IN_USE,
        ),
    ];
    let mut was: Option<(&str, &str)> = None;
    for (xone, xpadneo, xone_module, xpadneo_module, status, reason) in steps {
        if let Some((x, p)) = was {
            unpack(&f, &format!("controla-x-xone-dkms-{x}"));
            unpack(&f, &format!("controla-x-xpadneo-dkms-{p}"));
        }
        f.package("controla-x-xone-dkms", xone);
        f.package("controla-x-xpadneo-dkms", xpadneo);
        f.module("xone_gip", Some(xone_module));
        f.module("hid_xpadneo", Some(xpadneo_module));
        let c = driver(&f);
        assert_eq!((c.status, c.reason.as_str()), (status, reason), "{xone}");
        assert!(c.fix.is_none() && c.before.is_none() && c.after.is_none());
        was = Some((xone, xpadneo));
    }
}

/// Ours runs, but not the version installed.
fn outdated(f: &Fake, package: &str, old: &str, new: &str) {
    unpack(f, &format!("{package}-{old}-1"));
    f.package(package, &format!("{new}-1"));
}

fn says_updated(f: &Fake) {
    let c = driver(f);
    assert_eq!((c.status, c.reason.as_str()), (Status::Warn, UPDATED));
    assert!(c.fix.is_none() && c.before.is_none() && c.after.is_none());
    assert_eq!(c.setup, Some(Setup::Restart));
}

#[test]
fn only_one_outdated() {
    // xone: the dongle on the old module.
    let f = Fake::healthy();
    outdated(&f, "controla-x-xone-dkms", "0.6.2.cx1", "0.6.2.cx2");
    says_updated(&f);
    // An outdated driver hides no other fault.
    remove(&f, "sys/bus/usb/devices/1-2:1.0/driver");
    f.link(
        "sys/bus/usb/devices/1-2:1.0/driver",
        "../../../drivers/mt76x2u",
    );
    let c = check(&f, "binding");
    assert!(
        matches!(c.status, Status::Fail | Status::Warn),
        "{}",
        c.reason
    );
    assert!(
        c.fix.is_some() && !c.reason.contains("driver line"),
        "{}",
        c.reason
    );

    // xpadneo: a controller on Bluetooth on the old module.
    let f = Fake::healthy();
    on_bluetooth(&f, "xpadneo");
    f.module("hid_xpadneo", Some("0.10.6.cx1"));
    outdated(&f, "controla-x-xpadneo-dkms", "0.10.6.cx1", "0.10.6.cx2");
    says_updated(&f);
}

#[test]
fn outdated_with_nothing_connected() {
    let f = Fake::healthy();
    remove(&f, "sys/bus/usb/devices/1-2");
    remove(&f, "sys/bus/usb/devices/1-2:1.0");
    outdated(&f, "controla-x-xone-dkms", "0.6.2.cx1", "0.6.2.cx2");
    says_updated(&f);
}

#[test]
fn outdated_and_not_built() {
    const NOT_BUILT: &str = "The Controla-X driver is installed, but not built for this kernel";
    let f = Fake::healthy();
    outdated(&f, "controla-x-xone-dkms", "0.6.2.cx1", "0.6.2.cx2");
    remove(
        &f,
        &format!("usr/lib/modules/{RELEASE}/updates/dkms/xone_gip.ko.zst"),
    );
    let c = driver(&f);
    assert_eq!((c.status, c.reason.as_str()), (Status::Warn, NOT_BUILT));
    assert_eq!(fix(&c), "sudo dkms autoinstall");
    assert_eq!(after(&c), [THEN]);
    // Without the headers: those first.
    remove(&f, &format!("usr/lib/modules/{RELEASE}/build"));
    let c = driver(&f);
    assert_eq!(c.reason, NOT_BUILT);
    assert!(fix(&c).starts_with("Install the kernel headers first"));
}

#[test]
fn outdated_after_a_kernel_update() {
    // The running kernel's module folder is gone: nothing tells "not built".
    let f = Fake::healthy();
    outdated(&f, "controla-x-xone-dkms", "0.6.2.cx1", "0.6.2.cx2");
    remove(&f, &format!("usr/lib/modules/{RELEASE}"));
    says_updated(&f);
}

#[test]
fn back_to_an_older_driver_is_outdated_too() {
    let f = Fake::healthy();
    outdated(&f, "controla-x-xone-dkms", "0.6.2.cx1", "0.6.0.cx1");
    says_updated(&f);
}

#[test]
fn one_outdated_the_other_not_installed() {
    let f = Fake::healthy();
    unpack(&f, "controla-x-xpadneo-dkms-0.10.6.cx1-1");
    outdated(&f, "controla-x-xone-dkms", "0.6.2.cx1", "0.6.2.cx2");
    // With the command, its own "Then restart." covers it.
    let c = driver(&f);
    assert_eq!(c.reason, NO_BLUETOOTH);
    assert_eq!(after(&c), [THEN]);
    // Words only: the one installed still waits for the restart.
    remove(&f, &format!("usr/lib/modules/{RELEASE}/build"));
    let c = driver(&f);
    assert_eq!(
        (c.reason.as_str(), after(&c)),
        (NO_BLUETOOTH, vec![RESTART_ONE])
    );
    assert!(fix(&c).starts_with("Install the kernel headers first"));
}

#[test]
fn epoch_and_pkgrel_are_not_the_version() {
    let f = Fake::healthy();
    unpack(&f, "controla-x-xone-dkms-0.6.2.cx1-1");
    f.package("controla-x-xone-dkms", "1:0.6.2.cx1-2");
    let c = driver(&f);
    assert_eq!((c.status, c.reason.as_str()), (Status::Ok, IN_USE));
}

/// Every mix of headers, firmware, AUR helper, another driver, which of
/// ours is installed and what is connected: the whole command as text,
/// built here from the parts.
#[test]
fn every_mix() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Firmware {
        Installed,
        Yay,
        Paru,
        Neither,
    }
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Ours {
        None,
        Xone,
        Xpadneo,
    }
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Connected {
        Dongle,
        Nothing,
        Bluetooth,
    }
    for headers_missing in [false, true] {
        for firmware in [
            Firmware::Installed,
            Firmware::Yay,
            Firmware::Paru,
            Firmware::Neither,
        ] {
            for other in [false, true] {
                for ours in [Ours::None, Ours::Xone, Ours::Xpadneo] {
                    for connected in [Connected::Dongle, Connected::Nothing, Connected::Bluetooth] {
                        let case = format!(
                            "{headers_missing} {firmware:?} {other} {ours:?} {connected:?}"
                        );
                        let f = Fake::healthy();
                        fresh(&f);
                        if headers_missing {
                            f.write(&format!("usr/lib/modules/{RELEASE}/pkgbase"), "linux\n");
                            remove(&f, &format!("usr/lib/modules/{RELEASE}/build"));
                        }
                        if firmware != Firmware::Installed {
                            unpack(&f, "xone-dongle-firmware-2.0.0-1");
                            remove(&f, "usr/lib/firmware/xone_dongle_02fe.bin");
                        }
                        match firmware {
                            Firmware::Yay => f.write("usr/bin/yay", ""),
                            Firmware::Paru => f.write("usr/bin/paru", ""),
                            _ => {}
                        }
                        if other {
                            f.package("xone-dkms", "0.6.0-1");
                        }
                        match ours {
                            Ours::Xone => f.package("controla-x-xone-dkms", "0.6.2.cx1-1"),
                            Ours::Xpadneo => f.package("controla-x-xpadneo-dkms", "0.10.6.cx1-1"),
                            Ours::None => {}
                        }
                        if connected != Connected::Dongle {
                            remove(&f, "sys/bus/usb/devices/1-2");
                            remove(&f, "sys/bus/usb/devices/1-2:1.0");
                        }
                        if connected == Connected::Bluetooth {
                            on_bluetooth(&f, "xpadneo");
                        }

                        // What the command should be.
                        let no_firmware = ours != Ours::Xone && firmware != Firmware::Installed;
                        let bluetooth_alone = no_firmware
                            && connected == Connected::Bluetooth
                            && ours != Ours::Xpadneo;
                        let xone = ours != Ours::Xone && !bluetooth_alone;
                        let xpadneo = ours != Ours::Xpadneo;
                        let mut parts = Vec::new();
                        if headers_missing {
                            parts.push(HEADERS.to_string());
                        }
                        let with_firmware = no_firmware && !bluetooth_alone;
                        if with_firmware {
                            parts.push(
                                match firmware {
                                    Firmware::Yay => YAY,
                                    Firmware::Paru => PARU,
                                    _ => AUR,
                                }
                                .to_string(),
                            );
                        }
                        let files: Vec<&str> = [(xone, XONE), (xpadneo, XPADNEO)]
                            .into_iter()
                            .filter_map(|(offered, file)| offered.then_some(file))
                            .collect();
                        parts.push(format!("sudo pacman -U {}", files.join(" ")));
                        let mut notes = Vec::new();
                        if with_firmware {
                            notes.push(DOWNLOAD);
                        }
                        if other && xone {
                            notes.push(ANSWER_Y);
                        }
                        let mut then = vec![THEN];
                        if bluetooth_alone {
                            then.push(FIRMWARE);
                        }

                        let c = driver(&f);
                        assert_eq!(fix(&c), parts.join(" && "), "{case}");
                        assert_eq!(before(&c), notes, "{case}");
                        assert_eq!(after(&c), then, "{case}");
                        // One of ours there, and nothing connected wants the
                        // other: no first screen.
                        let missing_wanted = match ours {
                            Ours::None => true,
                            Ours::Xone => connected == Connected::Bluetooth,
                            Ours::Xpadneo => connected == Connected::Dongle,
                        };
                        let setup = missing_wanted.then_some(Setup::Install);
                        assert_eq!(c.setup, setup, "{case}");
                        // The firmware line has its own fix only when the
                        // command does not get the firmware.
                        let own = !with_firmware
                            && connected == Connected::Dongle
                            && firmware != Firmware::Installed;
                        let line = check(&f, "firmware");
                        assert_eq!(line.fix.is_some(), own, "{case}: {:?}", line.fix);
                        let headers = check(&f, "headers");
                        assert!(headers.fix.is_none(), "{case}: {:?}", headers.fix);
                        let expected = if headers_missing {
                            Status::Skip
                        } else {
                            Status::Ok
                        };
                        assert_eq!(headers.status, expected, "{case}");
                    }
                }
            }
        }
    }
}
