//! Shared Beken driver — the flash/erase/read job runner used by every
//! Beken-family plugin (BK7231N, T1, T2, T3, T5AI, T9).
//!
//! This lives in the shared `beken` module rather than in a chip-specific file
//! so that `log::*` records emitted here are attributed to
//! `tyutool_core::plugins::beken::driver` instead of one particular chip.
//! The concrete chip is named in the message itself via [`ChipSpec::name`].

use std::io::Read;
use std::sync::atomic::AtomicBool;

use crate::error::FlashError;
use crate::flash_event::{FlashEvent, FlashMilestone, FlashPhase};
use crate::job::{FlashJob, FlashMode};

use super::chip::ChipSpec;
use super::flash_table::{self, FlashParams};
use super::frame::ProtocolError;
use super::ops;
use super::transport::{IoTransport, SerialIo, Transport};

/// Shared implementation for all Beken-family chips.
///
/// The `chip` trait object controls the behavioural differences;
/// `is_t5ai` selects the appropriate reset sequence.
pub(crate) fn run_beken(
    job: &FlashJob,
    cancel: &AtomicBool,
    progress: &dyn Fn(FlashEvent),
    chip: &dyn ChipSpec,
    is_t5ai: bool,
) -> Result<(), FlashError> {
    log::info!(
        "Beken plugin starting: chip={}, port={}, mode={:?}",
        chip.name(),
        job.port,
        job.mode
    );

    let log = |msg: &str| log::info!("{}", msg);

    // ── Open serial port ────────────────────────────────────────────
    let serial_io = SerialIo::open(&job.port, chip.initial_baud()).map_err(to_flash_err)?;

    // With the `record-io` feature and `TYUTOOL_RECORD_IO` set, every transport
    // call is appended to that file, so `ReplayIo` can serve the real device's
    // own bytes back in a test. The branch exists only because the transport
    // type differs — below it is the same flow on the same `Transport`.
    #[cfg(feature = "record-io")]
    if let Some(path) = std::env::var_os(super::transport::RecordIo::<SerialIo>::ENV) {
        let recorder = super::transport::RecordIo::new(serial_io, &path)
            .map_err(|e| FlashError::Plugin(format!("cannot open recording {path:?}: {e}")))?;
        let mut transport = Transport::new(recorder, &job.port, chip.initial_baud(), cancel, &log);
        run_beken_on_transport(job, &mut transport, progress, chip, is_t5ai)?;
        log::info!("Beken plugin completed successfully: chip={}", chip.name());
        return Ok(());
    }

    let mut transport = Transport::new(serial_io, &job.port, chip.initial_baud(), cancel, &log);

    run_beken_on_transport(job, &mut transport, progress, chip, is_t5ai)?;

    log::info!("Beken plugin completed successfully: chip={}", chip.name());
    Ok(())
}

/// The chip-protocol flow itself, on an already-open transport.
///
/// Split out of [`run_beken`] so the whole flow (handshake → flash ID → mode
/// dispatch) can be driven over a mock transport in tests.
fn run_beken_on_transport<T: IoTransport>(
    job: &FlashJob,
    transport: &mut Transport<'_, T>,
    progress: &dyn Fn(FlashEvent),
    chip: &dyn ChipSpec,
    is_t5ai: bool,
) -> Result<(), FlashError> {
    let phase = |p: FlashPhase| {
        progress(FlashEvent::Phase { phase: p });
    };

    // ── Phase: Handshake ────────────────────────────────────────────
    phase(FlashPhase::Handshake);
    ops::shake(transport, job.baud_rate, chip, is_t5ai).map_err(to_flash_err)?;
    progress(FlashEvent::Milestone {
        milestone: FlashMilestone::HandshakeComplete,
    });

    // ── Phase: Read flash parameters ────────────────────────────────
    phase(FlashPhase::ReadFlashId);
    let flash_params = ops::get_flash_params(transport, chip).map_err(to_flash_err)?;
    progress(FlashEvent::Milestone {
        milestone: FlashMilestone::FlashIdRead {
            mid: Some(flash_params.mid),
        },
    });

    // ── Dispatch by mode ────────────────────────────────────────────
    match job.mode {
        FlashMode::Flash => {
            run_flash_mode(job, transport, chip, &flash_params, progress)?;
        }
        FlashMode::Erase => {
            run_erase_mode(job, transport, chip, &flash_params, progress)?;
        }
        FlashMode::Read => {
            run_read_mode(job, transport, chip, &flash_params, progress)?;
        }
        FlashMode::Authorize => unreachable!("Authorize is handled in run_job before plugin.run"),
    }

    Ok(())
}

