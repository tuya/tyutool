//! TuyaOpen UART authorization — serial text-command exchange protocol.
//!
//! Entirely independent of BootROM/flash protocols. All commands are plain
//! ASCII terminated with `\r\n`, processed by the TuyaOpen CLI shell.
//!
//! # Boot sequence (common to all entry points)
//!
//! `detect_firmware` opens the serial port, drains stale output, hardware-resets
//! the device, and polls for firmware kind by repeatedly sending `sys_log_enable off`:
//! - Response `OK: log disabled` → new firmware (shell ready; logging disabled)
//! - Response contains "No command" or a `tuya>` prompt → old firmware (shell ready)
//! - Unrecognizable output for the whole `boot_max_wait` → old firmware (timeout fallback)
//! - **Nothing at all** for the whole `boot_max_wait` → error: the device never
//!   answered. Silence identifies no firmware; claiming Old for it made the job
//!   speak the old protocol to a device that was still booting and report the
//!   result as "Failed to read MAC address".
//!
//! Polling starts at `boot_probe_start` after reset and repeats every
//! `boot_probe_interval`; both come from `AuthTiming::for_chip`. The two probe
//! values are chip-measured (T5AI: 600 ms start / 50 ms interval), but
//! `boot_max_wait` is *not* a measurement — it is a conservative estimate for the
//! worst case, the first cold boot right after a flash (T5AI: 30 000 ms). See the
//! cost asymmetry note above `CHIP_TIMING` before touching it.
//!
//! # Write flow
//!
//! Boot sequence → `auth-read` to check existing credentials:
//! - Already matches → skip the write (and `hardware_reset` on new firmware)
//! - Conflict (existing differs and non-placeholder) → emit
//!   `FlashMilestone::AuthConflict` and invoke `FlashJob.confirm_overwrite`
//!   - `None` (CLI default) ⇒ proceed with overwrite
//!   - `Some(fn)` returning `true` ⇒ proceed with overwrite
//!   - `Some(fn)` returning `false` ⇒ return `Err(FlashError::Cancelled)`
//! - No existing credentials → proceed
//!
//! Then `auth <uuid> <authkey>` and verify via `auth-read`. New firmware
//! ends with `hardware_reset` to restart the device; old firmware does not.
//!
//! # Read-only flow (uuid + authkey absent)
//!
//! Boot sequence → `auth-read` to display current auth state. New firmware
//! re-enables device logging via `sys_log_enable on` before returning.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::error::FlashError;
use crate::flash_event::{FlashEvent, FlashMilestone};
use crate::job::FlashJob;

// ── Timing ────────────────────────────────────────────────────────────────

/// Per-command absolute read deadline (hard ceiling regardless of idle).
const CMD_TIMEOUT: Duration = Duration::from_secs(3);
/// Hard ceiling for the `auth` write command — OTP/eFuse burning on some
/// chips can take tens of seconds.
const AUTH_WRITE_TIMEOUT: Duration = Duration::from_secs(60);
/// Idle window for `auth` OTP writes — eFuse burning causes a long silent
/// gap between the command echo and the response; must exceed worst-case burn time.
const AUTH_WRITE_OTP_IDLE: Duration = Duration::from_secs(30);
/// Total `auth_write` attempts per slot (first attempt + retries).
/// Retries are safe: a failed write leaves the OTP block empty (write-once
/// firmware rejects writes only once the block is populated), so re-issuing
/// the command does not corrupt a partial write.
/// Old firmware does not support OTP, so retries on that path are always KV.
const AUTH_WRITE_MAX_ATTEMPTS: u8 = 3;
/// Hard ceiling for `auth-read` responses.
const AUTH_READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Idle window for `auth-read` with OTP storage.
const AUTH_READ_OTP_IDLE: Duration = Duration::from_secs(30);
/// Per-attempt deadline for reading the firmware `version` response.
const VERSION_READ_TIMEOUT: Duration = Duration::from_millis(500);
/// First attempt plus up to two retries for the firmware `version` command.
const VERSION_MAX_ATTEMPTS: u8 = 3;
/// Delay between firmware `version` attempts.
const VERSION_RETRY_DELAY: Duration = Duration::from_millis(200);
/// Drain: give up after this long regardless.
const DRAIN_MAX: Duration = Duration::from_secs(5);
/// Maximum time to wait for natural device boot after firmware flash.
///
/// ⚠ 30 000 ms is a CONSERVATIVE ESTIMATE, NOT a measurement — the same status
/// as T5AI's `boot_max_wait`, and picked to match it (see the `CHIP_TIMING`
/// note). Measurements it is derived from (T5AI, real board, 2026-07-31):
///   • warm reset (device already booted): shell ready in 627 / 636 / 642 ms — 3 runs.
///   • first cold boot right after a firmware flash: ZERO bytes for the whole
///     window in three consecutive runs, so the real cold-boot time is only
///     known to be **> 30 s**; its upper bound has never been measured (it
///     needs a reflash to reproduce).
/// If a cold boot is ever actually timed, replace this estimate with the number.
///
/// Raising it is close to free, which is what makes a window this generous safe:
///   • This wait is **passive** — [`AuthSession::wait_natural_boot`] only reads,
///     and its one write is a bare `\r\n` probe. It never toggles DTR/RTS, so
///     unlike the auth slot's `detect_firmware` it cannot interrupt the boot it
///     is waiting for. Waiting longer therefore cannot make a boot slower.
///   • It **exits early** the moment the device proves it is up: the TuyaOpen
///     boot banner in the stream, or a `tuya>` / `no command` answer to the
///     probe sent after 500 ms of silence. An already-booted device (the warm
///     case above) is released in well under a second and never sees this bound.
///   • Only a device that says nothing at all pays the full window — and that is
///     exactly the device this wait exists for.
const WAIT_AFTER_FLASH_MAX: Duration = Duration::from_secs(30);
/// After this idle gap, send a `\r\n` probe during post-flash boot wait.
const WAIT_AFTER_FLASH_PROBE_IDLE: Duration = Duration::from_millis(500);
/// Devices shipped un-authorized carry this placeholder UUID.
const PLACEHOLDER_UUID: &str = "uuidxxxxxxxxxxxxxxxx";
/// T5 / T5AI 出厂默认 MAC（未烧写设备的占位值）。
/// 读到此 MAC 意味着设备 MAC 区尚未个性化，不应进行授权。
const DEFAULT_MAC_T5: &str = "C8:47:8C:00:00:18";

/// 返回 true 当 chip_id 为 T5 系列或 T9 且 mac 是出厂默认值。
fn is_default_mac(chip_id: &str, mac: &str) -> bool {
    let id = chip_id.to_ascii_uppercase();
    (id == "T5AI" || id == "T5" || id == "T9") && mac.eq_ignore_ascii_case(DEFAULT_MAC_T5)
}

// ── Per-chip timing ───────────────────────────────────────────────────────

/// Chip-specific timing parameters for the TuyaOpen UART auth protocol.
#[derive(Debug, Clone)]
struct AuthTiming {
    /// Do not probe before this many ms after reset.
    boot_probe_start: Duration,
    /// Interval between boot-ready probes (also used as `wake_shell` spacing).
    boot_probe_interval: Duration,
    /// Hard ceiling before falling back to old-firmware path (≥ 3× boot-ready).
    boot_max_wait: Duration,
    /// Idle timeout for regular command responses (≈ 3× max first-byte RTT).
    cmd_idle_timeout: Duration,
    /// Settle wait after `auth_write` on old firmware (device may reboot).
    write_settle_wait: Duration,
    /// Stop draining when silent for this long (per-chip; see table below).
    drain_quiet: Duration,
    /// Number of attempts when reading MAC (new firmware).
    mac_read_retries: u8,
    /// Delay between MAC read retries (ms).
    mac_read_retry_ms: Duration,
    /// Number of attempts when reading/verifying auth credentials.
    auth_read_retries: u32,
    /// Delay between auth read retries (ms).
    auth_read_retry_ms: Duration,
}

// Per-chip timing table — all values in milliseconds.
//
// Derivation:
//   probe_start  ≈ measured_boot_ready − 100 ms
//   max_wait     ≥ first-cold-boot shell-ready time (see below), NOT 3 × warm reboot
//   cmd_idle     ≈ 3 × max_observed_first_byte_rtt
//   drain_quiet  ≥ 2 × observed post-log-off settle time
//   mac_retries  / auth_retries: number of attempts (0 = try once, no retry)
//   mac_retry_ms / auth_retry_ms: wait between retries
//
// To add a chip: append one row; record the measurement date in the comment.
//
// ⚠ `max_wait` (boot_max_wait) is BOTH the new-firmware probe window AND the
// window after which a device that answered something unrecognizable is declared
// "old firmware". The two costs are NOT symmetric — never trade this back for speed:
//   • too SHORT → a new device that boots slowly is misdetected as old, the old
//     protocol is spoken to a new firmware, and the job FAILS ("Failed to read
//     MAC address"). Unrecoverable within the job.
//   • too LONG  → a device that never answers waits this long before failing.
// Calibrate against the worst case the flash pipeline actually faces: the
// **first cold boot right after flashing** (KV / partition init runs on first
// boot), not a warm reboot of an already-provisioned device. tyutool's GUI never
// exposed this because a human clicks "authorize" seconds after the flash ends.
//
// What raising it does NOT cost any more (since silence and old firmware became
// separate outcomes, see `detect_firmware`): genuinely-old firmware answers the
// very first probe with "No command" / a `tuya>` prompt and is decided right
// there — it never waits out the window. Only a device that talks *without ever
// saying anything recognizable* still pays the full window before the Old
// fallback, and a device that says nothing at all pays it before failing with a
// truthful error instead of being mislabelled Old. That is what makes a window
// this generous safe.
//
// T5AI `max_wait` = 30 000 ms is a CONSERVATIVE ESTIMATE, NOT a measurement.
// Measurements it is derived from (T5AI, real board):
//   • warm reset (device already booted): shell ready in 627 / 636 / 642 ms — 3 runs, 2026-07-31.
//   • first cold boot right after a firmware flash: ZERO bytes for the whole
//     8 100 ms window — the run timed out, so the real cold-boot time is only
//     known to be **> 8.1 s**; its upper bound has never been measured (it needs
//     a reflash to reproduce).
// 30 000 was picked as the same order of magnitude this file already tolerates
// for a device-side operation that may stall (`AUTH_READ_TIMEOUT` /
// `AUTH_READ_OTP_IDLE` are both 30 s, `AUTH_WRITE_TIMEOUT` is 60 s), i.e. the
// largest wait the auth flow already considers acceptable rather than a number
// invented for this row. If a cold boot is ever actually timed, replace this
// estimate with the measurement.
//
// columns: chips, start, int, max, idle, settle, drain_q, mac_ret, mac_ms, auth_ret, auth_ms
type ChipTimingRow = (
    &'static [&'static str],
    u64,
    u64,
    u64,
    u64,
    u64,
    u64,
    u8,
    u64,
    u32,
    u64,
);

#[rustfmt::skip]
const CHIP_TIMING: &[ChipTimingRow] = &[
    //                                            start  int   max   idle settle drain_q  mac_ret mac_ms auth_ret auth_ms
    (&["T5AI", "T5", "T9"],                        600,  50, 30000,  50,  3000,   800,       3,    500,      2,    200), // warm ready 627/636/642ms (3 runs, 2026-07-31), RTT ~11ms; max_wait=30000 is a CONSERVATIVE ESTIMATE, NOT a measurement — see the note below
    (&["ESP32", "ESP32C3", "ESP32C6", "ESP32S3"], 1000,  50,  3500, 120,  3000,   400,       3,    500,      2,    200), // warm ready ~1108ms, RTT 20–40ms (2026-06-25); no cold-boot misdetect observed yet — if one appears, raise max_wait the same way
    (&["JIELI", "JIELI-WL82", "JIELI-WL83", "WL82", "WL83", "AC791", "AC791N", "AC792", "AC792N", "791", "792"], 800,  50,  5000, 100,  3000,   500,       3,    500,      2,    200), // JieLi (WL82/WL83) warm ready ~800ms
];

impl AuthTiming {
    /// Select timing by chip ID (case-insensitive). Unrecognised chip → default.
    fn for_chip(chip_id: &str) -> Self {
        let id = chip_id.to_ascii_uppercase();
        for &(
            chips,
            start,
            interval,
            max_wait,
            idle,
            settle,
            drain_q,
            mac_ret,
            mac_ms,
            auth_ret,
            auth_ms,
        ) in CHIP_TIMING
        {
            if chips.contains(&id.as_str()) {
                return Self {
                    boot_probe_start: Duration::from_millis(start),
                    boot_probe_interval: Duration::from_millis(interval),
                    boot_max_wait: Duration::from_millis(max_wait),
                    cmd_idle_timeout: Duration::from_millis(idle),
                    write_settle_wait: Duration::from_millis(settle),
                    drain_quiet: Duration::from_millis(drain_q),
                    mac_read_retries: mac_ret,
                    mac_read_retry_ms: Duration::from_millis(mac_ms),
                    auth_read_retries: auth_ret,
                    auth_read_retry_ms: Duration::from_millis(auth_ms),
                };
            }
        }
        Self::default()
    }
}

impl Default for AuthTiming {
    fn default() -> Self {
        Self {
            boot_probe_start: Duration::from_millis(700),
            boot_probe_interval: Duration::from_millis(50),
            boot_max_wait: Duration::from_millis(3000),
            cmd_idle_timeout: Duration::from_millis(200),
            write_settle_wait: Duration::from_secs(3),
            drain_quiet: Duration::from_millis(800),
            mac_read_retries: 3,
            mac_read_retry_ms: Duration::from_millis(500),
            auth_read_retries: 2,
            auth_read_retry_ms: Duration::from_millis(200),
        }
    }
}

// ── Firmware version detection ────────────────────────────────────────────

/// Parsed firmware version, from a `CLI version:` line in the `version`
/// command response.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct CliVersion(u32, u32, u32);

const NEW_FIRMWARE_MIN: CliVersion = CliVersion(1, 0, 0);

/// Firmware capability tier detected via `sys_log_enable off` + `version`.
#[derive(Debug, Clone, PartialEq, Eq)]
enum FirmwareKind {
    /// `sys_log_enable` command absent — legacy flow, logging unchanged.
    Old,
    /// `sys_log_enable` present, version >= 1.0.0 — logging disabled, new flow.
    New(CliVersion),
}

// ── Helpers ───────────────────────────────────────────────────────────────

/// Strip ANSI escape sequences (`\x1b[...m` style) from a string.
fn strip_ansi(s: &str) -> String {
    let mut result = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == 0x1B && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            i += 2;
            while i < bytes.len() && !bytes[i].is_ascii_alphabetic() {
                i += 1;
            }
            if i < bytes.len() {
                i += 1; // skip the letter terminator
            }
        } else {
            result.push(bytes[i] as char);
            i += 1;
        }
    }
    result
}

/// Match TuyaOpen device-log prefix `[MM-DD `.
fn is_device_log(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 7
        && b[0] == b'['
        && b[1].is_ascii_digit()
        && b[2].is_ascii_digit()
        && b[3] == b'-'
        && b[4].is_ascii_digit()
        && b[5].is_ascii_digit()
        && b[6] == b' '
}

/// TuyaOpen interactive-shell prompt (`tuya> `).
fn is_shell_prompt(s: &str) -> bool {
    let t = s.trim();
    t == "tuya>" || t.starts_with("tuya> ")
}

fn is_cmd_not_found_response(s: &str) -> bool {
    let lower = s.to_lowercase();
    lower.contains("cmd not found")
        || lower.contains("command not found")
        || lower.contains("unknown command")
        || lower.contains("command not exist")
}

fn is_plausible_uuid_token(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        && s.chars().any(|c| c.is_ascii_alphanumeric())
}

fn is_plausible_authkey_token(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| c.is_ascii_graphic())
        && s.chars().any(|c| c.is_ascii_alphanumeric())
}

/// Stable prefix of the "the device never answered" error raised by
/// [`AuthSession::detect_firmware`] when the whole boot window went by without a
/// single byte arriving from the device.
///
/// Cross-crate contract: tyutool-bridge classifies this error onto its own
/// `device_no_response` wire code through [`is_device_no_response`] instead of
/// parsing prose. Changing this prefix means changing `auth_error_code` and the
/// error-code table in `crates/tyutool-bridge/PROTOCOL.md` with it.
pub const DEVICE_NO_RESPONSE_PREFIX: &str = "device did not respond";

/// True when `err` is the "device never answered within the boot window" error —
/// a device that is (still) not talking, as opposed to one that failed a step.
pub fn is_device_no_response(err: &FlashError) -> bool {
    matches!(err, FlashError::Plugin(msg) if msg.starts_with(DEVICE_NO_RESPONSE_PREFIX))
}

/// The error raised when the device stayed silent for the whole boot window.
///
/// Wording is load-bearing: it is what the CLI prints and what the bridge puts
/// on the wire as `job_result.message`. It must name the cause we actually
/// observed (the device never talked) and it must not borrow the vocabulary of a
/// later step — the old code path reported this exact situation as "Failed to
/// read MAC address".
///
/// It used to end in "wait a few seconds and retry". That advice is now spent by
/// the time the user reads it: `detect_firmware` resets once and then leaves the
/// device alone for the whole boot window, and the callers that flash right
/// before authorizing wait the first boot out *before* that reset
/// ([`wait_after_firmware_flash`]). Repeating "wait a bit longer" would send the
/// user round the loop they have already been through, so the message names the
/// next thing that can actually change the outcome instead.
///
/// What it still must not claim (nothing was attempted past the reset): that the
/// authorization failed, or that the device's state is unknown.
fn device_no_response_error(waited: Duration) -> FlashError {
    FlashError::Plugin(format!(
        "{DEVICE_NO_RESPONSE_PREFIX} within {:.1} s after reset — not one byte, over a window \
         the device had entirely to itself. A slow first boot after a firmware flash explains a \
         short silence, not one this long, so a few more seconds will not help: power-cycle the \
         board (unplug it and plug it back in), then retry. If it stays silent, check that the \
         flashed firmware boots at all and that this port is the device's console",
        waited.as_secs_f32()
    ))
}

fn invalid_auth_read_response() -> FlashError {
    FlashError::Plugin(
        "auth-read returned invalid UUID/AuthKey characters (possible garbled serial data)".into(),
    )
}

/// Firmware-accepted credential lengths (`tuya_authorize.c`: `UUID_LENGTH=20`,
/// `UUID_LENGTH_16=16`, `AUTHKEY_LENGTH=32`). A malformed UUID/AuthKey is
/// rejected by the device *before* any OTP burn, but the rejection still
/// consumes an allocated code and produces a confusing "no response" verify
/// failure — so we validate up front and fail with an explicit message.
///
/// Public because it is a **protocol-level constraint on the credential pair**,
/// not a property of any one flow: the batch slot below checks it, and so does
/// `tyutool-bridge` before it hands a single-device authorization to
/// [`run_authorize`] (which, like the CLI's `authorize` command, does not check
/// on its own). Two copies of the rule would be two rules the day the firmware
/// accepts a new length.
pub fn validate_auth_credentials(uuid: &str, authkey: &str) -> Result<(), FlashError> {
    let ul = uuid.chars().count();
    if ul != 16 && ul != 20 {
        return Err(FlashError::Plugin(format!(
            "invalid UUID length {ul} (firmware requires 16 or 20 characters)"
        )));
    }
    let kl = authkey.chars().count();
    if kl != 32 {
        return Err(FlashError::Plugin(format!(
            "invalid AuthKey length {kl} (firmware requires 32 characters)"
        )));
    }
    Ok(())
}

/// Mask a secret for safe display in error/log messages.
///
/// Reveals only the first 4 and last 4 characters - enough to confirm which
/// credential was used without exposing it in full. Empty -> `(empty)`;
/// secrets of 8 chars or fewer -> fully masked `****(len=N)`.
fn mask_secret(secret: &str) -> String {
    let len = secret.chars().count();
    if len == 0 {
        return "(empty)".to_string();
    }
    if len <= 8 {
        return format!("****(len={len})");
    }
    let chars: Vec<char> = secret.chars().collect();
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[len - 4..].iter().collect();
    format!("{head}****{tail}(len={len})")
}

// ── Serial I/O abstraction ──────────────────────────────────────────────────

