//! Core of Controla-X. Everything only reads, except [`write::save`],
//! [`pc::save`], [`pc::restore`], [`stickfix::save`], [`stickfix::restore`]
//! and [`stickfix::restore_both`], which work for root alone and are called by
//! the helper program.

pub mod backup;
mod bluetooth;
pub mod brand;
mod command;
mod distro;
mod doctor;
mod kept;
pub mod live;
mod model;
pub mod pc;
pub mod profile;
mod root;
pub mod stickfix;
pub mod sticks;
pub mod stored;
mod usb;
pub mod write;
mod xone;

pub use bluetooth::{asks_battery, bluez_battery, is_bluetooth, BluetoothBackend};
pub use command::{Commands, SystemCommands};
pub use doctor::{doctor, Check, Setup, Status};
pub use model::{AllBackends, Backend, BatteryLevel, Charging, Controller, Kind, Link};
pub use root::Root;
pub use xone::XoneBackend;
