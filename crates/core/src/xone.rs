use crate::root::{driver_name, list, read_text};
use crate::{Backend, BatteryLevel, Charging, Controller, Kind, Link, Root};
use std::fs;
use std::path::Path;

pub(crate) const DEVICES: &str = "sys/bus/xone-gip/devices";

pub struct XoneBackend;

impl Backend for XoneBackend {
    fn controllers(&self, root: &Root) -> Vec<Controller> {
        let mut found: Vec<(u32, String)> = root
            .list(DEVICES)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|name| Some((controller_number(&name)?, name)))
            .collect();
        found.sort();
        found
            .into_iter()
            .map(|(_, name)| read_controller(&root.path(DEVICES).join(&name), name))
            .collect()
    }
}

/// `N` for `gip<N>.0`. Other client numbers are add-ons, `gip<N>` is the adapter.
pub(crate) fn controller_number(name: &str) -> Option<u32> {
    let (adapter, client) = name.strip_prefix("gip")?.split_once('.')?;
    (client == "0").then(|| adapter.parse().ok())?
}

fn read_controller(dir: &Path, name: String) -> Controller {
    let supplies = dir.join("power_supply");
    let battery = list(&supplies)
        .unwrap_or_default()
        .into_iter()
        .map(|n| supplies.join(n))
        .find(|p| p.is_dir());
    let battery_file = |file: &str| {
        battery
            .as_ref()
            .and_then(|b| read_text(&b.join(file)))
            .filter(|s| !s.is_empty())
    };
    let battery_level = match battery_file("capacity_level").as_deref() {
        Some("Low") => BatteryLevel::Low,
        Some("Normal") => BatteryLevel::Ok,
        Some("High") => BatteryLevel::High,
        Some("Full") => BatteryLevel::Full,
        _ => BatteryLevel::Unknown,
    };
    let products = products(dir);
    let kind = if products.iter().any(|p| p == "0b00") {
        Kind::Elite2
    } else {
        Kind::Standard
    };
    // The driver calls every pad "Microsoft Xbox Controller".
    let model = match products.iter().any(|p| p == SERIES_X) {
        true => "Series X|S".into(),
        false => battery_file("model_name").unwrap_or_else(|| "Unknown model".into()),
    };
    Controller {
        model,
        kind,
        link: link_of(dir),
        recognized: true,
        battery_percent: None,
        battery_level,
        // Only `Charging` is trusted: older drivers always say `Discharging`.
        charging: match battery_file("status").as_deref() {
            Some("Charging") => Charging::Yes,
            _ => Charging::NotReported,
        },
        firmware: read_text(&dir.join("firmware_version"))
            // 0.0.0.0 is no real version.
            .filter(|s| !s.is_empty() && s != "0.0.0.0")
            .unwrap_or_else(|| "unknown".into()),
        name,
    }
}

/// Product id of the Series X|S controller, over the cable and wireless.
const SERIES_X: &str = "0b12";

/// The product ids of the input devices; the Elite 2 is known by `0b00`.
fn products(dir: &Path) -> Vec<String> {
    let inputs = dir.join("input");
    list(&inputs)
        .unwrap_or_default()
        .iter()
        .filter_map(|n| read_text(&inputs.join(n).join("id/product")))
        .collect()
}

/// The transport is the xone USB driver bound to an ancestor of the device.
fn link_of(dir: &Path) -> Link {
    let Ok(real) = fs::canonicalize(dir) else {
        return Link::Unknown;
    };
    real.ancestors()
        .skip(1)
        .find_map(|p| match driver_name(p)?.as_str() {
            "xone-dongle" => Some(Link::Dongle),
            "xone-wired" => Some(Link::Usb),
            _ => None,
        })
        .unwrap_or(Link::Unknown)
}
