//! JieLi (杰理) USB Mass Storage (SCSI BOT) flash plugin.
//!
//! Flashes JieLi WL82, WL83, AC791N, and AC792N devices over USB Mass Storage
//! Bulk-Only Transport (BOT, 0xFC SCSI CDB) without requiring a serial COM port.

pub mod crypto;
pub mod firmware;
mod probe;
pub mod scsi;
pub mod serial;

use std::sync::atomic::AtomicBool;

pub use probe::{query_device_info, JieliDeviceInfo, JieliDeviceMode};

use crate::error::FlashError;
use crate::flash_event::FlashEvent;
use crate::job::{FlashJob, FlashMode};
use crate::plugin::FlashPlugin;

pub const JIELI_CHIP_ID: &str = "JIELI";

// JieLi SCSI 0xFC Subcommands
pub const SC_BLOCK_ERASE_64K: u8 = 0x00;
pub const SC_SECTOR_ERASE_4K: u8 = 0x01;
pub const SC_CHIP_ERASE: u8 = 0x02;
pub const SC_WRITE_FLASH: u8 = 0x04;
pub const SC_READ_FLASH: u8 = 0x05;
pub const SC_RESET: u8 = 0x0C;
pub const SC_HARDWARE_CRC: u8 = 0x13;
pub const SC_PROBE_CHIP: u8 = 0x83;
pub const SC_PROBE_FLASH_ID: u8 = 0x84;

/// Calculate CRC16-CCITT (poly 0x1021, init 0x0000)
pub fn crc16_ccitt(data: &[u8]) -> u16 {
    let mut crc: u16 = 0x0000;
    for &byte in data {
        crc ^= (byte as u16) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

/// Builds a 16-byte SCSI CDB frame for JieLi 0xFC protocol.
pub fn build_jieli_cdb(subcmd: u8, addr: u32, len: u32, extra: u16) -> [u8; 16] {
    let mut cdb = [0u8; 16];
    cdb[0] = 0xFC;
    cdb[1] = subcmd;
    cdb[2] = ((addr >> 24) & 0xFF) as u8;
    cdb[3] = ((addr >> 16) & 0xFF) as u8;
    cdb[4] = ((addr >> 8) & 0xFF) as u8;
    cdb[5] = (addr & 0xFF) as u8;
    cdb[6] = ((len >> 8) & 0xFF) as u8;
    cdb[7] = (len & 0xFF) as u8;
    cdb[8] = ((extra >> 8) & 0xFF) as u8;
    cdb[9] = (extra & 0xFF) as u8;
    cdb
}

pub struct JieliPlugin;

impl FlashPlugin for JieliPlugin {
    fn id(&self) -> &'static str {
        JIELI_CHIP_ID
    }

    fn run(
        &self,
        job: &FlashJob,
        cancel: &AtomicBool,
        progress: &dyn Fn(FlashEvent),
    ) -> Result<(), FlashError> {
        match job.mode {
            FlashMode::Flash => run_flash(job, cancel, progress),
            FlashMode::Erase => run_erase(job, cancel, progress),
            FlashMode::Read => run_read(job, cancel, progress),
            FlashMode::Authorize => crate::authorize::run_authorize(job, cancel, progress),
        }
    }
}

fn parse_hex_u32(s: Option<&str>, default_val: u32) -> Result<u32, FlashError> {
    match s {
        Some(raw) => {
            let trimmed = raw.trim();
            let hex_str = if trimmed.starts_with("0x") || trimmed.starts_with("0X") {
                &trimmed[2..]
            } else {
                trimmed
            };
            u32::from_str_radix(hex_str, 16)
                .map_err(|e| FlashError::Plugin(format!("invalid hex address '{}': {}", raw, e)))
        }
        None => Ok(default_val),
    }
}

pub fn run_reset(port: Option<&str>, delay_ms: Option<u32>) -> Result<(), FlashError> {
    let delay = delay_ms.unwrap_or(500);
    if let Some(p) = port {
        if !p.is_empty() && p != "auto" {
            return serial::run_serial_reset(p, 921600, delay);
        }
    }
    scsi::run_scsi_reset(delay)
}

pub fn run_probe(
    port: Option<&str>,
    baud: Option<u32>,
    _chip_id: Option<&str>,
) -> Result<String, FlashError> {
    if let Some(p) = port {
        if !p.is_empty() && p != "auto" {
            return serial::run_serial_probe(p, baud.unwrap_or(921600));
        }
    }
    scsi::run_scsi_probe()
}

fn run_flash(
    job: &FlashJob,
    cancel: &AtomicBool,
    progress: &dyn Fn(FlashEvent),
) -> Result<(), FlashError> {
    if !job.port.is_empty() && job.port != "auto" {
        return serial::run_serial_flash(job, cancel, progress);
    }
    scsi::run_scsi_flash(job, cancel, progress)
}

fn run_erase(
    job: &FlashJob,
    cancel: &AtomicBool,
    progress: &dyn Fn(FlashEvent),
) -> Result<(), FlashError> {
    if !job.port.is_empty() && job.port != "auto" {
        return serial::run_serial_erase(job, cancel, progress);
    }
    scsi::run_scsi_erase(job, cancel, progress)
}

fn run_read(
    job: &FlashJob,
    cancel: &AtomicBool,
    progress: &dyn Fn(FlashEvent),
) -> Result<(), FlashError> {
    if !job.port.is_empty() && job.port != "auto" {
        return serial::run_serial_read(job, cancel, progress);
    }
    scsi::run_scsi_read(job, cancel, progress)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_id_is_uppercase() {
        assert_eq!(JieliPlugin.id(), "JIELI");
    }

    #[test]
    fn crc16_ccitt_standard_vectors() {
        assert_eq!(crc16_ccitt(b"123456789"), 0x31C3);
        assert_eq!(crc16_ccitt(&[]), 0x0000);
    }

    #[test]
    fn cdb_frame_builder() {
        let cdb = build_jieli_cdb(SC_WRITE_FLASH, 0x12345678, 0x1000, 0xABCD);
        assert_eq!(cdb[0], 0xFC);
        assert_eq!(cdb[1], SC_WRITE_FLASH);
        assert_eq!(cdb[2], 0x12);
        assert_eq!(cdb[3], 0x34);
        assert_eq!(cdb[4], 0x56);
        assert_eq!(cdb[5], 0x78);
        assert_eq!(cdb[6], 0x10);
        assert_eq!(cdb[7], 0x00);
        assert_eq!(cdb[8], 0xAB);
        assert_eq!(cdb[9], 0xCD);
    }
}