struct PreparedSegment {
    base_addr: u32,
    erase_start: u32,
    erase_end: u32,
    firmware: Vec<u8>,
}

fn write_capacity(chip: &dyn ChipSpec, params: &FlashParams) -> Result<u32, FlashError> {
    if flash_table::lookup(params.mid).is_some() {
        return Ok(params.total_size);
    }
    // The protocol fallback is always 2 MiB, even for larger chips. Use the
    // selected model's published limit when the MID cannot establish capacity.
    let descriptor = crate::chip_catalog::chip_catalog()
        .into_iter()
        .find(|entry| entry.rust_plugin_id == chip.name())
        .ok_or_else(|| FlashError::InvalidJob("missing flash capacity".into()))?;
    ops::parse_hex_addr(Some(&descriptor.flash_size)).map_err(to_flash_err)
}

fn checked_flash_range(base_addr: u32, size: u64, capacity: u32) -> Result<(u32, u32), FlashError> {
    const SECTOR: u32 = ops::SECTOR_SIZE_PUB;
    // The reported end is advisory. Erase rounds the absolute end up, while
    // write pads the last chunk relative to the original (possibly unaligned) start.
    let overflow = || {
        FlashError::InvalidJob(format!(
            "firmware at {base_addr:#010x} ({size} bytes) exceeds flash capacity \
             ({capacity:#010x} bytes) after 4 KiB alignment"
        ))
    };
    let len = u32::try_from(size).map_err(|_| overflow())?;
    let erase_end = base_addr
        .checked_add(len)
        .and_then(|end| end.checked_next_multiple_of(SECTOR))
        .ok_or_else(overflow)?;
    let write_end = len
        .checked_next_multiple_of(SECTOR)
        .and_then(|padded| base_addr.checked_add(padded))
        .ok_or_else(overflow)?;
    if erase_end > capacity || write_end > capacity {
        return Err(overflow());
    }

    Ok((base_addr & !(SECTOR - 1), erase_end))
}

fn prepare_segment(
    seg: &crate::job::FlashSegment,
    capacity: u32,
) -> Result<PreparedSegment, FlashError> {
    let base_addr = ops::parse_hex_addr(Some(&seg.start_addr)).map_err(to_flash_err)?;
    let path = &seg.firmware_path;
    let read_error = |e| FlashError::Plugin(format!("cannot read firmware '{path}': {e}"));
    let file = std::fs::File::open(path).map_err(read_error)?;
    let size = file.metadata().map_err(read_error)?.len();
    if size == 0 {
        return Err(FlashError::InvalidJob(format!(
            "firmware file '{path}' is empty"
        )));
    }

    let (erase_start, erase_end) = checked_flash_range(base_addr, size, capacity)?;
    // Keep the checked bytes for the write. A file change must never widen a
    // previously validated segment between preflight and erase.
    let mut firmware = Vec::with_capacity(size as usize);
    file.take(size + 1)
        .read_to_end(&mut firmware)
        .map_err(read_error)?;
    if firmware.len() as u64 != size {
        return Err(FlashError::InvalidJob(format!(
            "firmware size changed while reading '{path}'"
        )));
    }
    Ok(PreparedSegment {
        base_addr,
        erase_start,
        erase_end,
        firmware,
    })
}

