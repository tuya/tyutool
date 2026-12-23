//! Explicit, opt-in hardware chip probe (never run automatically on USB plug-in).
//!
//! Probe order:
//! 1. If no UART port is selected (or `"auto"`), check for a JieLi USB Mass
//!    Storage (SCSI BOT) device first.
//! 2. If a serial port is specified, verify it is free via
//!    [`crate::serial::check_port_available`] before touching DTR/RTS.
//! 3. Prefer Beken on the CH342 A interface, otherwise try ESP first.
//!    Use the ROM response, never the USB bridge, to classify the chip.

use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use espflash::connection::{Connection, ResetAfterOperation, ResetBeforeOperation};
use espflash::flasher::Flasher;
use espflash::target::Chip;
use serde::{Deserialize, Serialize};
use serialport::UsbPortInfo;

use crate::plugins::beken::{command, flash_table, frame, ops, transport as beken_transport};
use crate::plugins::jieli::scsi::probe_jieli_chip_fast;
use crate::serial::{check_port_available, list_serial_ports};

const ESPRESSIF_VID: u16 = 0x303A;
const USB_SERIAL_JTAG_PID: u16 = 0x1001;

/// Outcome of an on-demand [`probe_chip`] request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts-rs", ts(export, export_to = "../../../src/bindings/"))]
#[serde(rename_all = "camelCase")]
pub enum ChipProbeStatus {
    /// Identified a single supported chip.
    Detected,
    /// Narrowed down to a small set of candidate chips (e.g. Espressif native USB or shared Beken silicon).
    Narrowed,
    /// No supported bootloader or USB storage target responded within the probe budget.
    NotFound,
    /// The selected serial port is currently open or busy; probing was skipped safely.
    PortBusy,
}

/// Structured result returned to GUI frontends after an explicit chip probe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(
    feature = "ts-rs",
    ts(
        export,
        export_to = "../../../src/bindings/",
        optional_fields = nullable
    )
)]
#[serde(rename_all = "camelCase")]
pub struct ChipProbeResult {
    pub status: ChipProbeStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chip_id: Option<String>,
    pub candidates: Vec<String>,
    // When present, this measured capacity in MiB favors the first candidate.
    // It never establishes a unique board model.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flash_hint_mib: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl ChipProbeResult {
    fn detected(chip_id: impl Into<String>, method: &str, detail: Option<String>) -> Self {
        Self {
            status: ChipProbeStatus::Detected,
            chip_id: Some(chip_id.into()),
            candidates: Vec::new(),
            flash_hint_mib: None,
            method: Some(method.to_string()),
            detail,
        }
    }

    fn narrowed(candidates: &[&str], method: &str, detail: Option<String>) -> Self {
        Self {
            status: ChipProbeStatus::Narrowed,
            chip_id: None,
            candidates: candidates.iter().map(|s| (*s).to_string()).collect(),
            flash_hint_mib: None,
            method: Some(method.to_string()),
            detail,
        }
    }

    fn not_found(detail: Option<String>) -> Self {
        Self {
            status: ChipProbeStatus::NotFound,
            chip_id: None,
            candidates: Vec::new(),
            flash_hint_mib: None,
            method: None,
            detail,
        }
    }

    fn port_busy(detail: String) -> Self {
        Self {
            status: ChipProbeStatus::PortBusy,
            chip_id: None,
            candidates: Vec::new(),
            flash_hint_mib: None,
            method: None,
            detail: Some(detail),
        }
    }
}

/// Map an `espflash::target::Chip` to tyutool's canonical lowercase UI chip id.
pub(crate) fn map_esp_chip(chip: Chip) -> Option<&'static str> {
    match chip {
        Chip::Esp32 => Some("esp32"),
        Chip::Esp32c3 => Some("esp32c3"),
        Chip::Esp32c6 => Some("esp32c6"),
        Chip::Esp32p4 => Some("esp32p4"),
        Chip::Esp32s3 => Some("esp32s3"),
        _ => None,
    }
}

