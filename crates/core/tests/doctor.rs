mod common;

use common::{Fake, FakeCommands, RELEASE};
use controla_core::{doctor, Check, Status};
use std::fs;

fn run(f: &Fake, cmd: &FakeCommands) -> Vec<Check> {
    doctor(&f.root(), cmd)
}

fn check(f: &Fake, id: &str) -> Check {
    run(f, &FakeCommands::quiet())
        .into_iter()
        .find(|c| c.id == id)
        .unwrap()
}

fn fix(c: &Check) -> &str {
    c.fix.as_deref().unwrap_or("")
}

fn remove(f: &Fake, p: &str) {
    let path = f.path(p);
    if path.is_dir() {
        fs::remove_dir_all(path).unwrap();
    } else {
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn healthy_system_is_all_ok() {
    let checks = run(&Fake::healthy(), &FakeCommands::quiet());
    let ids: Vec<_> = checks.iter().map(|c| c.id).collect();
    assert_eq!(
        ids,
        [
            "dongle",
            "driver",
            "driver-built",
            "headers",
            "modules",
            "binding",
            "firmware",
            "secure-boot",
            "lockup"
        ]
    );
    for c in checks {
        assert_eq!(c.status, Status::Ok, "{}: {}", c.id, c.reason);
        assert!(c.fix.is_none());
    }
}

#[test]
fn empty_system_does_not_panic_and_skips() {
    let checks = run(&Fake::new(), &FakeCommands(None));
    assert!(checks.iter().all(|c| c.status == Status::Skip));
}

#[test]
fn dongle() {
    let f = Fake::healthy();
    remove(&f, "sys/bus/usb/devices/1-2");
    f.usb("1-3", "046d", "02fe", None);
    let c = check(&f, "dongle");
    assert_eq!((c.status, c.fix), (Status::Skip, None));
    assert_eq!(check(&f, "binding").status, Status::Skip);
    assert_eq!(check(&f, "firmware").status, Status::Skip);
    remove(&f, "sys/bus/usb");
    assert_eq!(check(&f, "dongle").status, Status::Skip);
}

#[test]
fn driver_built() {
    let f = Fake::healthy();
    remove(&f, &format!("usr/lib/modules/{RELEASE}/updates"));
    // Neither another kernel nor the `build` and `source` trees count.
    f.write("usr/lib/modules/6.0/xone_gip.ko", "");
    f.write(&format!("usr/lib/modules/{RELEASE}/build/xone_gip.ko"), "");
    f.write("elsewhere/xone_gip.ko", "");
    f.link(
        &format!("usr/lib/modules/{RELEASE}/source"),
        "../../../../elsewhere",
    );
    let c = check(&f, "driver-built");
    assert_eq!(c.status, Status::Fail);
    assert!(fix(&c).contains("dkms autoinstall"));
    f.write(&format!("usr/lib/modules/{RELEASE}/extra/xone_gip.ko"), "");
    assert_eq!(check(&f, "driver-built").status, Status::Ok);
    remove(&f, "proc/sys/kernel/osrelease");
    assert_eq!(check(&f, "driver-built").status, Status::Skip);
    assert_eq!(check(&f, "headers").status, Status::Skip);
}

#[test]
fn headers_fix_depends_on_distro() {
    let f = Fake::healthy();
    remove(&f, &format!("usr/lib/modules/{RELEASE}/build"));
    let c = check(&f, "headers");
    assert_eq!(c.status, Status::Fail);
    assert!(!fix(&c).contains("pacman"), "no pkgbase: words only");

    f.write(
        &format!("usr/lib/modules/{RELEASE}/pkgbase"),
        "linux-custom\n",
    );
    f.write("etc/os-release", "ID=other\nID_LIKE=\"foo arch\"\n");
    assert!(fix(&check(&f, "headers")).contains("sudo pacman -S linux-custom-headers"));
    f.write("etc/os-release", "ID=\"fedora\"\n");
    assert!(
        fix(&check(&f, "headers")).contains(&format!("sudo dnf install kernel-devel-{RELEASE}"))
    );
    for text in ["ID=debian\n", "ID=pop\nID_LIKE='ubuntu debian'\n"] {
        f.write("etc/os-release", text);
        assert!(fix(&check(&f, "headers"))
            .contains(&format!("sudo apt install linux-headers-{RELEASE}")));
    }
    f.write("etc/os-release", [0xff, 0xfe, b'=', b'"']);
    let c = check(&f, "headers");
    for manager in ["pacman", "apt ", "dnf"] {
        assert!(!fix(&c).contains(manager));
    }
}

#[test]
fn modules() {
    let f = Fake::healthy();
    f.write("proc/modules", "xone_dongle 1 0 - Live 0x0\n");
    let c = check(&f, "modules");
    assert_eq!(c.status, Status::Fail);
    assert!(c.reason.contains("xone_gip"));
    assert!(fix(&c).contains("sudo modprobe xone_gip"));

    f.write("proc/modules", "xone_gip 1 0 - Live 0x0\n");
    assert_eq!(check(&f, "modules").status, Status::Fail);
    remove(&f, "sys/bus/usb/devices/1-2");
    let c = check(&f, "modules");
    assert_eq!((c.status, c.fix), (Status::Ok, None));

    remove(&f, "proc/modules");
    assert_eq!(check(&f, "modules").status, Status::Skip);
}

#[test]
fn binding() {
    let f = Fake::healthy();
    let link = "sys/bus/usb/devices/1-2:1.0/driver";
    remove(&f, link);
    let c = check(&f, "binding");
    assert_eq!(c.status, Status::Fail);
    assert!(c.reason.contains("no driver"));

    f.link(link, "../../../drivers/mt76x2u");
    let c = check(&f, "binding");
    assert_eq!(c.status, Status::Fail);
    assert!(c.reason.contains("mt76x2u"));
    assert!(fix(&c).contains("blacklist mt76x2u"));

    remove(&f, "sys/bus/usb/devices/1-2:1.0");
    assert_eq!(check(&f, "binding").status, Status::Skip);
}

#[test]
fn firmware() {
    let f = Fake::healthy();
    remove(&f, "usr/lib/firmware/xone_dongle_02fe.bin");
    f.write("usr/lib/firmware/xone_dongle_02e6.bin", "");
    let c = check(&f, "firmware");
    assert_eq!(c.status, Status::Fail);
    assert!(c.reason.contains("xone_dongle_02fe.bin"));
    assert!(c.fix.is_some());
    for ext in ["zst", "xz"] {
        let p = format!("usr/lib/firmware/xone_dongle_02fe.bin.{ext}");
        f.write(&p, "");
        assert_eq!(check(&f, "firmware").status, Status::Ok);
        remove(&f, &p);
    }
}

#[test]
fn secure_boot() {
    let f = Fake::healthy();
    let var = "sys/firmware/efi/efivars/SecureBoot-0000";
    f.write(var, [6u8, 0, 0, 0, 1]);
    assert_eq!(check(&f, "secure-boot").status, Status::Warn);
    f.write(var, []);
    assert_eq!(check(&f, "secure-boot").status, Status::Skip);
    f.write(var, [6u8, 0, 0, 0, 7]);
    assert_eq!(check(&f, "secure-boot").status, Status::Skip);
    remove(&f, var);
    assert_eq!(check(&f, "secure-boot").status, Status::Skip);
}

fn lockup(log: Option<&str>) -> Status {
    run(&Fake::healthy(), &FakeCommands(log.map(String::from)))
        .into_iter()
        .find(|c| c.id == "lockup")
        .unwrap()
        .status
}

#[test]
fn dongle_lockup() {
    let line = "xone-dongle 1-2:1.0: process failed: -22\n";
    assert_eq!(lockup(Some(&line.repeat(19))), Status::Ok);
    assert_eq!(lockup(Some(&line.repeat(20))), Status::Fail);
    assert_eq!(
        lockup(Some("xone-dongle 1-2:1.0: init failed: -110\n")),
        Status::Fail
    );
    assert_eq!(lockup(Some("usb 1-4: init failed: -110\n")), Status::Ok);
    // A controller connecting after the errors means the dongle recovered.
    let pad = "input: Microsoft Xbox Controller as /devices/usb1/gip0/gip0.0/input/input9\n";
    let errors = line.repeat(20);
    assert_eq!(lockup(Some(&format!("{errors}{pad}"))), Status::Warn);
    assert_eq!(lockup(Some(&format!("{pad}{errors}"))), Status::Fail);
    assert_eq!(lockup(Some("")), Status::Skip);
    assert_eq!(lockup(Some("-- No entries --\n")), Status::Skip);
    assert_eq!(lockup(None), Status::Skip);
}

#[test]
fn command_fixes_can_be_pasted() {
    let f = Fake::healthy();
    f.write(&format!("usr/lib/modules/{RELEASE}/pkgbase"), "linux\n");
    remove(&f, &format!("usr/lib/modules/{RELEASE}/build"));
    remove(&f, &format!("usr/lib/modules/{RELEASE}/updates"));
    f.write("proc/modules", "");
    let link = "sys/bus/usb/devices/1-2:1.0/driver";
    remove(&f, link);
    let mut checks = run(&f, &FakeCommands::quiet());
    f.link(link, "../../../drivers/xpad");
    checks.extend(run(&f, &FakeCommands::quiet()));
    let commands: Vec<_> = checks
        .iter()
        .map(fix)
        .filter(|x| x.starts_with("sudo ") || x.starts_with("echo "))
        .collect();
    assert!(commands.len() >= 7);
    for command in commands {
        assert!(!command.contains('('), "{command}");
    }
}

#[test]
fn the_core_says_which_fix_is_a_command() {
    let f = Fake::healthy();
    f.write(&format!("usr/lib/modules/{RELEASE}/pkgbase"), "linux\n");
    remove(&f, &format!("usr/lib/modules/{RELEASE}/build"));
    remove(&f, "usr/lib/firmware/xone_dongle_02fe.bin");
    let checks = run(&f, &FakeCommands::quiet());
    let headers = checks.iter().find(|c| c.id == "headers").unwrap();
    assert_eq!(headers.command(), headers.fix.as_deref());
    // Words are no command.
    let firmware = checks.iter().find(|c| c.id == "firmware").unwrap();
    assert!(firmware.fix.is_some() && firmware.command().is_none());
    let mut c = firmware.clone();
    for (fix, command) in [
        ("sudo pacman -U x", true),
        ("yay -S --needed x", true),
        ("paru -S --needed x", true),
        ("sudoku", false),
        ("Install the kernel headers first", false),
        ("", false),
    ] {
        c.fix = Some(fix.into());
        assert_eq!(c.command().is_some(), command, "{fix}");
    }
    c.fix = None;
    assert!(c.command().is_none());
}
