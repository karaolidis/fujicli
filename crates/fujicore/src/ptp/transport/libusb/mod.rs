use std::{cmp::min, io::Cursor, num::NonZeroU32, time::Duration};

use log::{debug, error, trace, warn};
use ptp_cursor::{PtpDeserialize, PtpSerialize};
use rusb::{GlobalContext, constants::LIBUSB_CLASS_IMAGE};

pub use super::usb::{Locator, serial};
use super::{Device, Phase};
use crate::{
    CoreError, CoreResult, UsbId,
    ptp::{CommandCode, ContainerInfo, ContainerType, PtpError, check_response, command_container},
};

const SESSION: u32 = 1;

pub type TransportError = rusb::Error;

#[must_use]
pub const fn is_disconnect(error: &TransportError) -> bool {
    !matches!(
        error,
        rusb::Error::InvalidParam
            | rusb::Error::Access
            | rusb::Error::Busy
            | rusb::Error::Timeout
            | rusb::Error::NotSupported
    )
}

pub fn list() -> CoreResult<Vec<(UsbId, Locator)>> {
    Ok(super::usb::list()?)
}

pub fn open(device: &Device, chunk_size: NonZeroU32) -> CoreResult<Transport> {
    let config_descriptor = device.locator.active_config_descriptor()?;
    let interface_descriptor = config_descriptor
        .interfaces()
        .flat_map(|i| i.descriptors())
        .find(|x| x.class_code() == LIBUSB_CLASS_IMAGE)
        .ok_or(CoreError::NoPtpInterface)?;

    let interface = interface_descriptor.interface_number();
    debug!("Found interface {interface}");

    let find_endpoint = |direction: rusb::Direction| {
        interface_descriptor
            .endpoint_descriptors()
            .find(|ep| {
                ep.direction() == direction && ep.transfer_type() == rusb::TransferType::Bulk
            })
            .map(|x| x.address())
            .ok_or(CoreError::NoPtpInterface)
    };

    let bulk_in = find_endpoint(rusb::Direction::In)?;
    let bulk_out = find_endpoint(rusb::Direction::Out)?;
    debug!("Found bulk endpoints");

    let handle = device.locator.open()?;
    handle.claim_interface(interface)?;
    debug!("Claimed interface");

    let mut interface = Interface {
        handle,
        number: interface,
        bulk_in,
        bulk_out,
        transaction_id: 0,
        chunk_size: chunk_size.get(),
    };

    debug!("Opening PTP session");
    interface.transact(CommandCode::OpenSession, &[SESSION], Phase::None)?;

    Ok(Transport(interface))
}

pub struct Transport(Interface);

impl Transport {
    pub fn command(&mut self, code: CommandCode, params: &[u32]) -> CoreResult<()> {
        self.0.transact(code, params, Phase::None)?;
        Ok(())
    }

    pub fn read(&mut self, code: CommandCode, params: &[u32]) -> CoreResult<Vec<u8>> {
        self.0.transact(code, params, Phase::Read)
    }

    pub fn write(&mut self, code: CommandCode, params: &[u32], data: &[u8]) -> CoreResult<()> {
        self.0.transact(code, params, Phase::Write(data))?;
        Ok(())
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        debug!("Closing PTP session");
        if let Err(e) = self.0.transact(CommandCode::CloseSession, &[], Phase::None) {
            error!("Failed to close PTP session: {e}");
        }
    }
}

struct Interface {
    handle: rusb::DeviceHandle<GlobalContext>,
    number: u8,
    bulk_in: u8,
    bulk_out: u8,
    transaction_id: u32,
    chunk_size: u32,
}

impl Interface {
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
        trace!("PTP tx={transaction_id}: sending command header");
        self.write_container(&command_container(code, params, transaction_id)?, &[])?;

        if let Phase::Write(data) = phase {
            trace!(
                "PTP tx={transaction_id}: sending payload ({} bytes)",
                data.len()
            );
            let info = ContainerInfo::new(ContainerType::Data, code, transaction_id, data.len())?;
            self.write_container(&info.try_into_ptp().map_err(PtpError::from)?, data)?;
        }

        let mut data = Vec::new();
        loop {
            trace!("PTP tx={transaction_id}: receiving response");
            let (container, payload) = self.read_container()?;

            match container.kind {
                ContainerType::Data => {
                    trace!(
                        "PTP tx={transaction_id}: received data container ({} bytes)",
                        payload.len()
                    );
                    data = payload;
                }
                ContainerType::Response => {
                    trace!(
                        "PTP tx={transaction_id}: received response container (code={:x?})",
                        container.code
                    );
                    check_response(&container, transaction_id)?;
                    return Ok(data);
                }
                _ => {
                    warn!("Unexpected PTP container type: {:x?}", container.kind);
                }
            }
        }
    }

    fn write_container(&self, header: &[u8], payload: &[u8]) -> CoreResult<()> {
        let chunk_size = self.chunk_size as usize;
        let first_chunk_len = min(payload.len(), chunk_size.saturating_sub(header.len()));
        let mut buffer = Vec::with_capacity(header.len() + first_chunk_len);
        buffer.extend_from_slice(header);
        buffer.extend_from_slice(&payload[..first_chunk_len]);

        trace!("PTP write: initial chunk ({} bytes)", buffer.len());
        self.handle
            .write_bulk(self.bulk_out, &buffer, Duration::ZERO)?;

        for chunk in payload[first_chunk_len..].chunks(chunk_size) {
            trace!("PTP write: additional chunk ({} bytes)", chunk.len());
            self.handle
                .write_bulk(self.bulk_out, chunk, Duration::ZERO)?;
        }

        Ok(())
    }

    fn read_container(&self) -> CoreResult<(ContainerInfo, Vec<u8>)> {
        let mut stack_buf = [0u8; 8 * 1024];

        let n = self
            .handle
            .read_bulk(self.bulk_in, &mut stack_buf, Duration::ZERO)?;
        let buf = &stack_buf[..n];
        trace!("PTP read: initial chunk ({n} bytes)");

        let mut cur = Cursor::new(buf);
        let container_info = ContainerInfo::try_read_ptp(&mut cur).map_err(PtpError::from)?;

        if (container_info.total_len as usize) < ContainerInfo::SIZE {
            return Err(PtpError::Malformed(format!(
                "container total length {} is below the {}-byte header",
                container_info.total_len,
                ContainerInfo::SIZE
            ))
            .into());
        }

        let payload_len = container_info.payload_len();
        if payload_len == 0 {
            return Ok((container_info, Vec::new()));
        }

        let mut payload = Vec::with_capacity(payload_len);
        if buf.len() > ContainerInfo::SIZE {
            payload.extend_from_slice(&buf[ContainerInfo::SIZE..]);
        }

        while payload.len() < payload_len {
            let remaining = payload_len - payload.len();
            let mut chunk = vec![0u8; min(remaining, self.chunk_size as usize)];
            let n = self
                .handle
                .read_bulk(self.bulk_in, &mut chunk, Duration::ZERO)?;
            trace!("PTP read: additional chunk ({n} bytes)");
            if n == 0 {
                return Err(PtpError::Malformed(format!(
                    "USB transfer ended after {} of {payload_len} bytes",
                    payload.len()
                ))
                .into());
            }
            payload.extend_from_slice(&chunk[..n]);
        }

        Ok((container_info, payload))
    }
}

impl Drop for Interface {
    fn drop(&mut self) {
        if let Err(e) = self.handle.release_interface(self.number) {
            error!("Failed to release USB interface: {e}");
        }
    }
}