// A silicon identifier alone does not establish the board variant. In
// particular, the recorded T5AI reports 0x72360101, also in the T3 family.
fn classify_beken_chip_id(chip_id: u32) -> ChipProbeResult {
    let candidates: &[&str] = match chip_id >> 16 {
        0x7236 => &["t5ai", "t3"],
        0x7231 => &["bk7231n", "t2"],
        _ => &["t5ai", "t3", "t2", "t1", "bk7231n", "t9"],
    };
    ChipProbeResult::narrowed(
        candidates,
        "beken-rom",
        Some(format!("ChipID 0x{chip_id:08X}")),
    )
}

fn classify_jieli(label: String) -> ChipProbeResult {
    let mut wl82 = false;
    let mut wl83 = false;
    for token in label
        .to_ascii_uppercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
    {
        match token {
            "WL82" | "AC791" | "AC791N" | "AC7911B" | "AC7916A" => wl82 = true,
            "WL83" | "AC792" | "AC792N" | "AC7925B" | "AC7926A" => wl83 = true,
            _ => {}
        }
    }
    match (wl82, wl83) {
        (true, false) => ChipProbeResult::detected("jieli-wl82", "jieli-scsi", Some(label)),
        (false, true) => ChipProbeResult::detected("jieli-wl83", "jieli-scsi", Some(label)),
        _ => ChipProbeResult::narrowed(&["jieli-wl82", "jieli-wl83"], "jieli-scsi", Some(label)),
    }
}

fn find_usb_port_info(port_name: &str) -> UsbPortInfo {
    if let Ok(ports) = serialport::available_ports() {
        for p in ports {
            if p.port_name == port_name {
                if let serialport::SerialPortType::UsbPort(info) = p.port_type {
                    return info;
                }
            }
        }
    }
    UsbPortInfo {
        vid: 0,
        pid: 0,
        serial_number: None,
        manufacturer: None,
        product: None,
        interface: None,
    }
}

fn probe_esp_uart(port_name: &str, info: &UsbPortInfo) -> Option<ChipProbeResult> {
    let before_reset = if info.pid == USB_SERIAL_JTAG_PID {
        ResetBeforeOperation::DefaultReset
    } else if info.vid == ESPRESSIF_VID
        || port_name.contains("usbmodem")
        || port_name.contains("ttyACM")
    {
        ResetBeforeOperation::UsbReset
    } else {
        ResetBeforeOperation::DefaultReset
    };

    let serial = serialport::new(port_name, 115_200)
        .timeout(Duration::from_millis(200))
        .open_native()
        .ok()?;
    let conn = Connection::new(
        serial,
        info.clone(),
        ResetAfterOperation::HardReset,
        before_reset,
        115_200,
    );
    let mut flasher = Flasher::connect(conn, false, false, false, None, None).ok()?;
    let chip = flasher.chip();
    let _ = flasher.connection().reset();
    map_esp_chip(chip).map(|id| ChipProbeResult::detected(id, "esp-rom", Some(format!("{chip:?}"))))
}

fn probe_beken_uart(port_name: &str, deadline: Instant) -> Option<ChipProbeResult> {
    let serial_io = beken_transport::SerialIo::open(port_name, 115_200).ok()?;
    let cancel = AtomicBool::new(false);
    let log = |msg: &str| log::debug!("[chip-probe/beken] {msg}");
    let mut transport =
        beken_transport::Transport::new(serial_io, port_name, 115_200, &cancel, &log);

    let mut linked = false;
    for _ in 0..2 {
        if Instant::now() >= deadline || transport.reset_into_download_mode_t5ai().is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(4));
        if Instant::now() >= deadline {
            break;
        }
        transport.clear_rx();
        if transport.handshake(45, 2).is_ok() {
            linked = true;
            break;
        }
    }
    if !linked {
        return None;
    }

    Some(finish_beken_probe(&mut transport, deadline))
}

// Buffered LinkCheck replies can arrive after the handshake. Only accept
// a response matching this command within the original per-request budget.
fn probe_reply<T: beken_transport::IoTransport>(
    transport: &mut beken_transport::Transport<'_, T>,
    deadline: Instant,
    tx: &[u8],
    matches: impl Fn(&frame::RxFrame) -> bool,
) -> Option<frame::RxFrame> {
    let end = deadline.min(Instant::now() + Duration::from_millis(300));
    if Instant::now() >= end {
        return None;
    }
    transport.send_raw(tx).ok()?;
    loop {
        let remaining = end.saturating_duration_since(Instant::now()).as_millis() as u64;
        if remaining == 0 {
            return None;
        }
        let rx = transport.recv_frame(remaining).ok()?;
        if matches(&rx) {
            return Some(rx);
        }
    }
}

