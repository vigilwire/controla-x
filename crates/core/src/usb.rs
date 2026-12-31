use crate::root::{driver_name, read_text};
use crate::Root;

const DEVICES: &str = "sys/bus/usb/devices";
const PRODUCTS: [&str; 4] = ["02e6", "02fe", "02f9", "091e"];

pub(crate) struct Dongle {
    pub product: &'static str,
    /// `None`: the interface folder is missing, so binding cannot be told.
    /// `Some(None)`: no driver bound.
    pub driver: Option<Option<String>>,
}

/// Plugged wireless dongles; `None` if the USB list cannot be read.
pub(crate) fn dongles(root: &Root) -> Option<Vec<Dongle>> {
    let names = root.list(DEVICES)?;
    let dongles = names.iter().filter_map(|name| {
        let dir = root.path(DEVICES).join(name);
        if read_text(&dir.join("idVendor"))? != "045e" {
            return None;
        }
        let id = read_text(&dir.join("idProduct"))?;
        let product = PRODUCTS.into_iter().find(|p| *p == id)?;
        let interface = root.path(DEVICES).join(format!("{name}:1.0"));
        let driver = interface.is_dir().then(|| driver_name(&interface));
        Some(Dongle { product, driver })
    });
    Some(dongles.collect())
}

/// True if the kernel's `xpad` holds a Microsoft controller on a cable.
pub(crate) fn xpad_holds_a_pad(root: &Root) -> bool {
    root.list(DEVICES).unwrap_or_default().iter().any(|name| {
        let Some((device, _)) = name.split_once(':') else {
            return false;
        };
        let dir = root.path(DEVICES);
        driver_name(&dir.join(name)).as_deref() == Some("xpad")
            && read_text(&dir.join(device).join("idVendor")).as_deref() == Some("045e")
    })
}
