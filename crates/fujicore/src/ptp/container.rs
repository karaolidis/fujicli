use std::{
    fmt,
    io::{self, Cursor},
};

#[cfg(not(windows))]
use log::warn;
use num_enum::{IntoPrimitive, TryFromPrimitive};
use ptp_cursor::{PtpDeserialize, PtpSerialize, Read};
use ptp_macro::{PtpDeserialize, PtpSerialize};

use crate::{CoreError, CoreResult, ptp::PtpError};

#[derive(Debug, Clone, Copy, PtpSerialize, PtpDeserialize)]
pub struct ContainerInfo {
    pub total_len: u32,
    pub kind: ContainerType,
    pub code: ContainerCode,
    pub transaction_id: u32,
}

impl ContainerInfo {
    pub const SIZE: usize =
        size_of::<u32>() + size_of::<u16>() + size_of::<u16>() + size_of::<u32>();

    pub fn new(
        kind: ContainerType,
        code: CommandCode,
        transaction_id: u32,
        payload_len: usize,
    ) -> CoreResult<Self> {
        let total = Self::SIZE.checked_add(payload_len);
        let total_len = total
            .and_then(|n| u32::try_from(n).ok())
            .ok_or(CoreError::PayloadTooLarge(payload_len))?;
        let code = ContainerCode::Command(code);

        Ok(Self {
            total_len,
            kind,
            code,
            transaction_id,
        })
    }

    #[must_use]
    pub const fn payload_len(&self) -> usize {
        (self.total_len as usize).saturating_sub(Self::SIZE)
    }
}

#[repr(u16)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, IntoPrimitive, TryFromPrimitive, PtpSerialize, PtpDeserialize,
)]
pub enum CommandCode {
    GetDeviceInfo = 0x1001,
    OpenSession = 0x1002,
    CloseSession = 0x1003,
    GetObjectHandles = 0x1007,
    GetObjectInfo = 0x1008,
    GetObject = 0x1009,
    DeleteObject = 0x100B,
    SendObjectInfo = 0x100C,
    SendObject = 0x100D,
    GetDevicePropValue = 0x1015,
    SetDevicePropValue = 0x1016,
    FujiSendObjectInfo = 0x900c,
    FujiSendObject = 0x900d,
}

#[repr(u16)]
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, IntoPrimitive, TryFromPrimitive, PtpSerialize, PtpDeserialize,
)]
pub enum ResponseCode {
    Undefined = 0x2000,
    Ok = 0x2001,
    GeneralError = 0x2002,
    SessionNotOpen = 0x2003,
    InvalidTransactionId = 0x2004,
    OperationNotSupported = 0x2005,
    ParameterNotSupported = 0x2006,
    IncompleteTransfer = 0x2007,
    InvalidStorageId = 0x2008,
    InvalidObjectHandle = 0x2009,
    DevicePropNotSupported = 0x200A,
    InvalidObjectFormatCode = 0x200B,
    StoreFull = 0x200C,
    ObjectWriteProtected = 0x200D,
    StoreReadOnly = 0x200E,
    AccessDenied = 0x200F,
    NoThumbnailPresent = 0x2010,
    SelfTestFailed = 0x2011,
    PartialDeletion = 0x2012,
    StoreNotAvailable = 0x2013,
    SpecificationByFormatUnsupported = 0x2014,
    NoValidObjectInfo = 0x2015,
    InvalidCodeFormat = 0x2016,
    UnknownVendorCode = 0x2017,
    CaptureAlreadyTerminated = 0x2018,
    DeviceBusy = 0x2019,
    InvalidParentObject = 0x201A,
    InvalidDevicePropFormat = 0x201B,
    InvalidDevicePropValue = 0x201C,
    InvalidParameter = 0x201D,
    SessionAlreadyOpen = 0x201E,
    TransactionCancelled = 0x201F,
    SpecificationOfDestinationUnsupported = 0x2020,
}

impl fmt::Display for ResponseCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?} (0x{:04x})", u16::from(*self))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerCode {
    Command(CommandCode),
    Response(ResponseCode),
}

impl From<ContainerCode> for u16 {
    fn from(code: ContainerCode) -> Self {
        match code {
            ContainerCode::Command(cmd) => cmd.into(),
            ContainerCode::Response(resp) => resp.into(),
        }
    }
}