fn probe_flash_hint<T: beken_transport::IoTransport>(
    transport: &mut beken_transport::Transport<'_, T>,
    deadline: Instant,
) -> Option<u32> {
    let tx = frame::encode_extended(
        command::CMD_FLASH_GET_MID,
        &command::build::flash_get_mid_ext(0x9f),
    );
    let rx = probe_reply(transport, deadline, &tx, |rx| {
        rx.extended && rx.cmd == command::CMD_FLASH_GET_MID && rx.status == 0 && rx.data.len() == 4
    })?;
    let mid = command::parse::flash_mid_from_extended(&rx.data).ok()?;
    // Never infer a model from the driver's fallback for an unknown JEDEC ID.
    match flash_table::lookup(mid)?.total_size {
        0x0040_0000 => Some(4),
        0x0080_0000 => Some(8),
        _ => None,
    }
}

fn finish_beken_probe<T: beken_transport::IoTransport>(
    transport: &mut beken_transport::Transport<'_, T>,
    deadline: Instant,
) -> ChipProbeResult {
    const CHIP_ID_REGS: &[u32] = &[0x4401_0004, 0x0080_0000, 0x3401_0004];
    let mut detected_id = None;
    for &reg_addr in CHIP_ID_REGS {
        if Instant::now() >= deadline {
            break;
        }
        let payload = command::build::read_reg(reg_addr);
        let tx = frame::encode_standard(command::CMD_READ_REG, &payload);
        let addr = reg_addr.to_le_bytes();
        if let Some(rx) = probe_reply(transport, deadline, &tx, |rx| {
            !rx.extended
                && rx.cmd == command::CMD_READ_REG
                && rx.status == addr[0]
                && rx.data.len() == 7
                && rx.data.starts_with(&addr[1..])
        }) {
            if let Ok(val) = command::parse::chip_id_from_read_reg(&rx.data) {
                if val != 0 && val != u32::MAX {
                    detected_id = Some(val);
                    break;
                }
            }
        }
    }

    let mut result = match detected_id {
        Some(val) => classify_beken_chip_id(val),
        None => ChipProbeResult::narrowed(
            &["t5ai", "t3", "t2", "t1", "bk7231n", "t9"],
            "beken-rom",
            None,
        ),
    };
    if detected_id.is_some_and(|id| id >> 16 == 0x7236) {
        result.flash_hint_mib = probe_flash_hint(transport, deadline);
        if result.flash_hint_mib == Some(4) {
            result.candidates.swap(0, 1);
        }
    }

    // The register reset used during handshake leaves T5AI in ROM. Use
    // the flash driver's boot-from-flash sequence even after a read timeout.
    let _ = ops::reboot(transport);

    result
}

/// On-demand, user-initiated chip detection. Safe to run on a blocking worker
/// thread; never called during background port scans.
pub fn probe_chip(port: Option<&str>) -> ChipProbeResult {
    probe_until(port, Instant::now() + Duration::from_secs(10))
}

// Cooperative deadline: let an in-flight driver call and any reboot cleanup
// finish before releasing the port. Never apply a late identification.
fn probe_until(port: Option<&str>, deadline: Instant) -> ChipProbeResult {
    let timed_out = || ChipProbeResult::not_found(Some("chip probe timed out".into()));
    if Instant::now() >= deadline {
        return timed_out();
    }
    let result = probe_target(port, deadline);
    if Instant::now() >= deadline {
        return timed_out();
    }
    result
}

