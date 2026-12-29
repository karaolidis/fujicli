use std::{collections::BTreeMap, fmt::Write as _, ops::RangeInclusive};

use anyhow::{Context, anyhow};
use clap::Subcommand;
use fujicore::{
    Camera,
    features::backup::{self, manager::BackupObjectInfo},
    generated::{
        cli::SIMULATION_PROP_CODES,
        options::{CustomSetting, UsbMode},
    },
    ptp::{CommandCode, DevicePropCode, option::SimulationSetting},
};
use log::{debug, error};
use ptp_cursor::PtpSerialize;
use serde_json::json;
use strum::IntoEnumIterator;

use crate::cli::{
    GlobalOptions,
    backup::BackupCmd,
    common::{
        file::{Input, Output},
        usb,
    },
};

#[derive(Subcommand, Debug, Clone)]
pub enum ReverseCmd {
    /// Attempt to manage backups
    #[command(alias = "b", subcommand)]
    Backup(BackupCmd),

    /// Attempt to get camera info
    #[command(alias = "i")]
    Info,

    /// Get information about supported simulation management commands
    #[command(alias = "s")]
    Simulation,

    /// Read device properties and print their raw bytes as JSON
    #[command(alias = "p")]
    Props {
        /// Property codes or ranges in hexadecimal, such as `d193` or
        /// `d000-d4ff`. Defaults to those the camera declares
        #[arg(value_parser = parse_prop_range)]
        codes: Vec<RangeInclusive<u16>>,
    },

    /// Write raw bytes to device properties, in order and in one session
    #[command(alias = "w")]
    Set {
        /// Assignments in hexadecimal, such as `d18c=0100`
        #[arg(required = true, value_parser = parse_prop_assignment)]
        assignments: Vec<(u16, Vec<u8>)>,
    },
}

/// USB mode of the current connection. Writing it on an X-T30 III drops the
/// connection, and the camera comes back as a plain MTP device.
const USB_CONNECTION_PROP: u16 = 0xD041;

fn parse_prop_code(s: &str) -> Result<u16, String> {
    let digits = s.trim_start_matches("0x");
    u16::from_str_radix(digits, 16).map_err(|e| format!("invalid property code '{s}': {e}"))
}

fn parse_prop_range(s: &str) -> Result<RangeInclusive<u16>, String> {
    let (start, end) = s.split_once('-').unwrap_or((s, s));
    let range = parse_prop_code(start)?..=parse_prop_code(end)?;
    if range.is_empty() {
        return Err(format!("empty property range '{s}'"));
    }
    Ok(range)
}

fn parse_prop_assignment(s: &str) -> Result<(u16, Vec<u8>), String> {
    let (code, value) = s
        .split_once('=')
        .ok_or_else(|| format!("expected CODE=BYTES, got '{s}'"))?;
    if value.is_empty() || !value.len().is_multiple_of(2) || !value.is_ascii() {
        return Err(format!("expected whole hexadecimal bytes, got '{value}'"));
    }
    let bytes = (0..value.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&value[i..i + 2], 16))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("invalid bytes '{value}': {e}"))?;
    let code = parse_prop_code(code)?;
    if code == USB_CONNECTION_PROP {
        return Err(format!(
            "refusing to write 0x{code:04x}: it drops the connection"
        ));
    }
    Ok((code, bytes))
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut hex, b| {
        let _ = write!(hex, "{b:02x}");
        hex
    })
}

macro_rules! try_call {
    ($call:expr $(,)?) => {{
        let result = $call;
        match &result {
            Ok(value) => debug!("{}: {:?}", stringify!($call), value),
            Err(error) => error!("{}: {}", stringify!($call), error),
        }
        result
    }};
}

#[allow(clippy::needless_pass_by_value)]
fn handle_backup_export(options: GlobalOptions, output: Output) -> anyhow::Result<()> {
    let GlobalOptions { device, .. } = options;

    let serial = device.ok_or_else(|| anyhow!("Device must be specified for backup export"))?;
    let usb = usb::get_device_by_serial(&serial)?;
    let mut camera = Camera::open_unknown(&usb).context("opening device as unknown camera")?;

    try_call!(camera.ptp.read(
        CommandCode::GetObjectInfo,
        &backup::EXPORT_OBJECT_INFO_HANDLE,
    ))?;
    let backup = try_call!(
        camera
            .ptp
            .read(CommandCode::GetObject, &backup::OBJECT_HANDLE)
    )?;
    let mut writer = output.get_writer()?;
    writer
        .write_all(&backup)
        .context("writing backup to output")?;

    Ok(())
}

#[allow(clippy::needless_pass_by_value)]
fn handle_backup_import(options: GlobalOptions, input: Input) -> anyhow::Result<()> {
    let GlobalOptions { device, .. } = options;

    let serial = device.ok_or_else(|| anyhow!("Device must be specified for backup import"))?;
    let usb = usb::get_device_by_serial(&serial)?;
    let mut camera = Camera::open_unknown(&usb).context("opening device as unknown camera")?;

    let mut reader = input.get_reader()?;
    let mut backup = Vec::new();
    reader
        .read_to_end(&mut backup)
        .context("reading backup from input")?;

    let backup_info = BackupObjectInfo::new(backup.len()).context("preparing backup envelope")?;
    let backup_info_bytes = backup_info
        .try_into_ptp()
        .context("serializing backup envelope")?;

    try_call!(camera.ptp.write(
        CommandCode::SendObjectInfo,
        &backup::IMPORT_OBJECT_INFO_HANDLE,
        &backup_info_bytes,
    ))?;
    try_call!(
        camera
            .ptp
            .write(CommandCode::SendObject, &backup::OBJECT_HANDLE, &backup)
    )?;

    Ok(())
}