impl TryFrom<u16> for ContainerCode {
    type Error = PtpError;

    fn try_from(value: u16) -> Result<Self, Self::Error> {
        if let Ok(cmd) = CommandCode::try_from(value) {
            return Ok(Self::Command(cmd));
        }

        if let Ok(resp) = ResponseCode::try_from(value) {
            return Ok(Self::Response(resp));
        }

        Err(PtpError::UnknownContainerCode(value))
    }
}

impl PtpSerialize for ContainerCode {
    fn try_into_ptp(&self) -> io::Result<Vec<u8>> {
        let value: u16 = (*self).into();
        value.try_into_ptp()
    }

    fn try_write_ptp(&self, buf: &mut Vec<u8>) -> io::Result<()> {
        let value: u16 = (*self).into();
        value.try_write_ptp(buf)
    }
}

impl PtpDeserialize for ContainerCode {
    fn try_from_ptp(buf: &[u8]) -> io::Result<Self> {
        let mut cur = Cursor::new(buf);
        let value = Self::try_read_ptp(&mut cur)?;
        cur.expect_end()?;
        io::Result::Ok(value)
    }

    fn try_read_ptp<R: ptp_cursor::Read>(cur: &mut R) -> io::Result<Self> {
        let value = <u16>::try_read_ptp(cur)?;
        Self::try_from(value).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, IntoPrimitive, TryFromPrimitive, PtpSerialize, PtpDeserialize,
)]
#[repr(u16)]
pub enum ContainerType {
    Command = 1,
    Data = 2,
    Response = 3,
    Event = 4,
}

#[cfg(not(windows))]
pub(crate) fn command_container(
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

#[cfg(not(windows))]
pub(crate) fn check_response(info: &ContainerInfo, transaction_id: u32) -> CoreResult<()> {
    if info.kind != ContainerType::Response {
        return Err(PtpError::Malformed(format!(
            "expected a response container, got {:?}",
            info.kind
        ))
        .into());
    }

    if info.transaction_id != transaction_id {
        warn!(
            "PTP transaction ID mismatch: got {}, expected {transaction_id}",
            info.transaction_id
        );
    }

    match info.code {
        ContainerCode::Response(code) => response_result(code),
        ContainerCode::Command(code) => Err(PtpError::Malformed(format!(
            "response container carried command code {code:?}"
        ))
        .into()),
    }
}

pub(crate) fn response_result(code: ResponseCode) -> CoreResult<()> {
    match code {
        ResponseCode::Ok => Ok(()),
        code => Err(PtpError::Response(code).into()),
    }
}

#[cfg(all(test, not(windows)))]
mod tests {
    use ptp_cursor::PtpDeserialize;

    use super::{CommandCode, ContainerInfo, ResponseCode, check_response, command_container};
    use crate::{CoreError, CoreResult, ptp::PtpError};

    fn check(response: &[u8]) -> CoreResult<()> {
        let info = ContainerInfo::try_from_ptp(response).map_err(PtpError::from)?;
        check_response(&info, 7)
    }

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
        assert!(check(&[12, 0, 0, 0, 3, 0, 0x01, 0x20, 7, 0, 0, 0]).is_ok());
    }

    #[test]
    fn reports_the_code_of_a_rejection() {
        let result = check(&[12, 0, 0, 0, 3, 0, 0x02, 0x20, 7, 0, 0, 0]);
        assert!(matches!(
            result,
            Err(CoreError::Ptp(PtpError::Response(
                ResponseCode::GeneralError
            )))
        ));
    }

    #[test]
    fn rejects_truncated_responses() {
        for response in [&[][..], &[12, 0, 0, 0, 3, 0]] {
            assert!(check(response).is_err(), "{response:?}");
        }
    }

    #[test]
    fn rejects_a_container_of_the_wrong_kind() {
        let result = check(&[12, 0, 0, 0, 2, 0, 0x01, 0x20, 7, 0, 0, 0]);
        assert!(matches!(
            result,
            Err(CoreError::Ptp(PtpError::Malformed(_)))
        ));
    }

    #[test]
    fn rejects_a_command_code_in_a_response() {
        let result = check(&[12, 0, 0, 0, 3, 0, 0x15, 0x10, 7, 0, 0, 0]);
        assert!(matches!(
            result,
            Err(CoreError::Ptp(PtpError::Malformed(_)))
        ));
    }
}
