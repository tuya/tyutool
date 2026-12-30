//! High-level flash operations: shake, erase, write, CRC check, reboot.
//!
//! These functions compose the frame/command/transport primitives into
//! the complete firmware-flashing workflow shared by BK7231N and T5AI.

use super::chip::ChipSpec;
use super::command::{self, build, parse};
use super::flash_table::{self, FlashParams};
use super::frame::{ProtocolError, VERIFY_MISMATCH_MARKER};
use super::transport::{IoTransport, Transport};

/// Sector size constant (4 KiB) — internal.
const SECTOR_SIZE: u32 = 4096;

/// Sector size constant (4 KiB) — public for use by plugin wrappers.
pub const SECTOR_SIZE_PUB: u32 = SECTOR_SIZE;

// ─────────────────────────────────────────────────────────────────────────
// shake — handshake + baud-rate switch + post-handshake hook
// ─────────────────────────────────────────────────────────────────────────

/// Perform the full handshake sequence:
/// 1. Hardware reset (DTR/RTS) + LinkCheck loop (T5AI: retry reset on failure)
/// 2. Switch to target baud rate
/// 3. Chip-specific post-handshake (e.g. T5AI reads ChipID)
pub fn shake<T: IoTransport>(
    transport: &mut Transport<'_, T>,
    target_baud: u32,
    chip: &dyn ChipSpec,
    _is_t5ai: bool,
) -> Result<(), ProtocolError> {
    log::info!("Starting handshake sequence (target baud: {})", target_baud);
    transport.log(&format!("{}: starting handshake...", chip.name()));

    if chip.uses_extended_reset_sequence() {
        // T5AI: loop reset + link_check, matching Python get_bus() pattern
        let max_reset_retries: u32 = 10;
        let mut connected = false;
        for attempt in 0..max_reset_retries {
            transport.check_cancel()?;

            // Hardware reset
            transport.reset_into_download_mode_t5ai()?;
            std::thread::sleep(std::time::Duration::from_millis(4));
            transport.clear_rx();

            // LinkCheck with short timeout (Python uses 1ms timeout per attempt)
            match transport.handshake(chip.handshake_retries(), chip.handshake_interval_ms()) {
                Ok(()) => {
                    transport.log(&format!(
                        "{}: bus acquired (reset attempt {}/{})",
                        chip.name(),
                        attempt + 1,
                        max_reset_retries
                    ));
                    connected = true;
                    break;
                }
                Err(ProtocolError::Timeout { .. }) => continue,
                Err(e) => return Err(e),
            }
        }
        if !connected {
            log::warn!(
                "Handshake failed: {} reset attempts, {} link-checks each, no reply",
                max_reset_retries,
                chip.handshake_retries()
            );
            return Err(ProtocolError::HandshakeFailed {
                chip: chip.name(),
                resets: max_reset_retries,
            });
        }
    } else {
        // BK7231N/BK7231X/T2: Python shake() pattern (from bk7231n_flash.py):
        //
        // Step 1: reboot_cmd_tx() — 3× BKRegDoReboot (150ms apart) + DTR/RTS + one more BKRegDoReboot
        // Step 2: Continuous LinkCheck loop with 1ms timeout per attempt.
        //         Every 100 failed attempts → reboot_cmd_tx() again + baud toggle + "reboot\r\n"
        //         Up to 15 outer resets before giving up.
        //
        // KEY: The inner LinkCheck uses 1ms timeout (same as T5AI), and runs
        // continuously WITHOUT resetting the port between each attempt.
        // This is why 50 retries at 20ms each (~1s total) always fails —
        // the chip needs ~35–100 continuous 1ms link-checks after the reset pulse.

        let do_reboot = |transport: &mut Transport<'_, T>| -> Result<(), ProtocolError> {
            for _ in 0..3 {
                let tx =
                    super::frame::encode_standard(command::CMD_RESET, &build::bk_reg_do_reboot());
                let _ = transport.send_raw(&tx);
                std::thread::sleep(std::time::Duration::from_millis(150));
            }
            transport.reset_into_download_mode_bk()?;
            let tx = super::frame::encode_standard(command::CMD_RESET, &build::bk_reg_do_reboot());
            let _ = transport.send_raw(&tx);
            Ok(())
        };

        do_reboot(transport)?;

        let mut connected = false;
        let mut count_sec = 0u32;
        let mut outer = 0u32;

        loop {
            transport.check_cancel()?;

            // Single LinkCheck attempt with 1ms timeout (matching Python's 0.001s)
            match transport.handshake(1, 1) {
                Ok(()) => {
                    transport.log(&format!(
                        "{}: bus acquired (after ~{} link-checks, {} resets)",
                        chip.name(),
                        count_sec,
                        outer
                    ));
                    connected = true;
                    break;
                }
                Err(ProtocolError::Timeout { .. }) => {}
                Err(e) => return Err(e),
            }

            count_sec += 1;

            if count_sec > 100 {
                // Outer retry: reboot + baud toggle + "reboot\r\n" (Python behaviour)
                do_reboot(transport)?;
                count_sec = 0;
                outer += 1;

                if outer > 15 {
                    break;
                }

                // Send an extra BKRegDoReboot (Python does this after reboot_cmd_tx)
                let tx =
                    super::frame::encode_standard(command::CMD_RESET, &build::bk_reg_do_reboot());
                let _ = transport.send_raw(&tx);

                // Baud-rate toggle: Python toggles between 115200 and 921600
                // to wake up chips that may be stuck at a different baud rate
                let current_baud = chip.initial_baud();
                let toggle_baud = if current_baud == 115200 {
                    921600
                } else {
                    115200
                };
                let _ = transport.io.set_baud_rate(toggle_baud);

                // Send "reboot\r\n" text command (some bootloaders respond to this)
                let _ = transport.io.write_all(b"reboot\r\n");

                // Reset back to bootrom baud rate
                let _ = transport.io.set_baud_rate(current_baud);

                transport.log(&format!(
                    "{}: link check outer retry {}/15",
                    chip.name(),
                    outer
                ));
            }
        }

        if !connected {
            log::warn!(
                "Handshake failed: {} reset attempts, ~{} link-checks total, no reply",
                outer,
                outer * 100
            );
            return Err(ProtocolError::HandshakeFailed {
                chip: chip.name(),
                resets: outer,
            });
        }

        // Small flush after successful link-check (matches Python's Flush() call)
        std::thread::sleep(std::time::Duration::from_millis(10));
        transport.clear_rx();
    }

    // 3. Switch baud rate (if different from initial)
    if target_baud != chip.initial_baud() {
        transport.log(&format!(
            "{}: switching baud rate to {}",
            chip.name(),
            target_baud
        ));
        let acknowledged = transport.switch_baud_rate(target_baud, chip.baud_switch_delay_ms())?;

        // A valid switch ACK already proves the new baud works. If it was
        // missing or invalid, verify the link instead. A failure is a different fault
        // from the handshake above — the chip is awake and answered at the
        // bootrom rate — so it must not report itself as one.
        if !acknowledged {
            transport.clear_rx();
            if let Err(e) = transport.handshake(10, 50) {
                if !matches!(e, ProtocolError::Timeout { .. }) {
                    return Err(e);
                }
                log::warn!("Link check failed at {target_baud} baud after switch: {e}");
                return Err(ProtocolError::BaudSwitchFailed {
                    chip: chip.name(),
                    baud: target_baud,
                    bootrom_baud: chip.initial_baud(),
                });
            }
        }
    }

    // 4. Chip-specific post-handshake
    if chip.needs_post_handshake() {
        super::chip::post_handshake_read_chip_id(transport, chip.name())?;
    }

    transport.log(&format!("{}: handshake complete", chip.name()));
    log::info!("Handshake complete, chip ready");
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────
// get_flash_params — read Flash JEDEC MID and look up parameters
// ─────────────────────────────────────────────────────────────────────────

