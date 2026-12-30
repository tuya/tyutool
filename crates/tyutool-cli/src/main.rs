use std::io::{IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use clap::{
    builder::{StringValueParser, TypedValueParser},
    CommandFactory, Parser, Subcommand,
};
use clap_complete::{generate, Shell};
use tyutool_core::{
    device_reset_dtr_rts, list_serial_ports, normalize_chip_id, run_job, usb_port_survey, FlashJob,
    FlashMode,
};

mod monitor;
mod reporter;
use reporter::CliReporter;
mod serve;
mod update;

#[derive(Parser)]
#[command(name = "tyutool", version, about = "Tuya Uart Tool.")]
struct Cli {
    /// Also write developer diagnostic logs to stderr (always written to log file)
    #[arg(long, global = true)]
    verbose: bool,

    /// Force plain text output (ASCII, no spinner/progress bar)
    #[arg(long, global = true)]
    plain: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// List SWD probes using pyocd 0.46.0 (no target connection)
    ListSwdProbes {
        #[arg(long, default_value = "")]
        python: String,
    },
    /// Flash firmware to device
    Write {
        /// Soc name
        #[arg(short = 'd', long = "device", value_parser = chip_value_parser())]
        device: String,
        /// Target port
        #[arg(short = 'p', long = "port")]
        port: Option<String>,
        /// Uart baud rate
        #[arg(short = 'b', long = "baud")]
        baud: Option<u32>,
        /// Flash address of start (hex, e.g. 0x0)
        #[arg(short = 's', long = "start")]
        start: Option<String>,
        /// Flash address of end (hex, optional; defaults to start + file size)
        #[arg(long = "end")]
        end: Option<String>,
        /// Firmware BIN file
        #[arg(short = 'f', long = "file")]
        file: String,
        /// Program a GD32H77X QIO package over SWD instead of USB DFU
        #[arg(long)]
        swd: bool,
        /// Python executable containing pyocd==0.46.0
        #[arg(long, requires = "swd", default_value = "")]
        swd_python: String,
        /// Approved GigaDevice GD32H77x_78x DFP 0.6.1 pack path
        #[arg(long, requires = "swd", default_value = "")]
        swd_pack: String,
        /// SWD clock in Hz
        #[arg(long, requires = "swd", default_value_t = 1_000_000)]
        swd_frequency: u32,
    },
    /// Read flash from device
    Read {
        /// Soc name
        #[arg(short = 'd', long = "device", value_parser = chip_value_parser())]
        device: String,
        /// Target port
        #[arg(short = 'p', long = "port")]
        port: Option<String>,
        /// Uart baud rate
        #[arg(short = 'b', long = "baud")]
        baud: Option<u32>,
        /// Flash address of start (hex, e.g. 0x0)
        #[arg(short = 's', long = "start")]
        start: Option<String>,
        /// Flash read length (hex, default 0x200000)
        #[arg(short = 'l', long = "length", default_value = "0x200000")]
        length: String,
        /// Output BIN file
        #[arg(short = 'f', long = "file")]
        file: String,
    },
    /// Erase flash on device
    Erase {
        /// Soc name
        #[arg(short = 'd', long = "device", value_parser = chip_value_parser())]
        device: String,
        /// Target port
        #[arg(short = 'p', long = "port")]
        port: Option<String>,
        /// Uart baud rate
        #[arg(short = 'b', long = "baud")]
        baud: Option<u32>,
        /// Erase address of start (hex, e.g. 0x0)
        #[arg(short = 's', long = "start")]
        start: Option<String>,
        /// Erase length (hex, default 0x200000)
        #[arg(short = 'l', long = "length", default_value = "0x200000")]
        length: String,
    },
    /// List serial ports
    ListPorts {
        /// Output as JSON (array of port objects) instead of tab-separated columns
        #[arg(long)]
        json: bool,
    },
    /// Dump raw USB/serial metadata for cross-OS survey (JSON).
    UsbPortSurvey,
    /// Query a JieLi device label and its Flash UUID when available
    #[command(visible_alias = "info")]
    Probe {
        /// Target port (optional for USB devices like JieLi)
        #[arg(short = 'p', long = "port")]
        port: Option<String>,
        /// Uart baud rate
        #[arg(short = 'b', long = "baud")]
        baud: Option<u32>,
        /// Soc name
        #[arg(short = 'd', long = "device", default_value = "jieli", value_parser = chip_value_parser())]
        device: String,
    },
    /// Hardware-reset the device via DTR/RTS (UART) or USB protocol
    Reset {
        /// Serial port (default: first available; optional for USB chips like JieLi)
        #[arg(short = 'p', long = "port")]
        port: Option<String>,
        /// Chip id: Beken uses the same DTR/RTS pulse as flash handshake (bk7231n/t2 vs t5ai/t3/t1/t9); ESP32* uses espflash hard_reset; JieLi uses USB/protocol reset
        #[arg(short = 'd', long = "device", default_value = "bk7231n", value_parser = chip_value_parser())]
        device: String,
    },
    /// Check for updates and self-update the binary
    Update {
        /// Only check version, do not download
        #[arg(long)]
        check: bool,
        /// Update source: github (default) or tuya (Tuya OSS, mainland China)
        #[arg(long)]
        source: Option<String>,
    },
    /// Start a local WebSocket server for browser-mode flashing (dev only).
    Serve {
        /// WebSocket port to listen on
        #[arg(long, default_value_t = 9527)]
        port: u16,
    },
    /// Live serial monitor — stream device output to the terminal (Ctrl+] or Ctrl+C to quit)
    Monitor {
        /// Serial port (default: first available)
        #[arg(short = 'p', long = "port")]
        port: Option<String>,
        /// Uart baud rate (default: chip-specific monitor baud; 115200 without -d)
        #[arg(short = 'b', long = "baud")]
        baud: Option<u32>,
        /// Chip type — selects the default monitor baud (t5ai/t3/t9: 460800, rtl8711daf: 1500000, others: 115200)
        #[arg(short = 'd', long = "device", value_parser = chip_value_parser())]
        device: Option<String>,
        /// Append received data to this file
        #[arg(short = 'l', long = "log")]
        log: Option<String>,
    },
    /// TuyaOpen device authorization via UART shell (auth-read / auth write, KV storage only)
    #[command(visible_alias = "auth")]
    Authorize {
        /// Serial port (default: first available)
        #[arg(short = 'p', long = "port")]
        port: Option<String>,
        /// Chip type — selects per-chip auth timing (default: generic)
        #[arg(short = 'd', long = "device", value_parser = chip_value_parser())]
        device: Option<String>,
        /// UUID to write (omit to only read current auth state)
        #[arg(long)]
        uuid: Option<String>,
        /// AuthKey to write (omit to only read current auth state)
        #[arg(long)]
        authkey: Option<String>,
    },
    /// Inspect the session log files on this machine (list / tail / export)
    Logs {
        /// Log directory to operate on (default: the CLI's own log dir).
        /// The GUI writes to its own directory — pass that path to read GUI logs.
        #[arg(long, global = true)]
        dir: Option<String>,
        #[command(subcommand)]
        cmd: LogsCmd,
    },
    /// Generate a shell completion script and print it to stdout
    Completions {
        /// Target shell
        #[arg(value_enum)]
        shell: Shell,
    },
}

#[derive(Subcommand)]
enum LogsCmd {
    /// List session log files, newest first
    List {
        /// Output as JSON (array of objects) instead of tab-separated columns
        #[arg(long)]
        json: bool,
    },
    /// Print the tail of a session log (default: the newest one)
    Tail {
        /// Log file name inside the log dir (default: newest tyutool-*.log)
        #[arg(short = 'f', long = "file")]
        file: Option<String>,
        /// How many bytes to read back from the end of the file
        #[arg(short = 'n', long = "bytes", default_value_t = 64 * 1024)]
        bytes: u64,
    },
    /// Bundle the log files into a zip to attach to a bug report
    Export {
        /// Destination .zip path
        dest: String,
        /// Keep credential values in plaintext. Default redacts them, because
        /// the bundle is meant to be shared; use this only for a local archive.
        #[arg(long)]
        no_redact: bool,
    },
}

// Single list of accepted `--device` values for write/read/erase. clap needs
// `'static` strings, so we can't build this straight from the core registry at
// runtime — instead `device_list_matches_registry` asserts the two agree, so a
// chip added to the registry can't silently drift out of the CLI.
const SUPPORTED_DEVICES: &[&str] = &[
    "bk7231n",
    "t2",
    "t3",
    "t1",
    "t5ai",
    "t9",
    "ln882h",
    "gd32h77x",
    "gd32vw553",
    "rtl8711daf",
    "esp32",
    "esp32c3",
    "esp32c6",
    "esp32p4",
    "esp32s3",
    "jieli",
    "jieli-wl82",
    "jieli-wl83",
];

fn chip_value_parser() -> impl TypedValueParser<Value = String> {
    // Lowercase first so --device T5AI / T5 / t5AI etc. all work.
    // Legacy `t5` (any case) maps to `t5ai` for backwards compatibility.
    // JieLi board/CPU aliases map to explicit `jieli-wl82` / `jieli-wl83` platforms.
    StringValueParser::new().try_map(|s| {
        let lower = s.to_ascii_lowercase();
        let canonical = match lower.as_str() {
            "t5" => "t5ai".to_string(),
            "wl82" | "ac791" | "ac791n" | "791" => "jieli-wl82".to_string(),
            "wl83" | "ac792" | "ac792n" | "792" => "jieli-wl83".to_string(),
            _ => lower,
        };
        if SUPPORTED_DEVICES.contains(&canonical.as_str()) {
            Ok(canonical)
        } else {
            Err(format!(
                "invalid device '{}', valid values: {}",
                s,
                SUPPORTED_DEVICES.join(", ")
            ))
        }
    })
}

// Must stay in sync with `defaultBaudRate` in src/features/firmware-flash/chip-manifests.ts.
// When adding or modifying a chip, update both.
fn default_baud(device: &str) -> u32 {
    match device.to_ascii_lowercase().as_str() {
        "ln882h" => 115200,
        "esp32" | "esp32c3" | "esp32c6" | "esp32p4" | "esp32s3" => 460800,
        "gd32h77x" => 115200,
        // The RAM loader is told this rate and follows the host to it; 2 Mbaud is what
        // the vendor tool uses.
        "gd32vw553" => 2000000,
        // An entry of the boot ROM's BAUDSET table; the loader is told this rate too.
        "rtl8711daf" => 1500000,
        "jieli" | "jieli-wl82" | "jieli-wl83" => 921600,
        _ => 921600,
    }
}

fn is_port_optional_chip(device: &str) -> bool {
    let chip_id = normalize_chip_id(device);
    chip_id.starts_with("JIELI") || chip_id == "GD32H77X"
}

// Must stay in sync with `defaultLogBaudRate` in
// src/features/firmware-flash/chip-manifests.ts: T5AI, T3 and T9 log at 460800,
// RTL8711DAF at 1500000, every other chip (and no `-d`) at 115200. The GUI reads
// the same port at the same rate, so a chip listed at 460800 there and 115200
// here would show the user solid garbage in one of the two.
fn monitor_default_baud(device: Option<&str>) -> u32 {
    match device.map(|d| d.to_ascii_lowercase()).as_deref() {
        Some("t5ai") | Some("t3") | Some("t9") => 460800,
        Some("rtl8711daf") => 1500000,
        _ => 115200,
    }
}

fn default_start(_device: &str) -> String {
    "0x00000000".to_string()
}

// Builds a `FlashJob` from already-resolved fields (defaults applied, port chosen,
// end/length computed) for one subcommand. Kept as free functions — rather than inlined at
// each `FlashJob { .. }` call site — so `main()`'s match arms and the round-trip tests below
// share one FlashJob-construction path per mode instead of drifting apart.
fn write_job(
    chip_id: String,
    port: String,
    baud: u32,
    start: String,
    end: String,
    file: String,
) -> FlashJob {
    FlashJob {
        flash_start_hex: Some(start),
        flash_end_hex: Some(end),
        firmware_path: Some(file),
        ..FlashJob::new(FlashMode::Flash, chip_id, port, baud)
    }
}

fn read_job(
    chip_id: String,
    port: String,
    baud: u32,
    start: String,
    end: String,
    file: String,
) -> FlashJob {
    FlashJob {
        read_start_hex: Some(start),
        read_end_hex: Some(end),
        read_file_path: Some(file),
        ..FlashJob::new(FlashMode::Read, chip_id, port, baud)
    }
}

fn erase_job(chip_id: String, port: String, baud: u32, start: String, end: String) -> FlashJob {
    FlashJob {
        erase_start_hex: Some(start),
        erase_end_hex: Some(end),
        ..FlashJob::new(FlashMode::Erase, chip_id, port, baud)
    }
}

fn authorize_job(
    chip_id: String,
    port: String,
    uuid: Option<String>,
    authkey: Option<String>,
) -> FlashJob {
    FlashJob {
        authorize_uuid: uuid,
        authorize_key: authkey,
        ..FlashJob::new(FlashMode::Authorize, chip_id, port, 115_200)
    }
}

fn choose_port() -> Result<String, Box<dyn std::error::Error>> {
    let ports = list_serial_ports()?;
    if ports.is_empty() {
        return Err("No serial ports found.".into());
    }
    if ports.len() == 1 {
        eprintln!("Using port: {}", ports[0].path);
        return Ok(ports[0].path.clone());
    }
    eprintln!("Available ports:");
    for (i, p) in ports.iter().enumerate() {
        if let Some(ref name) = p.name {
            eprintln!("  [{}] {} ({})", i, p.path, name);
        } else {
            eprintln!("  [{}] {}", i, p.path);
        }
    }
    // Without an interactive terminal (CI, pipes) there is no one to answer the
    // prompt; reading stdin would just hit EOF and surface a confusing parse
    // error. Tell the caller to pick a port explicitly instead.
    if !std::io::stdin().is_terminal() {
        return Err(format!(
            "multiple serial ports found; specify one with -p/--port (e.g. -p {})",
            ports[0].path
        )
        .into());
    }
    eprint!("Select port [0-{}]: ", ports.len() - 1);
    let _ = std::io::stderr().flush();
    let mut input = String::new();
    std::io::stdin().read_line(&mut input)?;
    let idx: usize = input.trim().parse().map_err(|_| "Invalid selection")?;
    if idx >= ports.len() {
        return Err(format!("Selection out of range: {}", idx).into());
    }
    Ok(ports[idx].path.clone())
}

fn compute_end_from_file(
    start_hex: &str,
    file_path: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let start = parse_hex_addr(start_hex)?;
    let metadata = std::fs::metadata(file_path)?;
    let file_size = metadata.len();
    let end = start
        .checked_add(file_size)
        .ok_or("firmware end address overflows the address range")?;
    Ok(format!("0x{:08X}", end))
}

fn parse_hex_addr(s: &str) -> Result<u64, Box<dyn std::error::Error>> {
    let trimmed = s.trim();
    let raw = if trimmed.starts_with("0x") || trimmed.starts_with("0X") {
        &trimmed[2..]
    } else {
        trimmed
    };
    u64::from_str_radix(raw, 16).map_err(|e| format!("invalid hex address '{}': {}", s, e).into())
}

const MAX_LOG_BYTES_PER_FILE: u64 = 10 * 1024 * 1024; // 10 MB per session file

/// Session log retention for this binary. Shared with the GUI's budget (100
/// files / 100 MB) via `tyutool_core::prune_log_files`; the bridge binary uses
/// its own smaller budget and prefix, see `tyutool-bridge/src/main.rs`.
const LOG_RETENTION: tyutool_core::LogRetention = tyutool_core::LogRetention {
    prefix: "tyutool-",
    max_files: 100,
    max_bytes_total: 100 * 1024 * 1024, // 100 MB
};

/// Size-capped log sink for one CLI session. Writes to `tyutool-<stem>.log`
/// until it reaches `MAX_LOG_BYTES_PER_FILE`, then rolls over to
/// `tyutool-<stem>-1.log`, `-2.log`, … so a long-running session can never grow
/// a single file without bound. fern serializes writes, so no extra locking is
/// needed here. All produced files share the `tyutool-` prefix, so
/// `prune_log_files` reclaims them across sessions like any other session log.
struct SessionLogWriter {
    dir: std::path::PathBuf,
    stem: String, // e.g. "tyutool-20240101-120000" (no extension)
    index: u32,
    file: std::fs::File,
    size: u64,
}

impl SessionLogWriter {
    fn path_for(dir: &std::path::Path, stem: &str, index: u32) -> std::path::PathBuf {
        if index == 0 {
            dir.join(format!("{stem}.log"))
        } else {
            dir.join(format!("{stem}-{index}.log"))
        }
    }

    fn open(dir: &std::path::Path, stem: &str) -> std::io::Result<Self> {
        // Atomic creation also handles concurrent starts. Keep the session
        // suffix distinct from the numeric rollover suffix.
        let mut candidate = stem.to_owned();
        let mut session = 1_u64;
        loop {
            match std::fs::File::create_new(Self::path_for(dir, &candidate, 0)) {
                Ok(file) => {
                    return Ok(Self {
                        dir: dir.to_path_buf(),
                        stem: candidate,
                        index: 0,
                        file,
                        size: 0,
                    })
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    session += 1;
                    candidate = format!("{stem}-s{session}");
                }
                Err(e) => return Err(e),
            }
        }
    }

    fn roll(&mut self) -> std::io::Result<()> {
        loop {
            self.index += 1;
            let path = Self::path_for(&self.dir, &self.stem, self.index);
            match std::fs::File::create_new(path) {
                Ok(file) => {
                    self.file = file;
                    self.size = 0;
                    return Ok(());
                }
                // A previous run's base may have been pruned before a roll.
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }
}

impl std::io::Write for SessionLogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        // Roll before a write that would push past the cap, but never roll an
        // empty file — a single record larger than the cap still lands in one
        // file rather than spinning forever.
        if self.size > 0 && self.size + buf.len() as u64 > MAX_LOG_BYTES_PER_FILE {
            self.roll()?;
        }
        let n = self.file.write(buf)?;
        self.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

fn format_log_mtime(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "-".to_string())
}

/// One `logs list` row: name, size in bytes, local mtime.
fn render_log_row(info: &tyutool_core::LogFileInfo) -> String {
    format!(
        "{}\t{}\t{}",
        info.name,
        info.size_bytes,
        format_log_mtime(info.modified_ms)
    )
}

/// `tyutool logs` — read-only access to the session logs the Logging Contract's
/// `log::*` channel writes. Every arm is a thin call into
/// `tyutool_core::diagnostics`, the same helpers the GUI log viewer uses; no
/// log-selection, redaction or bundling logic may be re-implemented here.
fn run_logs(dir: &Path, cmd: LogsCmd) -> Result<(), Box<dyn std::error::Error>> {
    match cmd {
        LogsCmd::List { json } => {
            let files = tyutool_core::list_log_files_impl(dir);
            if json {
                println!("{}", serde_json::to_string_pretty(&files)?);
            } else if files.is_empty() {
                eprintln!("no tyutool log files in {}", dir.display());
            } else {
                for f in &files {
                    println!("{}", render_log_row(f));
                }
            }
        }
        LogsCmd::Tail { file, bytes } => {
            let text = match file {
                Some(name) => tyutool_core::read_named_log_impl(dir, &name, bytes),
                None => tyutool_core::read_log_tail_impl(dir, bytes),
            }
            // The io::Error would otherwise reach the user Debug-formatted
            // ("Custom { kind: NotFound, .. }"); say what failed and where.
            .map_err(|e| -> Box<dyn std::error::Error> {
                format!("{} ({})", e, dir.display()).into()
            })?;
            print!("{text}");
            std::io::stdout().flush()?;
        }
        LogsCmd::Export { dest, no_redact } => {
            let dest = PathBuf::from(dest);
            let exe = std::env::current_exe()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "cli".to_string());
            tyutool_core::gather_and_write_logs_zip(
                dir,
                "tyutool-cli",
                env!("CARGO_PKG_VERSION"),
                &exe,
                // The bundle spans past sessions, so this invocation's own
                // session id would say nothing about its contents; each log
                // file carries its own `SESSION <id>` banner line instead.
                "",
                &dest,
                !no_redact,
            )
            .map_err(|e| -> Box<dyn std::error::Error> { e.into() })?;
            eprintln!(
                "wrote {} ({})",
                dest.display(),
                if no_redact {
                    "plaintext credentials kept"
                } else {
                    "credentials redacted"
                }
            );
        }
    }
    Ok(())
}

/// Where the CLI writes its own session logs. `tyutool logs` reads the same
/// directory by default; `--dir` points it at another one (the GUI's, say).
///
/// This is the platform's *log* location under the CLI's own id, the same shape the
/// GUI and the bridge use under theirs (see `tyutool_core::paths`). It used to be
/// `data_dir()/tyutool`, which on Windows put machine-local diagnostics into the
/// roaming profile.
///
/// The fallback is the temp directory, not the working directory: a tool that cannot
/// find a log location should not start littering whatever directory the user happened
/// to run it from.
fn default_log_dir() -> PathBuf {
    tyutool_core::paths::log_dir(tyutool_core::paths::CLI_ID)
        .unwrap_or_else(|| tyutool_core::paths::temp_dir(tyutool_core::paths::CLI_ID).join("logs"))
}

fn file_log_dispatch() -> fern::Dispatch {
    fern::Dispatch::new()
        .level(log::LevelFilter::Trace)
        // The WebSocket protocol trace dumps entire frames, including device
        // identifiers returned by serve. Keep transport errors and app traces.
        .level_for("tungstenite::protocol", log::LevelFilter::Info)
}

fn init_logging(verbose: bool) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let log_dir = default_log_dir();
    std::fs::create_dir_all(&log_dir)?;
    let stem = format!("tyutool-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let session_writer = SessionLogWriter::open(&log_dir, &stem)?;
    let log_path = SessionLogWriter::path_for(&log_dir, &session_writer.stem, 0);

    let fmt = |out: fern::FormatCallback<'_>,
               message: &std::fmt::Arguments<'_>,
               record: &log::Record<'_>| {
        out.finish(format_args!(
            "[{} {} {}] {}",
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S"),
            record.level(),
            record.target(),
            message
        ))
    };

    let file_dispatch =
        file_log_dispatch().chain(Box::new(session_writer) as Box<dyn std::io::Write + Send>);

    let mut dispatch = fern::Dispatch::new().format(fmt).chain(file_dispatch);

    if verbose {
        dispatch = dispatch.chain(
            fern::Dispatch::new()
                .level(log::LevelFilter::Info)
                .chain(std::io::stderr()),
        );
        eprintln!("[log] Writing to: {}", log_path.display());
    }

    dispatch.apply()?;
    tyutool_core::prune_log_files(&log_dir, &LOG_RETENTION);
    Ok(log_path)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let force_plain = cli.plain;

    // Commands whose stdout is machine-consumed (survey JSON, completion
    // scripts): suppress the banner and log-file setup so nothing pollutes the
    // surrounding `eval`/pipe.
    // `logs` joins this set for a second reason beyond clean stdout: opening a
    // log file of its own would create a new session log on every `logs list`,
    // so the command would always report a file it had just made itself.
    let quiet = matches!(
        cli.command,
        Commands::UsbPortSurvey | Commands::Completions { .. } | Commands::Logs { .. }
    );
    let log_path = if !quiet {
        Some(init_logging(cli.verbose)?)
    } else {
        None
    };

    // User-facing startup banner (not a log::info! call)
    if !quiet {
        eprintln!(
            "tyutool v{}  {}/{}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH
        );
        if let Some(ref p) = log_path {
            eprintln!("log: {}", p.display());
        }
        eprintln!();
    }

    // Developer diagnostics → log file (not shown to user)
    if !quiet {
        tyutool_core::diagnostics::log_session_banner(
            "tyutool-cli",
            "CLI",
            env!("CARGO_PKG_VERSION"),
            None,
        );
    }

    // Shared cancellation flag wired to Ctrl+C, so a flash/read/erase/authorize
    // job can unwind gracefully (close the port, emit Cancelled) instead of the
    // process being killed mid-transfer.
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let cancel = Arc::clone(&cancel);
        if let Err(e) = ctrlc::set_handler(move || {
            cancel.store(true, Ordering::SeqCst);
        }) {
            log::warn!("failed to install Ctrl+C handler: {}", e);
        }
    }

    match cli.command {
        Commands::ListSwdProbes { python } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&tyutool_core::list_swd_probes(&python)?)?
            );
        }
        Commands::ListPorts { json } => {
            let ports = list_serial_ports()?;
            if json {
                println!("{}", serde_json::to_string_pretty(&ports)?);
            } else {
                // Tab-separated: path, vid:pid, usb_if, port_role, display_name
                for p in ports {
                    let vidpid = match (p.usb_vid, p.usb_pid) {
                        (Some(v), Some(pid)) => format!("{:04x}:{:04x}", v, pid),
                        _ => "-".to_string(),
                    };
                    let ifs = p
                        .usb_interface
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "-".to_string());
                    let role = p.port_role.as_deref().unwrap_or("-");
                    let name = p.name.as_deref().unwrap_or("");
                    println!("{}\t{}\t{}\t{}\t{}", p.path, vidpid, ifs, role, name);
                }
            }
        }
        Commands::Logs { dir, cmd } => {
            let dir = dir.map(PathBuf::from).unwrap_or_else(default_log_dir);
            run_logs(&dir, cmd)?;
        }
        Commands::UsbPortSurvey => {
            let rows = usb_port_survey()?;
            println!("{}", serde_json::to_string_pretty(&rows)?);
        }
        Commands::Reset { port, device } => {
            let chip_id = normalize_chip_id(&device);
            if chip_id == "GD32H77X" {
                return Err(
                    "GD32H77X: release BOOT and press RESET or power-cycle the board".into(),
                );
            }
            if chip_id.starts_with("JIELI") && (port.is_none() || port.as_deref() == Some("auto")) {
                log::info!("[cli] reset jieli via USB");
                tyutool_core::plugins::jieli::run_reset(None, None)
                    .map_err(|e| -> Box<dyn std::error::Error> { e.to_string().into() })?;
                eprintln!("Device reset completed via JieLi USB");
            } else {
                let port = match port {
                    Some(p) => p,
                    None => choose_port()?,
                };
                log::info!("[cli] reset port={} chip={}", port, chip_id);
                if chip_id.starts_with("JIELI") {
                    // Try protocol reset over serial. If device is in app mode and unacknowledged,
                    // fall back to hardware DTR/RTS pulse (common for dev boards with CH343/CH340).
                    match tyutool_core::plugins::jieli::run_reset(Some(&port), None) {
                        Ok(()) => {
                            eprintln!("Device reset completed on {} (protocol reset)", port);
                        }
                        Err(proto_err) => {
                            log::warn!(
                                "JieLi protocol reset unacknowledged on {}: {}. Attempting hardware DTR/RTS pulse...",
                                port,
                                proto_err
                            );
                            match device_reset_dtr_rts(&port, &chip_id) {
                                Ok(()) => {
                                    eprintln!(
                                        "Device reset completed on {} (hardware DTR/RTS pulse; protocol reset was unacknowledged)",
                                        port
                                    );
                                    eprintln!(
                                        "Note: On some development boards (e.g. AC791 DevKitBoard), CH343 DTR/RTS lines are not wired to chip reset. If device did not restart, please reset via USB ('tyutool reset -d jieli') or manual RST button."
                                    );
                                }
                                Err(hw_err) => {
                                    return Err(format!(
                                        "Device reset failed on {}: protocol reset error ({}); hardware reset error ({})\n\
                                         Note: On AC791 DevKitBoard, DTR/RTS is not connected to reset and application firmware does not listen to serial commands. Use USB reset ('tyutool reset -d jieli') or manual RST button.",
                                        port, proto_err, hw_err
                                    )
                                    .into());
                                }
                            }
                        }
                    }
                } else {
                    device_reset_dtr_rts(&port, &chip_id)
                        .map_err(|e| -> Box<dyn std::error::Error> { e.to_string().into() })?;
                    log::info!("Device reset (DTR/RTS) completed on {}", port);
                }
            }
        }
        Commands::Probe { device, port, baud } => {
            let chip_id = normalize_chip_id(&device);
            if chip_id.starts_with("JIELI") {
                log::info!("[cli] probe jieli port={:?} baud={:?}", port, baud);
                let info = tyutool_core::plugins::jieli::run_probe(
                    port.as_deref(),
                    baud,
                    Some(&device),
                )
                .map_err(|e| -> Box<dyn std::error::Error> {
                    if port.is_none() {
                        format!(
                            "{}\nHint: If your device is connected via USB-to-UART serial adapter (e.g. CH343/CH340), specify --port <PORT> (e.g. tyutool probe -p COM8).",
                            e
                        )
                        .into()
                    } else {
                        e.to_string().into()
                    }
                })?;
                print!("{}", info);
            } else {
                return Err(format!("Device probe not supported yet for chip '{}'", device).into());
            }
        }
        Commands::Update { check, source } => {
            log::info!("[cli] update check={} source={:?}", check, source);
            update::run_update(check, source)
                .map_err(|e| -> Box<dyn std::error::Error> { e.to_string().into() })?;
        }
        Commands::Monitor {
            port,
            baud,
            device,
            log,
        } => {
            let port = match port {
                Some(p) => p,
                None => choose_port()?,
            };
            let baud = baud.unwrap_or_else(|| monitor_default_baud(device.as_deref()));
            log::info!("[cli] monitor port={} baud={} log={:?}", port, baud, log);
            monitor::run_monitor(&port, baud, log.as_deref(), &cancel)?;
        }
        Commands::Serve { port } => {
            log::info!("[cli] serve on port {}", port);
            let rt = tokio::runtime::Runtime::new()?;
            rt.block_on(serve::run_serve(port))?;
        }
        Commands::Authorize {
            port,
            device,
            uuid,
            authkey,
        } => {
            // Writing requires both halves; one without the other would silently
            // fall back to read-only in core, so reject the ambiguous case here.
            if uuid.is_some() != authkey.is_some() {
                return Err(
                    "authorize: provide both --uuid and --authkey to write, or neither to read"
                        .into(),
                );
            }
            let port = match port {
                Some(p) => p,
                None => choose_port()?,
            };
            let chip_id = device.as_deref().map(normalize_chip_id).unwrap_or_default();
            let mode = if uuid.is_some() {
                "read+write"
            } else {
                "read-only"
            };
            log::info!(
                "[cli] authorize chip={} port={} mode={}",
                chip_id,
                port,
                mode
            );
            let job = authorize_job(chip_id, port, uuid, authkey);
            let reporter = CliReporter::new(force_plain, cli.verbose);
            run_job(&job, &cancel, reporter.callback())
                .map_err(|e| -> Box<dyn std::error::Error> { e.to_string().into() })?;
        }
        Commands::Completions { shell } => {
            let mut cmd = Cli::command();
            let bin_name = cmd.get_name().to_string();
            generate(shell, &mut cmd, bin_name, &mut std::io::stdout());
        }
        Commands::Write {
            device,
            port,
            baud,
            start,
            end,
            file,
            swd,
            swd_python,
            swd_pack,
            swd_frequency,
        } => {
            if swd && normalize_chip_id(&device) != "GD32H77X" {
                return Err("--swd requires --device gd32h77x".into());
            }
            let baud = baud.unwrap_or_else(|| default_baud(&device));
            let start = start.unwrap_or_else(|| default_start(&device));
            let port = match port {
                Some(p) => p,
                None if is_port_optional_chip(&device) => "auto".to_string(),
                None => choose_port()?,
            };
            let end = match end {
                Some(e) => e,
                None => compute_end_from_file(&start, &file)?,
            };
            let chip_id = normalize_chip_id(&device);
            log::info!(
                "[cli] write chip={} port={} baud={} start={} end={} file={}",
                chip_id,
                port,
                baud,
                start,
                end,
                file
            );

            let reporter = CliReporter::new(force_plain, cli.verbose);

            let mut job = write_job(chip_id, port, baud, start, end, file);
            if swd {
                job.swd = Some(tyutool_core::SwdOptions {
                    python: swd_python,
                    pack: swd_pack,
                    frequency_hz: swd_frequency,
                });
            }
            run_job(&job, &cancel, reporter.callback())
                .map_err(|e| -> Box<dyn std::error::Error> { e.to_string().into() })?;
        }
        Commands::Read {
            device,
            port,
            baud,
            start,
            length,
            file,
        } => {
            let baud = baud.unwrap_or_else(|| default_baud(&device));
            let start = start.unwrap_or_else(|| default_start(&device));
            let port = match port {
                Some(p) => p,
                None if is_port_optional_chip(&device) => "auto".to_string(),
                None => choose_port()?,
            };
            let start_val = parse_hex_addr(&start)?;
            let length_val = parse_hex_addr(&length)?;
            let end = format!("0x{:08X}", start_val + length_val);
            let chip_id = normalize_chip_id(&device);
            log::info!(
                "[cli] read chip={} port={} baud={} start={} end={} file={}",
                chip_id,
                port,
                baud,
                start,
                end,
                file
            );

            let reporter = CliReporter::new(force_plain, cli.verbose);

            let job = read_job(chip_id, port, baud, start, end, file);
            run_job(&job, &cancel, reporter.callback())
                .map_err(|e| -> Box<dyn std::error::Error> { e.to_string().into() })?;
        }
        Commands::Erase {
            device,
            port,
            baud,
            start,
            length,
        } => {
            let baud = baud.unwrap_or_else(|| default_baud(&device));
            let start = start.unwrap_or_else(|| default_start(&device));
            let port = match port {
                Some(p) => p,
                None if is_port_optional_chip(&device) => "auto".to_string(),
                None => choose_port()?,
            };
            let start_val = parse_hex_addr(&start)?;
            let length_val = parse_hex_addr(&length)?;
            let end = format!("0x{:08X}", start_val + length_val);
            let chip_id = normalize_chip_id(&device);
            log::info!(
                "[cli] erase chip={} port={} baud={} start={} end={}",
                chip_id,
                port,
                baud,
                start,
                end
            );

            let reporter = CliReporter::new(force_plain, cli.verbose);

            let job = erase_job(chip_id, port, baud, start, end);
            run_job(&job, &cancel, reporter.callback())
                .map_err(|e| -> Box<dyn std::error::Error> { e.to_string().into() })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tyutool_core::default_registry;

    #[test]
    fn log_device_diagnostics_without_websocket_payloads() {
        let (_, logger) = file_log_dispatch()
            .chain(Box::new(std::io::sink()) as Box<dyn std::io::Write + Send>)
            .into_log();
        let enabled = |target: &str, level| {
            logger.enabled(&log::Metadata::builder().target(target).level(level).build())
        };
        assert!(!enabled("tungstenite::protocol", log::Level::Trace));
        assert!(!enabled("tungstenite::protocol::frame", log::Level::Trace));
        assert!(enabled("tungstenite::protocol", log::Level::Warn));
        assert!(enabled("tyutool_serve", log::Level::Trace));
    }

    #[test]
    fn device_list_matches_registry() {
        let mut from_cli: Vec<String> = SUPPORTED_DEVICES.iter().map(|s| s.to_string()).collect();
        from_cli.sort();
        let mut from_registry: Vec<String> = default_registry()
            .list_chip_ids()
            .into_iter()
            .map(|s| s.to_ascii_lowercase())
            // The fake device from tyutool-core's `mock-chip` feature is not a
            // supported device and must never be listed in SUPPORTED_DEVICES.
            // It can still turn up here: CI runs `cargo test -p tyutool-core -p
            // tyutool-cli -p tyutool-serve` as one invocation, and cargo unifies
            // features across it — tyutool-serve's dev-dependency switches the
            // feature on for the tyutool-core all three share. That reaches test
            // binaries only; no shipped artifact can carry it (see the feature's
            // comment in crates/tyutool-core/Cargo.toml for the two guards).
            .filter(|id| id != "mock")
            .collect();
        from_registry.sort();
        assert_eq!(
            from_cli, from_registry,
            "SUPPORTED_DEVICES drifted from the core FlashPluginRegistry"
        );
    }

    #[test]
    fn parse_hex_addr_accepts_prefixes_and_trims() {
        assert_eq!(parse_hex_addr("0x200000").unwrap(), 0x200000);
        assert_eq!(parse_hex_addr("0X1CE400").unwrap(), 0x1CE400);
        assert_eq!(parse_hex_addr("ff").unwrap(), 0xff);
        assert_eq!(parse_hex_addr("  0x10  ").unwrap(), 0x10);
        assert_eq!(parse_hex_addr("0").unwrap(), 0);
    }

    #[test]
    fn parse_hex_addr_rejects_invalid() {
        assert!(parse_hex_addr("0xZZ").is_err());
        assert!(parse_hex_addr("not_hex").is_err());
        assert!(parse_hex_addr("").is_err());
    }

    #[test]
    fn cli_jieli_write_does_not_require_port_flag() {
        let cli = Cli::try_parse_from(["tyutool", "write", "--device", "jieli", "--file", "x.bin"])
            .unwrap();
        match cli.command {
            Commands::Write { device, port, .. } => {
                assert_eq!(device, "jieli");
                assert_eq!(port, None);
            }
            _ => panic!("expected Commands::Write"),
        }
    }

    #[test]
    fn cli_jieli_reset_does_not_require_port_flag() {
        let cli = Cli::try_parse_from(["tyutool", "reset", "--device", "jieli"]).unwrap();
        match cli.command {
            Commands::Reset { device, port } => {
                assert_eq!(device, "jieli");
                assert_eq!(port, None);
            }
            _ => panic!("expected Commands::Reset"),
        }
    }

    #[test]
    fn cli_probe_command_parses_flags() {
        let cli = Cli::try_parse_from(["tyutool", "probe", "--device", "wl82"]).unwrap();
        match cli.command {
            Commands::Probe { device, port, baud } => {
                assert_eq!(device, "jieli-wl82");
                assert_eq!(port, None);
                assert_eq!(baud, None);
            }
            _ => panic!("expected Commands::Probe"),
        }

        let cli2 = Cli::try_parse_from(["tyutool", "info", "-d", "wl83", "-p", "COM3"]).unwrap();
        match cli2.command {
            Commands::Probe { device, port, .. } => {
                assert_eq!(device, "jieli-wl83");
                assert_eq!(port, Some("COM3".to_string()));
            }
            _ => panic!("expected Commands::Probe"),
        }
    }

    #[test]
    fn cli_accepts_legacy_t5_device_and_resolves_to_t5ai() {
        // Input is lowercased before matching, so all case variants are accepted.
        // Legacy `t5` (any case) resolves to the canonical `t5ai`.
        for variant in ["t5", "T5", "t5ai", "T5AI", "T5aI"] {
            let cli = Cli::try_parse_from([
                "tyutool",
                "write",
                "--device",
                variant,
                "--port",
                "/dev/null",
                "--file",
                "x.bin",
            ])
            .unwrap_or_else(|e| panic!("clap rejected --device {variant}: {e}"));
            match cli.command {
                Commands::Write { device, .. } => assert_eq!(device, "t5ai"),
                _ => panic!("expected Commands::Write"),
            }
        }
    }

    #[test]
    fn cli_device_arg_is_case_insensitive() {
        // chip_value_parser lowercases input before matching, so mixed-case
        // spellings must be accepted and resolved to the canonical lowercase id.
        let cases: &[(&str, &str)] = &[
            ("BK7231N", "bk7231n"),
            ("Bk7231N", "bk7231n"),
            ("T2", "t2"),
            ("T3", "t3"),
            ("T1", "t1"),
            ("T9", "t9"),
            ("LN882H", "ln882h"),
            ("GD32VW553", "gd32vw553"),
            ("Gd32Vw553", "gd32vw553"),
            ("RTL8711DAF", "rtl8711daf"),
            ("ESP32", "esp32"),
            ("ESP32C3", "esp32c3"),
            ("ESP32C6", "esp32c6"),
            ("ESP32P4", "esp32p4"),
            ("ESP32S3", "esp32s3"),
            ("JIELI", "jieli"),
            ("JieLi", "jieli"),
            ("jieli-wl82", "jieli-wl82"),
            ("JIELI-WL83", "jieli-wl83"),
            ("WL82", "jieli-wl82"),
            ("wl83", "jieli-wl83"),
            ("AC791N", "jieli-wl82"),
            ("AC792N", "jieli-wl83"),
            ("ac792", "jieli-wl83"),
            ("791", "jieli-wl82"),
            ("792", "jieli-wl83"),
        ];
        for (input, canonical) in cases {
            let cli = Cli::try_parse_from([
                "tyutool",
                "write",
                "--device",
                input,
                "--port",
                "/dev/null",
                "--file",
                "x.bin",
            ])
            .unwrap_or_else(|e| panic!("clap rejected --device {input}: {e}"));
            match cli.command {
                Commands::Write { device, .. } => assert_eq!(device, *canonical),
                _ => panic!("expected Commands::Write"),
            }
        }
    }

    #[test]
    fn default_baud_per_chip_family() {
        assert_eq!(default_baud("ln882h"), 115200);
        assert_eq!(default_baud("LN882H"), 115200);
        assert_eq!(default_baud("gd32vw553"), 2000000);
        assert_eq!(default_baud("GD32VW553"), 2000000);
        assert_eq!(default_baud("rtl8711daf"), 1500000);
        assert_eq!(default_baud("RTL8711DAF"), 1500000);
        assert_eq!(default_baud("esp32"), 460800);
        assert_eq!(default_baud("esp32c3"), 460800);
        assert_eq!(default_baud("esp32c6"), 460800);
        assert_eq!(default_baud("esp32p4"), 460800);
        assert_eq!(default_baud("esp32s3"), 460800);
        assert_eq!(default_baud("bk7231n"), 921600);
        assert_eq!(default_baud("t5ai"), 921600);
        assert_eq!(default_baud("jieli"), 921600);
    }

    #[test]
    fn monitor_default_baud_per_chip() {
        // 460800 chips — the ones whose `defaultLogBaudRate` is 460800 in
        // chip-manifests.ts.
        assert_eq!(monitor_default_baud(Some("t5ai")), 460800);
        assert_eq!(monitor_default_baud(Some("T5AI")), 460800);
        assert_eq!(monitor_default_baud(Some("t3")), 460800);
        assert_eq!(monitor_default_baud(Some("T3")), 460800);
        assert_eq!(monitor_default_baud(Some("t9")), 460800);
        assert_eq!(monitor_default_baud(Some("T9")), 460800);
        assert_eq!(monitor_default_baud(Some("bk7231n")), 115200);
        assert_eq!(monitor_default_baud(Some("t1")), 115200);
        assert_eq!(monitor_default_baud(Some("t2")), 115200);
        assert_eq!(monitor_default_baud(Some("ln882h")), 115200);
        assert_eq!(monitor_default_baud(Some("gd32vw553")), 115200);
        assert_eq!(monitor_default_baud(Some("rtl8711daf")), 1500000);
        assert_eq!(monitor_default_baud(Some("RTL8711DAF")), 1500000);
        assert_eq!(monitor_default_baud(Some("esp32")), 115200);
        assert_eq!(monitor_default_baud(None), 115200);
    }

    #[test]
    fn monitor_command_parses_flags() {
        let cli = Cli::try_parse_from([
            "tyutool", "monitor", "-p", "COM3", "-b", "115200", "-l", "dev.log",
        ])
        .unwrap();
        match cli.command {
            Commands::Monitor {
                port, baud, log, ..
            } => {
                assert_eq!(port.as_deref(), Some("COM3"));
                assert_eq!(baud, Some(115200));
                assert_eq!(log.as_deref(), Some("dev.log"));
            }
            _ => panic!("expected Commands::Monitor"),
        }
    }

    #[test]
    fn auth_is_an_alias_for_authorize() {
        let cli = Cli::try_parse_from([
            "tyutool",
            "auth",
            "-p",
            "COM3",
            "--uuid",
            "u",
            "--authkey",
            "k",
        ])
        .unwrap();
        match cli.command {
            Commands::Authorize { uuid, authkey, .. } => {
                assert_eq!(uuid.as_deref(), Some("u"));
                assert_eq!(authkey.as_deref(), Some("k"));
            }
            _ => panic!("expected Commands::Authorize via alias"),
        }
    }

    #[test]
    fn default_start_is_zero() {
        assert_eq!(default_start("bk7231n"), "0x00000000");
    }

    #[test]
    fn compute_end_from_file_adds_size_to_start_without_overflow() {
        let path = std::env::temp_dir().join("tyutool_compute_end_test.bin");
        std::fs::write(&path, vec![0u8; 16]).unwrap();
        let end = compute_end_from_file("0x100", path.to_str().unwrap()).unwrap();
        let overflow = compute_end_from_file("0xFFFFFFFFFFFFFFFF", path.to_str().unwrap());
        std::fs::remove_file(&path).unwrap();
        // 0x100 + 16 = 0x110, formatted as 8-wide upper hex.
        assert_eq!(end, "0x00000110");
        assert!(overflow.is_err());
    }

    #[test]
    fn reset_rejects_unknown_device() {
        // `reset -d <unknown>` must be rejected at parse time, like every other
        // subcommand — previously `reset` accepted any string and only failed
        // (or used the wrong reset pulse) at runtime.
        let result = Cli::try_parse_from(["tyutool", "reset", "--device", "nope"]);
        assert!(
            result.is_err(),
            "reset should reject an unknown --device value"
        );
    }

    #[test]
    fn reset_accepts_known_device_and_default() {
        // Explicit known device.
        let cli = Cli::try_parse_from(["tyutool", "reset", "--device", "t5ai"]).unwrap();
        match cli.command {
            Commands::Reset { device, .. } => assert_eq!(device, "t5ai"),
            _ => panic!("expected Commands::Reset"),
        }
        // Default value ("bk7231n") also passes the parser.
        let cli = Cli::try_parse_from(["tyutool", "reset"]).unwrap();
        match cli.command {
            Commands::Reset { device, .. } => assert_eq!(device, "bk7231n"),
            _ => panic!("expected Commands::Reset"),
        }
    }

    // --- FlashJob <-> CLI command round trip -------------------------------------------
    //
    // `write_job`/`read_job`/`erase_job`/`authorize_job` and `FlashJob::to_cli_command`
    // (in tyutool-core) are two directions of the same argv<->FlashJob mapping. These tests
    // drive clap on real argv, build the FlashJob the same way `main()` does, ask
    // `to_cli_command()` to render it back to a command line, reparse that line with clap,
    // and rebuild a second FlashJob -- then assert the two jobs match. This is the path that
    // would catch the two directions of the mapping drifting apart.

    /// Minimal quote-aware whitespace tokenizer for `to_cli_command()`'s output, matching
    /// the escaping `quote_arg` (in tyutool-core's job.rs) produces: double-quoted spans with
    /// backslash escapes for `\` and `"`. Not a general shell tokenizer -- it only needs to
    /// invert this one producer for these tests.
    fn tokenize_command(cmd: &str) -> Vec<String> {
        let mut tokens = Vec::new();
        let mut chars = cmd.chars().peekable();
        while let Some(&c) = chars.peek() {
            if c.is_whitespace() {
                chars.next();
                continue;
            }
            let mut token = String::new();
            if c == '"' {
                chars.next();
                while let Some(c) = chars.next() {
                    if c == '"' {
                        break;
                    }
                    if c == '\\' {
                        match chars.peek() {
                            Some('"') => {
                                token.push('"');
                                chars.next();
                            }
                            Some('\\') => {
                                token.push('\\');
                                chars.next();
                            }
                            _ => token.push('\\'),
                        }
                    } else {
                        token.push(c);
                    }
                }
            } else {
                while let Some(&c) = chars.peek() {
                    if c.is_whitespace() {
                        break;
                    }
                    token.push(c);
                    chars.next();
                }
            }
            tokens.push(token);
        }
        tokens
    }

    #[test]
    fn round_trip_swd_tool_paths_and_frequency() {
        let mut job = write_job(
            "GD32H77X".into(),
            "dap1".into(),
            115200,
            "0x0".into(),
            "0x100".into(),
            "factory_QIO.bin".into(),
        );
        job.swd = Some(tyutool_core::SwdOptions {
            python: "C:/My SDK/python.exe".into(),
            pack: "C:/My SDK/device.pack".into(),
            frequency_hz: 4_000_000,
        });
        let command = job.to_cli_command().expect("SWD CLI command");
        let cli = Cli::try_parse_from(tokenize_command(&command)).expect("parse SWD command");
        match cli.command {
            Commands::Write {
                swd,
                swd_python,
                swd_pack,
                swd_frequency,
                port,
                ..
            } => {
                assert!(swd);
                assert_eq!(swd_python, "C:/My SDK/python.exe");
                assert_eq!(swd_pack, "C:/My SDK/device.pack");
                assert_eq!(swd_frequency, 4_000_000);
                assert_eq!(port.as_deref(), Some("dap1"));
            }
            _ => panic!("expected SWD write command"),
        }
    }

    #[test]
    fn round_trip_write_job() {
        let argv = [
            "tyutool",
            "write",
            "-d",
            "t5ai",
            "-p",
            "COM3",
            "-b",
            "921600",
            "-s",
            "0x00000000",
            "--end",
            "0x00100000",
            "-f",
            "firmware.bin",
        ];
        let cli = Cli::try_parse_from(argv).unwrap();
        let job1 = match cli.command {
            Commands::Write {
                device,
                port,
                baud,
                start,
                end,
                file,
                ..
            } => write_job(
                normalize_chip_id(&device),
                port.unwrap(),
                baud.unwrap(),
                start.unwrap(),
                end.unwrap(),
                file,
            ),
            _ => panic!("expected Commands::Write"),
        };

        let cmd = job1
            .to_cli_command()
            .expect("write job should be representable");
        let argv2 = tokenize_command(&cmd);
        let cli2 = Cli::try_parse_from(&argv2)
            .unwrap_or_else(|e| panic!("failed to reparse `{cmd}`: {e}"));
        let job2 = match cli2.command {
            Commands::Write {
                device,
                port,
                baud,
                start,
                end,
                file,
                ..
            } => write_job(
                normalize_chip_id(&device),
                port.unwrap(),
                baud.unwrap(),
                start.unwrap(),
                end.unwrap(),
                file,
            ),
            _ => panic!("expected Commands::Write"),
        };

        assert_eq!(job1, job2, "round trip via `{cmd}` diverged");
    }

    #[test]
    fn round_trip_read_job() {
        let argv = [
            "tyutool",
            "read",
            "-d",
            "esp32",
            "-p",
            "COM4",
            "-b",
            "460800",
            "-s",
            "0x00000000",
            "-l",
            "0x00200000",
            "-f",
            "out.bin",
        ];
        let cli = Cli::try_parse_from(argv).unwrap();
        let job1 = match cli.command {
            Commands::Read {
                device,
                port,
                baud,
                start,
                length,
                file,
            } => {
                let start = start.unwrap();
                let start_val = parse_hex_addr(&start).unwrap();
                let length_val = parse_hex_addr(&length).unwrap();
                let end = format!("0x{:08X}", start_val + length_val);
                read_job(
                    normalize_chip_id(&device),
                    port.unwrap(),
                    baud.unwrap(),
                    start,
                    end,
                    file,
                )
            }
            _ => panic!("expected Commands::Read"),
        };

        let cmd = job1
            .to_cli_command()
            .expect("read job should be representable");
        let argv2 = tokenize_command(&cmd);
        let cli2 = Cli::try_parse_from(&argv2)
            .unwrap_or_else(|e| panic!("failed to reparse `{cmd}`: {e}"));
        let job2 = match cli2.command {
            Commands::Read {
                device,
                port,
                baud,
                start,
                length,
                file,
            } => {
                let start = start.unwrap();
                let start_val = parse_hex_addr(&start).unwrap();
                let length_val = parse_hex_addr(&length).unwrap();
                let end = format!("0x{:08X}", start_val + length_val);
                read_job(
                    normalize_chip_id(&device),
                    port.unwrap(),
                    baud.unwrap(),
                    start,
                    end,
                    file,
                )
            }
            _ => panic!("expected Commands::Read"),
        };

        assert_eq!(job1, job2, "round trip via `{cmd}` diverged");
    }

    #[test]
    fn round_trip_erase_job() {
        let argv = [
            "tyutool",
            "erase",
            "-d",
            "bk7231n",
            "-p",
            "/dev/ttyUSB1",
            "-b",
            "921600",
            "-s",
            "0x00010000",
            "-l",
            "0x00010000",
        ];
        let cli = Cli::try_parse_from(argv).unwrap();
        let job1 = match cli.command {
            Commands::Erase {
                device,
                port,
                baud,
                start,
                length,
            } => {
                let start = start.unwrap();
                let start_val = parse_hex_addr(&start).unwrap();
                let length_val = parse_hex_addr(&length).unwrap();
                let end = format!("0x{:08X}", start_val + length_val);
                erase_job(
                    normalize_chip_id(&device),
                    port.unwrap(),
                    baud.unwrap(),
                    start,
                    end,
                )
            }
            _ => panic!("expected Commands::Erase"),
        };

        let cmd = job1
            .to_cli_command()
            .expect("erase job should be representable");
        let argv2 = tokenize_command(&cmd);
        let cli2 = Cli::try_parse_from(&argv2)
            .unwrap_or_else(|e| panic!("failed to reparse `{cmd}`: {e}"));
        let job2 = match cli2.command {
            Commands::Erase {
                device,
                port,
                baud,
                start,
                length,
            } => {
                let start = start.unwrap();
                let start_val = parse_hex_addr(&start).unwrap();
                let length_val = parse_hex_addr(&length).unwrap();
                let end = format!("0x{:08X}", start_val + length_val);
                erase_job(
                    normalize_chip_id(&device),
                    port.unwrap(),
                    baud.unwrap(),
                    start,
                    end,
                )
            }
            _ => panic!("expected Commands::Erase"),
        };

        assert_eq!(job1, job2, "round trip via `{cmd}` diverged");
    }

    #[test]
    fn round_trip_authorize_job_non_credential_fields_match_and_credentials_never_leak() {
        // `FlashJob`'s manual PartialEq compares every field including credentials, so an
        // authorize round trip can't use plain `assert_eq!(job1, job2)` like the other three
        // modes: the credentials are deliberately redacted by `to_cli_command()` and are
        // expected to differ after the round trip. Assert everything else matches, and
        // separately assert the real credential values never appear in the rendered command.
        let real_uuid = "uuid-super-secret-0123456789";
        let real_key = "authkey-super-secret-abcdef";
        let argv = [
            "tyutool",
            "authorize",
            "-d",
            "t5ai",
            "-p",
            "COM5",
            "--uuid",
            real_uuid,
            "--authkey",
            real_key,
        ];
        let cli = Cli::try_parse_from(argv).unwrap();
        let job1 = match cli.command {
            Commands::Authorize {
                port,
                device,
                uuid,
                authkey,
            } => {
                let chip_id = device.as_deref().map(normalize_chip_id).unwrap_or_default();
                authorize_job(chip_id, port.unwrap(), uuid, authkey)
            }
            _ => panic!("expected Commands::Authorize"),
        };

        let cmd = job1
            .to_cli_command()
            .expect("authorize job should be representable");
        assert!(!cmd.contains(real_uuid), "real uuid leaked into `{cmd}`");
        assert!(!cmd.contains(real_key), "real authkey leaked into `{cmd}`");
        assert!(cmd.contains("--uuid <REDACTED>"));
        assert!(cmd.contains("--authkey <REDACTED>"));

        let argv2 = tokenize_command(&cmd);
        let cli2 = Cli::try_parse_from(&argv2)
            .unwrap_or_else(|e| panic!("failed to reparse `{cmd}`: {e}"));
        let job2 = match cli2.command {
            Commands::Authorize {
                port,
                device,
                uuid,
                authkey,
            } => {
                let chip_id = device.as_deref().map(normalize_chip_id).unwrap_or_default();
                authorize_job(chip_id, port.unwrap(), uuid, authkey)
            }
            _ => panic!("expected Commands::Authorize"),
        };

        assert_eq!(job1.mode, job2.mode);
        assert_eq!(job1.chip_id, job2.chip_id);
        assert_eq!(job1.port, job2.port);
        assert_eq!(job1.baud_rate, job2.baud_rate);
        assert_eq!(job1.segments, job2.segments);
        assert_eq!(job1.flash_start_hex, job2.flash_start_hex);
        assert_eq!(job1.flash_end_hex, job2.flash_end_hex);
        assert_eq!(job1.erase_start_hex, job2.erase_start_hex);
        assert_eq!(job1.erase_end_hex, job2.erase_end_hex);
        assert_eq!(job1.read_start_hex, job2.read_start_hex);
        assert_eq!(job1.read_end_hex, job2.read_end_hex);
        assert_eq!(job1.read_file_path, job2.read_file_path);
        assert_eq!(job1.firmware_path, job2.firmware_path);
        assert_eq!(job1.authorize_storage, job2.authorize_storage);
        // Expected divergence: the credentials were redacted on the way out.
        assert_ne!(job1.authorize_uuid, job2.authorize_uuid);
        assert_ne!(job1.authorize_key, job2.authorize_key);
    }

    #[test]
    fn to_cli_command_none_for_multi_segment_job_is_never_reparsed() {
        // Sanity check that the `segments` (GUI multi-flash) case really does return `None`
        // from the CLI side of the mapping too, matching the FlashJob-side test in job.rs.
        let job = FlashJob {
            segments: Some(vec![]),
            ..FlashJob::new(FlashMode::Flash, "T5AI", "COM3", 921_600)
        };
        assert!(job.to_cli_command().is_none());
    }
}

