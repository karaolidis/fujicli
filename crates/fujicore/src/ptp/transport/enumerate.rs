use log::{debug, trace};
use rusb::GlobalContext;

use crate::{UsbId, usb::FUJIFILM_VENDOR_ID};

pub struct UsbDevice {
    #[cfg(not(target_os = "macos"))]
    pub inner: rusb::Device<GlobalContext>,
    pub usb_id: UsbId,
    pub serial: Option<String>,
}

pub fn devices() -> rusb::Result<Vec<UsbDevice>> {
    let mut devices = Vec::new();

    for device in rusb::devices()?.iter() {
        let descriptor = device.device_descriptor()?;
        let usb_id = UsbId {
            vendor: descriptor.vendor_id(),
            product: descriptor.product_id(),
        };

        if usb_id.vendor != FUJIFILM_VENDOR_ID {
            continue;
        }

        let serial = read_serial(&device, &descriptor);
        trace!("Found USB device {device:x?} ({usb_id}, serial {serial:?})");
        devices.push(UsbDevice {
            #[cfg(not(target_os = "macos"))]
            inner: device,
            usb_id,
            serial,
        });
    }

    Ok(devices)
}

fn read_serial(
    device: &rusb::Device<GlobalContext>,
    descriptor: &rusb::DeviceDescriptor,
) -> Option<String> {
    device
        .open()
        .and_then(|handle| handle.read_serial_number_string_ascii(descriptor))
        .inspect_err(|e| debug!("Could not read serial number of {device:x?}: {e}"))
        .ok()
}
