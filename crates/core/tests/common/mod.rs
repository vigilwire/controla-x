#![allow(dead_code)]
//! A fake system tree shaped like the real sysfs, plus a fake command runner.

use controla_core::{Commands, Root};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use tempfile::TempDir;

pub const RELEASE: &str = "7.0.0-test";

/// A made-up Bluetooth address: it must never come out of the core.
pub const ADDRESS: &str = "a0:b1:c2:d3:e4:f5";

/// Key bitmaps as the kernel prints them, 64-bit words, the highest first.
pub const GAMEPAD_KEYS: &str = "7cdb000000000000 0 0 0 0";
pub const KEYBOARD_KEYS: &str = "1000000 0 0 10000000000 0 8000000001000002";
pub const MOUSE_KEYS: &str = "1f0000 0 0 0 0";
/// xpadneo's keyboard input: Esc, Enter, the arrows, and F12 for Share.
pub const XPADNEO_KEYBOARD: &str = "168001000000 10000002";

pub struct Fake {
    pub dir: TempDir,
}

impl Fake {
    pub fn new() -> Self {
        Fake {
            dir: tempfile::tempdir().unwrap(),
        }
    }

    pub fn root(&self) -> Root {
        Root::new(self.dir.path())
    }

    pub fn path(&self, p: &str) -> PathBuf {
        self.dir.path().join(p)
    }