/// Flash mode: unprotect → erase → write → CRC (BK7231N) → protect → reboot.
fn run_flash_mode<T: IoTransport>(
    job: &FlashJob,
    transport: &mut Transport<'_, T>,
    chip: &dyn ChipSpec,
    flash_params: &FlashParams,
    progress: &dyn Fn(FlashEvent),
) -> Result<(), FlashError> {
    let pct = |v: u8| progress(FlashEvent::Percent { value: v });
    let phase = |p: FlashPhase| progress(FlashEvent::Phase { phase: p });
    let warn = |msg: &str| {
        progress(FlashEvent::Warning {
            message: msg.to_string(),
        })
    };

    // Collect segments: either from job.segments or from legacy fields
    let segments = if let Some(ref s) = job.segments {
        s.clone()
    } else {
        let firmware_path = job
            .firmware_path
            .clone()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| FlashError::InvalidJob("missing firmware_path".into()))?;
        let start_addr = job
            .flash_start_hex
            .clone()
            .ok_or_else(|| FlashError::InvalidJob("missing flash_start_hex".into()))?;
        let end_addr = job
            .flash_end_hex
            .clone()
            .ok_or_else(|| FlashError::InvalidJob("missing flash_end_hex".into()))?;
        vec![crate::job::FlashSegment {
            firmware_path,
            start_addr,
            end_addr,
        }]
    };

    if segments.is_empty() {
        return Err(FlashError::InvalidJob("no flash segments provided".into()));
    }

    let capacity = write_capacity(chip, flash_params)?;
    let prepared = segments
        .iter()
        .map(|seg| prepare_segment(seg, capacity))
        .collect::<Result<Vec<_>, _>>()?;

    // A bad later segment must not leave an earlier one erased or the chip unprotected.
    phase(FlashPhase::Unprotect);
    ops::unprotect_flash(transport, flash_params, chip).map_err(to_flash_err)?;

    let total_segments = prepared.len();
    for (i, segment) in prepared.into_iter().enumerate() {
        let PreparedSegment {
            base_addr,
            erase_start,
            erase_end,
            firmware,
        } = segment;
        progress(FlashEvent::Phase {
            phase: FlashPhase::WriteSegment {
                current: (i + 1) as u32,
                total: total_segments as u32,
            },
        });

        // Erase
        phase(FlashPhase::Erase);
        ops::erase(
            transport,
            flash_params,
            chip,
            erase_start,
            erase_end,
            &|done, total| {
                pct((done as u64 * 100 / total.max(1) as u64) as u8);
            },
            Some(&warn),
        )
        .map_err(to_flash_err)?;
        pct(100); // explicitly mark Erase complete before transitioning

        progress(FlashEvent::Milestone {
            milestone: FlashMilestone::EraseComplete,
        });

        // Write
        phase(FlashPhase::Write);
        ops::write(
            transport,
            flash_params,
            chip,
            &firmware,
            base_addr,
            &|done, total| {
                pct((done as u64 * 100 / total.max(1) as u64) as u8);
            },
        )
        .map_err(to_flash_err)?;
        pct(100); // explicitly mark Write complete before transitioning
        progress(FlashEvent::Milestone {
            milestone: FlashMilestone::WriteComplete,
        });

        // CRC check
        if !chip.has_per_sector_crc() {
            phase(FlashPhase::Verify);
            let padding_len = if firmware.len() & 0xff != 0 {
                0x100 - (firmware.len() & 0xff)
            } else {
                0
            };
            let mut padded = firmware.to_vec();
            padded.extend(std::iter::repeat_n(0xFFu8, padding_len));
            let expected_crc = ops::crc32_ver2(&padded);
            ops::crc_check(transport, base_addr, padded.len() as u32, expected_crc)
                .map_err(to_flash_err)?;
            pct(100); // explicitly mark Verify complete before transitioning
        }
    }

    // Protect
    phase(FlashPhase::Protect);
    ops::protect_flash(transport, flash_params, chip).map_err(to_flash_err)?;

    // Reboot
    phase(FlashPhase::Reboot);
    ops::reboot(transport).map_err(to_flash_err)?;
    // ⚠ Semantics: "reboot command sent", NOT "device confirmed rebooted".
    // `ops::reboot` fires three BKRegDoReboot frames and returns Ok
    // unconditionally — the bootrom sends no acknowledgement, and nothing here
    // re-opens the port to check the device came back up. This is the first
    // plugin in the tree to emit `Rebooted` at all (ESP and LN882H deliberately
    // don't), so it sets the precedent: consumers must word it as "command
    // sent". cobuilder-web already does; the CLI's "Device rebooted"
    // (tyutool-cli/src/reporter.rs, `milestone_text`) is pre-existing wording
    // that overstates it and should be revisited separately.
    progress(FlashEvent::Milestone {
        milestone: FlashMilestone::Rebooted,
    });

    Ok(())
}

