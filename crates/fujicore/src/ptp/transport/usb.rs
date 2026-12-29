use log::debug;
use rusb::GlobalContext;

use crate::UsbId;

pub type Locator = rusb::Device<GlobalContext>;

pub fn list() -> rusb::Result<Vec<(UsbId, Locator)>> {
    let mut devices = Vec::new();

    for device in rusb::devices()?.iter() {
        let descriptor = device.device_descriptor()?;
        let usb_id = UsbId {
            vendor: descriptor.vendor_id(),
            product: descriptor.product_id(),
        };
        devices.push((usb_id, device));
    }

    Ok(devices)
}

pub fn serial(device: &Locator) -> Option<String> {
    device
        .device_descriptor()
        .and_then(|descriptor| device.open()?.read_serial_number_string_ascii(&descriptor))
        .inspect_err(|e| debug!("Could not read serial number of {device:x?}: {e}"))
        .ok()
}