    pub fn write(&self, p: &str, data: impl AsRef<[u8]>) {
        let path = self.path(p);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    pub fn mkdir(&self, p: &str) {
        fs::create_dir_all(self.path(p)).unwrap();
    }

    pub fn link(&self, p: &str, target: &str) {
        let path = self.path(p);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        symlink(target, path).unwrap();
    }

    /// A USB device; `driver` is the driver bound to its `:1.0` interface.
    pub fn usb(&self, name: &str, vendor: &str, product: &str, driver: Option<&str>) {
        let base = format!("sys/bus/usb/devices/{name}");
        self.write(&format!("{base}/idVendor"), format!("{vendor}\n"));
        self.write(&format!("{base}/idProduct"), format!("{product}\n"));
        let intf = format!("sys/bus/usb/devices/{name}:1.0");
        self.mkdir(&intf);
        if let Some(d) = driver {
            self.link(&format!("{intf}/driver"), &format!("../../../drivers/{d}"));
        }
    }

    /// A GIP device below a USB interface bound to `transport`, linked into the
    /// xone-gip bus folder with a relative symlink, as the kernel does it.
    pub fn gip(&self, adapter: u32, client: u32, transport: &str, firmware: &str) -> String {
        let intf = format!("sys/devices/usb{adapter}/{adapter}-1:1.0");
        if fs::symlink_metadata(self.path(&format!("{intf}/driver"))).is_err() {
            self.link(
                &format!("{intf}/driver"),
                &format!("../../../bus/usb/drivers/{transport}"),
            );
        }
        let name = format!("gip{adapter}.{client}");
        let real = format!("{intf}/gip{adapter}/{name}");
        self.write(&format!("{real}/firmware_version"), format!("{firmware}\n"));
        self.link(
            &format!("sys/bus/xone-gip/devices/{name}"),
            &format!("../../../devices/usb{adapter}/{adapter}-1:1.0/gip{adapter}/{name}"),
        );
        real
    }

    pub fn battery(&self, device: &str, level: &str, status: &str, model: &str) {
        let ps = format!("{device}/power_supply/gip-bat");
        self.write(&format!("{ps}/capacity_level"), format!("{level}\n"));
        self.write(&format!("{ps}/status"), format!("{status}\n"));
        self.write(&format!("{ps}/model_name"), format!("{model}\n"));
    }

    /// A HID device as BlueZ makes it, linked into the hid bus folder.
    /// `hid_id` is what the kernel says now: xpadneo changes the product.
    pub fn hid(&self, name: &str, driver: Option<&str>, hid_id: &str, hid_name: &str) -> String {
        let real = format!("sys/devices/virtual/misc/uhid/{name}");
        let driver_line = driver.map(|d| format!("DRIVER={d}\n")).unwrap_or_default();
        self.write(
            &format!("{real}/uevent"),
            format!(
                "{driver_line}HID_ID={hid_id}\nHID_NAME={hid_name}\nHID_PHYS=00:00:00:00:00:01\n\
                 HID_UNIQ={ADDRESS}\nMODALIAS=hid:b0005g0001v0000045Ep00000B13\n"
            ),
        );
        if let Some(d) = driver {
            self.link(
                &format!("{real}/driver"),
                &format!("../../../../../bus/hid/drivers/{d}"),
            );
        }
        self.link(
            &format!("sys/bus/hid/devices/{name}"),
            &format!("../../../devices/virtual/misc/uhid/{name}"),
        );
        real
    }

    /// One input device of a HID device, with an event node if `event`.
    pub fn hid_input(&self, device: &str, input: u32, keys: &str, event: Option<u32>) {
        let dir = format!("{device}/input/input{input}");
        self.write(&format!("{dir}/capabilities/key"), format!("{keys}\n"));
        self.write(&format!("{dir}/uniq"), format!("{ADDRESS}\n"));
        self.write(&format!("{dir}/id/product"), "028e\n");
        if let Some(e) = event {
            self.mkdir(&format!("{dir}/event{e}"));
        }
    }

    /// The battery of xpadneo; its name and model hold the address.
    pub fn hid_battery(&self, device: &str, level: &str, status: &str) {
        let ps = format!("{device}/power_supply/xpadneo_battery_0");
        self.write(&format!("{ps}/capacity_level"), format!("{level}\n"));
        self.write(&format!("{ps}/status"), format!("{status}\n"));
        self.write(
            &format!("{ps}/model_name"),
            format!("Xbox Wireless Controller [{ADDRESS}]\n"),
        );
    }

    /// An installed pacman package: only its folder name counts.
    pub fn package(&self, name: &str, version: &str) {
        self.mkdir(&format!("var/lib/pacman/local/{name}-{version}"));
    }

    /// A loaded kernel module with this `version` file; `None`: no such file.
    pub fn module(&self, name: &str, version: Option<&str>) {
        match version {
            Some(v) => self.write(&format!("sys/module/{name}/version"), format!("{v}\n")),
            None => self.mkdir(&format!("sys/module/{name}")),
        }
    }

    /// The three driver packages the app package carries.
    pub fn driver_files(&self) {
        for name in [
            "controla-x-xone-dkms-0.6.2.cx1-1",
            "controla-x-xpadneo-dkms-0.10.6.cx1-1",
            "controla-x-xpadneo-rules-0.10.6.cx1-1",
        ] {
            self.write(
                &format!("usr/share/controla-x/drivers/{name}-any.pkg.tar.zst"),
                "",
            );
        }
    }

    /// A system where every doctor check passes: Omarchy with both of our
    /// drivers, ours loaded for the dongle.
    pub fn healthy() -> Self {
        let f = Fake::new();
        f.write("proc/sys/kernel/osrelease", format!("{RELEASE}\n"));
        f.write(
            "proc/modules",
            "xone_gip 1 1 xone_dongle, Live 0x0\nxone_dongle 1 0 - Live 0x0\n",
        );
        f.write(
            &format!("usr/lib/modules/{RELEASE}/updates/dkms/xone_gip.ko.zst"),
            "",
        );
        f.write(
            &format!("usr/lib/modules/{RELEASE}/updates/dkms/hid_xpadneo.ko.zst"),
            "",
        );
        f.mkdir(&format!("usr/lib/modules/{RELEASE}/build"));
        f.usb("1-2", "045e", "02fe", Some("xone-dongle"));
        f.write("usr/lib/firmware/xone_dongle_02fe.bin", "");
        f.write(
            "sys/firmware/efi/efivars/SecureBoot-0000",
            [6u8, 0, 0, 0, 0],
        );
        f.write("etc/os-release", "ID=arch\n");
        f.write("var/lib/pacman/local/ALPM_DB_VERSION", "9\n");
        for (name, version) in [
            ("controla-x-xone-dkms", "0.6.2.cx1-1"),
            ("controla-x-xpadneo-dkms", "0.10.6.cx1-1"),
            ("xpadneo", "0.10.5-2"),
            ("linux-omarchy-xpadneo", "1:7.3.11-2"),
            ("xone-dongle-firmware", "2.0.0-1"),
            ("dkms", "3.4.5-1"),
        ] {
            f.package(name, version);
        }
        f.module("xone_gip", Some("0.6.2.cx1"));
        f.driver_files();
        f
    }
}

/// Fake `journalctl`: `None` means it failed.
pub struct FakeCommands(pub Option<String>);

impl FakeCommands {
    pub fn quiet() -> Self {
        FakeCommands(Some("usb 1-2: new device\n".into()))
    }
}

impl Commands for FakeCommands {
    fn lines(&self, program: &str, args: &[&str], each: &mut dyn FnMut(&str)) -> bool {
        assert_eq!(program, "journalctl");
        assert_eq!(args, ["-k", "-b", "--no-pager", "-o", "cat"]);
        match &self.0 {
            Some(text) => {
                text.lines().for_each(each);
                true
            }
            None => false,
        }
    }
}