/// Erase mode: unprotect → erase → protect → reboot.
fn run_erase_mode<T: IoTransport>(
    job: &FlashJob,
    transport: &mut Transport<'_, T>,
    chip: &dyn ChipSpec,
    flash_params: &FlashParams,
    progress: &dyn Fn(FlashEvent),
) -> Result<(), FlashError> {
    let pct = |v: u8| progress(FlashEvent::Percent { value: v });
    let phase = |p: FlashPhase| progress(FlashEvent::Phase { phase: p });
    let warn = |msg: &str| {
        progress(FlashEvent::Warning {
            message: msg.to_string(),
        })
    };

    let start = ops::parse_hex_addr(job.erase_start_hex.as_deref()).map_err(to_flash_err)?;
    let end = ops::parse_hex_addr(job.erase_end_hex.as_deref()).map_err(to_flash_err)?;

    if start >= end {
        return Err(FlashError::InvalidJob(format!(
            "erase start ({start:#010x}) >= end ({end:#010x})"
        )));
    }

    // Half-open [start, end) must use 4 KiB-aligned bounds (matches UI / ESP path).
    const SECTOR: u32 = ops::SECTOR_SIZE_PUB;
    let aligned_start = start & !(SECTOR - 1);
    let aligned_end = end.checked_next_multiple_of(SECTOR).ok_or_else(|| {
        FlashError::InvalidJob(format!(
            "erase end ({end:#010x}) overflows sector alignment"
        ))
    })?;
    validate_flash_end("erase", aligned_end, flash_params)?;

    // Unprotect
    phase(FlashPhase::Unprotect);
    ops::unprotect_flash(transport, flash_params, chip).map_err(to_flash_err)?;

    // Erase
    phase(FlashPhase::Erase);
    ops::erase(
        transport,
        flash_params,
        chip,
        aligned_start,
        aligned_end,
        &|done, total| {
            pct((done as u64 * 100 / total.max(1) as u64) as u8);
        },
        Some(&warn),
    )
    .map_err(to_flash_err)?;
    pct(100);

    // Protect
    phase(FlashPhase::Protect);
    ops::protect_flash(transport, flash_params, chip).map_err(to_flash_err)?;

    // Reboot
    phase(FlashPhase::Reboot);
    ops::reboot(transport).map_err(to_flash_err)?;

    Ok(())
}

/// Read mode: read flash → save to file → CRC check (BK7231N) → reboot.
fn run_read_mode<T: IoTransport>(
    job: &FlashJob,
    transport: &mut Transport<'_, T>,
    chip: &dyn ChipSpec,
    flash_params: &FlashParams,
    progress: &dyn Fn(FlashEvent),
) -> Result<(), FlashError> {
    let pct = |v: u8| progress(FlashEvent::Percent { value: v });
    let phase = |p: FlashPhase| progress(FlashEvent::Phase { phase: p });
    let warn = |msg: &str| {
        progress(FlashEvent::Warning {
            message: msg.to_string(),
        })
    };

    let start = ops::parse_hex_addr(job.read_start_hex.as_deref()).unwrap_or(0);
    let end = ops::parse_hex_addr(job.read_end_hex.as_deref()).map_err(to_flash_err)?;

    if end <= start {
        return Err(FlashError::InvalidJob(format!(
            "read start ({start:#010x}) >= end ({end:#010x})"
        )));
    }
    validate_flash_end("read", end, flash_params)?;
    let length = end - start;

    let file_path = job
        .read_file_path
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| FlashError::InvalidJob("missing read_file_path".into()))?;

    // Read
    phase(FlashPhase::Read);
    log::info!(
        "Reading {:#010x}..{:#010x} ({} KiB)",
        start,
        end,
        length / 1024
    );
    let data = ops::read(
        transport,
        flash_params,
        chip,
        start,
        length,
        &|done, total| {
            pct((done as u64 * 100 / total.max(1) as u64) as u8);
        },
        Some(&warn),
    )
    .map_err(to_flash_err)?;

    // CRC check (BK7231N only — T5AI already verified per-sector CRC during read)
    // BK7231N bootrom uses crc32_ver2 (no final XOR).
    // For read, we use the raw data length (already aligned from sector reads).
    if !chip.has_per_sector_crc() {
        phase(FlashPhase::Verify);
        let expected_crc = ops::crc32_ver2(&data);
        ops::crc_check(transport, start, length, expected_crc).map_err(to_flash_err)?;
        pct(100);
    }

    // Save to file
    phase(FlashPhase::Save);
    log::info!("Saving {} bytes to {}", data.len(), file_path);
    std::fs::write(file_path, &data)
        .map_err(|e| FlashError::Plugin(format!("cannot write file '{}': {e}", file_path)))?;

    // Reboot
    phase(FlashPhase::Reboot);
    ops::reboot(transport).map_err(to_flash_err)?;

    Ok(())
}

