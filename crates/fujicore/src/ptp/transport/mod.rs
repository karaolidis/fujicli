#[cfg(not(windows))]
mod enumerate;
#[cfg(target_os = "macos")]
mod icc;
#[cfg(not(any(windows, target_os = "macos")))]
mod libusb;
#[cfg(windows)]
mod wpd;

#[cfg(target_os = "macos")]
pub use icc::{Device, Transport, devices};
#[cfg(not(any(windows, target_os = "macos")))]
pub use libusb::{Device, Transport, devices};
#[cfg(windows)]
pub use wpd::{Device, Transport, devices};

#[cfg(target_os = "macos")]
pub type TransportError = icc::IccError;
#[cfg(not(any(windows, target_os = "macos")))]
pub type TransportError = rusb::Error;
#[cfg(windows)]
pub type TransportError = windows::core::Error;