#[cfg(test)]
mod prune_tests {
    use super::*;

    fn touch(dir: &std::path::Path, name: &str, size: u64) {
        let path = dir.join(name);
        let f = std::fs::File::create(&path).unwrap();
        f.set_len(size).unwrap();
    }

    fn names(dir: &std::path::Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn prune_removes_oldest_when_over_count_limit() {
        let dir = tempfile::tempdir().unwrap();
        for i in 1..=(LOG_RETENTION.max_files + 2) {
            touch(dir.path(), &format!("tyutool-20240101-{i:06}.log"), 1024);
        }
        tyutool_core::prune_log_files(dir.path(), &LOG_RETENTION);
        assert_eq!(names(dir.path()).len(), LOG_RETENTION.max_files);
        // The oldest two should be gone.
        assert!(!dir.path().join("tyutool-20240101-000001.log").exists());
        assert!(!dir.path().join("tyutool-20240101-000002.log").exists());
    }

    #[test]
    fn prune_removes_oldest_when_over_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        // 5 files each 15 MB → total 75 MB > 50 MB limit
        for i in 1..=5 {
            touch(
                dir.path(),
                &format!("tyutool-20240101-{i:06}.log"),
                15 * 1024 * 1024,
            );
        }
        tyutool_core::prune_log_files(dir.path(), &LOG_RETENTION);
        let remaining = names(dir.path());
        let total: u64 = remaining
            .iter()
            .map(|n| std::fs::metadata(dir.path().join(n)).unwrap().len())
            .sum();
        assert!(total <= LOG_RETENTION.max_bytes_total);
    }

