//! PTP transports: libusb on Linux, WPD on Windows and `ImageCaptureCore` on
//! macOS.
//!
//! Every backend exports the same items. A `Transport` stays on the thread
//! that opened it.

#[cfg(target_os = "macos")]
mod icc;
#[cfg(not(any(windows, target_os = "macos")))]
mod libusb;
#[cfg(not(windows))]
mod usb;
#[cfg(windows)]
mod wpd;

use std::num::NonZeroU32;

use log::trace;

#[cfg(target_os = "macos")]
use icc as imp;
#[cfg(not(any(windows, target_os = "macos")))]
use libusb as imp;
#[cfg(windows)]
use wpd as imp;

use crate::{CoreResult, UsbId, usb::FUJIFILM_VENDOR_ID};
pub use imp::{Transport, TransportError, is_disconnect};

#[derive(Clone, Copy)]
enum Phase<'a> {
    None,
    Read,
    Write(&'a [u8]),
}

impl Phase<'_> {
    const fn data_len(&self) -> usize {
        match self {
            Self::None | Self::Read => 0,
            Self::Write(data) => data.len(),
        }
    }
}

pub struct Device {
    usb_id: UsbId,
    serial: Option<String>,
    locator: imp::Locator,
}

pub fn devices() -> CoreResult<Vec<Device>> {
    let devices = imp::list()?
        .into_iter()
        .filter(|(usb_id, _)| usb_id.vendor == FUJIFILM_VENDOR_ID)
        .map(|(usb_id, locator)| {
            let serial = imp::serial(&locator);
            trace!("Found device {locator:x?} ({usb_id}, serial {serial:?})");
            Device {
                usb_id,
                serial,
                locator,
            }
        })
        .collect();

    Ok(devices)
}

impl Device {
    #[must_use]
    pub const fn usb_id(&self) -> UsbId {
        self.usb_id
    }

    #[must_use]
    pub fn serial(&self) -> Option<&str> {
        self.serial.as_deref()
    }

    pub fn open(&self, chunk_size: NonZeroU32) -> CoreResult<Transport> {
        imp::open(self, chunk_size)
    }
}
