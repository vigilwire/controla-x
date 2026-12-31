use crate::Root;
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Link {
    Dongle,
    Usb,
    Bluetooth,
    Unknown,
}

/// The driver only gives steps, never a percentage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum BatteryLevel {
    Low,
    Ok,
    High,
    Full,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Charging {
    Yes,
    No,
    NotReported,
}

/// Which hardware it is; only the Elite 2 has paddles and profiles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Kind {
    Elite2,
    Standard,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Controller {
    pub name: String,
    pub model: String,
    pub kind: Kind,
    pub link: Link,
    /// Its driver knows the model, so its buttons and axes are known. Only a
    /// controller on Bluetooth that Linux has not recognized yet is false.
    pub recognized: bool,
    pub battery_level: BatteryLevel,
    pub charging: Charging,
    /// From BlueZ, for a controller on Bluetooth whose driver gives no
    /// battery; `battery_level` then follows it.
    pub battery_percent: Option<u8>,
    pub firmware: String,
}

/// A controller driver.
pub trait Backend {
    fn controllers(&self, root: &Root) -> Vec<Controller>;
}

/// Every controller: those of the xone driver first, then those on Bluetooth.
pub struct AllBackends;

impl Backend for AllBackends {
    fn controllers(&self, root: &Root) -> Vec<Controller> {
        let mut all = crate::XoneBackend.controllers(root);
        all.extend(crate::BluetoothBackend.controllers(root));
        all
    }
}