    #[test]
    fn prune_always_keeps_at_least_one_file() {
        let dir = tempfile::tempdir().unwrap();
        // One enormous file that exceeds both limits by itself.
        touch(
            dir.path(),
            "tyutool-20240101-000001.log",
            LOG_RETENTION.max_bytes_total + 1,
        );
        tyutool_core::prune_log_files(dir.path(), &LOG_RETENTION);
        assert_eq!(names(dir.path()).len(), 1);
    }

    #[test]
    fn prune_ignores_legacy_tyutool_log() {
        let dir = tempfile::tempdir().unwrap();
        // Legacy file should not be touched.
        touch(dir.path(), "tyutool.log", 1024);
        tyutool_core::prune_log_files(dir.path(), &LOG_RETENTION);
        assert!(dir.path().join("tyutool.log").exists());
    }

    #[test]
    fn same_second_sessions_and_their_rolls_stay_separate() -> std::io::Result<()> {
        use std::io::Write;
        let dir = tempfile::tempdir()?;
        let stem = "tyutool-20240101-000000";
        let mut first = SessionLogWriter::open(dir.path(), stem)?;
        let mut second = SessionLogWriter::open(dir.path(), stem)?;
        assert_ne!(first.stem, second.stem);
        for (writer, byte) in [(&mut first, b'a'), (&mut second, b'b')] {
            writer.write_all(&[byte])?;
            writer.roll()?;
            writer.write_all(&[byte])?;
        }
        assert_eq!(tyutool_core::collect_log_files(dir.path()).len(), 4);
        for (writer, byte) in [(&first, b'a'), (&second, b'b')] {
            for index in 0..=1 {
                assert_eq!(
                    std::fs::read(SessionLogWriter::path_for(dir.path(), &writer.stem, index))?,
                    [byte]
                );
            }
        }
        Ok(())
    }

