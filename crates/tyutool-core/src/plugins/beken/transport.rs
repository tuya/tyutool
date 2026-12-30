//! Serial-port transport layer for the Beken protocol.
//!
//! Provides frame-level send/receive, handshake, baud-rate switching,
//! and hardware reset (DTR/RTS) on top of the raw byte I/O abstracted
//! by [`IoTransport`].

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::frame::{self, ProtocolError, RxFrame};

// ─────────────────────────────────────────────────────────────────────────
// IoTransport trait — abstraction over serial port
// ─────────────────────────────────────────────────────────────────────────

/// Byte-level I/O abstraction over a serial port.
///
/// Implemented by the real `serialport::SerialPort` adapter and by
/// test mocks.
pub trait IoTransport: Send {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()>;
    fn write(&mut self, data: &[u8]) -> io::Result<usize>;
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn set_baud_rate(&mut self, baud: u32) -> io::Result<()>;
    fn set_dtr(&mut self, level: bool) -> io::Result<()>;
    fn set_rts(&mut self, level: bool) -> io::Result<()>;
    fn clear_buffers(&mut self) -> io::Result<()>;
    fn flush(&mut self) -> io::Result<()>;
    /// Set the read timeout on the underlying serial port.
    fn set_timeout(&mut self, timeout: Duration) -> io::Result<()>;
}

// ── Real serial port adapter ────────────────────────────────────────────

/// Wrapper around `serialport::SerialPort` implementing [`IoTransport`].
pub struct SerialIo {
    port: Box<dyn serialport::SerialPort>,
}

impl SerialIo {
    pub fn open(port_name: &str, baud: u32) -> Result<Self, ProtocolError> {
        log::info!("[serial] opening port {} @ {} baud", port_name, baud);
        let port = serialport::new(port_name, baud)
            .timeout(Duration::from_millis(100))
            .open()
            .map_err(|e| {
                log::warn!(
                    "[serial] failed to open port {} @ {} baud: {}",
                    port_name,
                    baud,
                    e
                );
                ProtocolError::Io(io::Error::other(e.to_string()))
            })?;
        Ok(Self { port })
    }

    /// Re-open the serial port at a different baud rate.
    pub fn reopen(&mut self, port_name: &str, baud: u32) -> Result<(), ProtocolError> {
        log::info!("[serial] reopening port {} @ {} baud", port_name, baud);
        // Drop old port, open new one
        let port = serialport::new(port_name, baud)
            .timeout(Duration::from_millis(100))
            .open()
            .map_err(|e| {
                log::warn!(
                    "[serial] failed to reopen port {} @ {} baud: {}",
                    port_name,
                    baud,
                    e
                );
                ProtocolError::Io(io::Error::other(e.to_string()))
            })?;
        self.port = port;
        Ok(())
    }
}

impl IoTransport for SerialIo {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        io::Write::write_all(&mut self.port, data)
    }

    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        io::Write::write(&mut self.port, data)
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        io::Read::read(&mut self.port, buf)
    }

    fn set_baud_rate(&mut self, baud: u32) -> io::Result<()> {
        self.port
            .set_baud_rate(baud)
            .map_err(|e| io::Error::other(e.to_string()))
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

    fn clear_buffers(&mut self) -> io::Result<()> {
        // Only clear input (RX) buffer; clearing output (TX) can discard
        // data that hasn't been sent yet.
        self.port
            .clear(serialport::ClearBuffer::Input)
            .map_err(|e| io::Error::other(e.to_string()))
    }

    fn flush(&mut self) -> io::Result<()> {
        io::Write::flush(&mut self.port)
    }

    fn set_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        self.port
            .set_timeout(timeout)
            .map_err(|e| io::Error::other(e.to_string()))
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Transport
// ─────────────────────────────────────────────────────────────────────────

/// Frame-level transport over an [`IoTransport`].
///
/// Manages:
/// - RX buffering and frame decoding
/// - Cancel signal checking
/// - Log forwarding to the progress callback
pub struct Transport<'a, T: IoTransport> {
    pub(crate) io: T,
    rx_buf: Vec<u8>,
    cancel: &'a AtomicBool,
    log_fn: &'a dyn Fn(&str),
    /// Port name (needed for re-opening at different baud rate).
    port_name: String,
    /// Current baud rate — used to pace large writes so the USB-to-UART
    /// bridge FIFO does not overflow.
    baud_rate: u32,
}

impl<'a, T: IoTransport> Transport<'a, T> {
    /// Create a new transport wrapping the given I/O.
    pub fn new(
        io: T,
        port_name: &str,
        initial_baud: u32,
        cancel: &'a AtomicBool,
        log_fn: &'a dyn Fn(&str),
    ) -> Self {
        log::debug!("Transport created for port: {}", port_name);
        Self {
            io,
            rx_buf: Vec::with_capacity(8192),
            cancel,
            log_fn,
            port_name: port_name.to_string(),
            baud_rate: initial_baud,
        }
    }