fn probe_target(port: Option<&str>, deadline: Instant) -> ChipProbeResult {
    let trimmed = port
        .map(str::trim)
        .filter(|p| !p.is_empty() && *p != "auto");

    let Some(port_name) = trimmed else {
        if let Some(label) = probe_jieli_chip_fast() {
            return classify_jieli(label);
        }
        return ChipProbeResult::not_found(None);
    };

    let listed_ports = list_serial_ports().unwrap_or_default();
    let listed_entry = listed_ports.iter().find(|p| p.path == port_name);

    let check = check_port_available(port_name);
    if !check.available {
        if listed_entry.is_none() && check.holders.is_none() {
            return ChipProbeResult::not_found(
                check
                    .error_message
                    .or_else(|| Some(format!("port not found: {port_name}"))),
            );
        }
        let reason = check
            .holders
            .or(check.error_message)
            .unwrap_or_else(|| format!("port busy: {port_name}"));
        return ChipProbeResult::port_busy(reason);
    }

    let usb_info = find_usb_port_info(port_name);
    let is_espressif_usb = usb_info.vid == ESPRESSIF_VID
        || listed_entry.is_some_and(|p| p.usb_vid == Some(ESPRESSIF_VID));

    if Instant::now() >= deadline {
        return ChipProbeResult::not_found(None);
    }
    // The ESP connection routine pulses reset repeatedly on non-ESP boards.
    // CH342 is a generic bridge, so retain ESP fallback if LinkCheck fails.
    let beken_first = (usb_info.vid, usb_info.pid, usb_info.interface) == (0x1a86, 0x55d2, Some(0));
    if beken_first {
        if let Some(res) = probe_beken_uart(port_name, deadline) {
            return res;
        }
        if Instant::now() >= deadline {
            return ChipProbeResult::not_found(None);
        }
    }
    if let Some(res) = probe_esp_uart(port_name, &usb_info) {
        return res;
    }

    if !beken_first && !is_espressif_usb && Instant::now() < deadline {
        if let Some(res) = probe_beken_uart(port_name, deadline) {
            return res;
        }
    }

    if is_espressif_usb {
        return ChipProbeResult::narrowed(
            &["esp32c3", "esp32c6", "esp32s3", "esp32p4"],
            "usb-vid",
            Some("USB VID 0x303A".to_string()),
        );
    }

    ChipProbeResult::not_found(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flash_mid_only_ranks_shared_beken_candidates() {
        // JEDEC replies captured from T3 and T5AI sharing 0x72360101.
        for (mid, expected, hint) in [
            ([0xc8, 0x65, 0x16], ["t3", "t5ai"], Some(4)),
            ([0xc8, 0x65, 0x17], ["t5ai", "t3"], Some(8)),
            ([0xc8, 0x40, 0x18], ["t5ai", "t3"], None),
            ([0xff, 0xff, 0x16], ["t5ai", "t3"], None),
        ] {
            let mut io = beken_transport::mock::MockIo::new();
            // Ignore late LinkCheck responses and replies to other registers.
            io.add_response(vec![4, 14, 5, 1, 224, 252, 1, 0]);
            io.add_response(vec![4, 14, 12, 1, 224, 252, 3, 0, 0, 1, 68, 0, 0, 49, 114]);
            io.add_response(vec![4, 14, 12, 1, 224, 252, 3, 4, 0, 1, 68, 1, 1, 54, 114]);
            let mut response = vec![4, 14, 255, 1, 224, 252, 244, 6, 0, 14, 0, 0];
            response.extend(mid);
            io.add_response(response);
            let cancel = AtomicBool::new(false);
            let mut transport =
                beken_transport::Transport::new(io, "mock", 115_200, &cancel, &|_| {});
            let result =
                finish_beken_probe(&mut transport, Instant::now() + Duration::from_secs(1));
            assert_eq!(result.status, ChipProbeStatus::Narrowed);
            assert!(result.chip_id.is_none());
            assert_eq!(result.candidates, expected);
            let json = serde_json::to_value(&result).expect("serialize probe");
            assert_eq!(json.get("flashHintMib").and_then(|v| v.as_u64()), hint);
            assert_eq!(
                transport.io.sent[1],
                frame::encode_extended(
                    command::CMD_FLASH_GET_MID,
                    &command::build::flash_get_mid_ext(0x9f)
                )
            );
        }
    }

    #[test]
    fn linked_beken_always_exits_rom_even_on_expiry() {
        for expired in [false, true] {
            let mut io = beken_transport::mock::MockIo::new();
            io.add_response(vec![
                0x04, 0x0e, 0x0c, 0x01, 0xe0, 0xfc, 0x03, 0x04, 0x00, 0x01, 0x44, 0x01, 0x01, 0x36,
                0x72,
            ]);
            let cancel = AtomicBool::new(false);
            let mut transport =
                beken_transport::Transport::new(io, "mock", 115_200, &cancel, &|_| {});
            let deadline = if expired {
                Instant::now()
            } else {
                Instant::now() + Duration::from_secs(1)
            };
            let result = finish_beken_probe(&mut transport, deadline);
            if !expired {
                assert_eq!(result.candidates, ["t5ai", "t3"]);
            }
            let sent = &transport.io.sent;
            assert_eq!(sent.len(), if expired { 3 } else { 5 });
            assert_eq!(result.flash_hint_mib, None);
            assert_eq!(
                sent[sent.len() - 3..],
                vec![vec![0x01, 0xe0, 0xfc, 0x02, 0x0e, 0xa5]; 3]
            );
        }
    }

    #[test]
    fn expired_probe_never_starts_uart_or_usb_detection() {
        for port in [None, Some("COM4")] {
            let result = probe_until(port, Instant::now());
            assert_eq!(result.status, ChipProbeStatus::NotFound);
            assert_eq!(result.detail.as_deref(), Some("chip probe timed out"));
        }
    }

    #[test]
    fn recorded_t5ai_id_is_not_unique_to_t3() {
        let trace = include_str!("plugins/beken/t5ai-write-16k.trace");
        let response = trace
            .lines()
            .find_map(|line| line.strip_prefix("R 0e0c01e0fc0304000144"))
            .expect("ReadReg response");
        let id = u32::from_str_radix(response, 16)
            .expect("register bytes")
            .swap_bytes();
        assert_eq!(id, 0x7236_0101);
        let result = classify_beken_chip_id(id);
        assert_eq!(result.status, ChipProbeStatus::Narrowed);
        assert!(result.candidates.iter().any(|id| id == "t5ai"));
    }

    #[test]
    fn maps_supported_esp_chips() {
        assert_eq!(map_esp_chip(Chip::Esp32), Some("esp32"));
        assert_eq!(map_esp_chip(Chip::Esp32c3), Some("esp32c3"));
        assert_eq!(map_esp_chip(Chip::Esp32c6), Some("esp32c6"));
        assert_eq!(map_esp_chip(Chip::Esp32p4), Some("esp32p4"));
        assert_eq!(map_esp_chip(Chip::Esp32s3), Some("esp32s3"));
    }

    #[test]
    fn classifies_beken_chip_ids_and_narrows_shared_silicon() {
        for id in [0x0072_5800, 0x7236_0001, 0x0000_7238] {
            assert_eq!(classify_beken_chip_id(id).status, ChipProbeStatus::Narrowed);
        }
        let bk = classify_beken_chip_id(0x7231_0000);
        assert_eq!(bk.status, ChipProbeStatus::Narrowed);
        assert_eq!(bk.candidates, vec!["bk7231n", "t2"]);

        let unknown = classify_beken_chip_id(0x1234_5678);
        assert_eq!(unknown.status, ChipProbeStatus::Narrowed);
        assert!(unknown.candidates.contains(&"t5ai".to_string()));
    }

    #[test]
    fn jieli_requires_an_unambiguous_model() {
        for label in [
            "",
            "JIELI (Application Mode - UDISK)",
            "UBOOT",
            "Device 83",
            "WL82 AC792N",
        ] {
            let result = classify_jieli(label.into());
            assert_eq!(result.status, ChipProbeStatus::Narrowed);
            assert_eq!(result.candidates, ["jieli-wl82", "jieli-wl83"]);
            assert!(result.chip_id.is_none());
        }
        assert_eq!(
            classify_jieli("JIELI AC791N".into()).chip_id.as_deref(),
            Some("jieli-wl82")
        );
        assert_eq!(
            classify_jieli("jl wl83".into()).chip_id.as_deref(),
            Some("jieli-wl83")
        );
    }

    #[test]
    fn missing_port_returns_not_found_without_panicking() {
        let res = probe_chip(Some("/dev/tyutool_nonexistent_probe_port_000"));
        assert!(matches!(res.status, ChipProbeStatus::NotFound));
    }
}