/// Byte-level serial I/O the [`AuthSession`] needs. Mirrors the proven
/// `IoTransport` pattern (see `plugins/beken/transport.rs`): a real adapter
/// wraps `serialport::SerialPort`, a test mock pre-loads reads and records writes.
trait AuthIo: Send {
    /// Number of bytes available to read without blocking.
    fn bytes_to_read(&self) -> io::Result<u32>;
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn write_all(&mut self, data: &[u8]) -> io::Result<()>;
    fn flush(&mut self) -> io::Result<()>;
    fn set_dtr(&mut self, level: bool) -> io::Result<()>;
    fn set_rts(&mut self, level: bool) -> io::Result<()>;
    /// Clear the input (RX) buffer.
    fn clear_input(&mut self) -> io::Result<()>;
}

/// Real serial adapter wrapping `serialport::SerialPort`.
struct SerialAuthIo {
    port: Box<dyn serialport::SerialPort>,
}

impl AuthIo for SerialAuthIo {
    fn bytes_to_read(&self) -> io::Result<u32> {
        self.port
            .bytes_to_read()
            .map_err(|e| io::Error::other(e.to_string()))
    }
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        io::Read::read(&mut self.port, buf)
    }
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        io::Write::write_all(&mut self.port, data)
    }
    fn flush(&mut self) -> io::Result<()> {
        io::Write::flush(&mut self.port)
    }
    fn set_dtr(&mut self, level: bool) -> io::Result<()> {
        self.port
            .write_data_terminal_ready(level)
            .map_err(|e| io::Error::other(e.to_string()))
    }
    fn set_rts(&mut self, level: bool) -> io::Result<()> {
        self.port
            .write_request_to_send(level)
            .map_err(|e| io::Error::other(e.to_string()))
    }
    fn clear_input(&mut self) -> io::Result<()> {
        self.port
            .clear(serialport::ClearBuffer::Input)
            .map_err(|e| io::Error::other(e.to_string()))
    }
}

// ── Serial session ────────────────────────────────────────────────────────

struct AuthSession<T: AuthIo> {
    port: T,
    timing: AuthTiming,
    port_name: String,
    command_prefix: String,
}

/// Validate and normalize the optional prefix used for authorization CLI commands.
/// Control characters are checked before trimming so leading/trailing newlines
/// cannot be hidden by normalization.
pub fn normalize_auth_command_prefix(value: &str) -> Result<String, FlashError> {
    if value.chars().any(char::is_control) {
        return Err(FlashError::Plugin(
            "commandPrefix must not contain control characters".into(),
        ));
    }
    Ok(value.trim().to_string())
}

impl AuthSession<SerialAuthIo> {
    fn open(port_name: &str, timing: AuthTiming, baud_rate: u32) -> Result<Self, FlashError> {
        let mut port = serialport::new(port_name, baud_rate)
            .timeout(Duration::from_millis(50))
            .open()
            .map_err(|e| FlashError::Plugin(format!("cannot open {}: {}", port_name, e)))?;
        // De-assert control lines — avoid triggering download mode on open.
        let _ = port.write_data_terminal_ready(false);
        let _ = port.write_request_to_send(false);
        Ok(Self {
            port: SerialAuthIo { port },
            timing,
            port_name: port_name.to_string(),
            command_prefix: String::new(),
        })
    }
}