    /// Emit a log line through the progress callback.
    pub fn log(&self, msg: &str) {
        (self.log_fn)(msg);
    }

    /// Check the cancel signal; return `Err(Cancelled)` if set.
    #[inline]
    pub fn check_cancel(&self) -> Result<(), ProtocolError> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(ProtocolError::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Send raw bytes (already encoded frame).
    ///
    /// On macOS, large frames (e.g. FlashWrite4K = 4108 bytes) are paced
    /// in small chunks to prevent USB-to-UART bridge FIFO overflow.  At
    /// high baud rates the USB host delivers data much faster than the UART
    /// can drain, so the bridge chip's internal FIFO (~320 bytes) overflows
    /// and silently corrupts data.
    ///
    /// Each chunk is flushed then followed by a sleep calibrated to the
    /// current baud rate (with safety margin) so the UART has time to
    /// drain before the next chunk is queued.
    pub fn send_raw(&mut self, data: &[u8]) -> Result<(), ProtocolError> {
        const TARGET_OS: &str = std::env::consts::OS;
        log::trace!("target_os={}, TX raw: {} bytes", TARGET_OS, data.len());
        self.rx_buf.clear();

        const FIFO_SAFE: usize = 256;
        if TARGET_OS == "macos" && data.len() > FIFO_SAFE {
            // UART drain time for one chunk (10 bits/byte for 8N1) plus a
            // fixed 500 µs margin for USB round-trip and OS scheduling.
            let drain_us = (FIFO_SAFE as u64) * 10_000_000 / (self.baud_rate as u64) + 500;
            let drain = Duration::from_micros(drain_us);

            for chunk in data.chunks(FIFO_SAFE) {
                self.io.write_all(chunk)?;
                self.io.flush()?;
                std::thread::sleep(drain);
            }
        } else {
            self.io.write_all(data)?;
        }
        Ok(())
    }

    /// Read bytes from the serial port into the internal RX buffer.
    ///
    /// Returns the number of new bytes read (0 on timeout, which is normal).
    fn fill_rx_buf(&mut self) -> Result<usize, ProtocolError> {
        let mut tmp = [0u8; 4096];
        match self.io.read(&mut tmp) {
            Ok(n) => {
                self.rx_buf.extend_from_slice(&tmp[..n]);
                Ok(n)
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => Ok(0),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(0),
            Err(e) => Err(ProtocolError::Io(e)),
        }
    }

    /// Receive and decode one RX frame, with timeout.
    pub fn recv_frame(&mut self, timeout_ms: u64) -> Result<RxFrame, ProtocolError> {
        // `MockIo` reports a timeout the instant it runs dry, so under `cargo
        // test` this loop spins on the clock for the whole nominal timeout at
        // 100 % CPU -- `read_bk7231n_consecutive_failures_error` (ten consecutive
        // 5 s read timeouts) cost 50 s of the suite's 84 s on its own, and stole
        // a core from every test running beside it. Wait a token amount instead.
        // `waited_ms` below still reports the timeout the caller asked for, which
        // is what the timeout assertions read; only the sleeping is skipped.
        let wait_ms = if cfg!(test) {
            timeout_ms.min(20)
        } else {
            timeout_ms
        };
        let deadline = Instant::now() + Duration::from_millis(wait_ms);
        loop {
            self.check_cancel()?;

            // Try to decode a frame from buffered data
            while let Some((frame, consumed)) = frame::decode(&self.rx_buf) {
                self.rx_buf.drain(..consumed);
                // Skip garbage/synthetic skip frames
                if frame.status != 0xff || frame.cmd != 0 || !frame.data.is_empty() {
                    return Ok(frame);
                }
                // It was a skip-garbage frame, try again
            }

            if Instant::now() >= deadline {
                return Err(ProtocolError::Timeout {
                    waited_ms: timeout_ms,
                });
            }

            // Read more data
            self.fill_rx_buf()?;
        }
    }

    /// Send a standard-frame command and receive the response.
    pub fn send_recv_standard(
        &mut self,
        cmd: u8,
        payload: &[u8],
        timeout_ms: u64,
    ) -> Result<RxFrame, ProtocolError> {
        let tx = frame::encode_standard(cmd, payload);
        self.send_raw(&tx)?;
        self.recv_frame(timeout_ms)
    }

    /// Send an extended-frame command and receive the response.
    pub fn send_recv_extended(
        &mut self,
        cmd: u8,
        payload: &[u8],
        timeout_ms: u64,
    ) -> Result<RxFrame, ProtocolError> {
        let tx = frame::encode_extended(cmd, payload);
        self.send_raw(&tx)?;
        self.recv_frame(timeout_ms)
    }

    /// Send a command (standard or extended) and receive with retry.
    pub fn send_recv_retry(
        &mut self,
        cmd: u8,
        payload: &[u8],
        extended: bool,
        timeout_ms: u64,
        max_retries: u32,
    ) -> Result<RxFrame, ProtocolError> {
        let mut last_err = None;
        for attempt in 0..=max_retries {
            self.check_cancel()?;
            let result = if extended {
                self.send_recv_extended(cmd, payload, timeout_ms)
            } else {
                self.send_recv_standard(cmd, payload, timeout_ms)
            };
            match result {
                Ok(frame) => return Ok(frame),
                Err(e) => {
                    if attempt < max_retries {
                        self.log(&format!("retry {}/{}: {}", attempt + 1, max_retries, e));
                        log::warn!("Retry {}/{}", attempt + 1, max_retries);
                        // Clear buffers for clean retry
                        self.rx_buf.clear();
                        let _ = self.io.clear_buffers();
                    }
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap())
    }

    /// Perform hardware reset via DTR/RTS lines to enter download mode.
    ///
    /// BK7231N sequence:
    /// 1. DTR=0, RTS=1 (assert reset)
    /// 2. Wait 200ms
    /// 3. RTS=0 (release reset)
    pub fn reset_into_download_mode_bk(&mut self) -> Result<(), ProtocolError> {
        self.io.set_dtr(false)?;
        self.io.set_rts(true)?;
        std::thread::sleep(Duration::from_millis(200));
        self.io.set_rts(false)?;
        Ok(())
    }

    /// T5AI reset sequence:
    /// 1. DTR=0, RTS=1
    /// 2. Wait 300ms
    /// 3. RTS=0
    pub fn reset_into_download_mode_t5ai(&mut self) -> Result<(), ProtocolError> {
        self.io.set_dtr(false)?;
        self.io.set_rts(true)?;
        std::thread::sleep(Duration::from_millis(300));
        self.io.set_rts(false)?;
        Ok(())
    }

    /// Handshake: send `LinkCheck` repeatedly until the device responds.
    ///
    /// `interval_ms` controls the serial-port read timeout per attempt.
    /// For BK-family chips (BK7231N, BK7231X, T2) Python uses 0.001s (1ms).
    /// We temporarily lower the serial timeout to `interval_ms` for fast
    /// link-check spinning, then restore it after handshake completes.
    pub fn handshake(&mut self, max_retries: u32, interval_ms: u64) -> Result<(), ProtocolError> {
        use super::command::{build, CMD_LINK_CHECK};

        let link_payload = build::link_check();
        let link_frame = frame::encode_standard(CMD_LINK_CHECK, &link_payload);

        // Temporarily set serial timeout to match the requested interval.
        // Python BK7231N handler uses serial.Serial(port, baudrate, timeout=0.001)
        // which means each read() returns within 1ms if no data.
        // Our default 100ms timeout makes the loop ~100× slower than Python.
        let short_timeout = Duration::from_millis(interval_ms.max(1));
        let _ = self.io.set_timeout(short_timeout);

        // recv_frame timeout should be just slightly longer than one read cycle
        let recv_timeout_ms = interval_ms.max(1) + 5;

        let result = (|| {
            for attempt in 0..max_retries {
                self.check_cancel()?;

                self.send_raw(&link_frame)?;

                match self.recv_frame(recv_timeout_ms) {
                    Ok(rx) => {
                        // LinkCheck response: cmd should be 0x01 (CMD+1), status 0x00
                        if rx.cmd == 0x01 && rx.status == 0x00 {
                            self.log(&format!(
                                "handshake OK (attempt {}/{})",
                                attempt + 1,
                                max_retries
                            ));
                            log::info!("Handshake successful");
                            return Ok(());
                        }
                    }
                    Err(ProtocolError::Timeout { .. }) => {
                        // Expected — try again
                        continue;
                    }
                    Err(ProtocolError::Io(e)) if e.kind() == io::ErrorKind::Interrupted => continue,
                    // A lost port is not a silent device. Do not probe it again.
                    Err(e) => return Err(e),
                }
            }

            // Callers turn this into their own error (`shake` knows whether it is
            // a board that never woke up or a baud rate that does not hold), so
            // it only has to report how long the spinning went on for.
            Err(ProtocolError::Timeout {
                waited_ms: (max_retries as u64) * recv_timeout_ms,
            })
        })();

        // Restore default serial timeout (100ms)
        let _ = self.io.set_timeout(Duration::from_millis(100));

        result
    }

    /// Switch baud rate and validate the acknowledgement at the new rate.
    /// Returns false if the caller must verify the link instead (missing/invalid ACK).
    pub fn switch_baud_rate(&mut self, new_baud: u32, delay_ms: u8) -> Result<bool, ProtocolError> {
        use super::command::{build, CMD_SET_BAUD_RATE};

        self.check_cancel()?;
        log::info!("Switching baud rate to {}", new_baud);

        let payload = build::set_baud_rate(new_baud, delay_ms);
        let tx = frame::encode_standard(CMD_SET_BAUD_RATE, &payload);
        self.clear_rx();
        self.send_raw(&tx)?;
        self.io.flush()?;

        // Match the Python sequence: switch the host halfway through the
        // device delay, before its ACK arrives at the new baud rate.
        let wait = (delay_ms as u64) / 2;
        std::thread::sleep(Duration::from_millis(wait.max(10)));
        self.check_cancel()?;
        self.io.set_baud_rate(new_baud)?;
        self.baud_rate = new_baud;
        self.log(&format!("baud rate switched to {new_baud}"));

        // Do not clear RX here: it may already contain the valid switch ACK.
        match self.recv_frame(u64::from(delay_ms) + 500) {
            Ok(rx)
                if !rx.extended
                    && rx.cmd == CMD_SET_BAUD_RATE
                    && rx.status == payload[0]
                    && rx.data == payload[1..] =>
            {
                log::info!("Baud switch acknowledged at {new_baud}");
                Ok(true)
            }
            Ok(rx) => {
                log::warn!("Invalid baud switch ACK at {new_baud}: {rx:?}; checking link");
                Ok(false)
            }
            Err(ProtocolError::Timeout { waited_ms }) => {
                log::warn!("No baud switch ACK at {new_baud} within {waited_ms} ms; checking link");
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    /// Get the port name (needed for SerialIo::reopen).
    pub fn port_name(&self) -> &str {
        &self.port_name
    }

    /// Clear the RX buffer.
    pub fn clear_rx(&mut self) {
        self.rx_buf.clear();
        let _ = self.io.clear_buffers();
    }
}
// ─────────────────────────────────────────────────────────────────────────
// Record / replay of the byte stream
// ─────────────────────────────────────────────────────────────────────────
//
// A hand-written mock proves the driver matches *our understanding* of a chip.
// It cannot prove that understanding is right — the responses were invented by
// whoever wrote the test. Recording a real device once and replaying it closes
// that gap for the paths that get recorded: the bytes are the device's own.
//
// Cost, stated plainly: a recording is a snapshot. Any deliberate protocol
// change makes it stale, and refreshing it needs the hardware again. So record
// a small, central path — not everything.
//
// ⚠ Never record an authorize run. The credential frames would land in the file
// in plaintext, and this file is a committed fixture. See the credential
// isolation contract in AGENTS.md.

/// One transport call, as stored in a recording.
///
/// The wire format is one op per line, hex-encoded, so a reviewer can read a
/// diff of the fixture and see what actually changed on the wire.
#[cfg(any(feature = "record-io", test))]
#[derive(Debug, Clone, PartialEq)]
pub enum TraceOp {
    WriteAll(Vec<u8>),
    Write { data: Vec<u8>, returned: usize },
    Read(Vec<u8>),
    ReadErr(String),
    SetBaudRate(u32),
    SetDtr(bool),
    SetRts(bool),
    ClearBuffers,
    Flush,
    SetTimeout(u128),
}

#[cfg(any(feature = "record-io", test))]
impl TraceOp {
    fn to_hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for b in bytes {
            out.push_str(&format!("{b:02x}"));
        }
        out
    }

    fn from_hex(text: &str) -> Option<Vec<u8>> {
        if !text.len().is_multiple_of(2) {
            return None;
        }
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
            .collect()
    }

    pub fn encode(&self) -> String {
        match self {
            Self::WriteAll(data) => format!("W {}", Self::to_hex(data)),
            Self::Write { data, returned } => format!("w {returned} {}", Self::to_hex(data)),
            Self::Read(data) => format!("R {}", Self::to_hex(data)),
            Self::ReadErr(kind) => format!("E {kind}"),
            Self::SetBaudRate(baud) => format!("B {baud}"),
            Self::SetDtr(level) => format!("D {}", u8::from(*level)),
            Self::SetRts(level) => format!("T {}", u8::from(*level)),
            Self::ClearBuffers => "C".to_string(),
            Self::Flush => "F".to_string(),
            Self::SetTimeout(millis) => format!("O {millis}"),
        }
    }

    pub fn decode(line: &str) -> Option<Self> {
        let line = line.trim();
        let (tag, rest) = match line.split_once(' ') {
            Some((tag, rest)) => (tag, rest),
            None => (line, ""),
        };
        match tag {
            "W" => Some(Self::WriteAll(Self::from_hex(rest)?)),
            "w" => {
                let (returned, hex) = rest.split_once(' ')?;
                Some(Self::Write {
                    data: Self::from_hex(hex)?,
                    returned: returned.parse().ok()?,
                })
            }
            "R" => Some(Self::Read(Self::from_hex(rest)?)),
            "E" => Some(Self::ReadErr(rest.to_string())),
            "B" => Some(Self::SetBaudRate(rest.parse().ok()?)),
            "D" => Some(Self::SetDtr(rest == "1")),
            "T" => Some(Self::SetRts(rest == "1")),
            "C" => Some(Self::ClearBuffers),
            "F" => Some(Self::Flush),
            "O" => Some(Self::SetTimeout(rest.parse().ok()?)),
            _ => None,
        }
    }
}

/// Wraps a live transport and appends every call to a recording file.
///
/// Switched on by the `TYUTOOL_RECORD_IO` environment variable naming the output
/// path; see `run_beken`. Behind the `record-io` feature so no shipped binary
/// carries it.
#[cfg(feature = "record-io")]
pub struct RecordIo<T: IoTransport> {
    inner: T,
    sink: std::io::BufWriter<std::fs::File>,
}

#[cfg(feature = "record-io")]
impl<T: IoTransport> RecordIo<T> {
    /// Environment variable naming the recording's output path.
    pub const ENV: &'static str = "TYUTOOL_RECORD_IO";

    pub fn new(inner: T, path: impl AsRef<std::path::Path>) -> io::Result<Self> {
        let file = std::fs::File::create(path.as_ref())?;
        log::info!("[record-io] recording transport to {:?}", path.as_ref());
        Ok(Self {
            inner,
            sink: std::io::BufWriter::new(file),
        })
    }

    fn put(&mut self, op: TraceOp) {
        use std::io::Write as _;
        let _ = writeln!(self.sink, "{}", op.encode());
    }
}

#[cfg(feature = "record-io")]
impl<T: IoTransport> Drop for RecordIo<T> {
    fn drop(&mut self) {
        use std::io::Write as _;
        let _ = self.sink.flush();
    }
}

#[cfg(feature = "record-io")]
impl<T: IoTransport> IoTransport for RecordIo<T> {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        let result = self.inner.write_all(data);
        if result.is_ok() {
            self.put(TraceOp::WriteAll(data.to_vec()));
        }
        result
    }

    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let result = self.inner.write(data);
        if let Ok(returned) = result {
            self.put(TraceOp::Write {
                data: data.to_vec(),
                returned,
            });
        }
        result
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let result = self.inner.read(buf);
        match &result {
            Ok(n) => self.put(TraceOp::Read(buf[..*n].to_vec())),
            // Timeouts are ordinary here, and the driver branches on them, so
            // they are part of the recording rather than an abort.
            Err(e) => self.put(TraceOp::ReadErr(format!("{:?}", e.kind()))),
        }
        result
    }

    fn set_baud_rate(&mut self, baud: u32) -> io::Result<()> {
        let result = self.inner.set_baud_rate(baud);
        if result.is_ok() {
            self.put(TraceOp::SetBaudRate(baud));
        }
        result
    }

    fn set_dtr(&mut self, level: bool) -> io::Result<()> {
        let result = self.inner.set_dtr(level);
        if result.is_ok() {
            self.put(TraceOp::SetDtr(level));
        }
        result
    }

    fn set_rts(&mut self, level: bool) -> io::Result<()> {
        let result = self.inner.set_rts(level);
        if result.is_ok() {
            self.put(TraceOp::SetRts(level));
        }
        result
    }

    fn clear_buffers(&mut self) -> io::Result<()> {
        let result = self.inner.clear_buffers();
        if result.is_ok() {
            self.put(TraceOp::ClearBuffers);
        }
        result
    }

    fn flush(&mut self) -> io::Result<()> {
        let result = self.inner.flush();
        if result.is_ok() {
            self.put(TraceOp::Flush);
        }
        result
    }

    fn set_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        let result = self.inner.set_timeout(timeout);
        if result.is_ok() {
            self.put(TraceOp::SetTimeout(timeout.as_millis()));
        }
        result
    }
}

/// Serves a recording back to the driver, checking that it still asks for the
/// same things in the same order.
///
/// Divergence panics rather than returning an error: this is a test double, and
/// the useful outcome is a message naming the op index and what changed, not a
/// failure funnelled through the driver's own error handling.
#[cfg(test)]
pub struct ReplayIo {
    ops: std::collections::VecDeque<TraceOp>,
    /// Bytes of a recorded read the caller's buffer was too small to take.
    /// A faithful replay never needs this — the driver passes the same buffer
    /// sizes it did when recording — but silently truncating would be worse.
    pending: Vec<u8>,
    consumed: usize,
}

#[cfg(test)]
impl ReplayIo {
    /// Parses a recording. Blank lines and `#` comments are ignored, so a
    /// fixture can carry a header saying where it came from.
    pub fn parse(text: &str) -> Self {
        let ops = text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(|line| {
                TraceOp::decode(line).unwrap_or_else(|| panic!("bad recording line: {line:?}"))
            })
            .collect();
        Self {
            ops,
            pending: Vec::new(),
            consumed: 0,
        }
    }

    /// How many ops are left. A replay test asserts this is zero at the end:
    /// a driver that stops early is as much a change as one that asks for more.
    pub fn remaining(&self) -> usize {
        self.ops.len()
    }

    fn next_op(&mut self, expected: &str) -> TraceOp {
        self.consumed += 1;
        self.ops.pop_front().unwrap_or_else(|| {
            panic!(
                "recording exhausted at op {}: the driver asked for {expected} but the device \
                 never saw that call. It is doing more than it did when this was recorded.",
                self.consumed
            )
        })
    }

    fn mismatch(&self, called: &str, recorded: &TraceOp) -> ! {
        panic!(
            "recording diverged at op {}: the driver called {called}, but the device next saw \
             {recorded:?}",
            self.consumed
        )
    }

    /// Whether the next recorded op is something the device answered a read
    /// with. See the note on extra polls in [`IoTransport::read`] below.
    fn next_is_a_read(&self) -> bool {
        matches!(
            self.ops.front(),
            Some(TraceOp::Read(_)) | Some(TraceOp::ReadErr(_))
        )
    }
}

#[cfg(test)]
impl IoTransport for ReplayIo {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        match self.next_op("write_all") {
            TraceOp::WriteAll(recorded) => {
                if recorded != data {
                    panic!(
                        "recording diverged at op {}: the driver wrote {} but the recording has {}",
                        self.consumed,
                        TraceOp::to_hex(data),
                        TraceOp::to_hex(&recorded),
                    );
                }
                Ok(())
            }
            other => self.mismatch("write_all", &other),
        }
    }

    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        match self.next_op("write") {
            TraceOp::Write {
                data: recorded,
                returned,
            } => {
                if recorded != data {
                    panic!(
                        "recording diverged at op {}: the driver wrote {} but the recording has {}",
                        self.consumed,
                        TraceOp::to_hex(data),
                        TraceOp::to_hex(&recorded),
                    );
                }
                Ok(returned)
            }
            other => self.mismatch("write", &other),
        }
    }

    /// A read is a *question*, and silence is a legitimate answer — so an extra
    /// poll is not a protocol divergence.
    ///
    /// This matters because the driver bounds some read loops by wall-clock
    /// (`recv_frame`'s deadline). Replayed reads return instantly, so the same
    /// loop gets through more iterations than it did against real hardware and
    /// asks a few more times before giving up. Answering those extra polls with
    /// a timeout — without consuming a recorded op — reproduces exactly what the
    /// device did: it said nothing.
    ///
    /// Strictness lives on the write side instead, which is where the protocol
    /// assertions actually are. A driver that skips or reorders a recorded
    /// exchange still trips the check on its next write.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.pending.is_empty() {
            let n = self.pending.len().min(buf.len());
            buf[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            return Ok(n);
        }
        if !self.next_is_a_read() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "replay: the device had nothing more to say at this point",
            ));
        }
        match self.next_op("read") {
            TraceOp::Read(recorded) => {
                let n = recorded.len().min(buf.len());
                buf[..n].copy_from_slice(&recorded[..n]);
                if n < recorded.len() {
                    self.pending = recorded[n..].to_vec();
                }
                Ok(n)
            }
            TraceOp::ReadErr(kind) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("replay: recorded read error {kind}"),
            )),
            other => self.mismatch("read", &other),
        }
    }

    fn set_baud_rate(&mut self, baud: u32) -> io::Result<()> {
        match self.next_op("set_baud_rate") {
            TraceOp::SetBaudRate(recorded) => {
                assert_eq!(
                    recorded, baud,
                    "recording diverged at op {}: baud rate",
                    self.consumed
                );
                Ok(())
            }
            other => self.mismatch("set_baud_rate", &other),
        }
    }

    fn set_dtr(&mut self, level: bool) -> io::Result<()> {
        match self.next_op("set_dtr") {
            TraceOp::SetDtr(recorded) => {
                assert_eq!(
                    recorded, level,
                    "recording diverged at op {}: DTR level",
                    self.consumed
                );
                Ok(())
            }
            other => self.mismatch("set_dtr", &other),
        }
    }

    fn set_rts(&mut self, level: bool) -> io::Result<()> {
        match self.next_op("set_rts") {
            TraceOp::SetRts(recorded) => {
                assert_eq!(
                    recorded, level,
                    "recording diverged at op {}: RTS level",
                    self.consumed
                );
                Ok(())
            }
            other => self.mismatch("set_rts", &other),
        }
    }

    fn clear_buffers(&mut self) -> io::Result<()> {
        match self.next_op("clear_buffers") {
            TraceOp::ClearBuffers => Ok(()),
            other => self.mismatch("clear_buffers", &other),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self.next_op("flush") {
            TraceOp::Flush => Ok(()),
            other => self.mismatch("flush", &other),
        }
    }

    fn set_timeout(&mut self, timeout: Duration) -> io::Result<()> {
        match self.next_op("set_timeout") {
            TraceOp::SetTimeout(recorded) => {
                assert_eq!(
                    recorded,
                    timeout.as_millis(),
                    "recording diverged at op {}: read timeout",
                    self.consumed
                );
                Ok(())
            }
            other => self.mismatch("set_timeout", &other),
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Mock I/O for testing
// ─────────────────────────────────────────────────────────────────────────

#[cfg(test)]
pub mod mock {
    use super::*;
    use std::collections::VecDeque;

    /// Mock serial I/O for unit testing.
    ///
    /// Pre-load responses with `add_response()`; reads return them in order.
    /// Writes are recorded in `sent` for assertion.
    pub struct MockIo {
        responses: VecDeque<io::Result<Vec<u8>>>,
        current: Vec<u8>,
        pub sent: Vec<Vec<u8>>,
        pub operations: Vec<&'static str>,
        pub baud_rate: u32,
    }

    impl Default for MockIo {
        fn default() -> Self {
            Self::new()
        }
    }

    impl MockIo {
        pub fn new() -> Self {
            Self {
                responses: VecDeque::new(),
                current: Vec::new(),
                sent: Vec::new(),
                operations: Vec::new(),
                baud_rate: 115200,
            }
        }

        /// Enqueue a response that will be returned on the next `read()`.
        pub fn add_response(&mut self, data: Vec<u8>) {
            self.responses.push_back(Ok(data));
        }

        pub fn add_read_error(&mut self, kind: io::ErrorKind) {
            self.responses.push_back(Err(kind.into()));
        }

        /// Add N empty responses (simulate silence / timeout).
        #[allow(dead_code)]
        pub fn add_silence(&mut self, count: usize) {
            for _ in 0..count {
                self.add_response(Vec::new());
            }
        }
    }

    impl IoTransport for MockIo {
        fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
            self.operations.push("write");
            self.sent.push(data.to_vec());
            Ok(())
        }

        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.sent.push(data.to_vec());
            Ok(data.len())
        }

        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.operations.push("read");
            // If we have remaining bytes from a previous partial read
            if !self.current.is_empty() {
                let n = self.current.len().min(buf.len());
                buf[..n].copy_from_slice(&self.current[..n]);
                self.current.drain(..n);
                return Ok(n);
            }
            // Get next response
            if let Some(resp) = self.responses.pop_front() {
                let resp = resp?;
                if resp.is_empty() {
                    // Simulate timeout
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "mock timeout"));
                }
                let n = resp.len().min(buf.len());
                buf[..n].copy_from_slice(&resp[..n]);
                if n < resp.len() {
                    self.current = resp[n..].to_vec();
                }
                Ok(n)
            } else {
                Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "mock: no more responses",
                ))
            }
        }

        fn set_baud_rate(&mut self, baud: u32) -> io::Result<()> {
            self.operations.push("baud");
            self.baud_rate = baud;
            Ok(())
        }
        fn set_dtr(&mut self, _level: bool) -> io::Result<()> {
            Ok(())
        }
        fn set_rts(&mut self, _level: bool) -> io::Result<()> {
            Ok(())
        }
        fn clear_buffers(&mut self) -> io::Result<()> {
            self.operations.push("clear");
            self.current.clear();
            Ok(())
        }
        fn flush(&mut self) -> io::Result<()> {
            self.operations.push("flush");
            Ok(())
        }
        fn set_timeout(&mut self, _timeout: Duration) -> io::Result<()> {
            Ok(())
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use mock::MockIo;

    fn make_transport(mock: MockIo) -> Transport<'static, MockIo> {
        static CANCEL: AtomicBool = AtomicBool::new(false);
        CANCEL.store(false, Ordering::Relaxed);
        Transport::new(mock, "/dev/mock", 115200, &CANCEL, &|_msg| {})
    }

    fn baud_switch_ack(baud: u32, delay: u8) -> Vec<u8> {
        let mut ack = vec![0x04, 0x0e, 0x09, 0x01, 0xe0, 0xfc, 0x0f];
        ack.extend_from_slice(&super::super::command::build::set_baud_rate(baud, delay));
        ack
    }

    #[test]
    fn baud_switch_drains_tx_and_receives_fragmented_ack_at_new_baud() {
        // 9600 has a nonzero low baud byte: ACK.status is an echoed byte,
        // not a success/error status. Cover both T3/T5AI and BK delay values.
        for (baud, delay) in [(921600, 20), (460800, 100), (9600, 20)] {
            let ack = baud_switch_ack(baud, delay);
            let mut mock = MockIo::new();
            mock.add_response(ack[..1].to_vec());
            mock.add_response(ack[1..].to_vec());
            let mut transport = make_transport(mock);

            assert!(transport.switch_baud_rate(baud, delay).unwrap());
            assert_eq!(transport.baud_rate, baud);
            assert_eq!(transport.io.baud_rate, baud);
            assert_eq!(
                transport.io.operations,
                ["clear", "write", "flush", "baud", "read", "read"],
                "must drain TX before switching, then receive without clearing the ACK",
            );
        }
    }

    #[test]
    fn baud_switch_requires_link_check_for_invalid_ack() {
        let valid = baud_switch_ack(921600, 20);
        let mut wrong_command = valid.clone();
        wrong_command[6] = 0x01;
        let wrong_baud = baud_switch_ack(115200, 20);
        let wrong_delay = baud_switch_ack(921600, 100);
        let short = vec![0x04, 0x0e, 0x05, 0x01, 0xe0, 0xfc, 0x0f, 0x00];
        let extended = vec![
            0x04, 0x0e, 0xff, 0x01, 0xe0, 0xfc, 0xf4, 0x06, 0x00, 0x0f, 0x00, 0x10, 0x0e, 0x00,
            0x14,
        ];
        for ack in [wrong_command, wrong_baud, wrong_delay, short, extended] {
            let mut mock = MockIo::new();
            mock.add_response(ack);
            let mut transport = make_transport(mock);
            assert!(!transport.switch_baud_rate(921600, 20).unwrap());
            assert_eq!(transport.io.baud_rate, 921600);
        }
    }

    #[test]
    fn baud_switch_requires_link_check_for_missing_ack() {
        let mut transport = make_transport(MockIo::new());
        assert!(!transport.switch_baud_rate(921600, 20).unwrap());
        assert_eq!(transport.io.baud_rate, 921600);
    }

    #[test]
    fn cancelled_baud_switch_does_not_touch_the_port() {
        let cancel = AtomicBool::new(true);
        let mut transport = Transport::new(MockIo::new(), "/dev/mock", 115200, &cancel, &|_| {});
        assert!(matches!(
            transport.switch_baud_rate(921600, 20),
            Err(ProtocolError::Cancelled)
        ));
        assert!(transport.io.operations.is_empty());
    }

    #[test]
    fn handshake_succeeds_on_first_try() {
        let mut mock = MockIo::new();
        // Valid LinkCheck response: [04 0e 05 01 e0 fc 01 00]
        mock.add_response(vec![0x04, 0x0e, 0x05, 0x01, 0xe0, 0xfc, 0x01, 0x00]);

        let mut transport = make_transport(mock);
        let result = transport.handshake(5, 20);
        assert!(result.is_ok());
    }

    #[test]
    fn handshake_succeeds_after_retries() {
        let mut mock = MockIo::new();
        // Temporary read interruptions and silence still allow another attempt.
        mock.add_read_error(io::ErrorKind::Interrupted);
        mock.add_silence(2);
        mock.add_response(vec![0x04, 0x0e, 0x05, 0x01, 0xe0, 0xfc, 0x01, 0x00]);

        let mut transport = make_transport(mock);
        let result = transport.handshake(5, 20);
        assert!(result.is_ok());
    }

    #[test]
    fn handshake_fails_after_max_retries() {
        let mut mock = MockIo::new();
        mock.add_silence(10);

        let mut transport = make_transport(mock);
        let result = transport.handshake(3, 20);
        assert!(matches!(result, Err(ProtocolError::Timeout { .. })));
    }

    #[test]
    fn send_recv_standard_works() {
        let mut mock = MockIo::new();
        // FlashGetMID response: [04 0e 07 01 e0 fc 0e C8 40 14]
        // LEN=7: 01 e0 fc(3) + CMD(1) + MID(3) = 7
        mock.add_response(vec![
            0x04, 0x0e, 0x07, 0x01, 0xe0, 0xfc, 0x0e, 0xC8, 0x40, 0x14,
        ]);

        let mut transport = make_transport(mock);
        let rx = transport.send_recv_standard(0x0e, &[], 1000).unwrap();
        assert_eq!(rx.cmd, 0x0e);
        // status = 0xC8 (first MID byte), data = [0x40, 0x14]
        assert_eq!(rx.status, 0xC8);
        assert_eq!(rx.data, vec![0x40, 0x14]);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn send_raw_prefers_single_write_on_non_macos() {
        let mock = MockIo::new();
        let data = vec![0x5a; 257];
        let mut transport = make_transport(mock);

        transport.send_raw(&data).unwrap();

        assert_eq!(transport.io.sent, vec![data]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn send_raw_chunks_large_writes_on_macos() {
        let mock = MockIo::new();
        let data = vec![0x5a; 257];
        let mut transport = make_transport(mock);

        transport.send_raw(&data).unwrap();

        assert_eq!(transport.io.sent, vec![vec![0x5a; 256], vec![0x5a]]);
    }

    #[test]
    fn cancel_signal_stops_handshake() {
        use std::sync::atomic::AtomicBool;

        let cancel = AtomicBool::new(true); // pre-cancelled
        let mock = MockIo::new();
        let mut transport = Transport::new(mock, "/dev/mock", 115200, &cancel, &|_| {});

        let result = transport.handshake(10, 20);
        assert!(matches!(result, Err(ProtocolError::Cancelled)));
    }
}