fn validate_flash_end(operation: &str, end: u32, params: &FlashParams) -> Result<(), FlashError> {
    // Unknown IDs use a fallback capacity for protocol defaults only.
    if end > params.total_size && flash_table::lookup(params.mid).is_some() {
        return Err(FlashError::InvalidJob(format!(
            "{operation} end ({end:#010x}) exceeds detected flash capacity ({:#010x} bytes)",
            params.total_size
        )));
    }
    Ok(())
}

/// Convert `ProtocolError` → `FlashError`.
fn to_flash_err(e: ProtocolError) -> FlashError {
    match e {
        ProtocolError::Cancelled => FlashError::Cancelled,
        other => FlashError::Plugin(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::chip::{Bk7231nSpec, T1Spec};
    use super::super::command;
    use super::super::transport::mock::MockIo;
    use super::*;
    use crate::flash_event::FlashMilestone;
    use crate::job::FlashSegment;
    use std::cell::RefCell;
    use std::sync::atomic::Ordering;

    #[test]
    fn t1_rejects_ranges_beyond_detected_flash_before_io() {
        let job = FlashJob {
            erase_start_hex: Some("0x007CD000".into()),
            erase_end_hex: Some("0x007FDFFF".into()),
            read_start_hex: Some("0x00000000".into()),
            read_end_hex: Some("0x00800000".into()),
            read_file_path: Some("unused.bin".into()),
            ..FlashJob::new(FlashMode::Erase, "T1", "/dev/mock", 115200)
        };
        let params = super::super::flash_table::lookup(0x152085).expect("known 2 MiB MID");
        let cancel = AtomicBool::new(false);
        let mut transport =
            Transport::new(MockIo::default(), "/dev/mock", 115200, &cancel, &|_| {});

        let erase = run_erase_mode(&job, &mut transport, &T1Spec, params, &|_| {});
        assert!(matches!(erase, Err(FlashError::InvalidJob(_))), "{erase:?}");
        let read = run_read_mode(&job, &mut transport, &T1Spec, params, &|_| {});
        assert!(matches!(read, Err(FlashError::InvalidJob(_))), "{read:?}");
        assert!(transport.io.sent.is_empty());
    }

    #[test]
    fn flash_rejects_out_of_range_writes_before_unprotecting_any_segment() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("fw.bin");
        let known = flash_table::lookup(0x152085).expect("known 2 MiB MID");
        let unknown = flash_table::fallback(0xABCDEF);
        for (start, size, multi, params) in [
            ("0x200000", 4096, false, known), // First byte past the chip.
            ("0x1ff000", 4097, false, known), // Real size exceeds the declared end.
            ("0x1ff001", 1, false, known),    // Last padded 4 KiB write crosses the end.
            ("0x200000", 4096, true, known),  // Only segment two is invalid.
            ("0xfffff000", 4096, false, known),
            ("0xfffff001", 1, false, known),
            ("0x200000", 4096, false, &unknown),
        ] {
            std::fs::write(&path, vec![0x55; size]).expect("write firmware");
            let segment = |addr: &str| FlashSegment {
                firmware_path: path.to_string_lossy().into_owned(),
                start_addr: addr.into(),
                end_addr: "0x200000".into(),
            };
            let mut job = FlashJob::new(FlashMode::Flash, "T1", "/dev/mock", 115200);
            if multi {
                job.segments = Some(vec![segment("0x0"), segment(start)]);
            } else {
                job.firmware_path = Some(path.to_string_lossy().into_owned());
                job.flash_start_hex = Some(start.into());
                job.flash_end_hex = Some("0x200000".into());
            }
            let cancel = AtomicBool::new(false);
            let mut transport =
                Transport::new(MockIo::default(), "/dev/mock", 115200, &cancel, &|_| {});
            let result = run_flash_mode(&job, &mut transport, &T1Spec, params, &|_| {});
            assert!(
                transport.io.sent.is_empty(),
                "unexpected I/O for {start}, {size} bytes"
            );
            assert!(
                matches!(result, Err(FlashError::InvalidJob(_))),
                "{start}: {result:?}"
            );
        }
    }

    #[test]
    fn flash_accepts_the_last_sector_and_respects_unknown_mid_model_limits() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir.path().join("last.bin");
        let seg = FlashSegment {
            firmware_path: path.to_string_lossy().into_owned(),
            start_addr: "0x1ff000".into(),
            end_addr: "0x200000".into(),
        };
        let unknown = flash_table::fallback(0xABCDEF);
        let capacity = write_capacity(&T1Spec, &unknown).expect("T1 catalog entry");
        assert_eq!(capacity, 0x200000);
        assert_eq!(
            write_capacity(&super::super::chip::T5AISpec, &unknown).expect("T5AI catalog entry"),
            0x800000
        );
        for len in [1, 4096] {
            std::fs::write(&path, vec![0x55; len]).expect("write firmware");
            let prepared = prepare_segment(&seg, capacity).expect("valid last sector");
            assert_eq!(
                (prepared.erase_start, prepared.erase_end),
                (0x1ff000, 0x200000)
            );
            assert_eq!(prepared.firmware.len(), len);
        }
        assert!(matches!(
            checked_flash_range(0, u64::from(u32::MAX) + 2, capacity),
            Err(FlashError::InvalidJob(_))
        ));
    }

    // ── Flash-flow scaffolding (frame builders mirror `beken::ops` tests) ──

    /// Standard RX frame `[04 0e LEN 01 e0 fc CMD STATUS DATA…]`.
    fn std_resp(cmd: u8, status: u8, data: &[u8]) -> Vec<u8> {
        let len = (5 + data.len()) as u8;
        let mut v = vec![0x04, 0x0e, len, 0x01, 0xe0, 0xfc, cmd, status];
        v.extend_from_slice(data);
        v
    }

    /// Extended RX frame `[04 0e ff 01 e0 fc f4 LEN_L LEN_H CMD STATUS DATA…]`.
    fn ext_resp(cmd: u8, status: u8, data: &[u8]) -> Vec<u8> {
        let len = (2 + data.len()) as u16;
        let mut v = vec![0x04, 0x0e, 0xff, 0x01, 0xe0, 0xfc, 0xf4];
        v.push((len & 0xff) as u8);
        v.push((len >> 8) as u8);
        v.push(cmd);
        v.push(status);
        v.extend_from_slice(data);
        v
    }

    fn mid_ext_resp(mid: u32) -> Vec<u8> {
        let b = mid.to_le_bytes();
        ext_resp(command::CMD_FLASH_GET_MID, 0x00, &[0x00, b[0], b[1], b[2]])
    }

    fn crc_resp(crc: u32) -> Vec<u8> {
        let b = crc.to_le_bytes();
        std_resp(command::CMD_CHECK_CRC, b[0], &[b[1], b[2], b[3]])
    }

    fn flash_job(firmware_path: &str) -> FlashJob {
        FlashJob {
            mode: FlashMode::Flash,
            chip_id: "BK7231N".into(),
            port: "/dev/mock".into(),
            // Same as the chip's initial baud → no baud-switch round trip.
            baud_rate: 115200,
            segments: Some(vec![FlashSegment {
                firmware_path: firmware_path.into(),
                start_addr: "0x11000".into(),
                end_addr: "0x12000".into(),
            }]),
            flash_start_hex: None,
            flash_end_hex: None,
            erase_start_hex: None,
            erase_end_hex: None,
            read_start_hex: None,
            read_end_hex: None,
            read_file_path: None,
            firmware_path: None,
            authorize_uuid: None,
            authorize_key: None,
            authorize_storage: None,
            swd: None,
            confirm_overwrite: None,
        }
    }

    /// The Beken flash flow must report its progress on the user-visible
    /// channel: handshake, flash chip identified, erase done, write done and
    /// reboot are all things an operator watching the log panel needs — and per
    /// the Logging Contract they belong on `FlashEvent::Milestone`, not
    /// `log::info!` (which only reaches the developer log file).
    #[test]
    fn flash_mode_emits_user_visible_milestones() {
        let firmware = vec![0xAAu8; 4096];
        let path = std::env::temp_dir().join("tyutool_bk7231n_milestone_flow.bin");
        std::fs::write(&path, &firmware).unwrap();

        let mut mock = MockIo::new();
        // Handshake: LinkCheck ack.
        mock.add_response(vec![0x04, 0x0e, 0x05, 0x01, 0xe0, 0xfc, 0x01, 0x00]);
        // FlashGetMID: MID absent from the table → fallback params (no WP), so
        // unprotect/protect are no-ops and need no frames.
        mock.add_response(mid_ext_resp(0xABCDEF));
        // Erase: one 4 KiB sector ack.
        mock.add_response(ext_resp(command::CMD_SET_BAUD_RATE, 0x00, &[]));
        // Write: one 4 KiB chunk ack.
        mock.add_response(ext_resp(command::CMD_FLASH_WRITE_4K, 0x00, &[0, 0, 0, 0]));
        // Whole-image CRC (BK7231N has no per-sector CRC).
        mock.add_response(crc_resp(ops::crc32_ver2(&firmware)));

        static CANCEL: AtomicBool = AtomicBool::new(false);
        CANCEL.store(false, Ordering::Relaxed);
        let log = |_: &str| {};
        let mut transport = Transport::new(mock, "/dev/mock", 115200, &CANCEL, &log);

        let job = flash_job(&path.to_string_lossy());
        let events: RefCell<Vec<FlashEvent>> = RefCell::new(Vec::new());
        let result = run_beken_on_transport(
            &job,
            &mut transport,
            &|e| events.borrow_mut().push(e),
            &Bk7231nSpec,
            false,
        );
        let _ = std::fs::remove_file(&path);
        result.unwrap();

        let milestones: Vec<FlashMilestone> = events
            .borrow()
            .iter()
            .filter_map(|e| match e {
                FlashEvent::Milestone { milestone } => Some(milestone.clone()),
                _ => None,
            })
            .collect();

        let has = |pred: &dyn Fn(&FlashMilestone) -> bool| milestones.iter().any(pred);
        assert!(
            has(&|m| matches!(m, FlashMilestone::HandshakeComplete)),
            "missing HandshakeComplete; got {milestones:?}"
        );
        assert!(
            has(&|m| matches!(
                m,
                FlashMilestone::FlashIdRead {
                    mid: Some(0xABCDEF)
                }
            )),
            "missing FlashIdRead with the MID read from the device; got {milestones:?}"
        );
        assert!(
            has(&|m| matches!(m, FlashMilestone::EraseComplete)),
            "missing EraseComplete; got {milestones:?}"
        );
        assert!(
            has(&|m| matches!(m, FlashMilestone::WriteComplete)),
            "missing WriteComplete; got {milestones:?}"
        );
        assert!(
            has(&|m| matches!(m, FlashMilestone::Rebooted)),
            "missing Rebooted; got {milestones:?}"
        );
    }

    // ── Replay of a real device ──────────────────────────────────────────
    //
    // The tests above answer "does the driver do what we think the chip wants?"
    // — the responses are ours. This one answers "does the chip still get asked
    // what it was actually asked?", because the bytes come from a T5AI on a
    // bench. See the record/replay note in `super::transport`.
    //
    // The recordings predate the corrected baud-switch ACK sequence. Replay
    // their unchanged flash exchanges after negotiation; switch sequencing is
    // tested separately in transport/ops. Never hand-edit captured device bytes.
    mod replay {
        use super::*;
        use crate::plugins::beken::chip::T5AISpec;
        use crate::plugins::beken::transport::ReplayIo;

        /// One 4 KiB read: reset, handshake, flash id, the read itself, reboot.
        const T5AI_READ_4K: &str = include_str!("t5ai-read-4k.trace");

        /// One 16 KiB write: the same preamble, then unprotect, four sector
        /// erases, the write with its per-sector CRC verification, protect,
        /// reboot. The most intricate path in the driver, and the one where a
        /// mistake costs a device.
        const T5AI_WRITE_16K: &str = include_str!("t5ai-write-16k.trace");

        /// The exact bytes that recording pushed — the head of the public auth
        /// firmware. Committed rather than reconstructed from the trace on
        /// purpose: the trace holds *framed* payloads, and recovering file bytes
        /// from them would mean re-implementing the framing this test exists to
        /// check, which would make it prove itself.
        const T5AI_WRITE_16K_INPUT: &[u8] = include_bytes!("t5ai-write-16k-input.bin");

        fn flash_exchange(recording: &str) -> ReplayIo {
            let flash_id = "W 01e0fcfff405000e9f000000";
            let start = recording
                .find(flash_id)
                .expect("recording must contain the first FlashGetMID request");
            ReplayIo::parse(&recording[start..])
        }

        #[test]
        fn t5ai_read_after_handshake_matches_recorded_flash_exchange() {
            let out = tempfile::NamedTempFile::new().expect("a temp output file");
            // Byte-for-byte the job the recorded CLI run built.
            let job = FlashJob {
                read_start_hex: Some("0x0".into()),
                read_end_hex: Some("0x00001000".into()),
                read_file_path: Some(out.path().to_string_lossy().into_owned()),
                ..FlashJob::new(FlashMode::Read, "T5AI", "COM34", 921_600)
            };

            let chip = T5AISpec;
            let cancel = AtomicBool::new(false);
            let log = |_: &str| {};
            let mut transport = Transport::new(
                flash_exchange(T5AI_READ_4K),
                "COM34",
                job.baud_rate,
                &cancel,
                &log,
            );

            let params = ops::get_flash_params(&mut transport, &chip).unwrap();
            run_read_mode(&job, &mut transport, &chip, &params, &|_| {})
                .expect("the recorded exchange should still drive the read to completion");

            // A driver that stops early is as much a change as one that asks for
            // more, and only this catches it.
            assert_eq!(
                transport.io.remaining(),
                0,
                "the driver stopped before the end of the recording",
            );

            let data = std::fs::read(out.path()).expect("the read should have written its output");
            assert_eq!(data.len(), 0x1000, "4 KiB was requested");
        }

        #[test]
        fn t5ai_write_after_handshake_matches_recorded_flash_exchange() {
            let firmware = tempfile::NamedTempFile::new().expect("a temp firmware file");
            // The driver reads this file to decide what to put on the wire, so
            // it has to be what the recording actually sent — anything else
            // diverges at the first data sector rather than at a real change.
            std::fs::write(firmware.path(), T5AI_WRITE_16K_INPUT).expect("write temp firmware");
            assert_eq!(T5AI_WRITE_16K_INPUT.len(), 16 * 1024);

            let job = FlashJob {
                firmware_path: Some(firmware.path().to_string_lossy().into_owned()),
                flash_start_hex: Some("0x0".into()),
                flash_end_hex: Some("0x00004000".into()),
                ..FlashJob::new(FlashMode::Flash, "T5AI", "COM34", 921_600)
            };

            let chip = T5AISpec;
            let cancel = AtomicBool::new(false);
            let log = |_: &str| {};
            let mut transport = Transport::new(
                flash_exchange(T5AI_WRITE_16K),
                "COM34",
                job.baud_rate,
                &cancel,
                &log,
            );

            let params = ops::get_flash_params(&mut transport, &chip).unwrap();
            run_flash_mode(&job, &mut transport, &chip, &params, &|_| {})
                .expect("the recorded exchange should still drive the write to completion");

            assert_eq!(
                transport.io.remaining(),
                0,
                "the driver stopped before the end of the recording",
            );
        }

        /// The fixture is only worth anything while it still parses as one, so a
        /// corrupted or truncated line has to fail loudly rather than quietly
        /// shortening the replay.
        #[test]
        fn the_fixture_carries_its_provenance_and_a_full_exchange() {
            let ops = T5AI_READ_4K
                .lines()
                .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
                .count();
            assert!(
                T5AI_READ_4K.starts_with("# Recorded from real T5AI hardware"),
                "the fixture must say where it came from",
            );
            assert!(ops > 100, "expected a full exchange, got {ops} ops");
        }
    }
}