/// Read the flash chip's JEDEC MID and return its parameters.
///
/// Falls back to conservative defaults if the MID is not in the table.
///
/// The frame format is selected by `chip.use_extended_flash_mid()`. All
/// currently registered Beken chips (BK7231N, T1/T2/T3, T5AI) use the extended
/// frame with register address `0x9f` (JEDEC Read-ID) in the payload; the
/// standard-frame branch is the fallback for any chip that reports `false`.
pub fn get_flash_params<T: IoTransport>(
    transport: &mut Transport<'_, T>,
    chip: &dyn ChipSpec,
) -> Result<FlashParams, ProtocolError> {
    log::info!("Reading Flash MID...");
    let rx = if chip.use_extended_flash_mid() {
        // Extended frame with 0x9f register address (all current Beken chips).
        let payload = build::flash_get_mid_ext(0x9f);
        transport.send_recv_extended(command::CMD_FLASH_GET_MID, &payload, 3000)?
    } else {
        // Fallback: standard frame, empty payload.
        transport.send_recv_standard(command::CMD_FLASH_GET_MID, &build::flash_get_mid(), 3000)?
    };

    let mid = if chip.use_extended_flash_mid() {
        // T5AI extended response: payload has 4 bytes of MID data
        // The extended response format: cmd=0x0e, status=0x00, data=[mid0, mid1, mid2, mid3]
        // MID is in data bytes, skip first byte (status already checked)
        parse::flash_mid_from_extended(&rx.data)?
    } else {
        parse::flash_mid_from_standard(rx.status, &rx.data)?
    };
    transport.log(&format!("Flash MID: {mid:#08x}"));

    match flash_table::lookup(mid) {
        Some(params) => {
            transport.log(&format!(
                "Flash: {} ({}) — {} KiB",
                params.name,
                params.vendor,
                params.total_size / 1024
            ));
            log::debug!(
                "Flash MID: {:#08x}, chip: {} ({}), size: {} KiB",
                mid,
                params.name,
                params.vendor,
                params.total_size / 1024
            );
            Ok(*params)
        }
        None => {
            let fb = flash_table::fallback(mid);
            transport.log(&format!(
                "Flash MID {mid:#08x} not in table — using fallback ({} KiB)",
                fb.total_size / 1024
            ));
            log::debug!(
                "Flash MID: {:#08x} (unknown), using fallback {} KiB",
                mid,
                fb.total_size / 1024
            );
            Ok(fb)
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Write-protection: unprotect / protect
// ─────────────────────────────────────────────────────────────────────────

/// Disable flash write protection by clearing the BP bits in the Status Register.
pub fn unprotect_flash<T: IoTransport>(
    transport: &mut Transport<'_, T>,
    params: &FlashParams,
    chip: &dyn ChipSpec,
) -> Result<(), ProtocolError> {
    log::info!("Unprotecting flash...");
    let wp = match &params.wp {
        Some(wp) => wp,
        None => {
            transport.log("no WP config — skipping unprotect");
            return Ok(());
        }
    };

    transport.log("disabling flash write protection...");

    if chip.use_extended_flash_ops() {
        // T5AI: uses extended frames for FlashReadSR / FlashWriteSR
        unprotect_flash_extended(transport, wp)?;
    } else if wp.sr_bytes == 1 {
        // BK7231N single SR
        let rx = transport.send_recv_standard(
            command::CMD_FLASH_READ_SR,
            &build::flash_read_sr(wp.read_sr_cmds[0]),
            3000,
        )?;
        let sr_val = parse::flash_sr_from_standard(&rx.data)?;
        let new_val = sr_val & !(wp.protect_mask as u8);
        transport.send_recv_standard(
            command::CMD_FLASH_WRITE_SR,
            &build::flash_write_sr(wp.write_sr_cmds[0], &[new_val]),
            3000,
        )?;
    } else {
        // BK7231N dual SR
        let rx1 = transport.send_recv_standard(
            command::CMD_FLASH_READ_SR,
            &build::flash_read_sr(wp.read_sr_cmds[0]),
            3000,
        )?;
        let sr1 = parse::flash_sr_from_standard(&rx1.data)?;

        let rx2 = transport.send_recv_standard(
            command::CMD_FLASH_READ_SR,
            &build::flash_read_sr(wp.read_sr_cmds[1]),
            3000,
        )?;
        let sr2 = parse::flash_sr_from_standard(&rx2.data)?;

        let sr16 = (sr1 as u16) | ((sr2 as u16) << 8);
        let new_sr16 = sr16 & !wp.protect_mask;
        let new_sr1 = (new_sr16 & 0xff) as u8;
        let new_sr2 = ((new_sr16 >> 8) & 0xff) as u8;

        if wp.write_sr_cmds.len() > 1 {
            transport.send_recv_standard(
                command::CMD_FLASH_WRITE_SR,
                &build::flash_write_sr(wp.write_sr_cmds[0], &[new_sr1]),
                3000,
            )?;
            transport.send_recv_standard(
                command::CMD_FLASH_WRITE_SR,
                &build::flash_write_sr(wp.write_sr_cmds[1], &[new_sr2]),
                3000,
            )?;
        } else {
            transport.send_recv_standard(
                command::CMD_FLASH_WRITE_SR,
                &build::flash_write_sr(wp.write_sr_cmds[0], &[new_sr1, new_sr2]),
                3000,
            )?;
        }
    }

    transport.log("write protection disabled");
    Ok(())
}

/// T5AI unprotect using extended frames (matches Python _read_flash_status_reg_val / _write_flash_status_reg_val).
fn unprotect_flash_extended<T: IoTransport>(
    transport: &mut Transport<'_, T>,
    wp: &super::flash_table::WriteProtectConfig,
) -> Result<(), ProtocolError> {
    // Read SR values using extended frames
    let sr_vals = read_sr_values_extended(transport, wp)?;

    // Build unprotect values
    let unprotect_reg_val: Vec<u8> = vec![0x00; sr_vals.len()];
    // mask layout matches Python: [0x7c, 0x40] for GD25WQ64E (protect_mask = 0x407c)
    let mask_lo = (wp.protect_mask & 0xff) as u8;
    let mask_hi = ((wp.protect_mask >> 8) & 0xff) as u8;
    let masks = if sr_vals.len() >= 2 {
        vec![mask_lo, mask_hi]
    } else {
        vec![mask_lo]
    };

    // Check if already unprotected
    let already_unprotected = sr_vals
        .iter()
        .zip(unprotect_reg_val.iter())
        .zip(masks.iter())
        .all(|((src, dest), mask)| (src & mask) == (dest & mask));

    if already_unprotected {
        transport.log("BP bits already clear, but writing SR to ensure flash is writable");
    }

    // Always write SR values to ensure flash is writable.
    // Even if BP bits look clear, other bits (like SRP0) may prevent
    // erase/write operations. Writing SR ensures the bootrom processes
    // the write-enable sequence internally.

    // Compute new values: unprotect bits cleared, other bits preserved
    let mut write_vals: Vec<u8> = Vec::new();
    for i in 0..sr_vals.len() {
        let new_val = unprotect_reg_val[i] | (sr_vals[i] & (masks[i] ^ 0xff));
        write_vals.push(new_val);
    }

    transport.log(&format!("SR before unprotect: {:02x?}", sr_vals));
    transport.log(&format!("SR write values: {:02x?}", write_vals));

    // Write back using extended frames with separate commands
    write_sr_values_extended(transport, wp, &write_vals)?;

    // Verify: re-read SR and check unprotect took effect
    let sr_after = read_sr_values_extended(transport, wp)?;
    transport.log(&format!("SR after unprotect: {:02x?}", sr_after));

    let verified = sr_after
        .iter()
        .zip(unprotect_reg_val.iter())
        .zip(masks.iter())
        .all(|((src, dest), mask)| (src & mask) == (dest & mask));

    if !verified {
        return Err(ProtocolError::Protocol(format!(
            "unprotect flash failed: SR after write = {:02x?}",
            sr_after
        )));
    }

    Ok(())
}

/// Read flash Status Register values using extended frames.
fn read_sr_values_extended<T: IoTransport>(
    transport: &mut Transport<'_, T>,
    wp: &super::flash_table::WriteProtectConfig,
) -> Result<Vec<u8>, ProtocolError> {
    let mut sr_vals: Vec<u8> = Vec::new();
    for &read_cmd in wp.read_sr_cmds {
        let rx = transport.send_recv_extended(
            command::CMD_FLASH_READ_SR,
            &build::flash_read_sr(read_cmd),
            3000,
        )?;
        let sr_val = parse::flash_sr_from_extended(&rx.data)?;
        sr_vals.push(sr_val);
    }
    Ok(sr_vals)
}

/// Write flash Status Register values using extended frames.
fn write_sr_values_extended<T: IoTransport>(
    transport: &mut Transport<'_, T>,
    wp: &super::flash_table::WriteProtectConfig,
    write_vals: &[u8],
) -> Result<(), ProtocolError> {
    if wp.write_sr_cmds.len() > 1 {
        for (i, &write_cmd) in wp.write_sr_cmds.iter().enumerate() {
            if i < write_vals.len() {
                transport.send_recv_extended(
                    command::CMD_FLASH_WRITE_SR,
                    &build::flash_write_sr(write_cmd, &[write_vals[i]]),
                    3000,
                )?;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    } else {
        transport.send_recv_extended(
            command::CMD_FLASH_WRITE_SR,
            &build::flash_write_sr(wp.write_sr_cmds[0], write_vals),
            3000,
        )?;
    }
    Ok(())
}

/// Re-enable flash write protection.
pub fn protect_flash<T: IoTransport>(
    transport: &mut Transport<'_, T>,
    params: &FlashParams,
    chip: &dyn ChipSpec,
) -> Result<(), ProtocolError> {
    let wp = match &params.wp {
        Some(wp) => wp,
        None => return Ok(()),
    };

    transport.log("re-enabling flash write protection...");

    if chip.use_extended_flash_ops() {
        // T5AI: use extended frames for protect
        protect_flash_extended(transport, wp)?;
    } else if wp.sr_bytes == 1 {
        let val = (wp.protect_value & 0xff) as u8;
        transport.send_recv_standard(
            command::CMD_FLASH_WRITE_SR,
            &build::flash_write_sr(wp.write_sr_cmds[0], &[val]),
            3000,
        )?;
    } else {
        let val1 = (wp.protect_value & 0xff) as u8;
        let val2 = ((wp.protect_value >> 8) & 0xff) as u8;
        if wp.write_sr_cmds.len() > 1 {
            transport.send_recv_standard(
                command::CMD_FLASH_WRITE_SR,
                &build::flash_write_sr(wp.write_sr_cmds[0], &[val1]),
                3000,
            )?;
            transport.send_recv_standard(
                command::CMD_FLASH_WRITE_SR,
                &build::flash_write_sr(wp.write_sr_cmds[1], &[val2]),
                3000,
            )?;
        } else {
            transport.send_recv_standard(
                command::CMD_FLASH_WRITE_SR,
                &build::flash_write_sr(wp.write_sr_cmds[0], &[val1, val2]),
                3000,
            )?;
        }
    }

    transport.log("write protection re-enabled");
    Ok(())
}

/// T5AI protect using extended frames (matches Python pattern).
fn protect_flash_extended<T: IoTransport>(
    transport: &mut Transport<'_, T>,
    wp: &super::flash_table::WriteProtectConfig,
) -> Result<(), ProtocolError> {
    // Read current SR values
    let mut sr_vals: Vec<u8> = Vec::new();
    for &read_cmd in wp.read_sr_cmds {
        let rx = transport.send_recv_extended(
            command::CMD_FLASH_READ_SR,
            &build::flash_read_sr(read_cmd),
            3000,
        )?;
        let sr_val = parse::flash_sr_from_extended(&rx.data)?;
        sr_vals.push(sr_val);
    }

    // Build protect values and masks
    let mask_lo = (wp.protect_mask & 0xff) as u8;
    let mask_hi = ((wp.protect_mask >> 8) & 0xff) as u8;
    let masks = if sr_vals.len() >= 2 {
        vec![mask_lo, mask_hi]
    } else {
        vec![mask_lo]
    };

    let protect_lo = (wp.protect_value & 0xff) as u8;
    let protect_hi = ((wp.protect_value >> 8) & 0xff) as u8;
    let protect_vals = if sr_vals.len() >= 2 {
        vec![protect_lo, protect_hi]
    } else {
        vec![protect_lo]
    };

    // Check if already protected
    let already_protected = sr_vals
        .iter()
        .zip(protect_vals.iter())
        .zip(masks.iter())
        .all(|((src, dest), mask)| (src & mask) == (dest & mask));

    if already_protected {
        return Ok(());
    }

    // Compute new values
    let mut write_vals: Vec<u8> = Vec::new();
    for i in 0..sr_vals.len() {
        let new_val = protect_vals[i] | (sr_vals[i] & (masks[i] ^ 0xff));
        write_vals.push(new_val);
    }

    // Write back
    if wp.write_sr_cmds.len() > 1 {
        for (i, &write_cmd) in wp.write_sr_cmds.iter().enumerate() {
            if i < write_vals.len() {
                transport.send_recv_extended(
                    command::CMD_FLASH_WRITE_SR,
                    &build::flash_write_sr(write_cmd, &[write_vals[i]]),
                    3000,
                )?;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    } else {
        transport.send_recv_extended(
            command::CMD_FLASH_WRITE_SR,
            &build::flash_write_sr(wp.write_sr_cmds[0], &write_vals),
            3000,
        )?;
    }

    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────
// erase — erase a flash address range
// ─────────────────────────────────────────────────────────────────────────

/// Erase the flash region `[start_addr, end_addr)`.
///
/// Uses 64 KiB block erase where possible, falling back to 4 KiB sector
/// erase for unaligned boundaries.
///
/// `progress_cb(erased_bytes, total_bytes)` is called after each erase op.
pub fn erase<T: IoTransport>(
    transport: &mut Transport<'_, T>,
    _params: &FlashParams,
    chip: &dyn ChipSpec,
    start_addr: u32,
    end_addr: u32,
    progress_cb: &dyn Fn(u32, u32),
    warn_cb: Option<&dyn Fn(&str)>,
) -> Result<(), ProtocolError> {
    if start_addr >= end_addr {
        return Ok(());
    }

    let total = end_addr - start_addr;
    let mut erased: u32 = 0;
    let mut addr = start_addr;

    let block_size: u32 = 64 * 1024;

    log::info!(
        "Erasing flash: {:#010x}..{:#010x} ({} KiB)",
        start_addr,
        end_addr,
        total / 1024
    );
    transport.log(&format!(
        "erasing {:#010x}..{:#010x} ({} KiB)",
        start_addr,
        end_addr,
        total / 1024
    ));

    while addr < end_addr {
        transport.check_cancel()?;

        let remaining = end_addr - addr;

        // Use 64K block erase when the chip supports it, the address is aligned,
        // and there's enough remaining data to fill a full block.
        // All current chips (BK7231N, T5AI, T2) support 64K block erase.
        // CRC verification after erase catches any failure, with 4K fallback.
        let use_block_erase = chip.use_block_erase_64k()
            && addr.is_multiple_of(block_size)
            && remaining >= block_size;

        if use_block_erase {
            // 64K block erase
            let erase_cmd = if chip.use_extended_erase() {
                command::ERASE_CMD_64K_EXT
            } else {
                command::ERASE_CMD_64K
            };
            let payload = build::flash_erase(erase_cmd, addr);
            let erase_rx = if chip.use_extended_flash_ops() {
                transport.send_recv_extended(command::CMD_SET_BAUD_RATE, &payload, 10_000)?
            } else {
                transport.send_recv_standard(command::CMD_SET_BAUD_RATE, &payload, 10_000)?
            };
            // Check erase response status
            if erase_rx.status != 0x00 {
                transport.log(&format!(
                    "64K erase at {addr:#010x} FAILED: status={:#04x}",
                    erase_rx.status
                ));
                return Err(ProtocolError::DeviceError(erase_rx.status));
            }

            // Verify erase: CRC check the first 4K of the erased block
            let verify_end = addr + SECTOR_SIZE - 1;
            let crc_payload = build::check_crc(addr, verify_end);
            let crc_rx =
                transport.send_recv_standard(command::CMD_CHECK_CRC, &crc_payload, 3000)?;
            let device_crc = parse::crc32_from_standard(crc_rx.status, &crc_rx.data)?;
            let blank_crc = crc32_ver2(&[0xFFu8; SECTOR_SIZE as usize]);
            if device_crc != blank_crc {
                transport.log(&format!(
                    "64K erase at {addr:#010x} VERIFY FAILED: CRC={device_crc:#010x} expected_blank={blank_crc:#010x}"
                ));
                // Try erase again with 4K sectors as fallback
                transport.log(&format!(
                    "falling back to 4K sector erase for block at {addr:#010x}"
                ));
                // User-actionable: the device is noticeably slower / a 64K block
                // erase failed verification. Surface as a FlashEvent::Warning so
                // the user sees it (not just the developer log file).
                if let Some(warn) = warn_cb {
                    warn(&format!(
                        "64K erase verify failed at {addr:#010x}; falling back to slower 4K sector erase."
                    ));
                }
                for sector_offset in (0..block_size).step_by(SECTOR_SIZE as usize) {
                    let sector_addr = addr + sector_offset;
                    let erase_4k_cmd = if chip.use_extended_erase() {
                        command::ERASE_CMD_4K_EXT
                    } else {
                        command::ERASE_CMD_4K
                    };
                    let payload_4k = build::flash_erase(erase_4k_cmd, sector_addr);
                    let erase_rx_4k = if chip.use_extended_flash_ops() {
                        transport.send_recv_extended(
                            command::CMD_SET_BAUD_RATE,
                            &payload_4k,
                            5_000,
                        )?
                    } else {
                        transport.send_recv_standard(
                            command::CMD_SET_BAUD_RATE,
                            &payload_4k,
                            5_000,
                        )?
                    };
                    // Check each 4K fallback erase response status, mirroring the
                    // primary 64K path and the regular 4K path. Previously the
                    // response was discarded, so a device that NAKed every 4K
                    // fallback erase was silently reported as erased-OK.
                    if erase_rx_4k.status != 0x00 {
                        transport.log(&format!(
                            "4K fallback erase at {sector_addr:#010x} FAILED: status={:#04x}",
                            erase_rx_4k.status
                        ));
                        return Err(ProtocolError::DeviceError(erase_rx_4k.status));
                    }
                }
                // Re-verify the whole block after the 4K fallback. The primary
                // 64K path verified the first 4K; a fallback only happens because
                // that verify failed, so a re-check is required before reporting
                // the block as erased. Previously success was reported unverified.
                let verify_end = addr + SECTOR_SIZE - 1;
                let crc_payload = build::check_crc(addr, verify_end);
                let crc_rx =
                    transport.send_recv_standard(command::CMD_CHECK_CRC, &crc_payload, 3000)?;
                let device_crc = parse::crc32_from_standard(crc_rx.status, &crc_rx.data)?;
                if device_crc != blank_crc {
                    transport.log(&format!(
                        "4K fallback erase at {addr:#010x} VERIFY FAILED: CRC={device_crc:#010x} expected_blank={blank_crc:#010x}"
                    ));
                    return Err(ProtocolError::Protocol(format!(
                        "erase verify failed at {addr:#010x} after 4K fallback: CRC={device_crc:#010x} expected_blank={blank_crc:#010x}"
                    )));
                }
            }

            addr += block_size;
            erased += block_size;
        } else {
            // 4K sector erase
            let erase_cmd = if chip.use_extended_erase() {
                command::ERASE_CMD_4K_EXT
            } else {
                command::ERASE_CMD_4K
            };
            let payload = build::flash_erase(erase_cmd, addr);
            let erase_rx = if chip.use_extended_flash_ops() {
                transport.send_recv_extended(command::CMD_SET_BAUD_RATE, &payload, 5_000)?
            } else {
                transport.send_recv_standard(command::CMD_SET_BAUD_RATE, &payload, 5_000)?
            };
            // Check erase response status
            if erase_rx.status != 0x00 {
                return Err(ProtocolError::DeviceError(erase_rx.status));
            }
            addr += SECTOR_SIZE;
            erased += SECTOR_SIZE;
        }

        progress_cb(erased.min(total), total);
    }

    transport.log("erase complete");
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────
// write — write firmware data to flash
// ─────────────────────────────────────────────────────────────────────────

/// Write `firmware` bytes to flash starting at `base_addr`.
///
/// Writes in 4 KiB chunks. If the chip supports per-sector CRC (`T5AISpec`),
/// each sector is verified immediately after write.
///
/// `progress_cb(written_bytes, total_bytes)` is called after each chunk.
pub fn write<T: IoTransport>(
    transport: &mut Transport<'_, T>,
    _params: &FlashParams,
    chip: &dyn ChipSpec,
    firmware: &[u8],
    base_addr: u32,
    progress_cb: &dyn Fn(u32, u32),
) -> Result<(), ProtocolError> {
    let total = firmware.len() as u32;
    let mut written: u32 = 0;

    /// Maximum retries for write+CRC per sector before giving up.
    const MAX_SECTOR_RETRIES: u32 = 5;

    log::info!("Writing flash: {} KiB to {:#010x}", total / 1024, base_addr);
    transport.log(&format!(
        "writing {} KiB to {:#010x}...",
        total / 1024,
        base_addr
    ));

    for chunk in firmware.chunks(SECTOR_SIZE as usize) {
        transport.check_cancel()?;

        let addr = base_addr + written;
        let extended = chip.use_extended_frame(addr);

        // Pad chunk to 4K if it's the last (short) chunk
        let mut sector = [0xFFu8; SECTOR_SIZE as usize];
        sector[..chunk.len()].copy_from_slice(chunk);

        // Skip blank sectors (T5AI optimisation)
        if chip.skip_blank_sectors() && is_blank(&sector) {
            written += chunk.len() as u32;
            progress_cb(written, total);
            continue;
        }

        // Write sector with CRC verification and retry on mismatch
        let mut sector_ok = false;
        for attempt in 0..MAX_SECTOR_RETRIES {
            transport.check_cancel()?;

            if attempt > 0 {
                transport.log(&format!(
                    "retry write at {addr:#010x} (attempt {}/{})",
                    attempt + 1,
                    MAX_SECTOR_RETRIES
                ));
                // Clear buffers for clean retry
                transport.clear_rx();
                // Small delay before retry
                std::thread::sleep(std::time::Duration::from_millis(10));
            }

            // Build and send FlashWrite4K
            let payload = build::flash_write_4k(addr, &sector);
            let write_result = transport.send_recv_retry(
                command::CMD_FLASH_WRITE_4K,
                &payload,
                extended,
                5_000, // write can take a moment
                4,     // up to 4 retries for frame-level send/recv
            );

            let write_rx = match write_result {
                Ok(rx) => rx,
                Err(e) => {
                    transport.log(&format!(
                        "write send/recv error at {addr:#010x} (attempt {}): {e}",
                        attempt + 1
                    ));
                    continue; // retry
                }
            };

            // Ensure the OS serial TX buffer is fully drained before the
            // next sector command goes out. On macOS CDC ACM (CH34x etc.)
            // this avoids residual TX bytes overlapping with the next
            // FlashWrite4K and causing spurious CRC failures.
            if let Err(e) = transport.io.flush() {
                log::debug!("flush after write at {addr:#010x}: {e}");
            }

            // Check write response status (extended frame: status must be 0x00)
            if write_rx.status != 0x00 {
                transport.log(&format!(
                    "write at {addr:#010x} returned status {:#04x} (attempt {})",
                    write_rx.status,
                    attempt + 1
                ));
                continue; // retry
            }

            // Per-sector CRC verification (T5AI)
            if chip.has_per_sector_crc() {
                // Clear RX buffer to avoid stale data from write response
                transport.clear_rx();

                let end_addr_inclusive = addr + SECTOR_SIZE - 1;
                let crc_payload = build::check_crc(addr, end_addr_inclusive);
                let crc_result =
                    transport.send_recv_standard(command::CMD_CHECK_CRC, &crc_payload, 3000);

                let rx = match crc_result {
                    Ok(rx) => rx,
                    Err(e) => {
                        transport.log(&format!(
                            "CRC check error at {addr:#010x} (attempt {}): {e}",
                            attempt + 1
                        ));
                        continue;
                    }
                };

                let device_crc = match parse::crc32_from_standard(rx.status, &rx.data) {
                    Ok(crc) => crc,
                    Err(e) => {
                        transport.log(&format!(
                            "CRC parse error at {addr:#010x} (attempt {}): {e}",
                            attempt + 1
                        ));
                        continue;
                    }
                };
                // T5AI bootrom uses crc32_ver2 (no final XOR)
                let local_crc = crc32_ver2(&sector);
                if device_crc != local_crc {
                    transport.log(&format!(
                        "CRC mismatch at {addr:#010x} (attempt {}): local={local_crc:#010x} device={device_crc:#010x}",
                        attempt + 1
                    ));
                    continue; // retry write + CRC
                }
            }

            sector_ok = true;
            break;
        }

        if !sector_ok {
            transport.log(&format!(
                "write at {addr:#010x} failed after {MAX_SECTOR_RETRIES} attempts"
            ));
            return Err(ProtocolError::Protocol(format!(
                "{VERIFY_MISMATCH_MARKER}: the sector at {addr:#010x} still did not read back \
                 correctly after {MAX_SECTOR_RETRIES} attempts, so flashing stopped there and the \
                 firmware on the chip is incomplete. This is usually an unreliable link: lower \
                 the baud rate and flash again. If it fails at the same address every time, that \
                 part of the flash is likely worn out"
            )));
        }

        written += chunk.len() as u32;
        progress_cb(written, total);
    }

    transport.log("write complete");
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────
// crc_check — whole-image CRC verification (BK7231N)
// ─────────────────────────────────────────────────────────────────────────

/// Verify the CRC-32 of the written firmware region against the device.
///
/// Used by BK7231N (which doesn't do per-sector CRC during write).
pub fn crc_check<T: IoTransport>(
    transport: &mut Transport<'_, T>,
    base_addr: u32,
    len: u32,
    expected_crc: u32,
) -> Result<(), ProtocolError> {
    log::info!("CRC check: {:#010x}..{:#010x}", base_addr, base_addr + len);
    transport.log(&format!(
        "verifying CRC @ {:#010x}..{:#010x}",
        base_addr,
        base_addr + len
    ));

    let end_addr_inclusive = base_addr + len - 1;
    let payload = build::check_crc(base_addr, end_addr_inclusive);
    let rx = transport.send_recv_standard(command::CMD_CHECK_CRC, &payload, 10_000)?;
    let device_crc = parse::crc32_from_standard(rx.status, &rx.data)?;

    if device_crc != expected_crc {
        log::error!(
            "CRC mismatch: expected={:#010x}, got={:#010x}",
            expected_crc,
            device_crc
        );
        return Err(ProtocolError::CrcMismatch {
            expected: expected_crc,
            got: device_crc,
        });
    }

    transport.log(&format!("CRC OK: {expected_crc:#010x}"));
    log::info!("CRC check passed");
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────
// read — read flash contents to a buffer
// ─────────────────────────────────────────────────────────────────────────

/// The error every "this sector kept coming back wrong" path in [`read`]
/// returns.
///
/// One wording in one place: the four sites that reach it differ only in *how*
/// the sector failed (no reply, unparsable frame, short frame, CRC mismatch),
/// which the log records per attempt and which the user cannot act on
/// separately — all four mean the same thing to them, and have the same fix.
fn read_gave_up(addr: u32, attempts: u32) -> ProtocolError {
    ProtocolError::Protocol(format!(
        "could not read the flash at {addr:#010x} — {attempts} attempts in a row came back \
         missing or corrupted, so the saved file would be wrong. This is usually an unreliable \
         link: lower the baud rate and read again"
    ))
}

/// Read `length` bytes from flash starting at `start_addr`.
///
/// Reads in 4 KiB sectors using `FlashRead4K` (always extended frame).
/// For T5AI, each sector is additionally verified via per-sector CRC.
///
/// Returns the read data trimmed to exactly `length` bytes.
///
/// `progress_cb(read_bytes, total_bytes)` is called after each sector.
pub fn read<T: IoTransport>(
    transport: &mut Transport<'_, T>,
    _params: &FlashParams,
    chip: &dyn ChipSpec,
    start_addr: u32,
    length: u32,
    progress_cb: &dyn Fn(u32, u32),
    warn_cb: Option<&dyn Fn(&str)>,
) -> Result<Vec<u8>, ProtocolError> {
    if length == 0 {
        return Ok(Vec::new());
    }

    // Align down to 4K boundary
    let read_addr = start_addr & !(SECTOR_SIZE - 1);
    let offset = start_addr - read_addr;
    // Total bytes to read (aligned up to cover the full range)
    let total_aligned = ((offset + length) + SECTOR_SIZE - 1) & !(SECTOR_SIZE - 1);

    let mut buf: Vec<u8> = Vec::with_capacity(total_aligned as usize);
    let mut read_so_far: u32 = 0;

    /// Maximum consecutive read failures before giving up.
    const MAX_CONSECUTIVE_FAILURES: u32 = 10;
    /// Maximum retries per sector for T5AI CRC verification.
    const MAX_SECTOR_RETRIES: u32 = 5;

    transport.log(&format!(
        "reading {} KiB from {:#010x}...",
        length / 1024,
        start_addr
    ));

    while read_so_far < total_aligned {
        transport.check_cancel()?;

        let addr = read_addr + read_so_far;

        if chip.has_per_sector_crc() {
            // T5AI: read + CRC verify (matching Python read_and_check_sector)
            let mut sector_ok = false;
            for attempt in 0..MAX_SECTOR_RETRIES {
                transport.check_cancel()?;

                let payload = build::flash_read_4k(addr);
                let rx_result =
                    transport.send_recv_extended(command::CMD_FLASH_READ_4K, &payload, 5_000);

                let rx = match rx_result {
                    Ok(rx) => rx,
                    Err(e) => {
                        transport.log(&format!(
                            "read error at {addr:#010x} (attempt {}/{}): {e}",
                            attempt + 1,
                            MAX_SECTOR_RETRIES
                        ));
                        continue;
                    }
                };

                let sector_data = match parse::flash_read_4k_data(&rx.data) {
                    Ok(d) => d,
                    Err(e) => {
                        transport.log(&format!(
                            "read parse error at {addr:#010x} (attempt {}/{}): {e}",
                            attempt + 1,
                            MAX_SECTOR_RETRIES
                        ));
                        continue;
                    }
                };

                if sector_data.len() < SECTOR_SIZE as usize {
                    transport.log(&format!(
                        "read sector short at {addr:#010x}: {} bytes (attempt {}/{})",
                        sector_data.len(),
                        attempt + 1,
                        MAX_SECTOR_RETRIES
                    ));
                    continue;
                }

                // CRC verification (T5AI uses crc32_ver2)
                let local_crc = crc32_ver2(&sector_data[..SECTOR_SIZE as usize]);
                let end_addr_inclusive = addr + SECTOR_SIZE - 1;
                let crc_payload = build::check_crc(addr, end_addr_inclusive);
                let crc_result =
                    transport.send_recv_standard(command::CMD_CHECK_CRC, &crc_payload, 3000);

                match crc_result {
                    Ok(crc_rx) => match parse::crc32_from_standard(crc_rx.status, &crc_rx.data) {
                        Ok(device_crc) => {
                            if device_crc == local_crc {
                                buf.extend_from_slice(&sector_data[..SECTOR_SIZE as usize]);
                                sector_ok = true;
                                break;
                            } else {
                                transport.log(&format!(
                                        "read CRC mismatch at {addr:#010x} (attempt {}/{}): local={local_crc:#010x} device={device_crc:#010x}",
                                        attempt + 1,
                                        MAX_SECTOR_RETRIES
                                    ));
                            }
                        }
                        Err(e) => {
                            transport.log(&format!(
                                "read CRC parse error at {addr:#010x} (attempt {}/{}): {e}",
                                attempt + 1,
                                MAX_SECTOR_RETRIES
                            ));
                        }
                    },
                    Err(e) => {
                        transport.log(&format!(
                            "read CRC check error at {addr:#010x} (attempt {}/{}): {e}",
                            attempt + 1,
                            MAX_SECTOR_RETRIES
                        ));
                    }
                }
            }

            if !sector_ok {
                return Err(read_gave_up(addr, MAX_SECTOR_RETRIES));
            }
        } else {
            // BK7231N: read without per-sector CRC, retry on failure
            let mut consecutive_failures: u32 = 0;
            loop {
                transport.check_cancel()?;

                let payload = build::flash_read_4k(addr);
                // FlashRead4K always uses extended frame for both BK7231N and T5AI
                let rx_result =
                    transport.send_recv_extended(command::CMD_FLASH_READ_4K, &payload, 5_000);

                let rx = match rx_result {
                    Ok(rx) => rx,
                    Err(e) => {
                        consecutive_failures += 1;
                        transport.log(&format!(
                            "read error at {addr:#010x} ({consecutive_failures}/{MAX_CONSECUTIVE_FAILURES}): {e}"
                        ));
                        if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                            transport
                                .log("read failure too many times. You can try other baudrate.");
                            // User-actionable: the user can retry with a lower
                            // baud rate. Surface as a FlashEvent::Warning so it
                            // is visible (not just the developer log file).
                            if let Some(warn) = warn_cb {
                                warn("Read failed too many times. You can try a lower baud rate.");
                            }
                            return Err(read_gave_up(addr, MAX_CONSECUTIVE_FAILURES));
                        }
                        continue;
                    }
                };

                let sector_data = match parse::flash_read_4k_data(&rx.data) {
                    Ok(d) => d,
                    Err(e) => {
                        consecutive_failures += 1;
                        transport.log(&format!(
                            "read parse error at {addr:#010x} ({consecutive_failures}/{MAX_CONSECUTIVE_FAILURES}): {e}"
                        ));
                        if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                            return Err(read_gave_up(addr, MAX_CONSECUTIVE_FAILURES));
                        }
                        continue;
                    }
                };

                if sector_data.len() < SECTOR_SIZE as usize {
                    consecutive_failures += 1;
                    transport.log(&format!(
                        "read sector not enough 4K: [{}] ({consecutive_failures}/{MAX_CONSECUTIVE_FAILURES})",
                        sector_data.len()
                    ));
                    if consecutive_failures >= MAX_CONSECUTIVE_FAILURES {
                        transport.log("read failure too many times. You can try other baudrate.");
                        return Err(read_gave_up(addr, MAX_CONSECUTIVE_FAILURES));
                    }
                    continue;
                }

                buf.extend_from_slice(&sector_data[..SECTOR_SIZE as usize]);
                break;
            }
        }

        read_so_far += SECTOR_SIZE;
        progress_cb(read_so_far.min(total_aligned), total_aligned);
    }

    // Trim to exact requested range
    let result = buf[offset as usize..(offset + length) as usize].to_vec();

    transport.log(&format!("read complete ({} bytes)", result.len()));
    Ok(result)
}

// ─────────────────────────────────────────────────────────────────────────
// reboot
// ─────────────────────────────────────────────────────────────────────────

/// Send reboot command(s) to make the device boot from flash.
///
/// BK7231N: send CMD 0x0e with payload 0xa5 (reboot marker), 3 times.
pub fn reboot<T: IoTransport>(transport: &mut Transport<'_, T>) -> Result<(), ProtocolError> {
    log::info!("Rebooting device...");
    transport.log("rebooting device...");

    for _ in 0..3 {
        let payload = build::reboot();
        let tx = super::frame::encode_standard(command::CMD_FLASH_GET_MID, &payload);
        let _ = transport.send_raw(&tx);
        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    transport.log("reboot command sent");
    Ok(())
}

// ─────────────────────────────────────────────────────────────────────────
// Utilities
// ─────────────────────────────────────────────────────────────────────────

/// Compute CRC-32 (IEEE 802.3) of a buffer.
///
/// Uses `crc32fast` for SIMD-accelerated computation.
/// Compatible with Python `binascii.crc32`.
pub fn crc32_buf(data: &[u8]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(data);
    hasher.finalize()
}

/// Compute CRC-32 matching Python `crc32_ver2(0xFFFFFFFF, data)`.
///
/// This is the same algorithm as IEEE CRC-32 but **without** the final XOR
/// with `0xFFFFFFFF`. The T5AI bootrom uses this variant for per-sector CRC
/// verification during writes.
pub fn crc32_ver2(data: &[u8]) -> u32 {
    // crc32fast computes: init=0xFFFFFFFF, then final XOR 0xFFFFFFFF
    // Python crc32_ver2: init=0xFFFFFFFF, no final XOR
    // So: crc32_ver2 = crc32fast ^ 0xFFFFFFFF
    crc32_buf(data) ^ 0xFFFF_FFFF
}

/// Check if a 4 KiB sector is entirely blank (0xFF).
fn is_blank(sector: &[u8]) -> bool {
    sector.iter().all(|&b| b == 0xFF)
}

/// Parse a hex address string (e.g. `"0x10000"`) to `u32`.
pub fn parse_hex_addr(s: Option<&str>) -> Result<u32, ProtocolError> {
    let s = s.ok_or_else(|| ProtocolError::Protocol("missing address".into()))?;
    let s = s.trim().trim_start_matches("0x").trim_start_matches("0X");
    u32::from_str_radix(s, 16)
        .map_err(|_| ProtocolError::Protocol(format!("invalid hex address: {s}")))
}

// ─────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::super::chip::{Bk7231nSpec, T3Spec, T5AISpec};
    use super::super::transport::mock::MockIo;
    use super::super::transport::Transport;
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    // ── Test scaffolding ──────────────────────────────────────────────

    fn make_transport(mock: MockIo) -> Transport<'static, MockIo> {
        static CANCEL: AtomicBool = AtomicBool::new(false);
        CANCEL.store(false, Ordering::Relaxed);
        Transport::new(mock, "/dev/mock", 115200, &CANCEL, &|_msg| {})
    }

    fn make_transport_cancelled(mock: MockIo) -> Transport<'static, MockIo> {
        static CANCEL_T: AtomicBool = AtomicBool::new(true);
        CANCEL_T.store(true, Ordering::Relaxed);
        Transport::new(mock, "/dev/mock", 115200, &CANCEL_T, &|_msg| {})
    }

    /// Build a **standard** RX frame `[04 0e LEN 01 e0 fc CMD STATUS DATA…]`.
    /// LEN counts the echo header (3) + CMD + STATUS + data = 5 + data.len().
    fn std_resp(cmd: u8, status: u8, data: &[u8]) -> Vec<u8> {
        let len = (5 + data.len()) as u8;
        let mut v = vec![0x04, 0x0e, len, 0x01, 0xe0, 0xfc, cmd, status];
        v.extend_from_slice(data);
        v
    }

    /// Build an **extended** RX frame
    /// `[04 0e ff 01 e0 fc f4 LEN_L LEN_H CMD STATUS DATA…]`.
    /// LEN (LE u16) counts CMD + STATUS + data = 2 + data.len().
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

    /// A FlashGetMID extended-frame response (T5AI). `flash_mid_from_extended`
    /// reads data[0..4] as LE u32 then `>> 8`, so to produce `mid` we place
    /// `[0x00, mid_b0, mid_b1, mid_b2]` in data.
    fn mid_ext_resp(mid: u32) -> Vec<u8> {
        let b0 = (mid & 0xff) as u8;
        let b1 = ((mid >> 8) & 0xff) as u8;
        let b2 = ((mid >> 16) & 0xff) as u8;
        ext_resp(command::CMD_FLASH_GET_MID, 0x00, &[0x00, b0, b1, b2])
    }

    /// A CheckCRC standard-frame response carrying `crc` (LE).
    /// RxFrame: status = crc byte0, data = [crc1, crc2, crc3].
    fn crc_resp(crc: u32) -> Vec<u8> {
        let b = crc.to_le_bytes();
        std_resp(command::CMD_CHECK_CRC, b[0], &[b[1], b[2], b[3]])
    }

    /// A FlashReadSR extended-frame response (T5AI). data = [reg_echo, sr_value].
    fn sr_ext_resp(sr: u8) -> Vec<u8> {
        ext_resp(command::CMD_FLASH_READ_SR, 0x00, &[0x00, sr])
    }

    /// A FlashRead4K extended response with `sector` (4096 bytes) as flash
    /// data, prefixed by the 4-byte address echo.
    fn read4k_resp(addr: u32, sector: &[u8]) -> Vec<u8> {
        let mut data = addr.to_le_bytes().to_vec();
        data.extend_from_slice(sector);
        ext_resp(command::CMD_FLASH_READ_4K, 0x00, &data)
    }

    #[test]
    fn t3_stays_at_bootrom_baud_when_requested() {
        let mut mock = MockIo::new();
        mock.add_response(std_resp(0x01, 0, &[]));
        mock.add_response(std_resp(0x03, 4, &[0, 1, 0x44, 1, 1, 0x36, 0x72]));
        let mut transport = make_transport(mock);
        shake(&mut transport, 115200, &T3Spec, true).unwrap();
        let commands: Vec<_> = transport.io.sent.iter().map(|tx| tx[4]).collect();
        assert_eq!(commands, [0x00, 0x03]);
        assert!(!transport.io.operations.contains(&"baud"));
    }

    #[test]
    fn t3_stops_on_disconnect_during_initial_and_high_speed_link_checks() {
        for after_switch in [true, false] {
            let mut mock = MockIo::new();
            if after_switch {
                mock.add_response(std_resp(0x01, 0, &[]));
                mock.add_response(std_resp(0x0f, 0, &[0, 0, 0, 20]));
            }
            mock.add_read_error(std::io::ErrorKind::BrokenPipe);
            // A later reply must not let the operation continue on a lost port.
            mock.add_response(std_resp(0x01, 0, &[]));
            mock.add_response(std_resp(0x03, 4, &[0, 1, 0x44, 1, 1, 0x36, 0x72]));
            let mut transport = make_transport(mock);
            let baud = if after_switch { 921600 } else { 115200 };
            let result = shake(&mut transport, baud, &T3Spec, true);
            assert!(
                matches!(&result, Err(ProtocolError::Io(e)) if e.kind() == std::io::ErrorKind::BrokenPipe),
                "{baud}: {result:?}"
            );
            assert_eq!(transport.io.sent.len(), if after_switch { 3 } else { 1 });
        }
    }

    #[test]
    fn t3_and_t5ai_accept_switch_ack_without_an_extra_link_check() {
        for chip in [&T3Spec as &dyn ChipSpec, &T5AISpec] {
            let mut mock = MockIo::new();
            mock.add_response(std_resp(0x01, 0, &[]));
            mock.add_response(std_resp(0x0f, 0, &[0x10, 0x0e, 0x00, 20]));
            mock.add_response(std_resp(0x03, 4, &[0, 1, 0x44, 1, 1, 0x36, 0x72]));
            let mut transport = make_transport(mock);

            shake(&mut transport, 921600, chip, true).unwrap();

            let commands: Vec<u8> = transport.io.sent.iter().map(|tx| tx[4]).collect();
            assert_eq!(commands, [0x00, 0x0f, 0x03]);
        }
    }

    #[test]
    fn t3_and_t5ai_fall_back_to_link_check_when_switch_ack_is_invalid() {
        for chip in [&T3Spec as &dyn ChipSpec, &T5AISpec] {
            let mut mock = MockIo::new();
            mock.add_response(std_resp(0x01, 0, &[]));
            mock.add_response(std_resp(0x0f, 0, &[0, 0, 0, 20]));
            mock.add_response(std_resp(0x01, 0, &[]));
            mock.add_response(std_resp(0x03, 4, &[0, 1, 0x44, 1, 1, 0x36, 0x72]));
            let mut transport = make_transport(mock);

            shake(&mut transport, 921600, chip, true).unwrap();

            let commands: Vec<u8> = transport.io.sent.iter().map(|tx| tx[4]).collect();
            assert_eq!(commands, [0x00, 0x0f, 0x00, 0x03]);
        }
    }

    #[test]
    fn failed_switch_ack_and_link_check_report_baud_switch_failure() {
        let mut mock = MockIo::new();
        mock.add_response(std_resp(0x01, 0, &[]));
        mock.add_response(std_resp(0x0f, 0, &[0, 0, 0, 20]));
        let mut transport = make_transport(mock);

        assert!(matches!(
            shake(&mut transport, 921600, &T3Spec, true),
            Err(ProtocolError::BaudSwitchFailed { baud: 921600, .. })
        ));
    }

    // ───────────────────────── reboot ────────────────────────────────

    #[test]
    fn reboot_sends_three_frames() {
        let mut transport = make_transport(MockIo::new());
        reboot(&mut transport).unwrap();
        assert_eq!(transport.io.sent.len(), 3);
        // Each frame is CMD 0x0e with payload [0xa5]:
        // [01 e0 fc 02 0e a5]
        let expected =
            super::super::frame::encode_standard(command::CMD_FLASH_GET_MID, &build::reboot());
        for frame in &transport.io.sent {
            assert_eq!(frame, &expected);
        }
    }

    // ──────────────────────── crc_check ──────────────────────────────

    #[test]
    fn crc_check_ok() {
        let mut mock = MockIo::new();
        mock.add_response(crc_resp(0xDEAD_BEEF));
        let mut transport = make_transport(mock);
        let r = crc_check(&mut transport, 0x10000, 0x1000, 0xDEAD_BEEF);
        assert!(r.is_ok());
        // One CheckCRC frame sent.
        assert_eq!(transport.io.sent.len(), 1);
    }

    #[test]
    fn crc_check_mismatch() {
        let mut mock = MockIo::new();
        mock.add_response(crc_resp(0x1234_5678));
        let mut transport = make_transport(mock);
        let r = crc_check(&mut transport, 0x10000, 0x1000, 0xDEAD_BEEF);
        assert!(matches!(
            r,
            Err(ProtocolError::CrcMismatch {
                expected: 0xDEAD_BEEF,
                got: 0x1234_5678
            })
        ));
    }

    #[test]
    fn crc_check_timeout_errors() {
        let mut mock = MockIo::new();
        mock.add_silence(1);
        let mut transport = make_transport(mock);
        let r = crc_check(&mut transport, 0x10000, 0x1000, 0xDEAD_BEEF);
        assert!(matches!(r, Err(ProtocolError::Timeout { .. })));
    }

    // ─────────────────────── get_flash_params ─────────────────────────

    #[test]
    fn get_flash_params_known_mid_bk7231n() {
        // BK7231N uses extended frame for FlashGetMID.
        let mut mock = MockIo::new();
        mock.add_response(mid_ext_resp(0x1440c8)); // GD25Q80C
        let mut transport = make_transport(mock);
        let params = get_flash_params(&mut transport, &Bk7231nSpec).unwrap();
        assert_eq!(params.name, "GD25Q80C");
        assert_eq!(params.total_size, 1024 * 1024);
    }

    #[test]
    fn get_flash_params_unknown_mid_falls_back() {
        let mut mock = MockIo::new();
        mock.add_response(mid_ext_resp(0xABCDEF));
        let mut transport = make_transport(mock);
        let params = get_flash_params(&mut transport, &T5AISpec).unwrap();
        assert_eq!(params.name, "Unknown");
        assert_eq!(params.mid, 0xABCDEF);
        assert_eq!(params.total_size, 2 * 1024 * 1024);
    }

    #[test]
    fn get_flash_params_timeout_errors() {
        let mut mock = MockIo::new();
        mock.add_silence(1);
        let mut transport = make_transport(mock);
        let r = get_flash_params(&mut transport, &Bk7231nSpec);
        assert!(matches!(r, Err(ProtocolError::Timeout { .. })));
    }

    // ── A custom chip using *standard* frames for flash ops, single SR,
    //    no per-sector CRC, no blank-skip — exercises the BK7231N
    //    single-SR unprotect/protect path that the real specs don't reach.
    struct StdSingleSrChip;
    impl super::super::chip::ChipSpec for StdSingleSrChip {
        fn name(&self) -> &'static str {
            "TEST-STD-1SR"
        }
    }

    // ── A custom chip using standard frames + dual SR (two write cmds). ──
    struct StdDualSrChip;
    impl super::super::chip::ChipSpec for StdDualSrChip {
        fn name(&self) -> &'static str {
            "TEST-STD-2SR"
        }
    }

    fn params_with_wp(wp: super::super::flash_table::WriteProtectConfig) -> FlashParams {
        FlashParams {
            mid: 0x000000,
            name: "TEST",
            vendor: "TEST",
            total_size: 2 * 1024 * 1024,
            sector_size: 4096,
            block_size: 65536,
            wp: Some(wp),
        }
    }

    fn params_no_wp() -> FlashParams {
        FlashParams {
            mid: 0x000000,
            name: "TEST",
            vendor: "TEST",
            total_size: 2 * 1024 * 1024,
            sector_size: 4096,
            block_size: 65536,
            wp: None,
        }
    }

    // ──────────────────── unprotect / protect (no WP) ─────────────────

    #[test]
    fn unprotect_no_wp_is_noop() {
        let mut transport = make_transport(MockIo::new());
        let r = unprotect_flash(&mut transport, &params_no_wp(), &StdSingleSrChip);
        assert!(r.is_ok());
        assert!(transport.io.sent.is_empty());
    }

    #[test]
    fn protect_no_wp_is_noop() {
        let mut transport = make_transport(MockIo::new());
        let r = protect_flash(&mut transport, &params_no_wp(), &StdSingleSrChip);
        assert!(r.is_ok());
        assert!(transport.io.sent.is_empty());
    }

    // ──────────────── unprotect / protect — standard single SR ─────────

    static SR1_R: &[u8] = &[0x05];
    static SR1_W: &[u8] = &[0x01];
    static SR12_R: &[u8] = &[0x05, 0x35];
    static SR12_W: &[u8] = &[0x01, 0x31];

    fn wp_single() -> super::super::flash_table::WriteProtectConfig {
        super::super::flash_table::WriteProtectConfig {
            read_sr_cmds: SR1_R,
            write_sr_cmds: SR1_W,
            protect_mask: 0x000f,
            unprotect_value: 0,
            protect_value: 0x0007,
            sr_bytes: 1,
        }
    }

    fn wp_dual() -> super::super::flash_table::WriteProtectConfig {
        super::super::flash_table::WriteProtectConfig {
            read_sr_cmds: SR12_R,
            write_sr_cmds: SR12_W,
            protect_mask: 0x407c,
            unprotect_value: 0,
            protect_value: 0x0007,
            sr_bytes: 2,
        }
    }

    #[test]
    fn unprotect_single_sr_standard() {
        let mut mock = MockIo::new();
        // read SR returns 0x3C, then write SR ack.
        mock.add_response(std_resp(command::CMD_FLASH_READ_SR, 0x00, &[0x3C]));
        mock.add_response(std_resp(command::CMD_FLASH_WRITE_SR, 0x00, &[]));
        let mut transport = make_transport(mock);
        let r = unprotect_flash(
            &mut transport,
            &params_with_wp(wp_single()),
            &StdSingleSrChip,
        );
        assert!(r.is_ok());
        // One read + one write = 2 frames sent.
        assert_eq!(transport.io.sent.len(), 2);
    }

    #[test]
    fn protect_single_sr_standard() {
        let mut mock = MockIo::new();
        mock.add_response(std_resp(command::CMD_FLASH_WRITE_SR, 0x00, &[]));
        let mut transport = make_transport(mock);
        let r = protect_flash(
            &mut transport,
            &params_with_wp(wp_single()),
            &StdSingleSrChip,
        );
        assert!(r.is_ok());
        assert_eq!(transport.io.sent.len(), 1);
    }

    #[test]
    fn unprotect_dual_sr_standard() {
        let mut mock = MockIo::new();
        // two reads, then two writes (write_sr_cmds.len() > 1)
        mock.add_response(std_resp(command::CMD_FLASH_READ_SR, 0x00, &[0x7C]));
        mock.add_response(std_resp(command::CMD_FLASH_READ_SR, 0x00, &[0x40]));
        mock.add_response(std_resp(command::CMD_FLASH_WRITE_SR, 0x00, &[]));
        mock.add_response(std_resp(command::CMD_FLASH_WRITE_SR, 0x00, &[]));
        let mut transport = make_transport(mock);
        let r = unprotect_flash(&mut transport, &params_with_wp(wp_dual()), &StdDualSrChip);
        assert!(r.is_ok());
        assert_eq!(transport.io.sent.len(), 4);
    }

    #[test]
    fn protect_dual_sr_standard() {
        let mut mock = MockIo::new();
        mock.add_response(std_resp(command::CMD_FLASH_WRITE_SR, 0x00, &[]));
        mock.add_response(std_resp(command::CMD_FLASH_WRITE_SR, 0x00, &[]));
        let mut transport = make_transport(mock);
        let r = protect_flash(&mut transport, &params_with_wp(wp_dual()), &StdDualSrChip);
        assert!(r.is_ok());
        assert_eq!(transport.io.sent.len(), 2);
    }

    #[test]
    fn unprotect_read_sr_timeout_errors() {
        let mut mock = MockIo::new();
        mock.add_silence(1);
        let mut transport = make_transport(mock);
        let r = unprotect_flash(
            &mut transport,
            &params_with_wp(wp_single()),
            &StdSingleSrChip,
        );
        assert!(matches!(r, Err(ProtocolError::Timeout { .. })));
    }

    // ──────────── unprotect / protect — T5AI extended frames ─────────────

    #[test]
    fn unprotect_extended_t5ai() {
        // T5AI dual-SR extended unprotect: read SR1, read SR2, write SR1,
        // write SR2 (write_sr_cmds.len()>1), then verify with read SR1,
        // read SR2 — total 6 frames.
        let mut mock = MockIo::new();
        // initial reads: SR already clear (0x00) so masked bits match
        mock.add_response(sr_ext_resp(0x00));
        mock.add_response(sr_ext_resp(0x00));
        // write acks
        mock.add_response(ext_resp(command::CMD_FLASH_WRITE_SR, 0x00, &[]));
        mock.add_response(ext_resp(command::CMD_FLASH_WRITE_SR, 0x00, &[]));
        // verify reads: still clear → verified
        mock.add_response(sr_ext_resp(0x00));
        mock.add_response(sr_ext_resp(0x00));
        let mut transport = make_transport(mock);
        let r = unprotect_flash(&mut transport, &params_with_wp(wp_dual()), &T5AISpec);
        assert!(r.is_ok());
        assert_eq!(transport.io.sent.len(), 6);
    }

    #[test]
    fn unprotect_extended_t5ai_verify_fails() {
        // SR after write still has protect bits set → verification fails.
        let mut mock = MockIo::new();
        mock.add_response(sr_ext_resp(0x7C)); // SR1 with BP bits set
        mock.add_response(sr_ext_resp(0x40)); // SR2
        mock.add_response(ext_resp(command::CMD_FLASH_WRITE_SR, 0x00, &[]));
        mock.add_response(ext_resp(command::CMD_FLASH_WRITE_SR, 0x00, &[]));
        // verify reads: still protected → fail
        mock.add_response(sr_ext_resp(0x7C));
        mock.add_response(sr_ext_resp(0x40));
        let mut transport = make_transport(mock);
        let r = unprotect_flash(&mut transport, &params_with_wp(wp_dual()), &T5AISpec);
        assert!(matches!(r, Err(ProtocolError::Protocol(_))));
    }

    #[test]
    fn protect_extended_t5ai_already_protected() {
        // SR already has the protect value → early return, only 2 reads.
        let mut mock = MockIo::new();
        mock.add_response(sr_ext_resp(0x07)); // matches protect_value lo byte
        mock.add_response(sr_ext_resp(0x00));
        let mut transport = make_transport(mock);
        let r = protect_flash(&mut transport, &params_with_wp(wp_dual()), &T5AISpec);
        assert!(r.is_ok());
        assert_eq!(transport.io.sent.len(), 2);
    }

    // ───────────────────────── erase ─────────────────────────────────

    #[test]
    fn erase_empty_range_is_noop() {
        let mut transport = make_transport(MockIo::new());
        let r = erase(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x1000,
            0x1000,
            &|_, _| {},
            None,
        );
        assert!(r.is_ok());
        assert!(transport.io.sent.is_empty());
    }

    #[test]
    fn erase_single_4k_sector() {
        // Unaligned-to-64K small range → 4K sector erase, one erase frame.
        let mut mock = MockIo::new();
        // erase ack (extended, status 0x00). BK7231N uses extended flash ops.
        mock.add_response(ext_resp(command::CMD_SET_BAUD_RATE, 0x00, &[]));
        let mut transport = make_transport(mock);
        let r = erase(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x1000,
            0x2000, // 4 KiB, not 64K aligned/sized → sector erase
            &|_, _| {},
            None,
        );
        assert!(r.is_ok());
        assert_eq!(transport.io.sent.len(), 1);
    }

    #[test]
    fn erase_sector_device_error() {
        let mut mock = MockIo::new();
        mock.add_response(ext_resp(command::CMD_SET_BAUD_RATE, 0x05, &[])); // non-zero status
        let mut transport = make_transport(mock);
        let r = erase(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x1000,
            0x2000,
            &|_, _| {},
            None,
        );
        assert!(matches!(r, Err(ProtocolError::DeviceError(0x05))));
    }

    #[test]
    fn erase_64k_block_with_crc_verify() {
        // Aligned 64K range → block erase + CRC verify of first 4K.
        let blank_crc = crc32_ver2(&[0xFFu8; 4096]);
        let mut mock = MockIo::new();
        mock.add_response(ext_resp(command::CMD_SET_BAUD_RATE, 0x00, &[])); // erase ack
        mock.add_response(crc_resp(blank_crc)); // CRC matches blank → success
        let mut transport = make_transport(mock);
        let r = erase(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x0,
            64 * 1024,
            &|_, _| {},
            None,
        );
        assert!(r.is_ok());
        // erase frame + crc frame
        assert_eq!(transport.io.sent.len(), 2);
    }

    #[test]
    fn erase_64k_block_crc_fail_falls_back_to_4k() {
        // CRC verify fails → 16× 4K sector erase fallback, then re-verify CRC.
        let blank_crc = crc32_ver2(&[0xFFu8; 4096]);
        let mut mock = MockIo::new();
        mock.add_response(ext_resp(command::CMD_SET_BAUD_RATE, 0x00, &[])); // 64K erase ack
        mock.add_response(crc_resp(0x1234_5678)); // wrong CRC → fallback
        for _ in 0..16 {
            mock.add_response(ext_resp(command::CMD_SET_BAUD_RATE, 0x00, &[])); // 4K acks
        }
        mock.add_response(crc_resp(blank_crc)); // re-verify matches blank → success
        let mut transport = make_transport(mock);
        let r = erase(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x0,
            64 * 1024,
            &|_, _| {},
            None,
        );
        assert!(r.is_ok());
        // 1 block erase + 1 crc + 16 sector erases + 1 re-verify crc = 19 frames
        assert_eq!(transport.io.sent.len(), 19);
    }

    #[test]
    fn erase_64k_fallback_emits_user_warning() {
        // When a 64K block erase falls back to 4K sectors, the warn_cb must fire
        // so the user actually sees it (FlashEvent::Warning), not just the dev log.
        let blank_crc = crc32_ver2(&[0xFFu8; 4096]);
        let mut mock = MockIo::new();
        mock.add_response(ext_resp(command::CMD_SET_BAUD_RATE, 0x00, &[])); // 64K erase ack
        mock.add_response(crc_resp(0x1234_5678)); // wrong CRC → fallback
        for _ in 0..16 {
            mock.add_response(ext_resp(command::CMD_SET_BAUD_RATE, 0x00, &[]));
        }
        mock.add_response(crc_resp(blank_crc)); // re-verify ok
        let mut transport = make_transport(mock);
        let warnings = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        let warnings_cb = warnings.clone();
        let r = erase(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x0,
            64 * 1024,
            &|_, _| {},
            Some(&move |msg: &str| warnings_cb.borrow_mut().push(msg.to_string())),
        );
        assert!(r.is_ok());
        let w = warnings.borrow();
        assert_eq!(w.len(), 1);
        assert!(
            w[0].contains("64K erase verify failed"),
            "expected fallback warning, got: {}",
            w[0]
        );
    }

    #[test]
    fn erase_64k_fallback_status_fail_surfaces_error() {
        // 4K fallback erase that the device NAKs (non-zero status) must surface
        // a DeviceError rather than being reported as erased-OK.
        let mut mock = MockIo::new();
        mock.add_response(ext_resp(command::CMD_SET_BAUD_RATE, 0x00, &[])); // 64K erase ack
        mock.add_response(crc_resp(0x1234_5678)); // wrong CRC → fallback
        mock.add_response(ext_resp(command::CMD_SET_BAUD_RATE, 0x09, &[])); // first 4K NAK
        let mut transport = make_transport(mock);
        let r = erase(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x0,
            64 * 1024,
            &|_, _| {},
            None,
        );
        assert!(matches!(r, Err(ProtocolError::DeviceError(0x09))));
    }

    #[test]
    fn erase_64k_fallback_reverify_fail_surfaces_error() {
        // 16× 4K fallback erases all succeed, but the re-verify CRC still does
        // not match blank → must surface an error, not report success.
        let mut mock = MockIo::new();
        mock.add_response(ext_resp(command::CMD_SET_BAUD_RATE, 0x00, &[])); // 64K erase ack
        mock.add_response(crc_resp(0x1234_5678)); // wrong CRC → fallback
        for _ in 0..16 {
            mock.add_response(ext_resp(command::CMD_SET_BAUD_RATE, 0x00, &[])); // 4K acks
        }
        mock.add_response(crc_resp(0xDEAD_BEEF)); // re-verify still wrong → fail
        let mut transport = make_transport(mock);
        let r = erase(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x0,
            64 * 1024,
            &|_, _| {},
            None,
        );
        assert!(r.is_err());
    }

    #[test]
    fn erase_progress_callback_invoked() {
        let mut mock = MockIo::new();
        mock.add_response(ext_resp(command::CMD_SET_BAUD_RATE, 0x00, &[]));
        let mut transport = make_transport(mock);
        let done_cell = std::cell::Cell::new(0u32);
        let r = erase(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x1000,
            0x2000,
            &|done, _total| done_cell.set(done),
            None,
        );
        assert!(r.is_ok());
        assert_eq!(done_cell.get(), 0x1000);
    }

    // ───────────────────────── write ─────────────────────────────────

    #[test]
    fn write_skips_blank_sectors_t5ai() {
        // T5AI skips all-0xFF sectors entirely; no frames sent.
        let firmware = vec![0xFFu8; 4096];
        let mut transport = make_transport(MockIo::new());
        let r = write(
            &mut transport,
            &params_no_wp(),
            &T5AISpec,
            &firmware,
            0x0,
            &|_, _| {},
        );
        assert!(r.is_ok());
        assert!(transport.io.sent.is_empty());
    }

    #[test]
    fn write_one_sector_bk7231n_no_crc() {
        // BK7231N has no per-sector CRC: just write + status check.
        let firmware = vec![0xAAu8; 4096];
        let mut mock = MockIo::new();
        mock.add_response(ext_resp(command::CMD_FLASH_WRITE_4K, 0x00, &[0, 0, 0, 0]));
        let mut transport = make_transport(mock);
        let r = write(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            &firmware,
            0x10000,
            &|_, _| {},
        );
        assert!(r.is_ok());
        assert_eq!(transport.io.sent.len(), 1);
    }

    #[test]
    fn write_one_sector_t5ai_with_crc() {
        // T5AI: write a non-blank sector + per-sector CRC verify.
        let mut firmware = vec![0xAAu8; 4096];
        firmware[0] = 0x01; // make it non-blank already true; ensure CRC distinct
        let local_crc = crc32_ver2(&{
            let mut s = [0xFFu8; 4096];
            s[..firmware.len()].copy_from_slice(&firmware);
            s
        });
        let mut mock = MockIo::new();
        mock.add_response(ext_resp(command::CMD_FLASH_WRITE_4K, 0x00, &[0, 0, 0, 0]));
        mock.add_response(crc_resp(local_crc));
        let mut transport = make_transport(mock);
        let r = write(
            &mut transport,
            &params_no_wp(),
            &T5AISpec,
            &firmware,
            0x10000,
            &|_, _| {},
        );
        assert!(r.is_ok());
        // write frame + crc frame
        assert_eq!(transport.io.sent.len(), 2);
    }

    #[test]
    fn write_t5ai_crc_mismatch_retries_then_fails() {
        // T5AI CRC always mismatches → 5 attempts, then Protocol error.
        let firmware = vec![0xAAu8; 4096];
        let mut mock = MockIo::new();
        // 5 attempts, each: write ack + wrong CRC.
        for _ in 0..5 {
            mock.add_response(ext_resp(command::CMD_FLASH_WRITE_4K, 0x00, &[0, 0, 0, 0]));
            mock.add_response(crc_resp(0xBAD0_BAD0));
        }
        let mut transport = make_transport(mock);
        let r = write(
            &mut transport,
            &params_no_wp(),
            &T5AISpec,
            &firmware,
            0x10000,
            &|_, _| {},
        );
        assert!(matches!(r, Err(ProtocolError::Protocol(_))));
    }

    #[test]
    fn write_short_last_chunk_padded() {
        // Firmware shorter than 4K → padded; one write frame for BK7231N.
        let firmware = vec![0x11u8; 100];
        let mut mock = MockIo::new();
        mock.add_response(ext_resp(command::CMD_FLASH_WRITE_4K, 0x00, &[0, 0, 0, 0]));
        let mut transport = make_transport(mock);
        let done_cell = std::cell::Cell::new(0u32);
        let r = write(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            &firmware,
            0x10000,
            &|done, _| done_cell.set(done),
        );
        assert!(r.is_ok());
        assert_eq!(done_cell.get(), 100);
        assert_eq!(transport.io.sent.len(), 1);
    }

    // ───────────────────────── read ──────────────────────────────────

    #[test]
    fn read_zero_length_returns_empty() {
        let mut transport = make_transport(MockIo::new());
        let r = read(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x0,
            0,
            &|_, _| {},
            None,
        );
        assert_eq!(r.unwrap(), Vec::<u8>::new());
    }

    #[test]
    fn read_one_sector_bk7231n() {
        let mut sector = vec![0u8; 4096];
        for (i, b) in sector.iter_mut().enumerate() {
            *b = (i & 0xff) as u8;
        }
        let mut mock = MockIo::new();
        mock.add_response(read4k_resp(0x10000, &sector));
        let mut transport = make_transport(mock);
        let r = read(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x10000,
            4096,
            &|_, _| {},
            None,
        )
        .unwrap();
        assert_eq!(r.len(), 4096);
        assert_eq!(r, sector);
    }

    #[test]
    fn read_partial_range_trimmed() {
        // Request 256 bytes at offset 0x10 inside a 4K-aligned sector.
        let mut sector = vec![0u8; 4096];
        for (i, b) in sector.iter_mut().enumerate() {
            *b = (i & 0xff) as u8;
        }
        let mut mock = MockIo::new();
        mock.add_response(read4k_resp(0x10000, &sector));
        let mut transport = make_transport(mock);
        let r = read(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x10010,
            256,
            &|_, _| {},
            None,
        )
        .unwrap();
        assert_eq!(r.len(), 256);
        assert_eq!(r, &sector[0x10..0x10 + 256]);
    }

    #[test]
    fn read_one_sector_t5ai_with_crc() {
        let sector = vec![0x5Au8; 4096];
        let local_crc = crc32_ver2(&sector);
        let mut mock = MockIo::new();
        mock.add_response(read4k_resp(0x10000, &sector));
        mock.add_response(crc_resp(local_crc));
        let mut transport = make_transport(mock);
        let r = read(
            &mut transport,
            &params_no_wp(),
            &T5AISpec,
            0x10000,
            4096,
            &|_, _| {},
            None,
        )
        .unwrap();
        assert_eq!(r, sector);
        // read frame + crc frame
        assert_eq!(transport.io.sent.len(), 2);
    }

    #[test]
    fn read_t5ai_crc_mismatch_fails_after_retries() {
        let sector = vec![0x5Au8; 4096];
        let mut mock = MockIo::new();
        for _ in 0..5 {
            mock.add_response(read4k_resp(0x10000, &sector));
            mock.add_response(crc_resp(0xBAD0_BAD0)); // never matches
        }
        let mut transport = make_transport(mock);
        let r = read(
            &mut transport,
            &params_no_wp(),
            &T5AISpec,
            0x10000,
            4096,
            &|_, _| {},
            None,
        );
        assert!(matches!(r, Err(ProtocolError::Protocol(_))));
    }

    #[test]
    fn read_bk7231n_consecutive_failures_error() {
        // All reads time out → after MAX_CONSECUTIVE_FAILURES → Protocol err.
        let mut mock = MockIo::new();
        mock.add_silence(10);
        let mut transport = make_transport(mock);
        let r = read(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x10000,
            4096,
            &|_, _| {},
            None,
        );
        assert!(matches!(r, Err(ProtocolError::Protocol(_))));
    }

    // ──────────────────── cancellation paths ──────────────────────────

    #[test]
    fn erase_respects_cancel() {
        let mut mock = MockIo::new();
        mock.add_response(ext_resp(command::CMD_SET_BAUD_RATE, 0x00, &[]));
        let mut transport = make_transport_cancelled(mock);
        let r = erase(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x1000,
            0x2000,
            &|_, _| {},
            None,
        );
        assert!(matches!(r, Err(ProtocolError::Cancelled)));
    }

    #[test]
    fn write_respects_cancel() {
        let firmware = vec![0xAAu8; 4096];
        let mut transport = make_transport_cancelled(MockIo::new());
        let r = write(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            &firmware,
            0x10000,
            &|_, _| {},
        );
        assert!(matches!(r, Err(ProtocolError::Cancelled)));
    }

    #[test]
    fn read_respects_cancel() {
        let mut transport = make_transport_cancelled(MockIo::new());
        let r = read(
            &mut transport,
            &params_no_wp(),
            &Bk7231nSpec,
            0x10000,
            4096,
            &|_, _| {},
            None,
        );
        assert!(matches!(r, Err(ProtocolError::Cancelled)));
    }

    #[test]
    fn crc32_matches_python() {
        // Python: binascii.crc32(b'\x00\x01\x02\x03') & 0xFFFFFFFF = 0x8BB98613
        let crc = crc32_buf(&[0x00, 0x01, 0x02, 0x03]);
        assert_eq!(crc, 0x8BB9_8613);
    }

    #[test]
    fn crc32_empty() {
        let crc = crc32_buf(&[]);
        assert_eq!(crc, 0x0000_0000);
    }

    #[test]
    fn is_blank_all_ff() {
        let sector = [0xFFu8; 4096];
        assert!(is_blank(&sector));
    }

    #[test]
    fn is_blank_not_blank() {
        let mut sector = [0xFFu8; 4096];
        sector[2048] = 0x00;
        assert!(!is_blank(&sector));
    }

    #[test]
    fn parse_hex_addr_works() {
        assert_eq!(parse_hex_addr(Some("0x10000")).unwrap(), 0x10000);
        assert_eq!(parse_hex_addr(Some("0X0")).unwrap(), 0);
        assert_eq!(parse_hex_addr(Some("1000")).unwrap(), 0x1000);
        assert!(parse_hex_addr(None).is_err());
        assert!(parse_hex_addr(Some("xyz")).is_err());
    }
}
