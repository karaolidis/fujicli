use std::{collections::BTreeMap, error::Error, num::ParseIntError};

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
        /// Property codes in hexadecimal, such as `d193`. Defaults to those the
        /// camera declares
        #[arg(value_parser = parse_prop_code)]
        codes: Vec<u16>,
    },

    /// Write raw bytes to device properties, in order and in one session
    #[command(alias = "w")]
    Set {
        /// Assignments in hexadecimal, such as `d18c=0100`
        #[arg(required = true, value_parser = parse_prop_assignment)]
        assignments: Vec<(u16, Vec<u8>)>,
    },
}

const fn parse_prop_code(s: &str) -> Result<u16, ParseIntError> {
    u16::from_str_radix(s, 16)
}

fn parse_prop_assignment(s: &str) -> Result<(u16, Vec<u8>), Box<dyn Error + Send + Sync>> {
    let (code, bytes) = s.split_once('=').ok_or("expected CODE=BYTES")?;
    Ok((parse_prop_code(code)?, hex::decode(bytes)?))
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

fn handle_props(options: GlobalOptions, codes: Vec<u16>) -> anyhow::Result<()> {
    let GlobalOptions { device, .. } = options;

    let serial = device.ok_or_else(|| anyhow!("Device must be specified for prop dump"))?;
    let usb = usb::get_device_by_serial(&serial)?;
    let mut camera = Camera::open_unknown(&usb).context("opening device as unknown camera")?;

    let codes = if codes.is_empty() {
        camera.ptp.get_info()?.device_properties_supported
    } else {
        codes
    };

    let props: BTreeMap<String, serde_json::Value> = codes
        .into_iter()
        .map(|code| {
            let value = match camera.ptp.get_prop_raw(code) {
                Ok(bytes) => json!({ "value": hex::encode(&bytes) }),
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
            .with_context(|| format!("writing {} to 0x{code:04x}", hex::encode(&bytes)))?;
        let read = camera
            .ptp
            .get_prop_raw(code)
            .with_context(|| format!("reading back 0x{code:04x}"))?;
        println!(
            "{code:04x}: wrote {}, read {}",
            hex::encode(&bytes),
            hex::encode(&read)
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
