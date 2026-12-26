mod framework;

use std::{io::Cursor, num::NonZeroU32, time::Duration};

use log::{debug, error, trace};
use ptp_cursor::PtpDeserialize;

pub use super::usb::{Locator, serial};
use super::{Device, Phase};
use crate::{
    CoreError, CoreResult, UsbId,
    ptp::{CommandCode, ContainerInfo, PtpError, check_response, command_container},
};
use framework::CameraDevice;
pub use framework::IccError;

/// `ImageCaptureCore` can report a camera seconds after libusb lists it.
const FIND_TIMEOUT: Duration = Duration::from_secs(10);

pub type TransportError = IccError;

#[must_use]
pub const fn is_disconnect(error: &TransportError) -> bool {
    !matches!(error, IccError::NotMainThread)
}

pub fn list() -> CoreResult<Vec<(UsbId, Locator)>> {
    Ok(super::usb::list().map_err(IccError::from)?)
}

/// `ImageCaptureCore` sends each data phase whole, so `chunk_size` is unused.
pub fn open(device: &Device, _chunk_size: NonZeroU32) -> CoreResult<Transport> {
    let location = location_id(&device.locator);
    let camera = CameraDevice::find(FIND_TIMEOUT, |cameras| pick(cameras, device, location))?
        .ok_or_else(|| {
            match CameraDevice::authorization() {
                Ok(status) => debug!("Camera control authorization: {status}"),
                Err(e) => debug!("Could not read camera control authorization: {e}"),
            }
            CoreError::NoPtpInterface
        })?;

    camera.open()?;
    debug!("Opened ImageCaptureCore session");

    Ok(Transport {
        camera,
        transaction_id: 1,
    })
}

pub struct Transport {
    camera: CameraDevice,
    /// `ptpcamerad` owns the session, so no `OpenSession` takes id 0.
    transaction_id: u32,
}

impl Transport {
    pub fn command(&mut self, code: CommandCode, params: &[u32]) -> CoreResult<()> {
        self.transact(code, params, Phase::None)?;
        Ok(())
    }

    pub fn read(&mut self, code: CommandCode, params: &[u32]) -> CoreResult<Vec<u8>> {
        self.transact(code, params, Phase::Read)
    }

    pub fn write(&mut self, code: CommandCode, params: &[u32], data: &[u8]) -> CoreResult<()> {
        self.transact(code, params, Phase::Write(data))?;
        Ok(())
    }

    fn transact(
        &mut self,
        code: CommandCode,
        params: &[u32],
        phase: Phase<'_>,
    ) -> CoreResult<Vec<u8>> {
        let transaction_id = self.transaction_id;
        trace!(
            "PTP tx={transaction_id}: code={code:?}, params={params:?}, data_len={}",
            phase.data_len()
        );

        let response = self.exchange(code, params, phase, transaction_id);

        self.transaction_id += 1;
        trace!(
            "PTP tx={transaction_id}: complete with response length {}",
            response.as_ref().map_or(0, Vec::len)
        );

        response
    }

    fn exchange(
        &self,
        code: CommandCode,
        params: &[u32],
        phase: Phase<'_>,
        transaction_id: u32,
    ) -> CoreResult<Vec<u8>> {
        let command = command_container(code, params, transaction_id)?;
        let data = match phase {
            Phase::None | Phase::Read => None,
            Phase::Write(data) => Some(data),
        };
        let reply = self.camera.send(&command, data)?;

        let response = ContainerInfo::try_read_ptp(&mut Cursor::new(&reply.response))
            .map_err(PtpError::from)
            .map_err(CoreError::from)
            .and_then(|info| check_response(&info, transaction_id));

        // A camera rejection takes precedence over the framework error it caused.
        match (response, reply.error) {
            (Err(e @ CoreError::Ptp(PtpError::Response(_))), _) => Err(e),
            (_, Some(e)) => Err(e.into()),
            (response, None) => response.map(|()| reply.data),
        }
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        debug!("Closing ImageCaptureCore session");
        if let Err(e) = self.camera.close() {
            error!("Failed to close ImageCaptureCore session: {e}");
        }
    }
}

/// Rebuilds the `IOKit` location ID that libusb split into bus and port numbers.
fn location_id(device: &Locator) -> Option<u32> {
    let ports = device.port_numbers().ok()?;
    if ports.len() > 6 || ports.iter().any(|&port| port > 0xf) {
        return None;
    }

    let bus = u32::from(device.bus_number()) << 24;
    Some(
        ports
            .iter()
            .zip([20, 16, 12, 8, 4, 0])
            .fold(bus, |id, (&port, shift)| id | (u32::from(port) << shift)),
    )
}

/// Picks the camera at `location`, or else the one with the device's serial.
fn pick(
    mut cameras: Vec<CameraDevice>,
    device: &Device,
    location: Option<u32>,
) -> Option<CameraDevice> {
    for camera in &cameras {
        trace!(
            "Found camera {:08x} ({}, serial {:?})",
            camera.location_id(),
            camera.usb_id(),
            camera.serial()
        );
    }

    let usb_id = device.usb_id();
    let serial = device.serial();

    if let Some(i) = cameras
        .iter()
        .position(|camera| Some(camera.location_id()) == location)
    {
        let camera = cameras.swap_remove(i);
        if camera.usb_id() == usb_id {
            if !same_serial(camera.serial().as_deref(), serial) {
                debug!(
                    "Camera at {:08x} has serial {:?}, expected {serial:?}",
                    camera.location_id(),
                    camera.serial()
                );
            }
            return Some(camera);
        }
        debug!(
            "Camera at {:08x} has USB ID {}, expected {}",
            camera.location_id(),
            camera.usb_id(),
            usb_id
        );
    }

    let i = cameras.iter().position(|camera| {
        camera.usb_id() == usb_id
            && serial.is_none_or(|serial| same_serial(camera.serial().as_deref(), Some(serial)))
    })?;
    let camera = cameras.swap_remove(i);
    debug!(
        "Matched camera at {:08x} by serial instead of location",
        camera.location_id()
    );
    Some(camera)
}

fn same_serial(a: Option<&str>, b: Option<&str>) -> bool {
    a.zip(b).is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
}