    #[test]
    fn session_writer_rolls_over_at_size_cap() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let stem = "tyutool-20240101-000000";
        let mut w = SessionLogWriter::open(dir.path(), stem).unwrap();
        // 11 MB in 1 MB chunks → base fills to 10 MB, the 11th rolls to `-1`.
        let chunk = vec![b'x'; 1024 * 1024];
        for _ in 0..11 {
            w.write_all(&chunk).unwrap();
        }
        w.flush().unwrap();

        let base = dir.path().join(format!("{stem}.log"));
        let rolled = dir.path().join(format!("{stem}-1.log"));
        assert!(base.exists());
        assert!(rolled.exists());
        assert!(std::fs::metadata(&base).unwrap().len() <= MAX_LOG_BYTES_PER_FILE);
        // No bytes lost across the rollover.
        let total =
            std::fs::metadata(&base).unwrap().len() + std::fs::metadata(&rolled).unwrap().len();
        assert_eq!(total, 11 * 1024 * 1024);
    }

    #[test]
    fn session_writer_single_oversized_record_stays_in_one_file() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let stem = "tyutool-20240101-000001";
        let mut w = SessionLogWriter::open(dir.path(), stem).unwrap();
        // A first write larger than the cap must not roll (empty-file guard).
        // Use a single write() call (not write_all) to exercise the guard; the
        // returned count is asserted to satisfy unused_io_amount.
        let big = vec![b'x'; (MAX_LOG_BYTES_PER_FILE + 4096) as usize];
        let n = w.write(&big).unwrap();
        assert!(n > 0);
        w.flush().unwrap();
        assert!(dir.path().join(format!("{stem}.log")).exists());
        assert!(!dir.path().join(format!("{stem}-1.log")).exists());
    }
}