#[allow(clippy::needless_pass_by_value)]
fn handle_info(options: GlobalOptions) -> anyhow::Result<()> {
    let GlobalOptions { device, .. } = options;

    let serial = device.ok_or_else(|| anyhow!("Device must be specified for info dump"))?;
    let usb = usb::get_device_by_serial(&serial)?;
    let mut camera = Camera::open_unknown(&usb).context("opening device as unknown camera")?;

    let _ = try_call!(camera.ptp.get_info());
    let _ = try_call!(camera.ptp.get_prop_raw(UsbMode::prop_code()));
    let _ = try_call!(camera.ptp.get_prop_raw(DevicePropCode::FujiBatteryInfo2));

    for code in [
        DevicePropCode::FujiRawConversionProfileCode,
        DevicePropCode::FujiRawConversionConditionCode,
        DevicePropCode::FujiRawConversionCompatibilityCode,
    ] {
        let _ = try_call!(camera.ptp.get_prop::<String>(code));
    }

    Ok(())
}

#[allow(clippy::needless_pass_by_value)]
fn handle_simulation(options: GlobalOptions) -> anyhow::Result<()> {
    let GlobalOptions { device, .. } = options;

    let serial =
        device.ok_or_else(|| anyhow!("Device must be specified for simulation prop dump"))?;
    let usb = usb::get_device_by_serial(&serial)?;
    let mut camera = Camera::open_unknown(&usb).context("opening device as unknown camera")?;

    for slot in CustomSetting::iter() {
        if try_call!(slot.try_push(&mut camera.ptp)).is_err() {
            continue;
        }

        for &code in SIMULATION_PROP_CODES {
            let _ = try_call!(camera.ptp.get_prop_raw(code));
        }
    }

    Ok(())
}

fn handle_props(options: GlobalOptions, codes: Vec<RangeInclusive<u16>>) -> anyhow::Result<()> {
    let GlobalOptions { device, .. } = options;

    let serial = device.ok_or_else(|| anyhow!("Device must be specified for prop dump"))?;
    let usb = usb::get_device_by_serial(&serial)?;
    let mut camera = Camera::open_unknown(&usb).context("opening device as unknown camera")?;

    let codes: Vec<u16> = if codes.is_empty() {
        camera.ptp.get_info()?.device_properties_supported
    } else {
        codes.into_iter().flatten().collect()
    };

    let props: BTreeMap<String, serde_json::Value> = codes
        .into_iter()
        .map(|code| {
            let value = match camera.ptp.get_prop_raw(code) {
                Ok(bytes) => json!({ "value": to_hex(&bytes) }),
                Err(e) => json!({ "error": e.to_string() }),
            };
            (format!("{code:04x}"), value)
        })
        .collect();

    println!(
        "{}",
        serde_json::to_string_pretty(&props).context("serializing props to JSON")?
    );

    Ok(())
}

fn handle_set(options: GlobalOptions, assignments: Vec<(u16, Vec<u8>)>) -> anyhow::Result<()> {
    let GlobalOptions { device, .. } = options;

    let serial = device.ok_or_else(|| anyhow!("Device must be specified for prop write"))?;
    let usb = usb::get_device_by_serial(&serial)?;
    let mut camera = Camera::open_unknown(&usb).context("opening device as unknown camera")?;

    for (code, bytes) in assignments {
        camera
            .ptp
            .set_prop_raw(code, &bytes)
            .with_context(|| format!("writing {} to 0x{code:04x}", to_hex(&bytes)))?;
        let read = camera.ptp.get_prop_raw(code)?;
        println!(
            "{code:04x}: wrote {}, read {}",
            to_hex(&bytes),
            to_hex(&read)
        );
    }

    Ok(())
}

pub fn handle(cmd: ReverseCmd, options: GlobalOptions) -> anyhow::Result<()> {
    match cmd {
        ReverseCmd::Backup(BackupCmd::Export { output }) => handle_backup_export(options, output),
        ReverseCmd::Backup(BackupCmd::Import { input }) => handle_backup_import(options, input),
        ReverseCmd::Info => handle_info(options),
        ReverseCmd::Simulation => handle_simulation(options),
        ReverseCmd::Props { codes } => handle_props(options, codes),
        ReverseCmd::Set { assignments } => handle_set(options, assignments),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prop_arguments_parse() {
        assert_eq!(parse_prop_range("d193"), Ok(0xd193..=0xd193));
        assert_eq!(parse_prop_range("0xd000-0xd4ff"), Ok(0xd000..=0xd4ff));
        assert_eq!(parse_prop_assignment("d18c=0100"), Ok((0xd18c, vec![1, 0])));
        for bad in ["", "d2-d1", "zz"] {
            assert!(parse_prop_range(bad).is_err(), "{bad}");
        }
        for bad in [
            "d18c",
            "d18c=",
            "d18c=1",
            "d18c=zz",
            "d041=0100",
            "d18c=\u{e9}",
        ] {
            assert!(parse_prop_assignment(bad).is_err(), "{bad}");
        }
    }
}