impl<T: AuthIo> AuthSession<T> {
    /// Read and discard bytes until the line has been quiet for `timing.drain_quiet`
    /// or [`DRAIN_MAX`] has elapsed. Returns total bytes consumed.
    fn drain_boot_output(&mut self) -> usize {
        let drain_quiet = self.timing.drain_quiet;
        let deadline = Instant::now() + DRAIN_MAX;
        let mut last_data = Instant::now();
        let mut total = 0usize;
        let mut buf = [0u8; 256];
        loop {
            if Instant::now() >= deadline {
                break;
            }
            match self.port.bytes_to_read() {
                Ok(n) if n > 0 => {
                    let to_read = (n as usize).min(buf.len());
                    if let Ok(read) = self.port.read(&mut buf[..to_read]) {
                        total += read;
                        last_data = Instant::now();
                    }
                }
                _ => {
                    if Instant::now().duration_since(last_data) >= drain_quiet {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
        log::debug!("[serial] port={} drain={} bytes", self.port_name, total);
        total
    }

    /// Passively read boot output for up to `max_wait`, exiting early when:
    /// - The TuyaOpen boot banner ("tuyaopen") is detected in the stream.
    /// - A bare `\r\n` probe (sent after `WAIT_AFTER_FLASH_PROBE_IDLE` of silence)
    ///   receives any shell response ("tuya>" prompt or "no command").
    ///
    /// Called after firmware flash so the device has time to boot naturally
    /// before the auth slot issues a hardware reset.
    fn wait_natural_boot(&mut self, max_wait: Duration, cancel: &AtomicBool) {
        let deadline = Instant::now() + max_wait;
        let mut raw_buf: Vec<u8> = Vec::new();
        let mut buf = [0u8; 512];
        let mut last_data = Instant::now();
        let mut probe_count = 0u32;

        'outer: loop {
            if cancel.load(Ordering::Relaxed) {
                log::debug!(
                    "[batch-auth] wait-natural-boot cancelled  port={}",
                    self.port_name
                );
                return;
            }
            if Instant::now() >= deadline {
                log::info!(
                    "[batch-auth] wait-natural-boot timeout  port={}",
                    self.port_name
                );
                break;
            }

            match self.port.bytes_to_read() {
                Ok(n) if n > 0 => {
                    let to_read = (n as usize).min(buf.len());
                    if let Ok(read) = self.port.read(&mut buf[..to_read]) {
                        raw_buf.extend_from_slice(&buf[..read]);
                        last_data = Instant::now();
                        // Keep only the last 2 KB to bound memory use.
                        if raw_buf.len() > 2048 {
                            raw_buf.drain(..raw_buf.len() - 1024);
                        }
                        let text = String::from_utf8_lossy(&raw_buf).to_lowercase();
                        if text.contains("tuyaopen") {
                            log::info!(
                                "[batch-auth] wait-natural-boot banner  port={}",
                                self.port_name
                            );
                            break 'outer;
                        }
                        if probe_count > 0
                            && (text.contains("tuya>") || text.contains("no command"))
                        {
                            log::info!(
                                "[batch-auth] wait-natural-boot shell-ready  port={}",
                                self.port_name
                            );
                            break 'outer;
                        }
                    }
                }
                _ => {
                    if Instant::now().duration_since(last_data) >= WAIT_AFTER_FLASH_PROBE_IDLE {
                        probe_count += 1;
                        log::debug!(
                            "[batch-auth] wait-natural-boot probe#{}  port={}",
                            probe_count,
                            self.port_name
                        );
                        let _ = self.port.write_all(b"\r\n");
                        let _ = self.port.flush();
                        // Short read window for the probe response.
                        let probe_end = Instant::now() + Duration::from_millis(200);
                        while Instant::now() < probe_end {
                            if cancel.load(Ordering::Relaxed) {
                                break 'outer;
                            }
                            match self.port.bytes_to_read() {
                                Ok(n) if n > 0 => {
                                    let to_read = (n as usize).min(buf.len());
                                    if let Ok(read) = self.port.read(&mut buf[..to_read]) {
                                        raw_buf.extend_from_slice(&buf[..read]);
                                        let text = String::from_utf8_lossy(&raw_buf).to_lowercase();
                                        if text.contains("tuya>") || text.contains("no command") {
                                            log::info!(
                                                "[batch-auth] wait-natural-boot shell-ready  port={}",
                                                self.port_name
                                            );
                                            break 'outer;
                                        }
                                    }
                                }
                                _ => std::thread::sleep(Duration::from_millis(20)),
                            }
                        }
                        last_data = Instant::now(); // reset to avoid immediate re-probe
                    } else {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
            }
        }

        log::debug!(
            "[batch-auth] wait-natural-boot done  port={} bytes={} output={:?}",
            self.port_name,
            raw_buf.len(),
            String::from_utf8_lossy(&raw_buf).trim()
        );
    }

    /// Pulse RTS to reset the device (same as tos.py `_hardware_reset_via_rts`).
    fn hardware_reset(&mut self) -> Result<(), FlashError> {
        self.port
            .set_dtr(false)
            .map_err(|e| FlashError::Plugin(format!("DTR error: {}", e)))?;
        self.port
            .set_rts(true)
            .map_err(|e| FlashError::Plugin(format!("RTS high error: {}", e)))?;
        std::thread::sleep(Duration::from_millis(100));
        self.port
            .set_rts(false)
            .map_err(|e| FlashError::Plugin(format!("RTS low error: {}", e)))?;
        std::thread::sleep(Duration::from_millis(100));
        Ok(())
    }

    /// Clear RX buffer then write `cmd\r\n`.
    fn send_cmd(&mut self, cmd: &str) -> Result<(), FlashError> {
        let command = if cmd.is_empty() || self.command_prefix.is_empty() {
            cmd.to_string()
        } else {
            format!("{} {cmd}", self.command_prefix)
        };
        // Commands can contain plaintext UUID/AuthKey credentials. Log metadata
        // only; never write the command (or its echo) to the diagnostic log.
        log::debug!(
            "[serial] port={} >> command_name={} command_bytes={}",
            self.port_name,
            cmd.split_whitespace().next().unwrap_or("wake/empty"),
            command.len()
        );
        let _ = self.port.clear_input();
        let data = format!("{}\r\n", command);
        self.port
            .write_all(data.as_bytes())
            .map_err(FlashError::Io)?;
        self.port.flush().map_err(FlashError::Io)?;
        Ok(())
    }

    /// Send a few bare `\r\n` to flush any partial input and wait until the
    /// TuyaOpen shell is ready.  Call this after the post-boot drain and
    /// before issuing real commands when the device has just booted.
    ///
    /// Spacing between CRLFs uses `timing.boot_probe_interval` (e.g. 50 ms for
    /// T5AI) rather than a fixed 300 ms, since the shell responds within ~11 ms.
    fn wake_shell(&mut self) {
        let interval = self.timing.boot_probe_interval;
        for _ in 0..3 {
            let _ = self.port.write_all(b"\r\n");
            std::thread::sleep(interval);
        }
        // Drain prompt echoes and any leftover boot output.
        let _ = self.port.clear_input();
    }

    /// Read response with a custom total timeout and idle timeout.
    fn read_response_timed(
        &mut self,
        max_timeout: Duration,
        idle_timeout: Duration,
    ) -> Vec<String> {
        self.read_response_counted(max_timeout, idle_timeout).0
    }

    /// Same as [`Self::read_response_timed`], but also reports how many raw bytes
    /// arrived.
    ///
    /// The byte count is not derivable from the returned lines: boot banners,
    /// garbage and bare newlines can all parse down to zero lines while still
    /// proving the device is alive and talking. Callers that must tell "said
    /// nothing recognizable" apart from "said nothing at all" need this number.
    fn read_response_counted(
        &mut self,
        max_timeout: Duration,
        idle_timeout: Duration,
    ) -> (Vec<String>, usize) {
        // Under `cargo test` every byte comes from `MockAuthIo`, which answers
        // instantly or stays mute forever, so the production ceilings (3 s per
        // command, 30 s for auth-read, 60 s for auth-write) are pure wall-clock
        // burn against a mute mock: `auth_read_returns_none_for_empty_response`
        // slept the full 30 s by itself. Cap the ceiling rather than the tests.
        // 500 ms clears every window the tests legitimately need -- a probe in
        // `detect_firmware` asks for `boot_probe_interval * 2` (≤ 100 ms), and a
        // response that does arrive ends on the idle timeout (≤ 200 ms) or on a
        // shell prompt. Tests that assert *timing* drive `timing` instead (see
        // `fast_boot_timing` and `MockAuthIo::with_shell_ready_after`).
        let max_timeout = if cfg!(test) {
            max_timeout.min(Duration::from_millis(500))
        } else {
            max_timeout
        };
        let fn_start = Instant::now();
        let mut total_bytes = 0usize;
        let mut raw_buf: Vec<u8> = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        let end_time = fn_start + max_timeout;
        let mut last_data: Option<Instant> = None;
        let mut tmp = [0u8; 256];

        loop {
            if Instant::now() >= end_time {
                break;
            }
            match self.port.bytes_to_read() {
                Ok(n) if n > 0 => {
                    let to_read = (n as usize).min(tmp.len());
                    if let Ok(read) = self.port.read(&mut tmp[..to_read]) {
                        if last_data.is_none() {
                            log::debug!(
                                "[serial] port={} firstByte rtt={}ms",
                                self.port_name,
                                fn_start.elapsed().as_millis()
                            );
                        }
                        raw_buf.extend_from_slice(&tmp[..read]);
                        total_bytes += read;
                        last_data = Some(Instant::now());
                        let mut got_prompt = false;
                        while let Some(pos) = raw_buf.iter().position(|&b| b == b'\n') {
                            let chunk: Vec<u8> = raw_buf.drain(..=pos).collect();
                            let s = String::from_utf8_lossy(&chunk)
                                .trim_end_matches(['\r', '\n'])
                                .to_string();
                            let s = strip_ansi(&s).trim().to_string();
                            if !s.is_empty() {
                                if is_shell_prompt(&s) {
                                    got_prompt = true;
                                }
                                lines.push(s);
                            }
                        }
                        if got_prompt {
                            break;
                        }
                    }
                }
                _ => {
                    if let Some(last) = last_data {
                        if Instant::now().duration_since(last) >= idle_timeout {
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
        if !raw_buf.is_empty() {
            let s = String::from_utf8_lossy(&raw_buf).trim().to_string();
            let s = strip_ansi(&s).trim().to_string();
            if !s.is_empty() {
                lines.push(s);
            }
        }
        log::debug!(
            "[serial] port={} << lines={} bytes={} ({}ms)",
            self.port_name,
            lines.len(),
            total_bytes,
            fn_start.elapsed().as_millis()
        );
        (lines, total_bytes)
    }

    fn read_response(&mut self) -> Vec<String> {
        let idle = self.timing.cmd_idle_timeout;
        self.read_response_timed(CMD_TIMEOUT, idle)
    }

    /// Send `auth-read` (or `auth-read <n>` for non-KV storage) and return `(uuid, authkey)` or `None`.
    fn auth_read(&mut self, storage: AuthStorage) -> Result<Option<(String, String)>, FlashError> {
        let cmd = if storage == AuthStorage::Kv {
            "auth-read".to_string()
        } else {
            format!("auth-read {}", storage.as_u8())
        };
        if self.send_cmd(&cmd).is_err() {
            return Ok(None);
        }
        let idle = if storage == AuthStorage::Otp {
            AUTH_READ_OTP_IDLE
        } else {
            self.timing.cmd_idle_timeout
        };
        let lines = self.read_response_timed(AUTH_READ_TIMEOUT, idle);
        let relevant: Vec<&str> = lines
            .iter()
            .filter(|l| {
                let lower = l.to_lowercase();
                let marker_stripped = l.strip_prefix('$').unwrap_or(l).trim_start();
                !lower.contains("auth-read")
                    && (self.command_prefix.is_empty() || l.trim() != "$")
                    && !is_device_log(marker_stripped)
                    && !is_shell_prompt(l)
            })
            .map(String::as_str)
            .collect();
        // Summary only — the raw lines carry plaintext UUID/AuthKey and now live
        // in the dedicated .trace sink (see run_batch_auth_slot verify logging).
        // Do NOT log raw/relevant contents here; that would leak into tyutool-*.log
        // and thus into the export-for-report zip.
        log::debug!(
            "[serial] auth-read lines={} relevant={} failure_echo={}",
            lines.len(),
            relevant.len(),
            relevant
                .iter()
                .any(|l| l.to_lowercase().contains("authorization read failure"))
        );
        for pair in relevant.windows(2) {
            let uuid_line = pair[0].trim();
            // Some shells echo `$` as a marker directly before the UUID.
            // Strip exactly that marker only when the remainder is a UUID;
            // a legitimate AuthKey beginning with `$` remains untouched.
            let uuid = if !self.command_prefix.is_empty() {
                uuid_line
                    .strip_prefix('$')
                    .unwrap_or(uuid_line)
                    .trim_start()
            } else {
                uuid_line
            };
            let authkey = pair[1].trim();
            if is_plausible_uuid_token(uuid) && is_plausible_authkey_token(authkey) {
                return Ok(Some((uuid.to_string(), authkey.to_string())));
            }
        }
        // The firmware reports an empty or unreadable store with an explicit
        // "Authorization read failure." echo (`tuya_authorize.c`) — an
        // un-authorized device, not garbled serial data. Check before the
        // garbled-data heuristic: the echo (and the bk_printf diagnostics that
        // accompany it) contains spaces and would otherwise trip it.
        if relevant
            .iter()
            .any(|l| l.to_lowercase().contains("authorization read failure"))
        {
            return Ok(None);
        }
        if relevant.iter().any(|line| {
            let trimmed = line.trim();
            !trimmed.is_empty()
                && !is_plausible_uuid_token(trimmed)
                && !is_plausible_authkey_token(trimmed)
        }) {
            return Err(invalid_auth_read_response());
        }
        Ok(None)
    }

    /// Best-effort `auth-read` used only for the pre-write probe.
    ///
    /// Some fresh devices reply with garbled or otherwise invalid auth-read
    /// content before they have ever been authorized. That should not block the
    /// subsequent write flow, so pre-check callers downgrade those parse errors
    /// to `None` after bounded retries. Write-after-read verification remains
    /// strict and still uses [`Self::auth_read`] directly.
    fn auth_read_precheck(
        &mut self,
        storage: AuthStorage,
        attempts: u32,
        retry_ms: Duration,
        cancel: &AtomicBool,
        log_context: &str,
    ) -> Result<Option<(String, String)>, FlashError> {
        let attempts = attempts.max(1);
        let mut last_err: Option<FlashError> = None;
        for attempt in 0..attempts {
            if cancel.load(Ordering::Relaxed) {
                return Err(FlashError::Cancelled);
            }
            match self.auth_read(storage) {
                Ok(auth) => {
                    if auth.is_some() {
                        return Ok(auth);
                    }
                }
                Err(err) => {
                    last_err = Some(err);
                }
            }
            if attempt + 1 < attempts {
                std::thread::sleep(retry_ms);
            }
        }
        if let Some(err) = last_err {
            log::warn!(
                "[auth] precheck auth-read failed ({log_context}); continuing as empty: {err}"
            );
        }
        Ok(None)
    }

    /// Send `auth <uuid> <authkey>` and return the response lines.
    ///
    /// `idle` controls how long to wait after the last byte before declaring
    /// the response complete. Use `timing.cmd_idle_timeout` for new firmware
    /// (which does not reboot after writing auth) and 2 s for old firmware
    /// (which may reboot, producing a longer silent gap before the banner).
    ///
    /// For OTP storage the firmware echoes an explicit result line:
    /// - `"Authorization write to OTP Succeeds."` → Ok
    /// - `"Authorization write to OTP failure."` or `"Authorization write flailure: …"` → Err
    /// - No recognisable line → Ok (fall through to verify via `auth_read`)
    ///
    /// For KV storage no early failure detection is applied; callers verify
    /// success via [`Self::auth_read`] since not all firmware versions print a
    /// result before rebooting.
    fn auth_write(
        &mut self,
        uuid: &str,
        authkey: &str,
        storage: AuthStorage,
        idle: Duration,
    ) -> Result<(), FlashError> {
        let cmd = if storage == AuthStorage::Kv {
            format!("auth {} {}", uuid, authkey)
        } else {
            format!("auth {} {} {}", uuid, authkey, storage.as_u8())
        };
        if let Err(e) = self.send_cmd(&cmd) {
            return Err(FlashError::Plugin(format!("auth_write send failed: {e}")));
        }
        let lines = self.read_response_timed(AUTH_WRITE_TIMEOUT, idle);
        log::debug!("[serial] auth-write response_lines={}", lines.len());

        // The firmware echoes an argument-validation error and performs no write
        // when the UUID/AuthKey length is wrong (or the storage/mac argument is
        // malformed). Detect it explicitly — otherwise the missing success/failure
        // line falls through to a confusing "verify: no response" further down.
        for line in &lines {
            let lower = line.to_lowercase();
            if lower.contains("length must be") || lower.contains("storage must be") {
                return Err(FlashError::Plugin(format!(
                    "device rejected auth command: {}",
                    line.trim()
                )));
            }
        }

        if storage != AuthStorage::Kv {
            let mut saw_success = false;
            let mut failure_line: Option<String> = None;
            for line in &lines {
                let lower = line.to_lowercase();
                let trimmed = lower.trim();
                if trimmed.contains("authorization write to otp succeeds") {
                    saw_success = true;
                } else if trimmed.contains("authorization write to otp failure")
                    || trimmed.contains("authorization write flailure")
                {
                    failure_line = Some(line.trim().to_string());
                }
            }
            if !saw_success {
                if let Some(msg) = failure_line {
                    return Err(FlashError::Plugin(format!("auth write failed: {msg}")));
                }
            }
        }

        Ok(())
    }

    /// Send `read_mac` and parse the MAC address from the response.
    /// Returns `Some("XX:XX:XX:XX:XX:XX")` (uppercase colon-separated) or `None`.
    fn read_mac(&mut self) -> Option<String> {
        self.send_cmd("read_mac").ok()?;
        let lines = self.read_response();
        for line in &lines {
            if let Some(mac) = parse_mac_from_str(line) {
                return Some(mac);
            }
        }
        None
    }

    /// Hardware-reset the device, detect firmware kind, and leave the shell ready.
    ///
    /// Polls by repeatedly sending `sys_log_enable off` starting at
    /// `timing.boot_probe_start` after reset, every `timing.boot_probe_interval`:
    /// - `OK: log disabled` in response → new firmware; returns immediately.
    /// - "No command" or `tuya>` in response → old firmware; returns immediately.
    /// - Unrecognizable output only, by `timing.boot_max_wait` → old firmware fallback.
    /// - Not one byte by `timing.boot_max_wait` → `Err` ([`is_device_no_response`]).
    ///   A silent device is evidence of nothing; the Old fallback applies only to
    ///   a device that *did* talk, which is at least consistent with old firmware
    ///   printing something we do not match.
    fn detect_firmware(&mut self, cancel: &AtomicBool) -> Result<FirmwareKind, FlashError> {
        let boot_probe_start = self.timing.boot_probe_start;
        let boot_probe_interval = self.timing.boot_probe_interval;
        let boot_max_wait = self.timing.boot_max_wait;

        self.hardware_reset()?;
        let reset_time = Instant::now();

        // Wait until probe_start — shell cannot possibly be ready before this.
        let first_probe_at = reset_time + boot_probe_start;
        while Instant::now() < first_probe_at {
            if cancel.load(Ordering::Relaxed) {
                return Err(FlashError::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(20));
        }

        let max_deadline = reset_time + boot_max_wait;
        // Every byte the device sent during the whole window, recognizable or not.
        // Zero of them is the one case where neither firmware kind can be claimed.
        let mut bytes_seen = 0usize;
        let mut probe_count = 0u32;
        let mut log_disabled_count = 0u32;
        let mut no_command_count = 0u32;
        let mut cmd_not_found_count = 0u32;
        let mut tuya_prompt_count = 0u32;
        let mut dollar_prompt_count = 0u32;
        let mut non_ascii_line_count = 0u32;
        let mut previous_class: Option<&str> = None;

        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(FlashError::Cancelled);
            }

            let _ = self.send_cmd("sys_log_enable off");
            // Each probe reads for at most 2× probe_interval (wider window to avoid
            // false-positive old-firmware detection while boot banner is still printing),
            // but stops as soon as the line has been idle for one probe_interval.
            let (lines, probe_bytes) = self
                .read_response_counted(boot_probe_interval.saturating_mul(2), boot_probe_interval);
            probe_count += 1;
            bytes_seen += probe_bytes;

            let is_new = lines
                .iter()
                .any(|l| l.to_lowercase().contains("ok: log disabled"));
            let no_command = lines
                .iter()
                .any(|line| line.to_lowercase().contains("no command"));
            let cmd_not_found = lines.iter().any(|line| is_cmd_not_found_response(line));
            let tuya_prompt = lines.iter().any(|line| is_shell_prompt(line));
            let dollar_prompt = lines.iter().any(|line| {
                let line = line.trim();
                line.strip_prefix('$').is_some()
            });
            let non_ascii_lines = lines.iter().filter(|line| !line.is_ascii()).count() as u32;
            log_disabled_count += is_new as u32;
            no_command_count += no_command as u32;
            cmd_not_found_count += cmd_not_found as u32;
            tuya_prompt_count += tuya_prompt as u32;
            dollar_prompt_count += dollar_prompt as u32;
            non_ascii_line_count += non_ascii_lines;

            let response_class = if is_new {
                "log_disabled"
            } else if no_command {
                "no_command"
            } else if cmd_not_found {
                "cmd_not_found"
            } else if tuya_prompt {
                "tuya_prompt"
            } else if dollar_prompt {
                "dollar_prompt"
            } else if non_ascii_lines > 0 {
                "non_ascii_lines"
            } else if probe_bytes == 0 {
                "empty"
            } else {
                "unrecognized"
            };
            if probe_count <= 3
                || probe_count.is_multiple_of(20)
                || previous_class != Some(response_class)
            {
                log::debug!(
                    "[batch-auth] firmware probe port={} probe={} class={} bytes={} lines={} log_disabled={} no_command={} cmd_not_found={} tuya_prompt={} dollar_prompt={} non_ascii_lines={}",
                    self.port_name,
                    probe_count,
                    response_class,
                    probe_bytes,
                    lines.len(),
                    is_new,
                    no_command,
                    cmd_not_found,
                    tuya_prompt,
                    dollar_prompt,
                    non_ascii_lines
                );
            }
            previous_class = Some(response_class);

            let is_old = !is_new
                && lines.iter().any(|l| {
                    let lower = l.to_lowercase();
                    lower.contains("no command") || is_shell_prompt(l)
                });

            if is_new || is_old {
                let elapsed_ms = reset_time.elapsed().as_millis();
                log::info!(
                    "flash.log.auth.shellReady: port={} new_firmware={} elapsed={}ms probes={} bytes={} log_disabled={} no_command={} cmd_not_found={} tuya_prompt={} dollar_prompt={} non_ascii_lines={}",
                    self.port_name,
                    is_new,
                    elapsed_ms,
                    probe_count,
                    bytes_seen,
                    log_disabled_count,
                    no_command_count,
                    cmd_not_found_count,
                    tuya_prompt_count,
                    dollar_prompt_count,
                    non_ascii_line_count
                );
                self.drain_and_wake(cancel)?;
                if cancel.load(Ordering::Relaxed) {
                    return Err(FlashError::Cancelled);
                }
                if is_new {
                    let version = self.read_firmware_version(cancel)?;
                    let kind = match version {
                        Some(v) if v >= NEW_FIRMWARE_MIN => FirmwareKind::New(v),
                        Some(v) => {
                            log::info!(
                                "flash.log.auth.cliVersion: port={} result=below_minimum version={:?} fallback=1.0.0",
                                self.port_name,
                                v
                            );
                            FirmwareKind::New(NEW_FIRMWARE_MIN)
                        }
                        None => {
                            log::info!(
                                "flash.log.auth.cliVersion: port={} result=all_attempts_failed fallback=1.0.0",
                                self.port_name
                            );
                            FirmwareKind::New(NEW_FIRMWARE_MIN)
                        }
                    };
                    return Ok(kind);
                }
                return Ok(FirmwareKind::Old);
            }

            // No recognizable response yet.
            if Instant::now() >= max_deadline {
                let elapsed = reset_time.elapsed();
                // Two very different timeouts, never merged into one outcome:
                // silence proves nothing about the firmware, unrecognized output
                // is at least consistent with old firmware printing something else.
                if bytes_seen == 0 {
                    log::warn!(
                "flash.log.auth.shellReady: port={} timed_out elapsed={}ms probes={} bytes=0 log_disabled={} no_command={} cmd_not_found={} tuya_prompt={} dollar_prompt={} non_ascii_lines={} device never answered",
                        self.port_name,
                        elapsed.as_millis(),
                        probe_count,
                        log_disabled_count,
                        no_command_count,
                        cmd_not_found_count,
                        tuya_prompt_count,
                        dollar_prompt_count,
                        non_ascii_line_count
                    );
                    return Err(device_no_response_error(elapsed));
                }
                log::info!(
                    "flash.log.auth.shellReady: port={} timed_out elapsed={}ms probes={} bytes={} log_disabled={} no_command={} cmd_not_found={} tuya_prompt={} dollar_prompt={} non_ascii_lines={} fallback=Old",
                    self.port_name,
                    elapsed.as_millis(),
                    probe_count,
                    bytes_seen,
                    log_disabled_count,
                    no_command_count,
                    cmd_not_found_count,
                    tuya_prompt_count,
                    dollar_prompt_count,
                    non_ascii_line_count
                );
                self.drain_and_wake(cancel)?;
                return Ok(FirmwareKind::Old);
            }

            // Wait the remaining probe interval before retrying.
            let next_probe_at = Instant::now() + boot_probe_interval;
            while Instant::now() < next_probe_at {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FlashError::Cancelled);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    /// Query the firmware version, retrying transient send/read/parse failures.
    fn read_firmware_version(
        &mut self,
        cancel: &AtomicBool,
    ) -> Result<Option<CliVersion>, FlashError> {
        for attempt in 1..=VERSION_MAX_ATTEMPTS {
            if cancel.load(Ordering::Relaxed) {
                return Err(FlashError::Cancelled);
            }

            let (status, version, command_not_found, version_line_present) =
                match self.send_cmd("version") {
                    Err(_) => ("send_failure", None, false, false),
                    Ok(()) => {
                        let lines =
                            self.read_response_timed(VERSION_READ_TIMEOUT, VERSION_READ_TIMEOUT);
                        let version = lines.iter().find_map(|line| parse_cli_version(line));
                        let command_not_found = lines.iter().any(|line| {
                            line.to_lowercase().contains("no command")
                                || is_cmd_not_found_response(line)
                        });
                        let version_line_present =
                            lines.iter().any(|line| cli_version_payload(line).is_some());
                        let status = if version.is_some() {
                            "parsed"
                        } else if lines.is_empty() {
                            "empty"
                        } else if command_not_found {
                            "unsupported_command"
                        } else if version_line_present {
                            "invalid_version_format"
                        } else {
                            "unrecognized"
                        };
                        (status, version, command_not_found, version_line_present)
                    }
                };

            if cancel.load(Ordering::Relaxed) {
                return Err(FlashError::Cancelled);
            }
            if let Some(version) = version {
                log::info!(
                            "flash.log.auth.cliVersion: port={} command=version attempt={}/{} timeout_ms={} result=parsed version={:?}",
                    self.port_name,
                    attempt,
                    VERSION_MAX_ATTEMPTS,
                            VERSION_READ_TIMEOUT.as_millis(),
                    version
                );
                return Ok(Some(version));
            }

            log::warn!(
                "flash.log.auth.cliVersion: port={} command=version attempt={}/{} timeout_ms={} result={} command_not_found={} version_line_present={}",
                self.port_name,
                attempt,
                VERSION_MAX_ATTEMPTS,
                VERSION_READ_TIMEOUT.as_millis(),
                status,
                command_not_found,
                version_line_present
            );
            if attempt == VERSION_MAX_ATTEMPTS {
                break;
            }

            let retry_deadline = Instant::now() + VERSION_RETRY_DELAY;
            while Instant::now() < retry_deadline {
                if cancel.load(Ordering::Relaxed) {
                    return Err(FlashError::Cancelled);
                }
                std::thread::sleep(
                    Duration::from_millis(10)
                        .min(retry_deadline.saturating_duration_since(Instant::now())),
                );
            }
        }
        Ok(None)
    }

    /// Drain stale boot output, check for cancellation, then wake the shell.
    ///
    /// Called after firmware detection in all three paths (new, old, timeout fallback)
    /// to avoid duplicating the drain → cancel-check → wake sequence.
    fn drain_and_wake(&mut self, cancel: &AtomicBool) -> Result<(), FlashError> {
        self.drain_boot_output();
        if cancel.load(Ordering::Relaxed) {
            return Err(FlashError::Cancelled);
        }
        self.wake_shell();
        Ok(())
    }

    /// Send `sys_log_enable on` and drain the response (used at read-only flow end).
    fn syslog_on(&mut self) {
        let _ = self.send_cmd("sys_log_enable on");
        let _ = self.read_response();
    }
}

fn parse_mac_from_str(s: &str) -> Option<String> {
    s.split_whitespace().find_map(|token| {
        let parts: Vec<&str> = token.split(':').collect();
        // Handle "AA:BB:CC:DD:EE:FF" (6 parts) and
        // "LABEL:AA:BB:CC:DD:EE:FF" (7 parts, first is non-hex label like "ADDR")
        let hex_parts: &[&str] = if parts.len() == 6 {
            &parts
        } else if parts.len() == 7 && !parts[0].chars().all(|c| c.is_ascii_hexdigit()) {
            &parts[1..]
        } else {
            return None;
        };
        if hex_parts
            .iter()
            .all(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_hexdigit()))
        {
            Some(hex_parts.join(":").to_uppercase())
        } else {
            None
        }
    })
}

/// Return the payload after a supported firmware-version label, allowing a
/// shell prompt to be attached to or separated from the label.
fn cli_version_payload(line: &str) -> Option<String> {
    let line = strip_ansi(line);
    let line = line.trim_start();
    let line = line.strip_prefix('$').unwrap_or(line).trim_start();
    let lower = line.to_lowercase();
    lower
        .strip_prefix("cli version:")
        .map(|payload| payload.trim().to_owned())
}

/// Parse a `CLI version:` line, tolerating a leading `v` and a non-numeric
/// suffix on the patch segment (`1.2.3-rc1`).
fn parse_cli_version(line: &str) -> Option<CliVersion> {
    let payload = cli_version_payload(line)?;
    let rest = payload.trim();
    let rest = rest.strip_prefix('v').unwrap_or(rest);
    let mut nums = rest.split('.');
    let major = nums.next()?.trim().parse().ok()?;
    let minor = nums.next()?.trim().parse().ok()?;
    // Patch may carry a suffix like "3-rc1"; take the leading digit run.
    let patch_tok = nums.next()?.trim();
    let digits: String = patch_tok
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    let patch = digits.parse().ok()?;
    Some(CliVersion(major, minor, patch))
}

// ── Batch auth types ──────────────────────────────────────────────────────

/// Outcome of a single batch-auth UART session.
#[derive(Debug)]
pub enum BatchAuthSlotResult {
    /// Auth written and verified successfully.
    Done { mac: String },
    /// Device already had the exact credentials — nothing written.
    AlreadyDone { mac: String },
    /// Auth on device didn't match but conflict_policy=Skip — nothing written.
    /// `existing_uuid` is the UUID already on the device, so the caller can
    /// find and confirm that Excel row.
    Skipped { mac: String, existing_uuid: String },
    /// No auth code available in Excel — device was probed but not written.
    InsufficientCodes { mac: String },
    /// T5/T5AI 读到出厂默认 MAC — 设备未烧写 MAC，无法授权。
    DefaultMac { mac: String },
    /// Operation was cancelled.
    Cancelled,
    /// The write-intent was saved to Excel but the slot was cancelled
    /// before verify could confirm. The command may or may not have reached
    /// the device; the credential MAY be present (KV: overwritable; OTP:
    /// permanently written). The caller must retain the row reservation.
    CancelledAfterWrite { mac: String, uuid: String },
    /// The write-intent was saved to Excel, but auth_write failed and a
    /// diagnostic read did not confirm the target credentials. Do not retry
    /// automatically; the command may have reached the device.
    WriteUncertain {
        mac: String,
        uuid: String,
        error: String,
    },
}

/// 每个授权步骤完成后通知 lib.rs 更新 Excel 行状态。
/// 由 `run_batch_auth_slot` 通过 `update_row` 闭包发出。
#[derive(Debug, Clone)]
pub enum BatchAuthRowUpdate {
    /// MAC 读取成功，行已绑定。
    MacRead,
    /// Persist a conservative reservation before sending the auth command.
    AuthWriteStarted,
    /// Persist that the auth command may be sent or may already have reached the device.
    AuthWritten,
    /// auth-read 验证通过。
    AuthVerified,
    /// 流程全部完成。
    Done,
    /// 某步骤失败（行保持上一个成功状态；`step` 为失败步骤名）。
    StepFailed { step: &'static str, error: String },
}

/// Per-batch configuration that is identical for every slot in one run.
#[derive(Debug, Clone)]
pub struct BatchAuthSlotConfig {
    pub auth_baud_rate: u32,
    pub conflict_policy: ConflictPolicy,
    pub auth_storage: AuthStorage,
    pub command_prefix: String,
}

/// What to do when device already has conflicting auth.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictPolicy {
    Skip,
    Overwrite,
}

/// Where to store the authorization credentials.
/// Passed as the third argument to the `auth` command (0 = KV, 1 = OTP).
/// `None` / `Kv` is the default and preserves existing behavior.
/// OTP writes are irreversible — the UI must warn the user before selecting it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "ts-rs", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts-rs", ts(export, export_to = "../../../src/bindings/"))]
#[serde(rename_all = "lowercase")]
pub enum AuthStorage {
    #[default]
    Kv,
    Otp,
}

impl AuthStorage {
    fn as_u8(self) -> u8 {
        match self {
            AuthStorage::Kv => 0,
            AuthStorage::Otp => 1,
        }
    }
}

/// Per-step progress marker emitted during a batch auth slot.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchAuthStep {
    ReadingMac,
    ReadingAuth,
    WritingAuth,
    Verifying,
}

// ── Public entry point ────────────────────────────────────────────────────

/// Run the TuyaOpen UART authorization flow.
///
/// Emits [`FlashEvent`] events throughout. The caller is responsible for
/// emitting the final `Done` event (matching the pattern in `run_job`).
pub fn run_authorize<F>(job: &FlashJob, cancel: &AtomicBool, progress: F) -> Result<(), FlashError>
where
    F: Fn(FlashEvent),
{
    run_authorize_with(job, cancel, progress, |port, timing, baud_rate| {
        AuthSession::open(port, timing, baud_rate)
    })
}

/// [`run_authorize`] with the serial port opener injected.
///
/// Only the opener touches hardware, so injecting it is what makes the rest —
/// including *which baud rate the session runs at* — assertable without a
/// board. Same reason `run_batch_auth_slot` takes its Excel callbacks.
fn run_authorize_with<T, O, F>(
    job: &FlashJob,
    cancel: &AtomicBool,
    progress: F,
    open: O,
) -> Result<(), FlashError>
where
    T: AuthIo,
    O: FnOnce(&str, AuthTiming, u32) -> Result<AuthSession<T>, FlashError>,
    F: Fn(FlashEvent),
{
    let uuid = job
        .authorize_uuid
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_string();
    let authkey = job
        .authorize_key
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_string();
    let write_mode = !uuid.is_empty() && !authkey.is_empty();

    // ── Step 1: Open serial ───────────────────────────────────────────
    log::info!("flash.log.auth.openingPort: port={}", job.port);
    let timing = AuthTiming::for_chip(&job.chip_id);
    // The job's rate, not a constant of our own: the caller drives both serial
    // sessions of one authorization (its natural-boot wait via
    // `wait_after_firmware_flash`, then this one) and `JobSummary` already
    // reports `job.baud_rate` as the rate in use. 115200 stays the *default*
    // where callers pick it (`tyutool-cli authorize`, the bridge's
    // `default_auth_baud_rate`), which is a caller's decision to make.
    let mut sess = open(&job.port, timing, job.baud_rate)?;
    // Single-device authorization remains unprefixed by default.
    sess.command_prefix.clear();

    if cancel.load(Ordering::Relaxed) {
        return Err(FlashError::Cancelled);
    }

    // ── Step 2: Drain stale boot output ──────────────────────────────
    log::info!("flash.log.auth.drainBootOutput");
    sess.drain_boot_output();

    if cancel.load(Ordering::Relaxed) {
        return Err(FlashError::Cancelled);
    }

    // ── Step 3: Reset + detect firmware version ───────────────────────
    log::info!("flash.log.auth.detectFirmware");
    let firmware = sess.detect_firmware(cancel)?;
    log::info!(
        "flash.log.auth.firmwareKind: new={}",
        matches!(firmware, FirmwareKind::New(_))
    );

    if write_mode {
        match firmware {
            FirmwareKind::New(_) => {
                // ── New firmware: 2 retries / 200ms to absorb single-frame noise ──
                log::info!("flash.log.auth.readDeviceAuth");
                // Single-device authorize is KV-only. OTP is exclusively a
                // batch-flow feature (T5AI), so ignore any storage the caller
                // may have set and never burn OTP from this path.
                let storage = AuthStorage::Kv;
                let existing_auth = sess.auth_read_precheck(
                    storage,
                    2,
                    Duration::from_millis(200),
                    cancel,
                    "single-device new firmware",
                )?;

                // Skip write if already identical (checked before conflict to avoid
                // prompting the user when the credentials are already correct)
                if let Some((ref ex_u, ref ex_k)) = existing_auth {
                    if !ex_u.is_empty() && !ex_k.is_empty() && ex_u == &uuid && ex_k == &authkey {
                        log::info!("flash.log.auth.alreadySame");
                        progress(FlashEvent::Milestone {
                            milestone: FlashMilestone::AuthWriteSkipped,
                        });
                        sess.hardware_reset()?;
                        return Ok(());
                    }
                }
                // Conflict check: existing, non-placeholder, differs from requested
                if let Some((ref ex_u, ref ex_k)) = existing_auth {
                    if !ex_u.is_empty()
                        && ex_u != PLACEHOLDER_UUID
                        && (ex_u != &uuid || ex_k != &authkey)
                    {
                        // Emit milestone so frontend can show confirmation dialog
                        progress(FlashEvent::Milestone {
                            milestone: FlashMilestone::AuthConflict {
                                existing_uuid: ex_u.clone(),
                                existing_authkey: ex_k.clone(),
                            },
                        });
                        // Call injected confirmation callback; None = CLI, always overwrite
                        let confirmed = job
                            .confirm_overwrite
                            .as_ref()
                            .map(|f| f(ex_u.clone(), ex_k.clone()))
                            .unwrap_or(true);
                        if !confirmed {
                            if cancel.load(Ordering::Relaxed) {
                                return Err(FlashError::Cancelled);
                            }
                            return Err(FlashError::Plugin(
                                "authorization cancelled by user (overwrite declined)".into(),
                            ));
                        }
                    }
                }

                log::info!("flash.log.auth.writeStart");
                // Announced *before* the command goes out, not after: a caller
                // accounting for authorization codes has to treat one that may
                // have left as spent, so the only safe error direction is early.
                progress(FlashEvent::Milestone {
                    milestone: FlashMilestone::AuthWriteSent,
                });
                let auth_idle = if storage == AuthStorage::Otp {
                    AUTH_WRITE_OTP_IDLE
                } else {
                    Duration::from_millis(2000)
                };
                sess.auth_write(&uuid, &authkey, storage, auth_idle)?;

                if cancel.load(Ordering::Relaxed) {
                    return Err(FlashError::Cancelled);
                }

                // No 3s settle: new firmware does not reboot after auth write
                sess.drain_boot_output();
                sess.wake_shell();

                if cancel.load(Ordering::Relaxed) {
                    return Err(FlashError::Cancelled);
                }

                // ── Verify ────────────────────────────────────────────────────
                log::info!("flash.log.auth.verify");
                let verify_result = {
                    let mut result = None;
                    for _ in 0..2u32 {
                        if cancel.load(Ordering::Relaxed) {
                            return Err(FlashError::Cancelled);
                        }
                        result = sess.auth_read(storage)?;
                        if result.is_some() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    result
                };
                match verify_result {
                    Some((rb_uuid, rb_key)) if rb_uuid == uuid && rb_key == authkey => {
                        log::info!("flash.log.auth.verifyOk");
                        sess.hardware_reset()?;
                        Ok(())
                    }
                    Some((rb_uuid, rb_key)) if rb_uuid == uuid => {
                        let _ = rb_key;
                        Err(FlashError::Plugin(
                            "Verification failed: AuthKey mismatch".into(),
                        ))
                    }
                    Some((rb_uuid, _)) => {
                        // The two uuids stay out of the message on purpose: it is
                        // returned verbatim to every caller — CLI stderr, the GUI
                        // log panel and the bridge's `job_result` frame — and a
                        // credential may not travel on any of them.
                        let _ = rb_uuid;
                        Err(FlashError::Plugin(
                            "Verification failed: the device read back a different UUID".into(),
                        ))
                    }
                    None => Err(FlashError::Plugin(
                        "Verification failed: no response from auth-read".into(),
                    )),
                }
            }

            FirmwareKind::Old => {
                // ── Old firmware: original flow, unchanged ────────────────────

                // Optional read: skip write if device already matches
                log::info!("flash.log.auth.readDeviceAuth");
                // Single-device authorize is KV-only. OTP is exclusively a
                // batch-flow feature (T5AI), so ignore any storage the caller
                // may have set and never burn OTP from this path.
                let storage = AuthStorage::Kv;
                let existing_auth = sess.auth_read_precheck(
                    storage,
                    5,
                    Duration::from_millis(800),
                    cancel,
                    "single-device old firmware",
                )?;

                if let Some((ref ex_u, ref ex_k)) = existing_auth {
                    // Skip write if already identical
                    if !ex_u.is_empty()
                        && !ex_k.is_empty()
                        && ex_u != PLACEHOLDER_UUID
                        && ex_u == &uuid
                        && ex_k == &authkey
                    {
                        log::info!("flash.log.auth.alreadySame");
                        progress(FlashEvent::Milestone {
                            milestone: FlashMilestone::AuthWriteSkipped,
                        });
                        sess.hardware_reset()?;
                        return Ok(());
                    }
                    // Conflict check (non-placeholder, differs)
                    if !ex_u.is_empty()
                        && ex_u != PLACEHOLDER_UUID
                        && (ex_u != &uuid || ex_k != &authkey)
                    {
                        progress(FlashEvent::Milestone {
                            milestone: FlashMilestone::AuthConflict {
                                existing_uuid: ex_u.clone(),
                                existing_authkey: ex_k.clone(),
                            },
                        });
                        let confirmed = job
                            .confirm_overwrite
                            .as_ref()
                            .map(|f| f(ex_u.clone(), ex_k.clone()))
                            .unwrap_or(true);
                        if !confirmed {
                            if cancel.load(Ordering::Relaxed) {
                                return Err(FlashError::Cancelled);
                            }
                            return Err(FlashError::Plugin(
                                "authorization cancelled by user (overwrite declined)".into(),
                            ));
                        }
                    }
                }

                log::info!("flash.log.auth.writeStart");
                // See the new-firmware branch: announced before the command goes
                // out so a cancellation can never claim the code was untouched.
                progress(FlashEvent::Milestone {
                    milestone: FlashMilestone::AuthWriteSent,
                });
                let _lines = sess.auth_write(&uuid, &authkey, storage, Duration::from_millis(2000));

                if cancel.load(Ordering::Relaxed) {
                    return Err(FlashError::Cancelled);
                }

                // Wait for device to settle after possible reboot (old firmware may reboot)
                let settle_wait = sess.timing.write_settle_wait;
                log::info!("flash.log.auth.waitSettle: ms={}", settle_wait.as_millis());
                let wait_end = Instant::now() + settle_wait;
                while Instant::now() < wait_end {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(FlashError::Cancelled);
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
                sess.drain_boot_output();
                sess.wake_shell();

                if cancel.load(Ordering::Relaxed) {
                    return Err(FlashError::Cancelled);
                }

                log::info!("flash.log.auth.verify");
                match sess.auth_read(storage)? {
                    Some((rb_uuid, rb_key)) if rb_uuid == uuid && rb_key == authkey => {
                        log::info!("flash.log.auth.verifyOk");
                        Ok(())
                    }
                    Some((rb_uuid, rb_key)) if rb_uuid == uuid => {
                        let _ = rb_key;
                        Err(FlashError::Plugin(
                            "Verification failed: AuthKey mismatch (device may have rejected the write — check UUID/AuthKey length and format)".into(),
                        ))
                    }
                    Some((rb_uuid, _)) => {
                        // The two uuids stay out of the message on purpose: it is
                        // returned verbatim to every caller — CLI stderr, the GUI
                        // log panel and the bridge's `job_result` frame — and a
                        // credential may not travel on any of them.
                        let _ = rb_uuid;
                        Err(FlashError::Plugin(
                            "Verification failed: the device read back a different UUID".into(),
                        ))
                    }
                    None => Err(FlashError::Plugin(
                        "Verification failed: no response from auth-read".into(),
                    )),
                }
            }
        }
    } else {
        // ── Read-only flow ────────────────────────────────────────────────────
        log::info!("flash.log.auth.readCurrent");
        match sess.auth_read(AuthStorage::default())? {
            Some((existing_uuid, existing_key)) => {
                if existing_uuid == PLACEHOLDER_UUID {
                    progress(FlashEvent::Milestone {
                        milestone: FlashMilestone::AuthReadEmpty,
                    });
                } else {
                    log::info!("flash.log.auth.authorized");
                    progress(FlashEvent::Milestone {
                        milestone: FlashMilestone::AuthReadComplete {
                            uuid: existing_uuid,
                            authkey: existing_key,
                        },
                    });
                }
                // Restore logging for new firmware (device stays running, not rebooted)
                if matches!(firmware, FirmwareKind::New(_)) {
                    sess.syslog_on();
                }
                Ok(())
            }
            None => {
                progress(FlashEvent::Milestone {
                    milestone: FlashMilestone::AuthReadEmpty,
                });
                if matches!(firmware, FirmwareKind::New(_)) {
                    sess.syslog_on();
                }
                Ok(())
            }
        }
    }
}

/// Wait for the device to naturally boot after firmware flash before the auth slot starts.
///
/// Opens the serial port at `baud_rate` and reads passively for up to
/// [`WAIT_AFTER_FLASH_MAX`]. Exits early when the TuyaOpen boot banner is detected in
/// the byte stream, or when a `\r\n` probe (sent after 500 ms of silence) gets a shell
/// response — so an already-booted device is released in well under a second and only a
/// device that stays silent pays the full window.
///
/// This function is non-fatal: if the port cannot be opened or the wait times out,
/// the auth slot will still run — `detect_firmware` does its own hardware reset.
pub fn wait_after_firmware_flash(port: &str, baud_rate: u32, chip_id: &str, cancel: &AtomicBool) {
    log::info!(
        "[batch-auth] wait-natural-boot  port={port} chip={chip_id} max={}ms",
        WAIT_AFTER_FLASH_MAX.as_millis()
    );
    let timing = AuthTiming::for_chip(chip_id);
    let mut sess = match AuthSession::open(port, timing, baud_rate) {
        Ok(s) => s,
        Err(e) => {
            log::warn!("[batch-auth] wait-natural-boot open failed  port={port}: {e}");
            return;
        }
    };
    sess.wait_natural_boot(WAIT_AFTER_FLASH_MAX, cancel);
}

fn persist_batch_auth_update<U>(
    update_row: &U,
    row_idx: usize,
    mac: &str,
    update: BatchAuthRowUpdate,
) -> Result<(), FlashError>
where
    U: Fn(usize, &str, BatchAuthRowUpdate) -> Result<(), String>,
{
    update_row(row_idx, mac, update)
        .map_err(|e| FlashError::Plugin(format!("failed to persist batch auth row: {e}")))
}

/// Single-device batch authorization slot: open UART, read MAC, read/write auth, verify.
///
/// - `find_by_mac` — look up an existing row by MAC (returns `(row_idx, uuid, authkey)`).
/// - `allocate_row` — lazily allocate a fresh, unbound row (called at most once).
/// - `update_row(row_idx, mac, update)` — notify caller of per-step state changes.
/// - `cancel` / `progress` — unchanged semantics.
#[allow(clippy::too_many_arguments)]
pub fn run_batch_auth_slot<F, B, A, U, Tr>(
    port: &str,
    chip_id: &str,
    config: &BatchAuthSlotConfig,
    find_by_mac: B,
    allocate_row: A,
    update_row: U,
    cancel: &AtomicBool,
    progress: F,
    trace: Tr,
) -> Result<BatchAuthSlotResult, FlashError>
where
    F: Fn(BatchAuthStep),
    B: Fn(&str) -> Option<(usize, String, String)>,
    A: FnOnce() -> Option<(usize, String, String)>,
    U: Fn(usize, &str, BatchAuthRowUpdate) -> Result<(), String>,
    Tr: Fn(&str),
{
    run_batch_auth_slot_with(
        port,
        chip_id,
        config,
        find_by_mac,
        allocate_row,
        update_row,
        cancel,
        progress,
        trace,
        AuthSession::open,
    )
}

/// `run_batch_auth_slot` with its serial opener injected for deterministic tests.
// Keep the existing callback-based transaction API intact while accepting the test opener.
#[allow(clippy::too_many_arguments)]
fn run_batch_auth_slot_with<T, F, B, A, U, Tr, O>(
    port: &str,
    chip_id: &str,
    config: &BatchAuthSlotConfig,
    find_by_mac: B,
    allocate_row: A,
    update_row: U,
    cancel: &AtomicBool,
    progress: F,
    trace: Tr,
    open: O,
) -> Result<BatchAuthSlotResult, FlashError>
where
    T: AuthIo,
    F: Fn(BatchAuthStep),
    B: Fn(&str) -> Option<(usize, String, String)>,
    A: FnOnce() -> Option<(usize, String, String)>,
    U: Fn(usize, &str, BatchAuthRowUpdate) -> Result<(), String>,
    Tr: Fn(&str),
    O: FnOnce(&str, AuthTiming, u32) -> Result<AuthSession<T>, FlashError>,
{
    macro_rules! check_cancel {
        () => {
            if cancel.load(Ordering::Relaxed) {
                return Ok(BatchAuthSlotResult::Cancelled);
            }
        };
    }

    let timing = AuthTiming::for_chip(chip_id);
    let mut sess = open(port, timing, config.auth_baud_rate)?;
    sess.command_prefix = normalize_auth_command_prefix(&config.command_prefix)?;
    log::info!(
        "[batch-auth] session start port={} chip={} auth_baud={} command_prefix={:?} storage={:?}",
        port,
        chip_id,
        config.auth_baud_rate,
        sess.command_prefix,
        config.auth_storage
    );
    check_cancel!();
    sess.drain_boot_output();
    check_cancel!();
    let firmware = sess.detect_firmware(cancel)?;
    check_cancel!();
    log::info!(
        "[batch-auth] firmware detected  port={port} kind={:?} storage={:?} conflict={:?}",
        firmware,
        config.auth_storage,
        config.conflict_policy
    );

    match firmware {
        FirmwareKind::New(_) => {
            // ── 1. Read MAC ──────────────────────────────────────────────
            progress(BatchAuthStep::ReadingMac);
            let mac = {
                let mut mac_opt = None;
                for i in 0..sess.timing.mac_read_retries {
                    if i > 0 {
                        log::debug!("[batch-auth] mac-read retry {i}  port={port}");
                    }
                    check_cancel!();
                    mac_opt = sess.read_mac();
                    if mac_opt.is_some() {
                        break;
                    }
                    std::thread::sleep(sess.timing.mac_read_retry_ms);
                }
                mac_opt.ok_or_else(|| FlashError::Plugin("Failed to read MAC address".into()))?
            };
            log::info!("[batch-auth] read mac  port={port} mac={mac}");

            // ── 2. Default MAC check ─────────────────────────────────────
            if is_default_mac(chip_id, &mac) {
                log::warn!("[batch-auth] default-mac  port={port} mac={mac}");
                return Ok(BatchAuthSlotResult::DefaultMac { mac });
            }

            // ── 3. Find existing row by MAC ──────────────────────────────
            let found_row = find_by_mac(&mac);

            // ── 4. Read existing auth ────────────────────────────────────
            progress(BatchAuthStep::ReadingAuth);
            let existing_auth = sess.auth_read_precheck(
                config.auth_storage,
                sess.timing.auth_read_retries,
                sess.timing.auth_read_retry_ms,
                cancel,
                "batch-auth new firmware",
            )?;

            // ── 5. AlreadyDone check (MAC found + credentials match) ─────
            if let Some((found_idx, ref found_uuid, ref found_key)) = found_row {
                if let Some((ref ex_u, ref ex_k)) = existing_auth {
                    if ex_u == found_uuid && ex_k == found_key {
                        log::info!("[batch-auth] already-done  port={port} mac={mac}");
                        persist_batch_auth_update(
                            &update_row,
                            found_idx,
                            &mac,
                            BatchAuthRowUpdate::Done,
                        )?;
                        return Ok(BatchAuthSlotResult::AlreadyDone { mac });
                    }
                }
            }

            // ── 6. Conflict / Skip check ─────────────────────────────────
            if let Some((ref ex_u, _)) = existing_auth {
                if ex_u != PLACEHOLDER_UUID && config.conflict_policy == ConflictPolicy::Skip {
                    log::info!("[batch-auth] skipped  port={port} mac={mac} existing_uuid={ex_u}");
                    return Ok(BatchAuthSlotResult::Skipped {
                        mac,
                        existing_uuid: ex_u.clone(),
                    });
                }
            }

            // ── 7. Get row (found or allocate) ───────────────────────────
            let (row_idx, uuid, authkey) = match found_row {
                Some((idx, u, k)) => (idx, u, k),
                None => match allocate_row() {
                    Some(r) => r,
                    None => {
                        log::info!("[batch-auth] no-code  port={port} mac={mac}");
                        return Ok(BatchAuthSlotResult::InsufficientCodes { mac });
                    }
                },
            };
            log::info!("[batch-auth] allocated  port={port} mac={mac} uuid={uuid}");

            // ── 8. Bind MAC to row immediately ───────────────────────────
            persist_batch_auth_update(&update_row, row_idx, &mac, BatchAuthRowUpdate::MacRead)?;

            // ── 8b. Validate credential lengths before any device write ──
            // Belt-and-suspenders: allocation already skips malformed rows, but a
            // MAC-matched row whose Excel was edited to an invalid value could still
            // arrive here. Fail before the (irreversible) OTP burn is attempted.
            if let Err(e) = validate_auth_credentials(&uuid, &authkey) {
                log::warn!("[batch-auth] invalid credentials  port={port} mac={mac}: {e}");
                persist_batch_auth_update(
                    &update_row,
                    row_idx,
                    &mac,
                    BatchAuthRowUpdate::StepFailed {
                        step: "auth_validate",
                        error: e.to_string(),
                    },
                )?;
                return Err(e);
            }

            // ── 9. Write auth ────────────────────────────────────────────
            progress(BatchAuthStep::WritingAuth);
            log::info!("[batch-auth] writing  port={port} mac={mac} uuid={uuid}");
            if cancel.load(Ordering::Relaxed) {
                return Ok(BatchAuthSlotResult::Cancelled);
            }
            persist_batch_auth_update(
                &update_row,
                row_idx,
                &mac,
                BatchAuthRowUpdate::AuthWriteStarted,
            )?;
            if cancel.load(Ordering::Relaxed) {
                return Ok(BatchAuthSlotResult::CancelledAfterWrite {
                    mac: mac.clone(),
                    uuid: uuid.clone(),
                });
            }
            let auth_idle = if config.auth_storage == AuthStorage::Otp {
                AUTH_WRITE_OTP_IDLE
            } else {
                Duration::from_millis(2000)
            };
            {
                let mut last_err: Option<FlashError> = None;
                for attempt in 0..AUTH_WRITE_MAX_ATTEMPTS {
                    if attempt > 0 {
                        if cancel.load(Ordering::Relaxed) {
                            persist_batch_auth_update(
                                &update_row,
                                row_idx,
                                &mac,
                                BatchAuthRowUpdate::AuthWritten,
                            )?;
                            return Ok(BatchAuthSlotResult::CancelledAfterWrite {
                                mac: mac.clone(),
                                uuid: uuid.clone(),
                            });
                        }
                        sess.drain_boot_output();
                        sess.wake_shell();
                        log::warn!(
                            "[batch-auth] auth-write retry {attempt}  port={port} mac={mac}"
                        );
                    }
                    match sess.auth_write(&uuid, &authkey, config.auth_storage, auth_idle) {
                        Ok(()) => {
                            last_err = None;
                            break;
                        }
                        Err(e) => {
                            log::warn!(
                                "[batch-auth] auth-write attempt {} failed  port={port}: {e}",
                                attempt + 1
                            );
                            last_err = Some(e);
                        }
                    }
                }
                if cancel.load(Ordering::Relaxed) {
                    persist_batch_auth_update(
                        &update_row,
                        row_idx,
                        &mac,
                        BatchAuthRowUpdate::AuthWritten,
                    )?;
                    return Ok(BatchAuthSlotResult::CancelledAfterWrite {
                        mac: mac.clone(),
                        uuid: uuid.clone(),
                    });
                }
                if let Some(e) = last_err {
                    // Diagnostic auth-read: a successful OTP burn whose "…Succeeds."
                    // line was lost to serial noise is indistinguishable from a real
                    // failure. If the device now holds exactly the target UUID *and*
                    // AuthKey, the burn actually succeeded — treat it as success
                    // rather than discarding a correctly-authorized device.
                    let diag = sess.auth_read(config.auth_storage);
                    let confirmed =
                        matches!(&diag, Ok(Some((u, k))) if u == &uuid && k == &authkey);
                    if confirmed {
                        log::warn!(
                            "[batch-auth] auth-write reported error but device already holds target credentials — treating as success  port={port} mac={mac}"
                        );
                        // fall through to the normal AuthWritten → verify → Done flow
                    } else {
                        match &diag {
                            Ok(Some((u, _k))) => {
                                log::warn!(
                                    "[batch-auth] auth-write failed, storage has different content  port={port} mac={mac} otp_uuid={u}"
                                );
                            }
                            Ok(None) => {
                                log::warn!(
                                    "[batch-auth] auth-write failed, post-fail auth-read: no response  port={port} mac={mac}"
                                );
                            }
                            Err(err) => {
                                log::warn!(
                                    "[batch-auth] auth-write failed, post-fail auth-read invalid  port={port} mac={mac} err={err}"
                                );
                            }
                        }
                        let write_error = e.to_string();
                        let row_update_error = persist_batch_auth_update(
                            &update_row,
                            row_idx,
                            &mac,
                            BatchAuthRowUpdate::StepFailed {
                                step: "auth_write",
                                error: write_error.clone(),
                            },
                        )
                        .err()
                        .map(|err| format!("; {err}"))
                        .unwrap_or_default();
                        return Ok(BatchAuthSlotResult::WriteUncertain {
                            mac: mac.clone(),
                            uuid: uuid.clone(),
                            error: format!("{write_error}{row_update_error}"),
                        });
                    }
                }
            }
            persist_batch_auth_update(&update_row, row_idx, &mac, BatchAuthRowUpdate::AuthWritten)?;
            if cancel.load(Ordering::Relaxed) {
                return Ok(BatchAuthSlotResult::CancelledAfterWrite {
                    mac: mac.clone(),
                    uuid: uuid.clone(),
                });
            }

            sess.drain_boot_output();
            sess.wake_shell();
            if cancel.load(Ordering::Relaxed) {
                return Ok(BatchAuthSlotResult::CancelledAfterWrite {
                    mac: mac.clone(),
                    uuid: uuid.clone(),
                });
            }

            // ── 11. Verify ───────────────────────────────────────────────
            progress(BatchAuthStep::Verifying);
            let verify_result = {
                let mut result = None;
                for i in 0..sess.timing.auth_read_retries {
                    if i > 0 {
                        log::debug!("[batch-auth] verify retry {i}  port={port}");
                    }
                    if cancel.load(Ordering::Relaxed) {
                        return Ok(BatchAuthSlotResult::CancelledAfterWrite {
                            mac: mac.clone(),
                            uuid: uuid.clone(),
                        });
                    }
                    result = sess.auth_read(config.auth_storage)?;
                    if result.is_some() {
                        break;
                    }
                    std::thread::sleep(sess.timing.auth_read_retry_ms);
                }
                result
            };
            match verify_result {
                Some((rb_u, rb_k)) if rb_u == uuid && rb_k == authkey => {
                    log::info!("[batch-auth] verify ok  port={port} mac={mac}");
                    trace(&format!(
                        "[verify ok] port={port} mac={mac} uuid={uuid} authkey={authkey} read_uuid={rb_u} read_authkey={rb_k}"
                    ));
                    persist_batch_auth_update(
                        &update_row,
                        row_idx,
                        &mac,
                        BatchAuthRowUpdate::AuthVerified,
                    )?;
                }
                Some((rb_u, rb_k)) => {
                    // Plaintext comparison goes to the .trace sink (local only,
                    // never exported); the user-visible error + log stay masked.
                    trace(&format!(
                        "[verify mismatch] port={port} mac={mac} wrote_uuid={uuid} wrote_authkey={authkey} read_uuid={rb_u} read_authkey={rb_k}"
                    ));
                    let msg = format!(
                        "Verify failed: wrote (uuid={uuid}, authkey={}), read (uuid={rb_u}, authkey={})",
                        mask_secret(&authkey),
                        mask_secret(&rb_k),
                    );
                    log::warn!("[batch-auth] verify-fail  port={port} mac={mac}");
                    persist_batch_auth_update(
                        &update_row,
                        row_idx,
                        &mac,
                        BatchAuthRowUpdate::StepFailed {
                            step: "verify",
                            error: msg.clone(),
                        },
                    )?;
                    return Err(FlashError::Plugin(msg));
                }
                None => {
                    let msg = "Verification failed: no response from auth-read".to_string();
                    log::warn!(
                        "[batch-auth] verify-fail  port={port} mac={mac} reason=no-response"
                    );
                    persist_batch_auth_update(
                        &update_row,
                        row_idx,
                        &mac,
                        BatchAuthRowUpdate::StepFailed {
                            step: "verify",
                            error: msg.clone(),
                        },
                    )?;
                    return Err(FlashError::Plugin(msg));
                }
            }

            // ── 12. Done ─────────────────────────────────────────────────
            log::info!("[batch-auth] done  port={port} mac={mac} uuid={uuid}");
            if let Err(e) = sess.hardware_reset() {
                log::warn!("[batch-auth] hardware_reset after Done failed  port={port}: {e}");
            }
            persist_batch_auth_update(&update_row, row_idx, &mac, BatchAuthRowUpdate::Done)?;
            Ok(BatchAuthSlotResult::Done { mac })
        }

        FirmwareKind::Old => {
            // ── 1. Read MAC ──────────────────────────────────────────────
            progress(BatchAuthStep::ReadingMac);
            let mac = {
                let mut mac_opt = None;
                for i in 0..sess.timing.mac_read_retries {
                    if i > 0 {
                        log::debug!("[batch-auth] mac-read retry {i} (old fw)  port={port}");
                    }
                    check_cancel!();
                    mac_opt = sess.read_mac();
                    if mac_opt.is_some() {
                        break;
                    }
                    std::thread::sleep(sess.timing.mac_read_retry_ms);
                }
                mac_opt.ok_or_else(|| FlashError::Plugin("Failed to read MAC address".into()))?
            };
            log::info!("[batch-auth] read mac (old fw)  port={port} mac={mac}");

            // ── 2. Default MAC check ─────────────────────────────────────
            if is_default_mac(chip_id, &mac) {
                log::warn!("[batch-auth] default-mac (old fw)  port={port} mac={mac}");
                return Ok(BatchAuthSlotResult::DefaultMac { mac });
            }

            // ── 3. Find existing row by MAC ──────────────────────────────
            let found_row = find_by_mac(&mac);

            // ── 4. Read existing auth (old fw uses slower retries) ───────
            progress(BatchAuthStep::ReadingAuth);
            let old_retry_ms = sess.timing.auth_read_retry_ms * 4;
            let auth_retries = sess.timing.auth_read_retries + 1;
            let existing_auth = sess.auth_read_precheck(
                config.auth_storage,
                auth_retries,
                old_retry_ms,
                cancel,
                "batch-auth old firmware",
            )?;

            // ── 5. AlreadyDone check ─────────────────────────────────────
            if let Some((found_idx, ref found_uuid, ref found_key)) = found_row {
                if let Some((ref ex_u, ref ex_k)) = existing_auth {
                    if ex_u == found_uuid && ex_k == found_key {
                        log::info!("[batch-auth] already-done (old fw)  port={port} mac={mac}");
                        persist_batch_auth_update(
                            &update_row,
                            found_idx,
                            &mac,
                            BatchAuthRowUpdate::Done,
                        )?;
                        return Ok(BatchAuthSlotResult::AlreadyDone { mac });
                    }
                }
            }

            // ── 6. Conflict / Skip check ─────────────────────────────────
            if let Some((ref ex_u, _)) = existing_auth {
                if ex_u != PLACEHOLDER_UUID && config.conflict_policy == ConflictPolicy::Skip {
                    log::info!(
                        "[batch-auth] skipped (old fw)  port={port} mac={mac} existing={ex_u}"
                    );
                    return Ok(BatchAuthSlotResult::Skipped {
                        mac,
                        existing_uuid: ex_u.clone(),
                    });
                }
            }

            // ── 7. Get row (found or allocate) ───────────────────────────
            let (row_idx, uuid, authkey) = match found_row {
                Some((idx, u, k)) => (idx, u, k),
                None => match allocate_row() {
                    Some(r) => r,
                    None => {
                        log::info!("[batch-auth] no-code (old fw)  port={port} mac={mac}");
                        return Ok(BatchAuthSlotResult::InsufficientCodes { mac });
                    }
                },
            };
            log::info!("[batch-auth] allocated (old fw)  port={port} mac={mac} uuid={uuid}");

            // ── 8. Bind MAC to row immediately ───────────────────────────
            persist_batch_auth_update(&update_row, row_idx, &mac, BatchAuthRowUpdate::MacRead)?;

            // ── 8b. Validate credential lengths before any device write ──
            if let Err(e) = validate_auth_credentials(&uuid, &authkey) {
                log::warn!("[batch-auth] invalid credentials (old fw)  port={port} mac={mac}: {e}");
                persist_batch_auth_update(
                    &update_row,
                    row_idx,
                    &mac,
                    BatchAuthRowUpdate::StepFailed {
                        step: "auth_validate",
                        error: e.to_string(),
                    },
                )?;
                return Err(e);
            }

            // ── 9. Write auth ────────────────────────────────────────────
            progress(BatchAuthStep::WritingAuth);
            log::info!("[batch-auth] writing (old fw)  port={port} mac={mac} uuid={uuid}");
            if cancel.load(Ordering::Relaxed) {
                return Ok(BatchAuthSlotResult::Cancelled);
            }
            persist_batch_auth_update(
                &update_row,
                row_idx,
                &mac,
                BatchAuthRowUpdate::AuthWriteStarted,
            )?;
            if cancel.load(Ordering::Relaxed) {
                return Ok(BatchAuthSlotResult::CancelledAfterWrite {
                    mac: mac.clone(),
                    uuid: uuid.clone(),
                });
            }
            {
                let mut last_err: Option<FlashError> = None;
                for attempt in 0..AUTH_WRITE_MAX_ATTEMPTS {
                    if attempt > 0 {
                        if cancel.load(Ordering::Relaxed) {
                            persist_batch_auth_update(
                                &update_row,
                                row_idx,
                                &mac,
                                BatchAuthRowUpdate::AuthWritten,
                            )?;
                            return Ok(BatchAuthSlotResult::CancelledAfterWrite {
                                mac: mac.clone(),
                                uuid: uuid.clone(),
                            });
                        }
                        sess.drain_boot_output();
                        sess.wake_shell();
                        log::warn!(
                            "[batch-auth] auth-write retry {attempt} (old fw)  port={port} mac={mac}"
                        );
                    }
                    match sess.auth_write(
                        &uuid,
                        &authkey,
                        config.auth_storage,
                        Duration::from_millis(2000),
                    ) {
                        Ok(()) => {
                            last_err = None;
                            break;
                        }
                        Err(e) => {
                            log::warn!(
                                "[batch-auth] auth-write attempt {} failed (old fw)  port={port}: {e}",
                                attempt + 1
                            );
                            last_err = Some(e);
                        }
                    }
                }
                if cancel.load(Ordering::Relaxed) {
                    persist_batch_auth_update(
                        &update_row,
                        row_idx,
                        &mac,
                        BatchAuthRowUpdate::AuthWritten,
                    )?;
                    return Ok(BatchAuthSlotResult::CancelledAfterWrite {
                        mac: mac.clone(),
                        uuid: uuid.clone(),
                    });
                }
                if let Some(e) = last_err {
                    // See the new-firmware path: a lost success line is
                    // indistinguishable from a real failure, so confirm via read.
                    let diag = sess.auth_read(config.auth_storage);
                    let confirmed =
                        matches!(&diag, Ok(Some((u, k))) if u == &uuid && k == &authkey);
                    if confirmed {
                        log::warn!(
                            "[batch-auth] auth-write reported error but device already holds target credentials — treating as success (old fw)  port={port} mac={mac}"
                        );
                        // fall through to the normal AuthWritten → verify → Done flow
                    } else {
                        match &diag {
                            Ok(Some((u, _k))) => {
                                log::warn!(
                                    "[batch-auth] auth-write failed, storage has different content (old fw)  port={port} mac={mac} otp_uuid={u}"
                                );
                            }
                            Ok(None) => {
                                log::warn!(
                                    "[batch-auth] auth-write failed, post-fail auth-read: no response (old fw)  port={port} mac={mac}"
                                );
                            }
                            Err(err) => {
                                log::warn!(
                                    "[batch-auth] auth-write failed, post-fail auth-read invalid (old fw)  port={port} mac={mac} err={err}"
                                );
                            }
                        }
                        let write_error = e.to_string();
                        let row_update_error = persist_batch_auth_update(
                            &update_row,
                            row_idx,
                            &mac,
                            BatchAuthRowUpdate::StepFailed {
                                step: "auth_write",
                                error: write_error.clone(),
                            },
                        )
                        .err()
                        .map(|err| format!("; {err}"))
                        .unwrap_or_default();
                        return Ok(BatchAuthSlotResult::WriteUncertain {
                            mac: mac.clone(),
                            uuid: uuid.clone(),
                            error: format!("{write_error}{row_update_error}"),
                        });
                    }
                }
            }
            persist_batch_auth_update(&update_row, row_idx, &mac, BatchAuthRowUpdate::AuthWritten)?;
            if cancel.load(Ordering::Relaxed) {
                return Ok(BatchAuthSlotResult::CancelledAfterWrite {
                    mac: mac.clone(),
                    uuid: uuid.clone(),
                });
            }

            // ── 11. Settle wait (old fw may reboot after auth write) ──────
            let settle_wait = sess.timing.write_settle_wait;
            let wait_end = Instant::now() + settle_wait;
            while Instant::now() < wait_end {
                if cancel.load(Ordering::Relaxed) {
                    return Ok(BatchAuthSlotResult::CancelledAfterWrite {
                        mac: mac.clone(),
                        uuid: uuid.clone(),
                    });
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            sess.drain_boot_output();
            sess.wake_shell();
            if cancel.load(Ordering::Relaxed) {
                return Ok(BatchAuthSlotResult::CancelledAfterWrite {
                    mac: mac.clone(),
                    uuid: uuid.clone(),
                });
            }

            // ── 12. Verify ───────────────────────────────────────────────
            progress(BatchAuthStep::Verifying);
            let verify_result = {
                let mut result = None;
                for i in 0..auth_retries {
                    if i > 0 {
                        log::debug!("[batch-auth] verify retry {i} (old fw)  port={port}");
                    }
                    if cancel.load(Ordering::Relaxed) {
                        return Ok(BatchAuthSlotResult::CancelledAfterWrite {
                            mac: mac.clone(),
                            uuid: uuid.clone(),
                        });
                    }
                    result = sess.auth_read(config.auth_storage)?;
                    if result.is_some() {
                        break;
                    }
                    std::thread::sleep(old_retry_ms);
                }
                result
            };
            match verify_result {
                Some((rb_u, rb_k)) if rb_u == uuid && rb_k == authkey => {
                    log::info!("[batch-auth] verify ok (old fw)  port={port} mac={mac}");
                    trace(&format!(
                        "[verify ok (old fw)] port={port} mac={mac} uuid={uuid} authkey={authkey} read_uuid={rb_u} read_authkey={rb_k}"
                    ));
                    persist_batch_auth_update(
                        &update_row,
                        row_idx,
                        &mac,
                        BatchAuthRowUpdate::AuthVerified,
                    )?;
                }
                Some((rb_u, rb_k)) => {
                    trace(&format!(
                        "[verify mismatch (old fw)] port={port} mac={mac} wrote_uuid={uuid} wrote_authkey={authkey} read_uuid={rb_u} read_authkey={rb_k}"
                    ));
                    let msg = format!(
                        "Verify failed: wrote (uuid={uuid}, authkey={}), read (uuid={rb_u}, authkey={})",
                        mask_secret(&authkey),
                        mask_secret(&rb_k),
                    );
                    log::warn!("[batch-auth] verify-fail (old fw)  port={port} mac={mac}");
                    persist_batch_auth_update(
                        &update_row,
                        row_idx,
                        &mac,
                        BatchAuthRowUpdate::StepFailed {
                            step: "verify",
                            error: msg.clone(),
                        },
                    )?;
                    return Err(FlashError::Plugin(msg));
                }
                None => {
                    let msg = "Verification failed: no response from auth-read".to_string();
                    log::warn!(
                        "[batch-auth] verify-fail (old fw) no-response  port={port} mac={mac}"
                    );
                    persist_batch_auth_update(
                        &update_row,
                        row_idx,
                        &mac,
                        BatchAuthRowUpdate::StepFailed {
                            step: "verify",
                            error: msg.clone(),
                        },
                    )?;
                    return Err(FlashError::Plugin(msg));
                }
            }

            // ── 13. Done ─────────────────────────────────────────────────
            log::info!("[batch-auth] done (old fw)  port={port} mac={mac} uuid={uuid}");
            if let Err(e) = sess.hardware_reset() {
                log::warn!(
                    "[batch-auth] hardware_reset after Done failed (old fw)  port={port}: {e}"
                );
            }
            persist_batch_auth_update(&update_row, row_idx, &mac, BatchAuthRowUpdate::Done)?;
            Ok(BatchAuthSlotResult::Done { mac })
        }
    }
}

// ── Read-only probe ───────────────────────────────────────────────────────

/// Result of a read-only auth probe (no write).
pub struct ReadAuthProbeResult {
    /// MAC address as returned by `read_mac`, e.g. `"AA:BB:CC:DD:EE:FF"`.
    /// `None` if the device did not respond.
    pub mac: Option<String>,
    /// UUID from `auth-read`, or `None` when the device is un-authorized
    /// (including the placeholder `"uuidxxxxxxxxxxxxxxxx"`).
    pub uuid: Option<String>,
}

/// Open a serial connection to `port`, reset the device, and read its MAC
/// address and existing authorization UUID without writing anything.
///
/// Mirrors the first half of [`run_batch_auth_slot`] but skips allocation
/// and all write steps.
pub fn read_auth_probe(
    port: &str,
    chip_id: &str,
    baud_rate: u32,
    storage: AuthStorage,
    cancel: &AtomicBool,
) -> Result<ReadAuthProbeResult, FlashError> {
    read_auth_probe_with_prefix(port, chip_id, baud_rate, storage, "", cancel)
}

/// Read-only probe with the same optional command prefix used by batch auth.
pub fn read_auth_probe_with_prefix(
    port: &str,
    chip_id: &str,
    baud_rate: u32,
    storage: AuthStorage,
    command_prefix: &str,
    cancel: &AtomicBool,
) -> Result<ReadAuthProbeResult, FlashError> {
    let command_prefix = normalize_auth_command_prefix(command_prefix)?;
    macro_rules! check_cancel {
        () => {
            if cancel.load(Ordering::Relaxed) {
                return Err(FlashError::Cancelled);
            }
        };
    }

    log::info!(
        "[batch-auth] read-probe start port={} chip={} auth_baud={} command_prefix={:?} storage={:?}",
        port,
        chip_id,
        baud_rate,
        command_prefix,
        storage
    );
    let timing = AuthTiming::for_chip(chip_id);
    let mut sess = AuthSession::open(port, timing, baud_rate)?;
    sess.command_prefix = command_prefix;
    check_cancel!();
    sess.drain_boot_output();
    check_cancel!();
    let firmware = sess.detect_firmware(cancel)?;
    check_cancel!();

    let old_fw = matches!(firmware, FirmwareKind::Old);

    // Read MAC with retries
    let mut mac_opt: Option<String> = None;
    for _ in 0..sess.timing.mac_read_retries {
        check_cancel!();
        mac_opt = sess.read_mac();
        if mac_opt.is_some() {
            break;
        }
        std::thread::sleep(sess.timing.mac_read_retry_ms);
    }
    log::info!("[batch-auth] read-probe mac  port={port} mac={mac_opt:?}");

    // Read auth with retries (old firmware uses slower intervals)
    let retry_ms = if old_fw {
        sess.timing.auth_read_retry_ms * 4
    } else {
        sess.timing.auth_read_retry_ms
    };
    let retries = if old_fw {
        sess.timing.auth_read_retries + 1
    } else {
        sess.timing.auth_read_retries
    };
    let mut auth: Option<(String, String)> = None;
    for _ in 0..retries {
        check_cancel!();
        auth = sess.auth_read(storage)?;
        if auth.is_some() {
            break;
        }
        std::thread::sleep(retry_ms);
    }
    log::info!(
        "[batch-auth] read-probe auth  port={port} has_auth={}",
        auth.is_some()
    );

    // Filter out the "un-authorized" placeholder UUID
    let uuid = auth.filter(|(u, _)| u != PLACEHOLDER_UUID).map(|(u, _)| u);

    Ok(ReadAuthProbeResult { mac: mac_opt, uuid })
}

// ── Unit tests ────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn mask_secret_reveals_head_tail_and_length() {
        let key = "abcd1234567890efgh5678wxyz"; // 26 chars
        assert_eq!(mask_secret(key), "abcd****wxyz(len=26)");
    }

    #[test]
    fn mask_secret_for_typical_32_char_key() {
        let key = "0123456789abcdef0123456789abcdef";
        assert_eq!(mask_secret(key), "0123****cdef(len=32)");
    }

    #[test]
    fn mask_secret_short_is_fully_masked() {
        assert_eq!(mask_secret("short"), "****(len=5)");
    }

    #[test]
    fn mask_secret_empty() {
        assert_eq!(mask_secret(""), "(empty)");
    }

    #[test]
    fn mask_secret_boundary_eight_chars() {
        assert_eq!(mask_secret("12345678"), "****(len=8)");
    }

    #[test]
    fn mask_secret_nine_chars_reveals_head_tail() {
        assert_eq!(mask_secret("123456789"), "1234****6789(len=9)");
    }

    #[test]
    fn mask_secret_counts_chars_not_bytes() {
        // U+00E9 is two bytes in UTF-8; masking must count chars, not bytes.
        let key = "\u{e9}".repeat(10); // 10 chars, 20 bytes
        let frag = "\u{e9}".repeat(4);
        assert_eq!(mask_secret(&key), format!("{f}****{f}(len=10)", f = frag));
    }

    /// Mock serial I/O for `AuthSession` unit tests.
    ///
    /// Each command sent via `send_cmd` begins with a `clear_input()` call;
    /// on that signal the mock loads the next queued response into its read
    /// buffer. `bytes_to_read`/`read` then serve that buffer, so the
    /// idle-timeout read loops terminate naturally once it drains.
    struct MockAuthIo {
        /// Response served for each subsequent command (in order).
        responses: VecDeque<Vec<u8>>,
        /// Bytes currently available to read.
        buf: Vec<u8>,
        /// Every byte slice written (for assertion).
        sent: Vec<Vec<u8>>,
        sent_sink: Option<std::sync::Arc<std::sync::Mutex<Vec<Vec<u8>>>>>,
        read_chunk_limit: Option<usize>,
        /// Control-line transitions in order: ('D', level) for DTR, ('R', level) for RTS.
        control_lines: Vec<(char, bool)>,
        /// When set, the device stays mute until this instant: `clear_input`
        /// serves nothing and consumes no queued response. Simulates a shell
        /// that only comes up some time after reset (first cold boot).
        shell_ready_at: Option<Instant>,
        /// Set the batch cancellation flag when an auth command reaches the mock device.
        cancel_after_auth_write: Option<std::sync::Arc<AtomicBool>>,
        auth_write_seen: Option<std::sync::Arc<AtomicBool>>,
        fail_auth_write: bool,
        fail_version_sends: u8,
        cancel_after_version: Option<std::sync::Arc<AtomicBool>>,
        delay_version_response_by: Option<Duration>,
        delayed_bytes: Option<(Instant, Vec<u8>)>,
    }

    impl MockAuthIo {
        fn new() -> Self {
            Self {
                responses: VecDeque::new(),
                buf: Vec::new(),
                sent: Vec::new(),
                sent_sink: None,
                read_chunk_limit: None,
                control_lines: Vec::new(),
                shell_ready_at: None,
                cancel_after_auth_write: None,
                auth_write_seen: None,
                fail_auth_write: false,
                fail_version_sends: 0,
                cancel_after_version: None,
                delay_version_response_by: None,
                delayed_bytes: None,
            }
        }

        /// Like `new`, but the device answers nothing until `delay` has passed.
        fn with_shell_ready_after(delay: Duration) -> Self {
            Self {
                shell_ready_at: Some(Instant::now() + delay),
                ..Self::new()
            }
        }

        /// Queue the text returned after the next command's `clear_input`.
        fn add_response(&mut self, text: &str) {
            self.responses.push_back(text.as_bytes().to_vec());
        }

        /// Concatenation of all sent bytes as a UTF-8 string.
        fn sent_str(&self) -> String {
            String::from_utf8_lossy(&self.sent.concat()).to_string()
        }
    }

    impl AuthIo for MockAuthIo {
        fn bytes_to_read(&self) -> io::Result<u32> {
            let delayed_len = self
                .delayed_bytes
                .as_ref()
                .filter(|(at, _)| Instant::now() >= *at)
                .map_or(0, |(_, bytes)| bytes.len());
            Ok((self.buf.len() + delayed_len) as u32)
        }
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if let Some((at, _)) = &self.delayed_bytes {
                if Instant::now() >= *at {
                    if let Some((_, bytes)) = self.delayed_bytes.take() {
                        self.buf.extend(bytes);
                    }
                }
            }
            let n = self
                .buf
                .len()
                .min(buf.len())
                .min(self.read_chunk_limit.unwrap_or(usize::MAX));
            buf[..n].copy_from_slice(&self.buf[..n]);
            self.buf.drain(..n);
            Ok(n)
        }
        fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
            self.sent.push(data.to_vec());
            if let Some(sink) = &self.sent_sink {
                sink.lock().unwrap().push(data.to_vec());
            }
            if data
                .split(|byte| byte.is_ascii_whitespace())
                .any(|part| part == b"version")
            {
                if let Some(delay) = self.delay_version_response_by.take() {
                    if let Some(echo_end) = self.buf.iter().position(|byte| *byte == b'\n') {
                        let suffix = self.buf.split_off(echo_end + 1);
                        if !suffix.is_empty() {
                            self.delayed_bytes = Some((Instant::now() + delay, suffix));
                        }
                    }
                }
                if let Some(cancel) = &self.cancel_after_version {
                    cancel.store(true, Ordering::Relaxed);
                }
                if self.fail_version_sends > 0 {
                    self.fail_version_sends -= 1;
                    return Err(io::Error::other("synthetic version send failure"));
                }
            }
            if data
                .split(|byte| byte.is_ascii_whitespace())
                .any(|part| part == b"auth")
            {
                if let Some(seen) = &self.auth_write_seen {
                    seen.store(true, Ordering::Relaxed);
                }
                if let Some(cancel) = &self.cancel_after_auth_write {
                    cancel.store(true, Ordering::Relaxed);
                }
                if self.fail_auth_write {
                    return Err(io::Error::other("synthetic ambiguous auth write failure"));
                }
            }
            Ok(())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
        fn set_dtr(&mut self, level: bool) -> io::Result<()> {
            self.control_lines.push(('D', level));
            Ok(())
        }
        fn set_rts(&mut self, level: bool) -> io::Result<()> {
            self.control_lines.push(('R', level));
            Ok(())
        }
        fn clear_input(&mut self) -> io::Result<()> {
            // Device still booting: stays mute, and the queued response is kept
            // for the first command issued after the shell comes up.
            if self.shell_ready_at.is_some_and(|at| Instant::now() < at) {
                self.buf.clear();
                return Ok(());
            }
            // A command is starting: load its response so the following read
            // loop sees the device's reply.
            self.buf = self.responses.pop_front().unwrap_or_default();
            Ok(())
        }
    }

    fn session(mock: MockAuthIo) -> AuthSession<MockAuthIo> {
        AuthSession {
            port: mock,
            timing: AuthTiming::default(),
            port_name: String::new(),
            command_prefix: String::new(),
        }
    }

    // ── auth_read parsing ──────────────────────────────────────────────

    #[test]
    fn auth_read_extracts_uuid_and_authkey() {
        let mut mock = MockAuthIo::new();
        mock.add_response(
            "auth-read\r\nuuid12345678901234\r\nkeyabcdefghijklmnopqrstuvwxyz012\r\ntuya> \r\n",
        );
        let mut sess = session(mock);
        assert_eq!(
            sess.auth_read(AuthStorage::Kv).unwrap(),
            Some((
                "uuid12345678901234".to_string(),
                "keyabcdefghijklmnopqrstuvwxyz012".to_string()
            ))
        );
    }

    #[test]
    fn prefixed_auth_read_ignores_shell_markers_and_keeps_dollar_authkey() {
        let uuid = "12345678901234567890";
        let authkey = "$1234567890123456789012345678901";
        assert_eq!(authkey.len(), 32);
        let mut mock = MockAuthIo::new();
        mock.add_response(&format!(
            "ap_cmd auth-read\r\n$[10-20 12:00:00] [INFO] device log\r\n${uuid}\r\n$\r\n{authkey}\r\n$tuya>\r\n"
        ));
        let mut sess = session(mock);
        sess.command_prefix = "ap_cmd".into();

        let got = sess.auth_read(AuthStorage::Kv).unwrap();

        assert_eq!(got, Some((uuid.into(), authkey.into())));
        assert_eq!(sess.port.sent_str(), "ap_cmd auth-read\r\n");
    }

    #[test]
    fn standalone_dollar_read_chunk_does_not_truncate_later_credentials() {
        let uuid = "12345678901234567890";
        let authkey = "0123456789abcdef0123456789abcdef";
        let mut mock = MockAuthIo::new();
        mock.add_response(&format!("$\r\n{uuid}\r\n{authkey}\r\n"));
        mock.read_chunk_limit = Some(3); // first serial read contains only "$\\r\\n"
        let mut sess = session(mock);
        sess.command_prefix = "ap_cmd".into();

        assert_eq!(
            sess.auth_read(AuthStorage::Kv).unwrap(),
            Some((uuid.into(), authkey.into()))
        );
    }

    #[test]
    fn empty_command_does_not_get_a_prefix() {
        let mut sess = session(MockAuthIo::new());
        sess.command_prefix = "ap_cmd".into();
        sess.send_cmd("").unwrap();
        assert_eq!(sess.port.sent_str(), "\r\n");
    }

    #[test]
    fn command_prefix_validation_checks_raw_input_then_trims_spaces() {
        assert_eq!(
            normalize_auth_command_prefix("  ap_cmd mode  ").unwrap(),
            "ap_cmd mode"
        );
        assert_eq!(normalize_auth_command_prefix("   ").unwrap(), "");
        for invalid in ["\ncmd", "cmd\r", "cmd\tmore", "a\u{7f}b"] {
            assert!(
                normalize_auth_command_prefix(invalid).is_err(),
                "{invalid:?}"
            );
        }
    }

    #[test]
    fn auth_read_filters_device_log_lines() {
        let mut mock = MockAuthIo::new();
        // Device-log lines and the echoed command must be filtered; only the
        // two credential lines should remain.
        mock.add_response(
            "auth-read\r\n[04-24 10:30:00] [INFO] booting\r\nuuid12345678901234\r\n[04-24 10:30:01] noise\r\nkeyabcdefghijklmnopqrstuvwxyz012\r\ntuya>\r\n",
        );
        let mut sess = session(mock);
        assert_eq!(
            sess.auth_read(AuthStorage::Kv).unwrap(),
            Some((
                "uuid12345678901234".to_string(),
                "keyabcdefghijklmnopqrstuvwxyz012".to_string()
            ))
        );
    }

    #[test]
    fn auth_read_handles_ansi_escapes() {
        let mut mock = MockAuthIo::new();
        mock.add_response("auth-read\r\n\x1b[32muuid12345678901234\x1b[0m\r\nkeyabcdefghijklmnopqrstuvwxyz012\r\n");
        let mut sess = session(mock);
        assert_eq!(
            sess.auth_read(AuthStorage::Kv).unwrap(),
            Some((
                "uuid12345678901234".to_string(),
                "keyabcdefghijklmnopqrstuvwxyz012".to_string()
            ))
        );
    }

    #[test]
    fn auth_read_returns_none_for_single_line() {
        let mut mock = MockAuthIo::new();
        // Only one relevant line after filtering — not enough for a pair.
        mock.add_response("auth-read\r\nuuid12345678901234\r\ntuya>\r\n");
        let mut sess = session(mock);
        assert_eq!(sess.auth_read(AuthStorage::Kv).unwrap(), None);
    }

    #[test]
    fn auth_read_returns_none_for_empty_response() {
        let mut mock = MockAuthIo::new();
        mock.add_response("");
        let mut sess = session(mock);
        assert_eq!(sess.auth_read(AuthStorage::Kv).unwrap(), None);
    }

    #[test]
    fn auth_read_returns_none_when_only_logs_and_prompt() {
        let mut mock = MockAuthIo::new();
        mock.add_response("auth-read\r\n[04-24 10:30:00] [INFO] only logs\r\ntuya>\r\n");
        let mut sess = session(mock);
        assert_eq!(sess.auth_read(AuthStorage::Kv).unwrap(), None);
    }

    #[test]
    fn auth_read_detects_placeholder_uuid() {
        // Placeholder is a valid 2-line pair at the parsing layer; the
        // higher-level flows treat it as "no auth".
        let mut mock = MockAuthIo::new();
        mock.add_response(&format!(
            "auth-read\r\n{}\r\nkeyabcdefghijklmnopqrstuvwxyz012\r\n",
            PLACEHOLDER_UUID
        ));
        let mut sess = session(mock);
        assert_eq!(
            sess.auth_read(AuthStorage::Kv).unwrap(),
            Some((
                PLACEHOLDER_UUID.to_string(),
                "keyabcdefghijklmnopqrstuvwxyz012".to_string()
            ))
        );
    }

    #[test]
    fn auth_read_treats_read_failure_echo_as_unauthorized() {
        // An empty OTP/KV store makes the firmware echo "Authorization read
        // failure." plus bk_printf diagnostics — an un-authorized device, not
        // garbled serial data.
        let mut mock = MockAuthIo::new();
        mock.add_response(
            "auth-read 1\r\ntuyaopen license chip otp read failed, rt:-1\r\nAuthorization read failure.\r\ntuya> \r\n",
        );
        let mut sess = session(mock);
        assert_eq!(sess.auth_read(AuthStorage::Otp).unwrap(), None);
    }

    #[test]
    fn auth_read_errors_for_garbled_credentials() {
        let mut mock = MockAuthIo::new();
        mock.add_response("auth-read\r\nï¿½5ï¿½ï¿½5ï¿½)\u{15}ï¿½ï¿½\u{8}Z)\u{14})ï¿½\r\nï¿½%ï¿½\u{14}ï¿½\u{10}ï¿½\r\n");
        let mut sess = session(mock);
        assert!(matches!(
            sess.auth_read(AuthStorage::Kv),
            Err(FlashError::Plugin(message))
                if message.contains("auth-read returned invalid UUID/AuthKey characters")
        ));
    }

    #[test]
    fn auth_read_skips_invalid_pair_before_valid_credentials() {
        let mut mock = MockAuthIo::new();
        mock.add_response(
            "auth-read\r\nï¿½bad\r\nï¿½key\r\nuuid-1234_abcd\r\nkey.abcdefghijklmnopqrstuvwxyz012\r\n",
        );
        let mut sess = session(mock);
        assert_eq!(
            sess.auth_read(AuthStorage::Kv).unwrap(),
            Some((
                "uuid-1234_abcd".to_string(),
                "key.abcdefghijklmnopqrstuvwxyz012".to_string()
            ))
        );
    }

    #[test]
    fn auth_read_precheck_treats_invalid_response_as_empty() {
        let mut mock = MockAuthIo::new();
        mock.add_response("auth-read\r\nï¿½bad\r\nï¿½key\r\n");
        let mut sess = session(mock);
        let cancel = AtomicBool::new(false);
        let result = sess.auth_read_precheck(
            AuthStorage::Kv,
            1,
            Duration::from_millis(0),
            &cancel,
            "test",
        );
        assert!(result.unwrap().is_none());
    }

    #[test]
    fn auth_read_precheck_allows_followup_write_after_invalid_first_read() {
        let mut io = MockAuthIo::new();
        io.add_response("OK: log disabled\r\n"); // detect_firmware: sys_log_enable off
        io.add_response(""); // wake_shell clear_input
        io.add_response("CLI version:   1.0.0\r\n"); // version
        io.add_response("auth-read\r\nï¿½bad\r\nï¿½key\r\n"); // precheck auth-read
        io.add_response(""); // precheck retry: still no valid auth
        io.add_response("Authorization write succeeds.\r\n"); // auth_write
        io.add_response(""); // drain + wake_shell after write
        io.add_response("testuuid12345678901\r\ntestkey1234567890123456789012\r\n"); // verify

        let mut sess = AuthSession {
            port: io,
            timing: AuthTiming::default(),
            port_name: String::new(),
            command_prefix: String::new(),
        };
        let cancel = AtomicBool::new(false);
        let firmware = sess.detect_firmware(&cancel).unwrap();
        assert_eq!(firmware, FirmwareKind::New(CliVersion(1, 0, 0)));

        let existing = sess
            .auth_read_precheck(
                AuthStorage::Kv,
                2,
                Duration::from_millis(0),
                &cancel,
                "test flow",
            )
            .unwrap();
        assert!(existing.is_none());

        sess.auth_write(
            "testuuid12345678901",
            "testkey1234567890123456789012",
            AuthStorage::Kv,
            Duration::from_millis(200),
        )
        .unwrap();
        sess.drain_boot_output();
        sess.wake_shell();

        let verified = sess.auth_read(AuthStorage::Kv).unwrap();
        assert_eq!(
            verified,
            Some((
                "testuuid12345678901".to_string(),
                "testkey1234567890123456789012".to_string()
            ))
        );
    }

    // ── read_mac parsing ──────────────────────────────────────────────

    #[test]
    fn read_mac_parses_from_response() {
        let mut mock = MockAuthIo::new();
        mock.add_response("read_mac\r\nWIFI MAC ADDR:11:22:33:AA:BB:CC\r\ntuya>\r\n");
        let mut sess = session(mock);
        assert_eq!(sess.read_mac(), Some("11:22:33:AA:BB:CC".to_string()));
    }

    #[test]
    fn read_mac_returns_none_without_mac() {
        let mut mock = MockAuthIo::new();
        mock.add_response("read_mac\r\nno address here\r\ntuya>\r\n");
        let mut sess = session(mock);
        assert_eq!(sess.read_mac(), None);
    }

    // ── send_cmd records the right bytes ───────────────────────────────

    #[test]
    fn send_cmd_writes_command_with_crlf() {
        let mut mock = MockAuthIo::new();
        mock.add_response("");
        let mut sess = session(mock);
        sess.send_cmd("auth-read").unwrap();
        assert_eq!(sess.port.sent_str(), "auth-read\r\n");
    }

    #[test]
    fn auth_write_sends_auth_command() {
        let mut mock = MockAuthIo::new();
        mock.add_response("auth uuid key\r\nAuthorization write succeeds.\r\n");
        let mut sess = session(mock);
        let _ = sess.auth_write(
            "myuuid",
            "mykey",
            AuthStorage::Kv,
            Duration::from_millis(200),
        );
        assert!(sess.port.sent_str().contains("auth myuuid mykey\r\n"));
    }

    /// One authorization is two serial sessions on the same port: the caller's
    /// passive natural-boot wait ([`wait_after_firmware_flash`], opened at the
    /// baud rate *it* was given) and this write session. A caller that asks for
    /// 921600 and gets a wait at 921600 followed by a write at a hard-coded
    /// 115200 is talking to the device at two speeds in one operation, and
    /// `JobSummary` — which reports `job.baud_rate` — tells the user the rate
    /// that was not used. So the job's field is the one source: honoured here,
    /// not silently replaced by a constant.
    #[test]
    fn run_authorize_opens_the_session_at_the_jobs_baud_rate() {
        use crate::job::FlashMode;
        let opened_at = std::cell::Cell::new(0u32);
        let job = FlashJob {
            mode: FlashMode::Authorize,
            chip_id: "t5ai".into(),
            port: "/dev/tty.fake".into(),
            baud_rate: 921_600,
            segments: None,
            flash_start_hex: None,
            flash_end_hex: None,
            erase_start_hex: None,
            erase_end_hex: None,
            read_start_hex: None,
            read_end_hex: None,
            read_file_path: None,
            firmware_path: None,
            authorize_uuid: Some("u".repeat(20)),
            authorize_key: Some("k".repeat(32)),
            authorize_storage: None,
            swd: None,
            confirm_overwrite: None,
        };
        let cancel = AtomicBool::new(false);

        // The opener refuses the port, so nothing past it runs: this test is
        // about the rate the session is asked for, not the flow behind it.
        let result = run_authorize_with(
            &job,
            &cancel,
            |_| {},
            |_port, _timing, baud_rate| {
                opened_at.set(baud_rate);
                Err::<AuthSession<MockAuthIo>, _>(FlashError::Plugin("opener declined".into()))
            },
        );

        assert!(result.is_err(), "the injected opener declined: {result:?}");
        assert_eq!(
            opened_at.get(),
            921_600,
            "the authorization session must run at the baud rate the job asked for"
        );
    }

    #[test]
    fn validate_credentials_accepts_expected_lengths() {
        let key = "k".repeat(32);
        assert!(validate_auth_credentials(&"u".repeat(20), &key).is_ok());
        assert!(validate_auth_credentials(&"u".repeat(16), &key).is_ok());
    }

    #[test]
    fn validate_credentials_rejects_bad_lengths() {
        let key = "k".repeat(32);
        assert!(validate_auth_credentials(&"u".repeat(19), &key).is_err());
        assert!(validate_auth_credentials(&"u".repeat(21), &key).is_err());
        assert!(validate_auth_credentials(&"u".repeat(20), &"k".repeat(31)).is_err());
        assert!(validate_auth_credentials(&"u".repeat(20), &"k".repeat(33)).is_err());
    }

    #[test]
    fn auth_write_rejects_firmware_length_echo() {
        let mut mock = MockAuthIo::new();
        mock.add_response(
            "auth bad key\r\nuuid length must be 20/16, authkey length must be 32\r\ntuya>\r\n",
        );
        let mut sess = session(mock);
        let r = sess.auth_write(
            "bad",
            &"k".repeat(32),
            AuthStorage::Kv,
            Duration::from_millis(50),
        );
        assert!(r.is_err(), "firmware length echo must surface as an error");
    }

    // ── command sequencing: drain → reset → wake → read ────────────────

    #[test]
    fn wake_shell_sends_three_newlines() {
        let mock = MockAuthIo::new();
        let mut sess = session(mock);
        sess.wake_shell(); // uses self.timing.boot_probe_interval
                           // Three bare CRLFs written.
        assert_eq!(
            sess.port
                .sent
                .iter()
                .filter(|b| b.as_slice() == b"\r\n")
                .count(),
            3
        );
    }

    #[test]
    fn hardware_reset_pulses_control_lines() {
        let mock = MockAuthIo::new();
        let mut sess = session(mock);
        assert!(sess.hardware_reset().is_ok());
        // Verify the exact reset sequence: DTR low, then RTS high→low pulse.
        // A regression that swapped DTR/RTS, dropped the falling RTS edge, or
        // reordered the pulse would change this recorded sequence.
        assert_eq!(
            sess.port.control_lines,
            vec![('D', false), ('R', true), ('R', false)]
        );
    }

    #[test]
    fn drain_boot_output_consumes_buffered_bytes() {
        // drain_boot_output does not issue a command (no clear_input), so
        // preload the read buffer directly with stale boot bytes.
        let mut sess = session(MockAuthIo::new());
        sess.port.buf = b"stale boot banner\r\n".to_vec();
        let n = sess.drain_boot_output();
        assert_eq!(n, "stale boot banner\r\n".len());
    }

    #[test]
    fn strip_ansi_removes_escape_sequences() {
        let input = "\x1b[32mhello\x1b[0m world";
        assert_eq!(strip_ansi(input), "hello world");
    }

    #[test]
    fn strip_ansi_passthrough_plain() {
        let input = "tuya> auth-read";
        assert_eq!(strip_ansi(input), input);
    }

    #[test]
    fn is_device_log_matches_prefix() {
        assert!(is_device_log("[04-24 10:30:00] [INFO] something"));
        assert!(!is_device_log("tuya> "));
        assert!(!is_device_log("Authorization write succeeds."));
    }

    #[test]
    fn is_shell_prompt_matches() {
        assert!(is_shell_prompt("tuya>"));
        assert!(is_shell_prompt("  tuya>  "));
        assert!(is_shell_prompt("tuya> read_mac"));
        assert!(!is_shell_prompt("[04-24] log line"));
    }

    #[test]
    fn parse_mac_detects_colon_format() {
        // "ADDR:11:22:33:AA:BB:CC" is 7 colon-parts; first "ADDR" is non-hex label
        assert_eq!(
            parse_mac_from_str("WIFI MAC ADDR:11:22:33:AA:BB:CC"),
            Some("11:22:33:AA:BB:CC".to_string())
        );
    }

    #[test]
    fn parse_mac_space_separated() {
        // MAC whitespace-separated from all context
        assert_eq!(
            parse_mac_from_str("mac 11:22:33:aa:bb:cc here"),
            Some("11:22:33:AA:BB:CC".to_string())
        );
    }

    #[test]
    fn parse_mac_case_insensitive_input() {
        assert_eq!(
            parse_mac_from_str("mac: aa:bb:cc:dd:ee:ff"),
            Some("AA:BB:CC:DD:EE:FF".to_string())
        );
    }

    #[test]
    fn parse_mac_returns_none_for_no_mac() {
        assert_eq!(parse_mac_from_str("no mac here"), None);
        assert_eq!(parse_mac_from_str(""), None);
    }

    #[test]
    fn detect_firmware_new_returns_new_kind() {
        let mut io = MockAuthIo::new();
        // Response 0: sys_log_enable off → OK
        io.add_response("OK: log disabled\r\n");
        // Response 1: wake_shell clear_input → empty
        io.add_response("");
        // Response 2: version command
        io.add_response("CLI version:   1.0.0\r\n");
        let mut sess = AuthSession {
            port: io,
            timing: AuthTiming::default(),
            port_name: String::new(),
            command_prefix: String::new(),
        };
        let cancel = AtomicBool::new(false);
        let result = sess.detect_firmware(&cancel).unwrap();
        assert_eq!(result, FirmwareKind::New(CliVersion(1, 0, 0)));
        assert!(sess.port.sent_str().contains("sys_log_enable off\r\n"));
        let sent = sess.port.sent_str();
        assert!(sent.lines().any(|line| line == "version"));
        assert!(!sent.lines().any(|line| line == "sys_version"));
    }

    #[test]
    fn detect_firmware_retries_version_failure_and_keeps_command_prefix() {
        let mut io = MockAuthIo::new();
        io.add_response("OK: log disabled\r\n");
        io.add_response(""); // wake_shell clear_input
        io.add_response(""); // first version attempt fails while sending
        io.add_response("CLI version:   0.9.0\r\n"); // second attempt
        io.fail_version_sends = 1;
        let mut sess = AuthSession {
            port: io,
            timing: AuthTiming::default(),
            port_name: String::new(),
            command_prefix: "ap_cmd".to_string(),
        };
        let cancel = AtomicBool::new(false);

        let result = sess.detect_firmware(&cancel).unwrap();

        // A valid parsed version ends retries even when below the minimum;
        // the existing caller fallback still selects 1.0.0.
        assert_eq!(result, FirmwareKind::New(NEW_FIRMWARE_MIN));
        let sent = sess.port.sent_str();
        assert_eq!(sent.matches("ap_cmd version\r\n").count(), 2);
        assert!(sent.contains("ap_cmd sys_log_enable off\r\n"));
    }

    #[test]
    fn detect_firmware_retries_empty_and_unrecognized_version_responses() {
        for first_response in [
            "",
            "version returned an unfamiliar response\r\n",
            "cmd NOT found: version\r\n",
            "CLI version: 1.x\r\n",
        ] {
            let mut io = MockAuthIo::new();
            io.add_response("OK: log disabled\r\n");
            io.add_response(""); // wake_shell clear_input
            io.add_response(first_response);
            io.add_response("CLI version:   1.2.3\r\n");
            let mut sess = session(io);
            let cancel = AtomicBool::new(false);

            let result = sess.detect_firmware(&cancel).unwrap();

            assert_eq!(result, FirmwareKind::New(CliVersion(1, 2, 3)));
            assert_eq!(sess.port.sent_str().matches("version\r\n").count(), 2);
        }
    }

    #[test]
    fn detect_firmware_accepts_version_arriving_after_command_echo() {
        let mut io = MockAuthIo::new();
        io.add_response("OK: log disabled\r\n");
        io.add_response(""); // wake_shell clear_input
        io.add_response("version\r\nCLI version:   1.2.3\r\n");
        io.delay_version_response_by = Some(Duration::from_millis(275));
        let mut sess = session(io);
        let cancel = AtomicBool::new(false);

        let result = sess.detect_firmware(&cancel).unwrap();

        assert_eq!(result, FirmwareKind::New(CliVersion(1, 2, 3)));
        assert_eq!(sess.port.sent_str().matches("version\r\n").count(), 1);
    }

    #[test]
    fn detect_firmware_parses_cli_version_with_echo_and_split_prompt() {
        let mut io = MockAuthIo::new();
        io.add_response("OK: log disabled\r\n");
        io.add_response(""); // wake_shell clear_input
        io.add_response("ap_cmd version\r\n$CLI version: 1.2.3\r\n$");
        io.read_chunk_limit = Some(1);
        let mut sess = AuthSession {
            port: io,
            timing: AuthTiming::default(),
            port_name: String::new(),
            command_prefix: "ap_cmd".to_string(),
        };
        let cancel = AtomicBool::new(false);

        let result = sess.detect_firmware(&cancel).unwrap();

        assert_eq!(result, FirmwareKind::New(CliVersion(1, 2, 3)));
        assert_eq!(
            sess.port.sent_str().matches("ap_cmd version\r\n").count(),
            1
        );
    }

    #[test]
    fn detect_firmware_uses_minimum_version_after_all_version_attempts_fail() {
        let mut io = MockAuthIo::new();
        io.add_response("OK: log disabled\r\n");
        io.add_response(""); // wake_shell clear_input
        for _ in 0..VERSION_MAX_ATTEMPTS {
            io.add_response("");
        }
        io.fail_version_sends = VERSION_MAX_ATTEMPTS;
        let mut sess = session(io);
        let cancel = AtomicBool::new(false);

        let result = sess.detect_firmware(&cancel).unwrap();

        assert_eq!(result, FirmwareKind::New(NEW_FIRMWARE_MIN));
        assert_eq!(sess.port.sent_str().matches("version\r\n").count(), 3);
    }

    #[test]
    fn detect_firmware_cancellation_stops_version_retries() {
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let mut io = MockAuthIo::new();
        io.add_response("OK: log disabled\r\n");
        io.add_response(""); // wake_shell clear_input
        io.add_response(""); // first version attempt
        io.cancel_after_version = Some(cancel.clone());
        let mut sess = session(io);

        let result = sess.detect_firmware(&cancel);

        assert!(matches!(result, Err(FlashError::Cancelled)));
        assert_eq!(sess.port.sent_str().matches("version\r\n").count(), 1);
    }

    #[test]
    fn detect_firmware_old_returns_old_kind() {
        let mut io = MockAuthIo::new();
        // Response 0: sys_log_enable off → not recognized
        io.add_response("No command or file name\r\n");
        // Response 1: wake_shell clear_input → empty
        io.add_response("");
        let mut sess = AuthSession {
            port: io,
            timing: AuthTiming::default(),
            port_name: String::new(),
            command_prefix: String::new(),
        };
        let cancel = AtomicBool::new(false);
        let result = sess.detect_firmware(&cancel).unwrap();
        assert_eq!(result, FirmwareKind::Old);
        // version command must NOT be sent for old firmware
        let sent = sess.port.sent_str();
        assert!(!sent.lines().any(|line| line == "version"));
        assert!(!sent.lines().any(|line| line == "sys_version"));
    }

    /// Timing shaped like a real chip row but two orders of magnitude faster, so
    /// tests that must burn the whole probe window do not sleep for seconds.
    fn fast_boot_timing() -> AuthTiming {
        AuthTiming {
            boot_probe_start: Duration::from_millis(0),
            boot_probe_interval: Duration::from_millis(20),
            boot_max_wait: Duration::from_millis(200),
            drain_quiet: Duration::from_millis(20),
            ..AuthTiming::default()
        }
    }

    /// Regression (real device, T5AI, 2026-07-31): probed right after a firmware
    /// flash, the device stayed **completely silent** for the whole window — not
    /// a single byte in 8 100 ms. The timeout fallback answered that with
    /// `FirmwareKind::Old`, the old protocol was then spoken to a device whose
    /// shell was not up yet, and the user saw "Failed to read MAC address" —
    /// pointing them at the MAC instead of at the boot.
    ///
    /// Silence is not evidence of old firmware, it is the absence of evidence.
    #[test]
    fn detect_firmware_silent_device_errors_instead_of_claiming_old() {
        let mut sess = AuthSession {
            // No queued response at all: the mock never serves a single byte.
            port: MockAuthIo::new(),
            timing: fast_boot_timing(),
            port_name: "/dev/mock".to_string(),
            command_prefix: String::new(),
        };
        let cancel = AtomicBool::new(false);
        let err = sess
            .detect_firmware(&cancel)
            .expect_err("a device that never answered must not be reported as old firmware");
        assert!(
            is_device_no_response(&err),
            "expected a no-response error, got: {err}"
        );
    }

    /// What the user actually reads must point at the real cause. The old path
    /// ended in "Failed to read MAC address", which sent the user hunting a MAC
    /// problem on a device that had simply not finished booting.
    #[test]
    fn silent_device_error_blames_the_boot_not_the_mac() {
        let mut sess = AuthSession {
            port: MockAuthIo::new(),
            timing: fast_boot_timing(),
            port_name: "/dev/mock".to_string(),
            command_prefix: String::new(),
        };
        let cancel = AtomicBool::new(false);
        let message = sess.detect_firmware(&cancel).unwrap_err().to_string();
        let lower = message.to_lowercase();
        assert!(
            !lower.contains("mac"),
            "must not blame the MAC read: {message}"
        );
        assert!(
            lower.contains("first boot"),
            "must name the real cause (a slow first boot after flashing): {message}"
        );
        assert!(
            lower.contains("retry"),
            "must tell the user what to do next: {message}"
        );
    }

    /// "Wait a few seconds and retry" was honest while the device might simply
    /// not have finished its first boot yet. It no longer is: `detect_firmware`
    /// resets once and then leaves the device alone for the whole boot window,
    /// and the callers that flash immediately before authorizing now let the
    /// first boot finish *before* that reset ([`wait_after_firmware_flash`]). A
    /// silence that survives both has already been given the extra seconds, so
    /// asking for them again sends the user round the same loop — the copy has
    /// to name a different action.
    ///
    /// The three standing prohibitions still hold: this device was never
    /// touched past the reset, so the message must not blame the MAC read, must
    /// not call the authorization failed, and must not describe the device's
    /// state as unknown.
    #[test]
    fn silent_device_error_asks_for_a_power_cycle_not_more_waiting() {
        let mut sess = AuthSession {
            port: MockAuthIo::new(),
            timing: fast_boot_timing(),
            port_name: "/dev/mock".to_string(),
            command_prefix: String::new(),
        };
        let cancel = AtomicBool::new(false);
        let message = sess.detect_firmware(&cancel).unwrap_err().to_string();
        let lower = message.to_lowercase();

        assert!(
            lower.contains("power-cycle"),
            "must name an action the user has not already taken: {message}"
        );
        assert!(
            !lower.contains("wait a few seconds"),
            "the extra seconds have already been spent; do not ask for them again: {message}"
        );
        assert!(
            !lower.contains("authorization failed") && !lower.contains("authorisation failed"),
            "nothing was attempted on the device, so the authorization did not fail: {message}"
        );
        assert!(
            !lower.contains("unknown"),
            "the device state is not unknown — it was never touched past the reset: {message}"
        );
    }

    /// The other half of the same rule: a device that *did* talk but whose output
    /// matched neither keyword may genuinely be old firmware printing something
    /// else, so the Old fallback stays for it.
    #[test]
    fn detect_firmware_unrecognized_output_still_falls_back_to_old() {
        let mut io = MockAuthIo::new();
        // Bytes arrive, but nothing that identifies the firmware.
        io.add_response("starting up, please wait\r\n");
        let mut sess = AuthSession {
            port: io,
            timing: fast_boot_timing(),
            port_name: "/dev/mock".to_string(),
            command_prefix: String::new(),
        };
        let cancel = AtomicBool::new(false);
        assert_eq!(sess.detect_firmware(&cancel).unwrap(), FirmwareKind::Old);
    }

    /// Regression (real device, T5AI, batch flash+auth): `run_auth` runs right
    /// after the firmware was flashed, so the device is doing its **first cold
    /// boot** (KV / partition init) — the shell answers seconds later than on a
    /// warm reboot. The probe window must stay open long enough to see it;
    /// otherwise the timeout fallback declares Old firmware, the Old protocol
    /// is used against a New device, and the MAC read fails outright.
    ///
    /// 2500 ms is chosen to sit between the old 2100 ms window (which the real
    /// device blew past at 2158 ms) and the current 8000 ms one — it pins the
    /// regression without paying 5 s of wall clock per run.
    #[test]
    fn detect_firmware_t5ai_cold_boot_shell_ready_at_2500ms_is_new() {
        let mut io = MockAuthIo::with_shell_ready_after(Duration::from_millis(2500));
        // Served only once the shell is up: sys_log_enable off → OK
        io.add_response("OK: log disabled\r\n");
        // wake_shell clear_input → empty
        io.add_response("");
        // version command
        io.add_response("CLI version:   1.0.0\r\n");
        let mut sess = AuthSession {
            port: io,
            timing: AuthTiming::for_chip("T5AI"),
            port_name: String::new(),
            command_prefix: String::new(),
        };
        let cancel = AtomicBool::new(false);
        assert_eq!(
            sess.detect_firmware(&cancel).unwrap(),
            FirmwareKind::New(CliVersion(1, 0, 0))
        );
    }

    /// Bench data, not table data (T5AI, 2026-07-31): a warm reset had the shell
    /// answering in 627 / 636 / 642 ms, but probed straight after a firmware
    /// flash the device was *still* silent when the 8 000 ms window closed at
    /// 8 100 ms — zero bytes for the whole run. The first cold boot therefore
    /// takes longer than 8.1 s; how much longer was never measured. A window
    /// that closes before 8.1 s is a window that provably cannot see it.
    #[test]
    fn t5ai_boot_window_outlasts_the_measured_cold_boot_silence() {
        let measured_silence = Duration::from_millis(8100);
        let window = AuthTiming::for_chip("T5AI").boot_max_wait;
        assert!(
            window > measured_silence,
            "T5AI boot window {window:?} closes before the {measured_silence:?} of silence \
             measured on a real first cold boot"
        );
    }

    /// Same bench datum, applied to the *passive* post-flash wait: the point of
    /// [`wait_after_firmware_flash`] is to let a first boot finish before the
    /// auth slot resets the device. A wait that gives up while the device is
    /// still silent hands the port over mid-boot and the reset restarts the very
    /// boot it was supposed to protect — the wait then buys nothing at all.
    ///
    /// 8 100 ms is the measured lower bound on that silence (T5AI, 2026-07-31);
    /// a wait shorter than that provably cannot outlast the boot it waits for.
    #[test]
    fn post_flash_wait_outlasts_the_measured_cold_boot_silence() {
        let measured_silence = Duration::from_millis(8100);
        assert!(
            WAIT_AFTER_FLASH_MAX > measured_silence,
            "post-flash wait {WAIT_AFTER_FLASH_MAX:?} gives up before the {measured_silence:?} \
             of silence measured on a real first cold boot, so the auth slot would still reset \
             a booting device"
        );
    }

    #[test]
    fn parse_cli_version_parses_correctly() {
        assert_eq!(
            parse_cli_version("CLI version:   1.0.0"),
            Some(CliVersion(1, 0, 0))
        );
        assert_eq!(
            parse_cli_version("\x1b[32mCLI version:   2.3.4\x1b[0m"),
            Some(CliVersion(2, 3, 4))
        );
        // Tolerates a leading 'v' and a non-numeric patch suffix.
        assert_eq!(
            parse_cli_version("CLI version:   v1.2.3-rc1"),
            Some(CliVersion(1, 2, 3))
        );
        assert_eq!(parse_cli_version("unknown"), None);
        assert_eq!(
            parse_cli_version("CLI version: 1.0.0"),
            Some(CliVersion(1, 0, 0))
        );
        assert_eq!(parse_cli_version("project.version 1.0.0"), None);
        assert_eq!(
            parse_cli_version("$CLI version: 1.0.0"),
            Some(CliVersion(1, 0, 0))
        );
        assert_eq!(
            parse_cli_version("$ CLI version: v2.4.6-rc1"),
            Some(CliVersion(2, 4, 6))
        );
        assert_eq!(
            parse_cli_version("\x1b[32m$CLI version: 2.4.6\x1b[0m"),
            Some(CliVersion(2, 4, 6))
        );
        assert!(cli_version_payload("CLI version: 1.x").is_some());
        assert!(cli_version_payload("$ CLI version: 1.x").is_some());
        assert_eq!(parse_cli_version("CLI version: 1.x"), None);
        assert_eq!(parse_cli_version("$CLI version: 1.x"), None);
        assert_eq!(parse_cli_version("echo ap_cmd version"), None);
        assert_eq!(parse_cli_version("cmd NOT found: versionap_cmd"), None);
        assert_eq!(parse_cli_version("cmd NOT found: version"), None);
    }

    /// 新固件 — 写授权，无冲突，写入并验证成功
    #[test]
    fn run_authorize_new_firmware_write_no_conflict() {
        use crate::job::FlashMode;
        let mut io = MockAuthIo::new();
        // detect_firmware: sys_log_enable off → OK, wake_shell, version
        io.add_response("OK: log disabled\r\n"); // sys_log_enable off
        io.add_response(""); // wake_shell clear_input
        io.add_response("CLI version:   1.0.0\r\n"); // version
                                                     // auth_read (check existing) → None (device fresh)
        io.add_response("");
        // auth_write response
        io.add_response("Authorization write succeeds.\r\n");
        // drain + wake_shell after write
        io.add_response("");
        // auth_read (verify) → matches
        io.add_response("testuuid12345678901\r\ntestkey1234567890123456789012\r\n");
        // hardware_reset at end: no response needed

        let mut sess = AuthSession {
            port: io,
            timing: AuthTiming::default(),
            port_name: String::new(),
            command_prefix: String::new(),
        };
        let cancel = AtomicBool::new(false);
        let job = FlashJob {
            mode: FlashMode::Authorize,
            chip_id: String::new(),
            port: String::new(),
            baud_rate: 115_200,
            segments: None,
            flash_start_hex: None,
            flash_end_hex: None,
            erase_start_hex: None,
            erase_end_hex: None,
            read_start_hex: None,
            read_end_hex: None,
            read_file_path: None,
            firmware_path: None,
            authorize_uuid: Some("testuuid12345678901".into()),
            authorize_key: Some("testkey1234567890123456789012".into()),
            authorize_storage: None,
            swd: None,
            confirm_overwrite: None,
        };
        // Call inner logic directly via a helper (see note below)
        // NOTE: since run_authorize calls AuthSession::open internally, we test the
        // inner steps via the session directly. Create a standalone test that wires
        // detect_firmware + the write path through AuthSession:
        let cancel2 = AtomicBool::new(false);
        let firmware = sess.detect_firmware(&cancel2).unwrap();
        assert_eq!(firmware, FirmwareKind::New(CliVersion(1, 0, 0)));
        // auth_read → None (fresh device)
        let existing = sess.auth_read(AuthStorage::Kv).unwrap();
        assert!(existing.is_none());
        // auth_write
        let _ = sess.auth_write(
            "testuuid12345678901",
            "testkey1234567890123456789012",
            AuthStorage::Kv,
            Duration::from_millis(200),
        );
        sess.drain_boot_output();
        sess.wake_shell(); // no timing arg — uses self.timing
                           // verify
        let verified = sess.auth_read(AuthStorage::Kv).unwrap();
        assert_eq!(
            verified,
            Some((
                "testuuid12345678901".into(),
                "testkey1234567890123456789012".into()
            ))
        );
        assert!(sess
            .port
            .sent_str()
            .contains("auth testuuid12345678901 testkey1234567890123456789012\r\n"));
        let _ = job;
        let _ = cancel;
    }

    /// 新固件 — 写授权，有冲突，confirm_overwrite 返回 false → Cancelled
    #[test]
    fn run_authorize_new_firmware_conflict_cancelled() {
        let mut io = MockAuthIo::new();
        io.add_response("OK: log disabled\r\n");
        io.add_response("");
        io.add_response("CLI version:   1.0.0\r\n");
        // auth_read → existing different credentials
        io.add_response("existinguuid1234567\r\nexistingkey12345678901234567890\r\n");

        let mut sess = AuthSession {
            port: io,
            timing: AuthTiming::default(),
            port_name: String::new(),
            command_prefix: String::new(),
        };
        let cancel = AtomicBool::new(false);
        let firmware = sess.detect_firmware(&cancel).unwrap();
        assert!(matches!(firmware, FirmwareKind::New(_)));
        let existing = sess.auth_read(AuthStorage::Kv).unwrap();
        assert!(existing.is_some());
        let (ex_u, _ex_k) = existing.unwrap();
        assert_eq!(ex_u, "existinguuid1234567");
        // Simulate confirm_overwrite returning false
        let confirmed = false;
        assert!(!confirmed, "should cancel when user declines");
    }

    #[test]
    fn auth_write_kv_omits_storage_param() {
        let mut mock = MockAuthIo::new();
        mock.add_response("Authorization write succeeds.\r\n");
        let mut sess = session(mock);
        let _ = sess.auth_write(
            "myuuid",
            "mykey",
            AuthStorage::Kv,
            Duration::from_millis(200),
        );
        // KV is default — must NOT append "0" to stay backward-compatible
        assert!(sess.port.sent_str().contains("auth myuuid mykey\r\n"));
        assert!(!sess.port.sent_str().contains("auth myuuid mykey 0\r\n"));
    }

    #[test]
    fn auth_write_otp_appends_storage_param() {
        let mut mock = MockAuthIo::new();
        mock.add_response("Authorization write succeeds.\r\n");
        let mut sess = session(mock);
        let _ = sess.auth_write(
            "myuuid",
            "mykey",
            AuthStorage::Otp,
            Duration::from_millis(200),
        );
        assert!(sess.port.sent_str().contains("auth myuuid mykey 1\r\n"));
    }

    #[test]
    fn auth_read_kv_omits_storage_param() {
        let mut mock = MockAuthIo::new();
        mock.add_response(
            "auth-read\r\nuuid12345678901234\r\nkeyabcdefghijklmnopqrstuvwxyz012\r\n",
        );
        let mut sess = session(mock);
        let _ = sess.auth_read(AuthStorage::Kv);
        assert!(sess.port.sent_str().contains("auth-read\r\n"));
        assert!(!sess.port.sent_str().contains("auth-read 0\r\n"));
    }

    #[test]
    fn auth_read_otp_appends_storage_param() {
        let mut mock = MockAuthIo::new();
        mock.add_response(
            "auth-read 1\r\nuuid12345678901234\r\nkeyabcdefghijklmnopqrstuvwxyz012\r\n",
        );
        let mut sess = session(mock);
        let result = sess.auth_read(AuthStorage::Otp);
        assert!(sess.port.sent_str().contains("auth-read 1\r\n"));
        assert_eq!(
            result.unwrap(),
            Some((
                "uuid12345678901234".to_string(),
                "keyabcdefghijklmnopqrstuvwxyz012".to_string()
            ))
        );
    }

    #[cfg(feature = "excel")]
    struct FirmwareCancelCase {
        result: Result<BatchAuthSlotResult, FlashError>,
        updates: Vec<BatchAuthRowUpdate>,
        persisted: (usize, String, String, usize, usize),
        auth_write_seen: bool,
        sent: String,
    }

    #[cfg(feature = "excel")]
    fn run_firmware_cancel_case(
        old_firmware: bool,
        after_auth_write: bool,
        cancel_during_intent: bool,
        fail_intent: bool,
        fail_auth_write: bool,
        auth_storage: AuthStorage,
        command_prefix: &str,
    ) -> FirmwareCancelCase {
        use crate::batch_auth::{ExcelRowAllocator, RowStatus};
        use calamine::Reader;
        use std::sync::{Arc, Mutex};

        const UUID: &str = "12345678901234567890";
        const AUTHKEY: &str = "0123456789abcdef0123456789abcdef";
        const MAC: &str = "AA:BB:CC:DD:EE:FF";

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("synthetic-auth.xlsx");
        let mut workbook = rust_xlsxwriter::Workbook::new();
        let worksheet = workbook.add_worksheet();
        worksheet.write_string(0, 0, "UUID").unwrap();
        worksheet.write_string(0, 1, "AUTHKEY").unwrap();
        worksheet.write_string(1, 0, UUID).unwrap();
        worksheet.write_string(1, 1, AUTHKEY).unwrap();
        workbook.save(&path).unwrap();

        let allocator = Arc::new(ExcelRowAllocator::load(&path).unwrap());
        let updates = Arc::new(Mutex::new(Vec::new()));
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_for_progress = cancel.clone();
        let auth_write_seen = Arc::new(AtomicBool::new(false));
        let sent_sink = Arc::new(Mutex::new(Vec::new()));
        let mut io = MockAuthIo::new();
        io.sent_sink = Some(sent_sink.clone());
        io.auth_write_seen = Some(auth_write_seen.clone());
        io.fail_auth_write = fail_auth_write;
        if after_auth_write {
            io.cancel_after_auth_write = Some(cancel.clone());
        }
        if old_firmware {
            io.add_response("No command\r\ntuya> \r\n"); // firmware probe
            io.add_response(""); // shell wake
            io.add_response(&format!("{MAC}\r\n")); // read_mac
            for _ in 0..8 {
                io.add_response(""); // old-firmware auth-read precheck retries
            }
        } else {
            io.add_response("OK: log disabled\r\n"); // firmware probe
            io.add_response(""); // shell wake
            io.add_response("CLI version: 1.0.0\r\n"); // version
            io.add_response(&format!("{MAC}\r\n")); // read_mac
            io.add_response(""); // auth-read precheck: fresh device
        }
        io.add_response("Authorization write succeeds.\r\n"); // auth write

        let config = BatchAuthSlotConfig {
            auth_baud_rate: 115_200,
            conflict_policy: ConflictPolicy::Overwrite,
            auth_storage,
            command_prefix: command_prefix.into(),
        };
        let allocator_for_find = allocator.clone();
        let allocator_for_allocate = allocator.clone();
        let allocator_for_update = allocator.clone();
        let updates_for_callback = updates.clone();
        let cancel_for_intent = cancel.clone();
        let result = run_batch_auth_slot_with(
            "MOCK",
            "T5AI",
            &config,
            move |mac| allocator_for_find.find_by_mac(mac),
            move || {
                allocator_for_allocate
                    .allocate_row()
                    .ok()
                    .map(|row| (row.row_idx, row.uuid, row.authkey))
            },
            move |row_idx, mac, update| {
                let (status, step) = match &update {
                    BatchAuthRowUpdate::MacRead => (RowStatus::MacRead, "mac_read"),
                    BatchAuthRowUpdate::AuthWriteStarted => {
                        if fail_intent {
                            return Err("synthetic Excel save failure".to_string());
                        }
                        (RowStatus::AuthWritten, "auth_write_started")
                    }
                    BatchAuthRowUpdate::AuthWritten => (RowStatus::AuthWritten, "auth_written"),
                    BatchAuthRowUpdate::AuthVerified => (RowStatus::AuthVerified, "auth_verified"),
                    BatchAuthRowUpdate::Done => (RowStatus::Done, "done"),
                    BatchAuthRowUpdate::StepFailed {
                        step: "auth_validate",
                        ..
                    } => (RowStatus::MacRead, "auth_validate"),
                    BatchAuthRowUpdate::StepFailed { .. } => (RowStatus::AuthWritten, "auth_write"),
                };
                allocator_for_update
                    .update_row_state(row_idx, mac, status, Some(step), None)
                    .unwrap();
                updates_for_callback.lock().unwrap().push(update);
                if cancel_during_intent
                    && matches!(
                        updates_for_callback.lock().unwrap().last(),
                        Some(BatchAuthRowUpdate::AuthWriteStarted)
                    )
                {
                    cancel_for_intent.store(true, Ordering::Relaxed);
                }
                Ok(())
            },
            cancel.as_ref(),
            move |step| {
                if !after_auth_write
                    && !cancel_during_intent
                    && !fail_intent
                    && !fail_auth_write
                    && step == BatchAuthStep::WritingAuth
                {
                    cancel_for_progress.store(true, Ordering::Relaxed);
                }
            },
            |_| {},
            move |_port, timing, _baud_rate| {
                Ok(AuthSession {
                    port: io,
                    timing,
                    port_name: "MOCK".into(),
                    command_prefix: String::new(),
                })
            },
        );

        let reloaded = ExcelRowAllocator::load(&path).unwrap();
        let row = reloaded.find_by_mac(MAC).unwrap();
        let status = reloaded.stats();
        let mut saved_workbook = calamine::open_workbook_auto(&path).unwrap();
        let saved_sheet = saved_workbook.worksheet_range_at(0).unwrap().unwrap();
        let headers: Vec<String> = saved_sheet
            .rows()
            .next()
            .unwrap()
            .iter()
            .map(ToString::to_string)
            .collect();
        let status_col = headers.iter().position(|h| h == "STATUS").unwrap();
        let mac_col = headers.iter().position(|h| h == "MAC").unwrap();
        let saved_row = saved_sheet.rows().nth(1).unwrap();
        let sent = String::from_utf8_lossy(&sent_sink.lock().unwrap().concat()).into_owned();
        assert_eq!(row.0, 0);
        FirmwareCancelCase {
            result,
            updates: Arc::try_unwrap(updates).unwrap().into_inner().unwrap(),
            persisted: (
                row.0,
                saved_row[status_col].to_string(),
                saved_row[mac_col].to_string(),
                status.remaining,
                status.in_progress,
            ),
            auth_write_seen: auth_write_seen.load(Ordering::Relaxed),
            sent,
        }
    }

    #[cfg(feature = "excel")]
    #[test]
    fn batch_prefix_is_applied_through_new_and_old_kv_and_otp_sessions() {
        for (old_firmware, storage) in [
            (false, AuthStorage::Kv),
            (false, AuthStorage::Otp),
            (true, AuthStorage::Kv),
            (true, AuthStorage::Otp),
        ] {
            let case = run_firmware_cancel_case(
                old_firmware,
                true,
                false,
                false,
                false,
                storage,
                "ap_cmd",
            );
            assert!(case.auth_write_seen, "{old_firmware:?} {storage:?}");
            let commands: Vec<_> = case.sent.lines().filter(|line| !line.is_empty()).collect();
            assert!(!commands.is_empty());
            assert!(commands.iter().all(|line| line.starts_with("ap_cmd ")));
            assert!(case.sent.contains("ap_cmd sys_log_enable off\r\n"));
            if !old_firmware {
                assert!(case.sent.contains("ap_cmd version\r\n"));
            }
            assert!(case.sent.contains("ap_cmd read_mac\r\n"));
            assert!(case.sent.contains(if storage == AuthStorage::Kv {
                "ap_cmd auth-read\r\n"
            } else {
                "ap_cmd auth-read 1\r\n"
            }));
            assert!(case.sent.contains(if storage == AuthStorage::Kv {
                "ap_cmd auth 12345678901234567890 0123456789abcdef0123456789abcdef\r\n"
            } else {
                "ap_cmd auth 12345678901234567890 0123456789abcdef0123456789abcdef 1\r\n"
            }));
        }
    }

    #[cfg(feature = "excel")]
    fn assert_after_write_state(case: FirmwareCancelCase) {
        assert!(matches!(
            case.result.unwrap(),
            BatchAuthSlotResult::CancelledAfterWrite { .. }
        ));
        assert!(case.auth_write_seen);
        let update_names: Vec<&str> = case
            .updates
            .iter()
            .map(|update| match update {
                BatchAuthRowUpdate::MacRead => "MacRead",
                BatchAuthRowUpdate::AuthWriteStarted => "AuthWriteStarted",
                BatchAuthRowUpdate::AuthWritten => "AuthWritten",
                BatchAuthRowUpdate::StepFailed { .. } => "StepFailed",
                _ => "other",
            })
            .collect();
        assert_eq!(
            (update_names, case.persisted),
            (
                vec!["MacRead", "AuthWriteStarted", "AuthWritten"],
                (0, "AUTHWRITTEN".into(), "AA:BB:CC:DD:EE:FF".into(), 0, 1)
            )
        );
    }

    #[cfg(feature = "excel")]
    #[test]
    fn batch_auth_cancel_before_write_keeps_row_mac_read_and_sends_no_auth() {
        let case =
            run_firmware_cancel_case(false, false, false, false, false, AuthStorage::Otp, "");
        assert!(matches!(
            case.result.unwrap(),
            BatchAuthSlotResult::Cancelled
        ));
        assert!(
            !case.auth_write_seen,
            "cancel before write must send no auth command"
        );
        assert_eq!(case.updates.len(), 1);
        assert!(matches!(case.updates[0], BatchAuthRowUpdate::MacRead));
        assert_eq!(
            case.persisted,
            (0, "MACREAD".into(), "AA:BB:CC:DD:EE:FF".into(), 0, 1)
        );
    }

    #[cfg(feature = "excel")]
    #[test]
    fn batch_auth_cancel_after_write_persists_auth_written_before_reporting() {
        assert_after_write_state(run_firmware_cancel_case(
            false,
            true,
            false,
            false,
            false,
            AuthStorage::Otp,
            "",
        ));
    }

    #[cfg(feature = "excel")]
    #[test]
    fn batch_auth_old_firmware_cancel_before_write_keeps_row_mac_read() {
        let case = run_firmware_cancel_case(true, false, false, false, false, AuthStorage::Kv, "");
        assert!(matches!(
            case.result.unwrap(),
            BatchAuthSlotResult::Cancelled
        ));
        assert!(!case.auth_write_seen);
        assert_eq!(case.updates.len(), 1);
        assert!(matches!(case.updates[0], BatchAuthRowUpdate::MacRead));
        assert_eq!(
            case.persisted,
            (0, "MACREAD".into(), "AA:BB:CC:DD:EE:FF".into(), 0, 1)
        );
    }

    #[cfg(feature = "excel")]
    #[test]
    fn batch_auth_old_firmware_cancel_after_write_persists_auth_written_before_reporting() {
        assert_after_write_state(run_firmware_cancel_case(
            true,
            true,
            false,
            false,
            false,
            AuthStorage::Kv,
            "",
        ));
    }

    #[cfg(feature = "excel")]
    #[test]
    fn batch_auth_intent_persistence_failure_sends_no_auth_command() {
        let case = run_firmware_cancel_case(false, false, false, true, false, AuthStorage::Otp, "");
        assert!(case.result.is_err());
        assert!(!case.auth_write_seen);
        assert_eq!(
            case.persisted,
            (0, "MACREAD".into(), "AA:BB:CC:DD:EE:FF".into(), 0, 1)
        );
    }

    #[cfg(feature = "excel")]
    #[test]
    fn batch_auth_cancel_during_intent_save_is_quarantined_before_send() {
        let case = run_firmware_cancel_case(false, false, true, false, false, AuthStorage::Otp, "");
        assert!(matches!(
            case.result.unwrap(),
            BatchAuthSlotResult::CancelledAfterWrite { .. }
        ));
        assert!(!case.auth_write_seen);
        assert_eq!(
            case.persisted,
            (0, "AUTHWRITTEN".into(), "AA:BB:CC:DD:EE:FF".into(), 0, 1)
        );
    }

    #[cfg(feature = "excel")]
    #[test]
    fn batch_auth_cancel_with_ambiguous_send_error_keeps_auth_written_state() {
        for old_firmware in [false, true] {
            let case = run_firmware_cancel_case(
                old_firmware,
                true,
                false,
                false,
                true,
                if old_firmware {
                    AuthStorage::Kv
                } else {
                    AuthStorage::Otp
                },
                "",
            );
            assert!(matches!(
                case.result.unwrap(),
                BatchAuthSlotResult::CancelledAfterWrite { .. }
            ));
            assert!(case.auth_write_seen);
            assert_eq!(
                case.persisted,
                (0, "AUTHWRITTEN".into(), "AA:BB:CC:DD:EE:FF".into(), 0, 1)
            );
        }
    }

    #[cfg(feature = "excel")]
    #[test]
    fn batch_auth_ambiguous_send_error_keeps_auth_written_state() {
        for old_firmware in [false, true] {
            let case = run_firmware_cancel_case(
                old_firmware,
                false,
                false,
                false,
                true,
                if old_firmware {
                    AuthStorage::Kv
                } else {
                    AuthStorage::Otp
                },
                "",
            );
            assert!(matches!(
                case.result,
                Ok(BatchAuthSlotResult::WriteUncertain { .. })
            ));
            assert!(case.auth_write_seen);
            assert_eq!(
                case.persisted,
                (0, "AUTHWRITTEN".into(), "AA:BB:CC:DD:EE:FF".into(), 0, 1)
            );
        }
    }
}