#[cfg(test)]
mod logs_command_tests {
    use super::*;

    fn write(dir: &Path, name: &str, body: &str) {
        std::fs::write(dir.join(name), body).unwrap();
    }

    #[test]
    fn render_log_row_is_tab_separated_name_size_mtime() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "tyutool-20260828-120000.log", "hello");
        let files = tyutool_core::list_log_files_impl(dir.path());
        let row = render_log_row(&files[0]);
        let cols: Vec<&str> = row.split('\t').collect();
        assert_eq!(cols.len(), 3, "row was {row:?}");
        assert_eq!(cols[0], "tyutool-20260828-120000.log");
        assert_eq!(cols[1], "5");
        assert_ne!(cols[2], "-", "mtime should render as a local timestamp");
    }

    /// The `.trace` files hold plaintext batch-auth credentials and share the
    /// log dir. `logs list` must not surface them and `logs tail` must not read
    /// them — the gate lives in core, this pins that the CLI goes through it.
    #[test]
    fn logs_never_expose_the_credential_trace_files() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "tyutool-20260828-120000.log",
            "ordinary log line",
        );
        write(
            dir.path(),
            "batch-auth-20260828-120000.trace",
            "uuid=secret",
        );

        let listed: Vec<String> = tyutool_core::list_log_files_impl(dir.path())
            .into_iter()
            .map(|f| f.name)
            .collect();
        assert_eq!(listed, vec!["tyutool-20260828-120000.log".to_string()]);

        assert!(run_logs(
            dir.path(),
            LogsCmd::Tail {
                file: Some("batch-auth-20260828-120000.trace".to_string()),
                bytes: 4096,
            },
        )
        .is_err());
    }

    /// A traversal attempt must not escape the log dir.
    #[test]
    fn logs_tail_rejects_a_path_outside_the_log_dir() {
        let dir = tempfile::tempdir().unwrap();
        assert!(run_logs(
            dir.path(),
            LogsCmd::Tail {
                file: Some("../tyutool-elsewhere.log".to_string()),
                bytes: 4096,
            },
        )
        .is_err());
    }

    #[test]
    fn logs_export_writes_a_zip_and_redacts_credentials_by_default() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "tyutool-20260828-120000.log",
            "[auth] wrote uuid=real-uuid-value authkey=real-secret\n",
        );
        let dest = dir.path().join("bundle.zip");
        run_logs(
            dir.path(),
            LogsCmd::Export {
                dest: dest.display().to_string(),
                no_redact: false,
            },
        )
        .unwrap();

        let text = read_zip_entry(&dest, "tyutool-20260828-120000.log");
        assert!(
            !text.contains("real-secret") && !text.contains("real-uuid-value"),
            "export must redact credential values by default, got {text:?}"
        );
        assert!(text.contains("[auth] wrote"), "got {text:?}");
    }

    #[test]
    fn logs_export_keeps_plaintext_when_asked() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "tyutool-20260828-120000.log",
            "[auth] wrote uuid=real-uuid-value authkey=real-secret\n",
        );
        let dest = dir.path().join("archive.zip");
        run_logs(
            dir.path(),
            LogsCmd::Export {
                dest: dest.display().to_string(),
                no_redact: true,
            },
        )
        .unwrap();

        let text = read_zip_entry(&dest, "tyutool-20260828-120000.log");
        assert!(text.contains("real-secret"), "got {text:?}");
    }

    fn read_zip_entry(zip_path: &Path, name: &str) -> String {
        use std::io::Read as _;
        let f = std::fs::File::open(zip_path).unwrap();
        let mut archive = zip::ZipArchive::new(f).unwrap();
        let mut entry = archive.by_name(name).unwrap();
        let mut buf = String::new();
        entry.read_to_string(&mut buf).unwrap();
        buf
    }

    /// The CLI's logs live in the platform log location under its own id — never in the
    /// working directory, which is where the old `data_dir()` fallback sent them.
    #[test]
    fn default_log_dir_is_the_platform_log_dir_for_the_cli_id() {
        let dir = default_log_dir();
        assert!(dir.is_absolute(), "{dir:?}");
        assert!(
            dir.to_string_lossy().contains(tyutool_core::paths::CLI_ID),
            "{dir:?}"
        );
        assert_eq!(
            dir,
            tyutool_core::paths::log_dir(tyutool_core::paths::CLI_ID).unwrap(),
            "must agree with the shared resolver, not re-derive the path"
        );
    }
}
