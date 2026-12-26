//! macOS transport. The system's `ptpcamerad` claims every PTP camera and owns
//! its session, so commands go through `ImageCaptureCore` instead of USB.
//!
//! Devices are still listed over USB, which needs no claim. The framework can
//! take seconds to report a camera and does not say when its list is complete.

mod framework;

use std::{io::Cursor, num::NonZeroU32, time::Duration};

use log::{debug, trace, warn};
use ptp_cursor::{PtpDeserialize, PtpSerialize};

use crate::{
    CoreResult, UsbId,
    ptp::{
        CommandCode, ContainerCode, ContainerInfo, ContainerType, PtpError, ResponseCode,
        transport::enumerate::{self, UsbDevice},
    },
};
use framework::Camera;
pub use framework::IccError;

const COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
/// Images and backups are transferred in a single request.
const OBJECT_TIMEOUT: Duration = Duration::from_secs(300);

pub struct Device(UsbDevice);

pub fn devices() -> CoreResult<Vec<Device>> {
    let devices = enumerate::devices().map_err(IccError::from)?;
    Ok(devices.into_iter().map(Device).collect())
}

impl Device {
    #[must_use]
    pub const fn usb_id(&self) -> UsbId {
        self.0.usb_id
    }

    #[must_use]
    pub fn serial(&self) -> Option<&str> {
        self.0.serial.as_deref()
    }

    /// The system splits transfers itself, so the chunk size is not used.
    pub fn open(&self, _chunk_size: NonZeroU32) -> CoreResult<Transport> {
        let camera = Camera::find(self.usb_id(), self.serial())?;
        debug!("Found ImageCaptureCore camera");

        camera.open()?;
        debug!("Opened ImageCaptureCore session");

        Ok(Transport {
            camera,
            transaction_id: 0,
        })
    }
}

pub struct Transport {
    camera: Camera,
    transaction_id: u32,
}

impl Transport {
    pub fn command(&mut self, code: CommandCode, params: &[u32]) -> CoreResult<()> {
        self.transact(code, params, &[])?;
        Ok(())
    }

    pub fn read(&mut self, code: CommandCode, params: &[u32]) -> CoreResult<Vec<u8>> {
        self.transact(code, params, &[])
    }

    pub fn write(&mut self, code: CommandCode, params: &[u32], data: &[u8]) -> CoreResult<()> {
        self.transact(code, params, data)?;
        Ok(())
    }

    fn transact(&mut self, code: CommandCode, params: &[u32], data: &[u8]) -> CoreResult<Vec<u8>> {
        self.transaction_id += 1;
        let transaction_id = self.transaction_id;
        trace!(
            "PTP tx={transaction_id}: code={code:?}, params={params:?}, data_len={}",
            data.len()
        );

        let command = command_container(code, params, transaction_id)?;
        let reply = self.camera.send(&command, data, timeout(code))?;
        trace!(
            "PTP tx={transaction_id}: received {} bytes of data, response {:x?}",
            reply.data.len(),
            reply.response
        );

        check_response(&reply.response)?;
        Ok(reply.data)
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        debug!("Closing ImageCaptureCore session");
        if let Err(e) = self.camera.close() {
            warn!("Failed to close ImageCaptureCore session: {e}");
        }
    }
}

const fn timeout(code: CommandCode) -> Duration {
    match code {
        CommandCode::GetObject | CommandCode::SendObject | CommandCode::FujiSendObject => {
            OBJECT_TIMEOUT
        }
        _ => COMMAND_TIMEOUT,
    }
}

fn command_container(
    code: CommandCode,
    params: &[u32],
    transaction_id: u32,
) -> CoreResult<Vec<u8>> {
    let info = ContainerInfo::new(
        ContainerType::Command,
        code,
        transaction_id,
        size_of_val(params),
    )?;
    let mut container = info.try_into_ptp().map_err(PtpError::from)?;
    for param in params {
        param
            .try_write_ptp(&mut container)
            .map_err(PtpError::from)?;
    }
    Ok(container)
}

fn check_response(response: &[u8]) -> CoreResult<()> {
    let info = ContainerInfo::try_read_ptp(&mut Cursor::new(response)).map_err(PtpError::from)?;
    if info.kind != ContainerType::Response {
        return Err(PtpError::Malformed(format!(
            "expected a response container, got {:?}",
            info.kind
        ))
        .into());
    }

    match info.code {
        ContainerCode::Response(ResponseCode::Ok) => Ok(()),
        ContainerCode::Response(code) => Err(PtpError::Response(code).into()),
        ContainerCode::Command(code) => Err(PtpError::Malformed(format!(
            "response container carried command code {code:?}"
        ))
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::{check_response, command_container};
    use crate::{
        CoreError,
        ptp::{CommandCode, PtpError, ResponseCode},
    };

    #[test]
    fn builds_a_command_container() {
        let container =
            command_container(CommandCode::GetDevicePropValue, &[0xD16E], 7).expect("container");
        assert_eq!(
            container,
            [16, 0, 0, 0, 1, 0, 0x15, 0x10, 7, 0, 0, 0, 0x6E, 0xD1, 0, 0]
        );
    }

    #[test]
    fn accepts_an_ok_response() {
        assert!(check_response(&[12, 0, 0, 0, 3, 0, 0x01, 0x20, 7, 0, 0, 0]).is_ok());
    }

    #[test]
    fn reports_the_code_of_a_rejection() {
        let result = check_response(&[12, 0, 0, 0, 3, 0, 0x02, 0x20, 7, 0, 0, 0]);
        assert!(matches!(
            result,
            Err(CoreError::Ptp(PtpError::Response(
                ResponseCode::GeneralError
            )))
        ));
    }

    #[test]
    fn rejects_malformed_responses() {
        for response in [
            &[][..],
            &[12, 0, 0, 0, 3, 0],
            &[12, 0, 0, 0, 2, 0, 0x01, 0x20, 7, 0, 0, 0],
            &[12, 0, 0, 0, 3, 0, 0x15, 0x10, 7, 0, 0, 0],
        ] {
            assert!(check_response(response).is_err(), "{response:?}");
        }
    }
}
