mod batch;
mod logs;
mod serial_debug;
mod updater;
mod window;

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::sync::Mutex as StdMutex;
use std::thread::JoinHandle;
use std::time::Duration;

use tauri::{AppHandle, Emitter, Manager, RunEvent, Runtime, State};
use tauri_plugin_log::{RotationStrategy, Target, TargetKind, TimezoneStrategy};
use tyutool_core::{
    create_serial_debug_state_resilient, serial_debug_archive_dir, SerialDebugGeneration,
};

/// Set once at startup; included in exported issue-report metadata.
static SESSION_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();

struct SerialHotplugState(StdMutex<Option<tyutool_core::serial_hotplug::SerialPortWatcher>>);

struct FlashState {
    /// Cancel signal for the current operation. The slot guarantees a new
    /// operation gets a *fresh* flag rather than a reset one, so starting a job
    /// can never clear the cancel an older thread is still watching.
    cancel: tyutool_core::CancelSlot,
    /// Handle to the running flash thread, if any. Joined (with 3 s timeout)
    /// before a new operation spawns, ensuring the serial port is fully
    /// released. On timeout the new operation is rejected rather than racing.
    ///
    /// Stays here rather than in the slot: waiting for the previous thread is
    /// this frontend's policy (tyutool-serve refuses instead), and the handle
    /// type is `std::thread`'s, not tokio's.
    thread: StdMutex<Option<JoinHandle<()>>>,
}

/// Bridges an in-progress `run_authorize` blocking thread with the frontend's
/// overwrite-confirmation dialog. The sender is set by `flash_run` before
/// blocking; `authorize_confirm_cmd` resolves it with the user's choice.
struct ConfirmState {
    slot: Arc<tyutool_core::ConfirmSlot>,
}

/// Detect the installation type at runtime based on the executable's path.
///
/// Returns a human-readable string like `"nsis"`, `"msi"`, `"portable"`,
/// `"deb/rpm"`, `"AppImage"`, `"dmg (.app bundle)"`, etc.
fn detect_install_type() -> String {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return "unknown (current_exe failed)".into(),
    };
    let exe_str = exe.to_string_lossy();

    #[cfg(target_os = "linux")]
    {
        // AppImage injects $APPIMAGE at runtime — definitive signal
        if std::env::var("APPIMAGE").is_ok() {
            return "AppImage".into();
        }
        // deb/rpm install to /usr/... or /opt/...
        if exe_str.starts_with("/usr/") || exe_str.starts_with("/opt/") {
            return "deb/rpm (installed)".into();
        }
        format!("portable ({})", exe_str)
    }

    #[cfg(target_os = "macos")]
    {
        // .app bundle: .../Foo.app/Contents/MacOS/binary
        if exe_str.contains(".app/Contents/MacOS/") {
            if exe_str.starts_with("/Applications/") {
                return "dmg (.app, /Applications)".into();
            }
            return format!("dmg (.app, {})", exe.parent().unwrap_or(&exe).display());
        }
        format!("portable ({})", exe_str)
    }

    #[cfg(target_os = "windows")]
    {
        // Normalize a Windows path string: strip \\?\ extended-length prefix,
        // convert forward slashes to backslashes, and lowercase.
        fn normalize_win_path(s: &str) -> String {
            s.to_lowercase()
                .replace('/', "\\")
                .trim_start_matches("\\\\?\\")
                .to_string()
        }

        let exe_norm = normalize_win_path(&exe_str);
        log::debug!("[InstallType] exe_norm = {}", exe_norm);

        // 1. MSI per-user: %LOCALAPPDATA%\Programs\{AppName}\
        //    Must be checked BEFORE the generic LOCALAPPDATA check below,
        //    because Tauri per-user MSI installs under Programs\ subdirectory.
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let local_norm = normalize_win_path(&local);
            log::debug!("[InstallType] LOCALAPPDATA = {}", local_norm);
            let msi_peruser_prefix = format!("{}\\programs\\", local_norm);
            if exe_norm.starts_with(&msi_peruser_prefix) {
                return "msi (installed, per-user)".into();
            }
            // 2. NSIS default: %LOCALAPPDATA%\{AppName}\
            if exe_norm.starts_with(&local_norm) {
                return "nsis (installed)".into();
            }
        }

        // 3. MSI per-machine: %PROGRAMFILES%\, %PROGRAMW6432%\, or %PROGRAMFILES(X86)%\
        //    PROGRAMW6432 always points to the native 64-bit Program Files folder,
        //    even when running inside a 32-bit (WOW64) process.
        for var in &["PROGRAMW6432", "PROGRAMFILES", "PROGRAMFILES(X86)"] {
            if let Ok(pf) = std::env::var(var) {
                let pf_norm = normalize_win_path(&pf);
                log::debug!("[InstallType] {} = {}", var, pf_norm);
                if !pf_norm.is_empty() && exe_norm.starts_with(&pf_norm) {
                    return "msi (installed)".into();
                }
            }
        }

        format!("portable ({})", exe_str)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        format!("unknown ({})", exe_str)
    }
}

#[tauri::command]
async fn preview_qio_cmd(
    path: String,
    swd: bool,
) -> Result<Vec<tyutool_core::QioPartition>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        tyutool_core::preview_qio(std::path::Path::new(&path), swd)
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_swd_probes_cmd(python: String) -> Result<Vec<tyutool_core::SwdProbe>, String> {
    tauri::async_runtime::spawn_blocking(move || tyutool_core::list_swd_probes(&python))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn list_serial_ports_cmd() -> Result<Vec<tyutool_core::SerialPortEntry>, String> {
    let ports = tyutool_core::list_serial_ports().map_err(|e| {
        log::error!("[Serial] Failed to enumerate ports: {}", e);
        e.to_string()
    })?;
    log::info!(
        "[Serial] Scan found {} port(s): [{}]",
        ports.len(),
        ports
            .iter()
            .map(|p| p.path.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(ports)
}

/// Generic over the runtime so the headless `tauri::test` mock runtime can drive
/// it. A bare `AppHandle` means `AppHandle<Wry>`, which needs a real WebView and
/// so cannot be built in a test; `tauri::generate_handler!` resolves the
/// parameter to the app's own runtime either way. Behaviour is unchanged.
#[tauri::command]
fn flash_run<R: Runtime>(
    app: AppHandle<R>,
    state: State<'_, FlashState>,
    confirm_state: State<'_, ConfirmState>,
    mut job: tyutool_core::FlashJob,
) -> Result<(), String> {
    log::info!(
        "[Flash] Starting operation: mode={:?}, chip={}, port={}, baud={}",
        job.mode,
        job.chip_id,
        job.port,
        job.baud_rate
    );

    // Clear any stale confirm sender from a previous run that exited abnormally.
    confirm_state.slot.clear();

    // Signal the previous operation and take a fresh flag for this one. The two
    // never share a flag — see `CancelSlot`.
    let cancel = state.cancel.begin();

    // Wait up to 3 seconds for the previous thread to exit.  If it hasn't
    // finished — e.g. blocked on a serial read with a long timeout — reject
    // the new request rather than racing on the same port.
    {
        let mut guard = state.thread.lock().map_err(|e| e.to_string())?;
        if let Some(prev) = guard.take() {
            let (tx, rx) = std::sync::mpsc::channel::<()>();
            std::thread::spawn(move || {
                let _ = prev.join();
                let _ = tx.send(());
            });
            if rx.recv_timeout(Duration::from_secs(3)).is_err() {
                return Err(
                    "previous flash operation has not stopped yet; wait a few seconds and retry"
                        .into(),
                );
            }
        }
    }

    // Inject confirm callback: blocks until the frontend calls authorize_confirm_cmd.
    // AuthConflict is already emitted by core's progress callback; no need to re-emit here.
    let confirm = Arc::clone(&confirm_state.inner().slot);
    job.confirm_overwrite = Some(Box::new(move |_existing_uuid, _existing_authkey| {
        confirm.ask()
    }));

    let app = app.clone();
    let handle = std::thread::spawn(move || {
        let _ = tyutool_core::run_job(&job, &cancel, |p| {
            let _ = app.emit("flash-progress", &p);
        });
    });

    *state.thread.lock().map_err(|e| e.to_string())? = Some(handle);
    Ok(())
}

#[tauri::command]
fn flash_cancel(state: State<'_, FlashState>, confirm_state: State<'_, ConfirmState>) {
    log::info!("[Flash] User cancelled operation");
    state.cancel.cancel();
    // Wake any thread blocked in confirm_overwrite so it can return Cancelled.
    confirm_state.slot.resolve(false);
}

/// Resolve a pending overwrite-confirmation from `run_authorize`.
/// Called by the frontend after the user responds to the AuthConflict dialog.
#[tauri::command]
fn authorize_confirm_cmd(state: State<'_, ConfirmState>, confirmed: bool) -> Result<(), String> {
    if state.slot.resolve(confirmed) {
        log::info!("[auth] confirm resolved: {}", confirmed);
        Ok(())
    } else {
        // Not cosmetic: succeeding here with nothing pending would let the
        // frontend believe a dialog it never raised had been dealt with.
        log::warn!("[auth] confirm called with no pending authorization");
        Err("no pending authorization confirmation".into())
    }
}

#[tauri::command]
async fn inspect_firmware(path: String) -> Result<tyutool_core::FirmwareInspection, String> {
    tauri::async_runtime::spawn_blocking(move || {
        tyutool_core::inspect_firmware(std::path::Path::new(&path))
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())
}

#[tauri::command]
async fn probe_chip_cmd(port: Option<String>) -> Result<tyutool_core::ChipProbeResult, String> {
    tauri::async_runtime::spawn_blocking(move || tyutool_core::probe_chip(port.as_deref()))
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn jieli_device_info_cmd(
    port: String,
    baud: u32,
) -> Result<tyutool_core::plugins::jieli::JieliDeviceInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        tyutool_core::plugins::jieli::query_device_info(&port, baud)
    })
    .await
    .map_err(|_| "queryFailed".to_string())?
    .map_err(String::from)
}

#[tauri::command]
async fn check_port_available_cmd(port: String) -> tyutool_core::PortCheckResult {
    match tauri::async_runtime::spawn_blocking(move || tyutool_core::check_port_available(&port))
        .await
    {
        Ok(result) => {
            log::debug!(
                "[Serial] check_port_available: available={}",
                result.available
            );
            result
        }
        Err(_) => tyutool_core::PortCheckResult {
            available: false,
            error_message: Some("Port check task panicked".to_string()),
            process_info: None,
            kill_hint: None,
            // 探测任务自己 panic 了，拿不到任何占用者信息——None 是如实，不是偷懒。
            // （`holders` 是 fork 侧新增字段：Linux 上按 fuser/lsof 的来源分派解析出
            //  占用进程名；见 tyutool-core/src/serial.rs 的 describe_port_holders。
            //  这行是合并上游后补的——上游新写的调用点不知道有这个字段，
            //  属于自动合并发现不了的语义冲突。）
            holders: None,
        },
    }
}

#[tauri::command]
fn check_file_exists(path: String) -> bool {
    let exists = std::path::Path::new(&path).exists();
    log::debug!("[File] check_file_exists: path={}, exists={}", path, exists);
    exists
}

#[tauri::command]
fn get_install_type() -> String {
    detect_install_type()
}

#[tauri::command]
fn set_log_level(level: String) -> Result<(), String> {
    let filter = match level.as_str() {
        "trace" => log::LevelFilter::Trace,
        "debug" => log::LevelFilter::Debug,
        "info" => log::LevelFilter::Info,
        "warn" => log::LevelFilter::Warn,
        "error" => log::LevelFilter::Error,
        "off" => log::LevelFilter::Off,
        _ => return Err(format!("Invalid log level: {}", level)),
    };
    log::set_max_level(filter);
    log::info!("Log level changed to: {}", level);
    Ok(())
}

/// Shrink `default` to fit `available`, never growing past it. No lower floor is
/// applied on purpose: the window's `minWidth`/`minHeight` in tauri.conf.json
/// already enforces one, and forcing a minimum here would push the window off a
/// work area smaller than that minimum.
#[tauri::command]
fn reset_main_window_layout(app: AppHandle) -> Result<(), String> {
    window::apply_default_main_window_layout(&app)
}

/// Lowercase hex SHA-256. Shared by the batch archive (records the flashed
/// firmware's digest) and `updater::download_auth_firmware` (verifies it).
pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect()
}

/// The archive folder is created inside a user-chosen directory; reject names
/// that could escape it (separators, traversal, leading dots).
fn validate_archive_folder_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if ok {
        Ok(())
    } else {
        Err("invalid archive folder name".to_string())
    }
}

/// Write the AppHandle-free part of a batch archive into `dest`: a copy of
/// the auth Excel sheet, the optional firmware binary, batch-summary.json
/// (with `environment` and firmware sha256/size merged in) and
/// batch-slots.csv (UTF-8 BOM so Excel renders it correctly). logs.zip is
/// added by the caller.
fn write_batch_archive(
    dest: &std::path::Path,
    excel_src: Option<&std::path::Path>,
    firmware_src: Option<&std::path::Path>,
    summary_json: &str,
    slots_csv: &str,
    environment: serde_json::Value,
) -> Result<(), String> {
    std::fs::create_dir_all(dest).map_err(|e| format!("create archive dir: {e}"))?;

    // Flash-only batches never touch a sheet, so there is nothing to copy.
    if let Some(excel_src) = excel_src {
        let excel_name = excel_src
            .file_name()
            .ok_or_else(|| "invalid excel path".to_string())?;
        std::fs::copy(excel_src, dest.join(excel_name))
            .map_err(|e| format!("copy auth sheet: {e}"))?;
    }

    let mut summary: serde_json::Value =
        serde_json::from_str(summary_json).map_err(|e| format!("invalid summary json: {e}"))?;

    if let Some(fw) = firmware_src {
        let fw_name = fw
            .file_name()
            .ok_or_else(|| "invalid firmware path".to_string())?;
        let bytes = std::fs::read(fw).map_err(|e| format!("read firmware: {e}"))?;
        std::fs::write(dest.join(fw_name), &bytes).map_err(|e| format!("copy firmware: {e}"))?;
        if let Some(obj) = summary.get_mut("firmware").and_then(|v| v.as_object_mut()) {
            obj.insert("sha256".into(), serde_json::json!(sha256_hex(&bytes)));
            obj.insert("sizeBytes".into(), serde_json::json!(bytes.len()));
            obj.insert(
                "archivedFileName".into(),
                serde_json::json!(fw_name.to_string_lossy()),
            );
        }
    }

    if let Some(obj) = summary.as_object_mut() {
        obj.insert("environment".into(), environment);
    }
    let pretty = serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?;
    std::fs::write(dest.join("batch-summary.json"), pretty)
        .map_err(|e| format!("write summary: {e}"))?;

    let mut csv = Vec::with_capacity(slots_csv.len() + 3);
    csv.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
    csv.extend_from_slice(slots_csv.as_bytes());
    std::fs::write(dest.join("batch-slots.csv"), csv).map_err(|e| format!("write csv: {e}"))?;
    Ok(())
}

/// Archive a finished batch run into `<dest_dir>/<folder_name>`: auth-sheet
/// copy, optional firmware copy, batch-summary.json, batch-slots.csv and a
/// logs.zip of the current session logs. Returns the created folder path.
#[tauri::command]
fn archive_batch_cmd(
    app: AppHandle,
    dest_dir: String,
    folder_name: String,
    excel_path: String,
    firmware_path: Option<String>,
    summary_json: String,
    slots_csv: String,
) -> Result<String, String> {
    validate_archive_folder_name(&folder_name)?;
    let dest = std::path::Path::new(&dest_dir).join(&folder_name);
    let environment = serde_json::json!({
        "app": app.package_info().name,
        "version": app.package_info().version.to_string(),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "install": detect_install_type(),
        "sessionId": SESSION_ID.get().map(String::as_str).unwrap_or(""),
    });
    write_batch_archive(
        &dest,
        Some(excel_path.as_str())
            .filter(|s| !s.is_empty())
            .map(std::path::Path::new),
        firmware_path
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(std::path::Path::new),
        &summary_json,
        &slots_csv,
        environment,
    )?;
    let log_dir = app.path().app_log_dir().map_err(|e| e.to_string())?;
    tyutool_core::gather_and_write_logs_zip(
        &log_dir,
        &app.package_info().name,
        &app.package_info().version.to_string(),
        &detect_install_type(),
        SESSION_ID.get().map(String::as_str).unwrap_or(""),
        &dest.join("logs.zip"),
        // Archive = the operator's local troubleshooting bundle: keep plaintext.
        false,
    )?;
    log::info!("[BatchAuth] archived batch to {}", dest.display());
    Ok(dest.to_string_lossy().into_owned())
}

/// Open an external URL in the system browser.
///
/// On Linux this must NOT go through the opener plugin's detached spawn: when
/// the app runs from an AppImage, `AppRun` prepends `$APPDIR/usr/bin` to `PATH`
/// (so `xdg-open` resolves to the *bundled* copy) and sets `LD_LIBRARY_PATH` /
/// `GTK_PATH` / `XDG_DATA_DIRS` / … into the mount. A browser spawned with that
/// environment loads the AppImage's bundled libraries and silently fails to
/// start — and a detached spawn reports success regardless. Here we invoke the
/// *system* `xdg-open`, strip the AppImage-injected vars, and capture the exit
/// status so failures surface instead of vanishing.
#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        open_external_url_linux(&url)
    }
    #[cfg(not(target_os = "linux"))]
    {
        tauri_plugin_opener::open_url(url, None::<&str>).map_err(|e| e.to_string())
    }
}

/// AppImage-injected environment variables that point a spawned process at the
/// bundled libraries/modules. Stripped before launching the system browser.
#[cfg(target_os = "linux")]
const APPIMAGE_INJECTED_VARS: &[&str] = &[
    "LD_LIBRARY_PATH",
    "GTK_PATH",
    "GTK_EXE_PREFIX",
    "GTK_DATA_PREFIX",
    "GTK_IM_MODULE_FILE",
    "GDK_PIXBUF_MODULE_FILE",
    "GIO_EXTRA_MODULES",
    "GSETTINGS_SCHEMA_DIR",
    "GST_PLUGIN_SYSTEM_PATH",
    "GST_PLUGIN_SYSTEM_PATH_1_0",
    "QT_PLUGIN_PATH",
    "PERLLIB",
    "PYTHONPATH",
    "PYTHONHOME",
];

/// The command + environment changes needed to launch `xdg-open` cleanly.
/// Returned (rather than spawned) so the sanitization decisions are testable.
#[cfg(target_os = "linux")]
#[derive(Debug, PartialEq)]
struct XdgCommandSpec {
    program: String,
    arg: String,
    env_remove: Vec<&'static str>,
    /// (key, value) pairs to set; empty when not inside an AppImage.
    env_set: Vec<(&'static str, String)>,
}

/// Build the launch spec for opening `url` via `xdg`. When `appdir` is `Some`
/// (running inside an AppImage), strip the injected vars, reset PATH, and drop
/// `$APPDIR` entries from `xdg_data_dirs`. When `None`, no sanitization.
#[cfg(target_os = "linux")]
fn build_xdg_command_spec(
    url: &str,
    xdg: &str,
    appdir: Option<&str>,
    xdg_data_dirs: Option<&str>,
) -> XdgCommandSpec {
    let mut env_remove = Vec::new();
    let mut env_set = Vec::new();

    if let Some(appdir) = appdir {
        env_remove.extend_from_slice(APPIMAGE_INJECTED_VARS);
        // Reset PATH so the browser and its helpers resolve to system binaries.
        env_set.push((
            "PATH",
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_string(),
        ));
        // Drop the $APPDIR entries from XDG_DATA_DIRS (handler/.desktop lookup).
        if let Some(dirs) = xdg_data_dirs {
            let cleaned: Vec<&str> = dirs
                .split(':')
                .filter(|d| !d.is_empty() && !d.starts_with(appdir))
                .collect();
            env_set.push((
                "XDG_DATA_DIRS",
                if cleaned.is_empty() {
                    "/usr/local/share:/usr/share".to_string()
                } else {
                    cleaned.join(":")
                },
            ));
        }
    }

    XdgCommandSpec {
        program: xdg.to_string(),
        arg: url.to_string(),
        env_remove,
        env_set,
    }
}

#[cfg(target_os = "linux")]
fn open_external_url_linux(url: &str) -> Result<(), String> {
    use std::process::Command;

    // Prefer the system xdg-open, bypassing any AppImage-bundled copy on PATH.
    let xdg = ["/usr/bin/xdg-open", "/bin/xdg-open"]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())
        .unwrap_or("xdg-open");

    let appdir = std::env::var("APPDIR").ok();
    log::info!(
        "[OpenUrl] linux: appimage={}, opener={}, url_len={}",
        appdir.is_some(),
        xdg,
        url.len()
    );

    let xdg_data_dirs = std::env::var("XDG_DATA_DIRS").ok();
    let spec = build_xdg_command_spec(url, xdg, appdir.as_deref(), xdg_data_dirs.as_deref());

    let mut cmd = Command::new(&spec.program);
    cmd.arg(&spec.arg);
    for var in &spec.env_remove {
        cmd.env_remove(var);
    }
    for (key, value) in &spec.env_set {
        cmd.env(key, value);
    }

    // status() waits only for xdg-open (which returns once the browser is
    // launched), not for the browser itself — so this does not block the UI.
    match cmd.status() {
        Ok(s) if s.success() => {
            log::info!("[OpenUrl] {xdg} exited 0 (handed off to browser)");
            Ok(())
        }
        Ok(s) => {
            log::error!("[OpenUrl] {xdg} exited with {s}");
            Err(format!("xdg-open exited with status {s}"))
        }
        Err(e) => {
            log::error!("[OpenUrl] failed to spawn {xdg}: {e}");
            Err(format!("failed to spawn {xdg}: {e}"))
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let session_log_name = format!("tyutool-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"));
    tauri::Builder::default()
        .plugin(
            tauri_plugin_log::Builder::new()
                .targets([
                    Target::new(TargetKind::LogDir {
                        file_name: Some(session_log_name),
                    }),
                    Target::new(TargetKind::Stdout),
                ])
                // Cap each session log at 10 MB; once exceeded the plugin rolls
                // the file over (KeepAll keeps the rolled `tyutool-<ts>_<date>.log`,
                // which prune_log_files / list_log_files still pick up). This bounds
                // within-session growth; prune trims old sessions at startup.
                .max_file_size(10 * 1024 * 1024)
                .rotation_strategy(RotationStrategy::KeepAll)
                .timezone_strategy(TimezoneStrategy::UseLocal)
                .level(log::LevelFilter::Debug)
                // espflash dumps every protocol command's full payload as hex at DEBUG
                // (~10 MB per ESP flash), drowning the session log. Cap it at INFO;
                // use the CLI with --verbose to capture ESP protocol frames instead.
                .level_for("espflash", log::LevelFilter::Info)
                .build(),
        )
        .plugin(tauri_plugin_store::Builder::default().build())
        .plugin(tauri_plugin_updater::Builder::default().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(FlashState {
            cancel: tyutool_core::CancelSlot::new(),
            thread: StdMutex::new(None),
        })
        .manage({
            // The returned directory may be a pid-scoped fallback (primary was
            // unwritable at startup). It must be kept: serial_debug.rs re-derives
            // the backfill `.historical.idx` path alongside the archive, and
            // recomputing the primary via `serial_debug_archive_dir()` there
            // would target a directory the archive isn't actually in.
            let (dir, archive, filters) =
                create_serial_debug_state_resilient(&serial_debug_archive_dir());
            serial_debug::DebugState {
                session: Arc::new(StdMutex::new(None)),
                archive: Arc::new(StdMutex::new(archive)),
                filters: Arc::new(StdMutex::new(filters)),
                chunk_bridge: Arc::new(StdMutex::new(None)),
                generation: Arc::new(SerialDebugGeneration::default()),
                lifecycle_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                archive_dir: dir,
            }
        })
        .manage(batch::BatchFlashState {
            slots: StdMutex::new(HashMap::new()),
        })
        .manage(batch::BatchAuthState {
            slots: StdMutex::new(HashMap::new()),
            session: Arc::new(StdMutex::new(tyutool_core::batch_slot::AllocatorSession {
                alloc: None,
                active: 0,
            })),
        })
        .manage(ConfirmState {
            slot: Arc::new(tyutool_core::ConfirmSlot::new()),
        })
        .manage(updater::UpdateState {
            pending: StdMutex::new(None),
        })
        .manage(logs::DialogPathRegistry::new())
        .manage(logs::SerialExport::default())
        .setup(|app| {
            let version = app.package_info().version.to_string();
            let install_type = detect_install_type();
            let session_id = tyutool_core::diagnostics::log_session_banner(
                &app.package_info().name,
                "GUI",
                &version,
                Some(&install_type),
            );
            let _ = SESSION_ID.set(session_id);
            if let Ok(log_dir) = app.path().app_log_dir() {
                tyutool_core::prune_log_files(&log_dir, &logs::LOG_RETENTION);
            }
            match tyutool_core::serial_hotplug::SerialPortWatcher::start({
                let handle = app.handle().clone();
                move || {
                    let _ = handle.emit("serial-ports-changed", ());
                }
            }) {
                Ok(watcher) => {
                    app.manage(SerialHotplugState(StdMutex::new(Some(watcher))));
                }
                Err(error) => log::warn!("Serial device notifications unavailable: {error}"),
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_serial_ports_cmd,
            list_swd_probes_cmd,
            preview_qio_cmd,
            flash_run,
            authorize_confirm_cmd,
            flash_cancel,
            batch::batch_flash_start,
            batch::batch_flash_cancel_port,
            batch::batch_flash_cancel_all,
            batch::validate_excel_cmd,
            batch::batch_auth_start,
            batch::batch_auth_cancel_port,
            batch::batch_auth_cancel_all,
            batch::batch_auth_read_ports,
            serial_debug::device_reset_cmd,
            serial_debug::serial_debug_device_reset_cmd,
            inspect_firmware,
            probe_chip_cmd,
            jieli_device_info_cmd,
            check_port_available_cmd,
            check_file_exists,
            updater::fetch_url,
            updater::update_check,
            updater::update_download,
            updater::update_install,
            updater::get_update_platform,
            updater::download_auth_firmware,
            get_install_type,
            set_log_level,
            reset_main_window_layout,
            serial_debug::serial_debug_open,
            serial_debug::serial_debug_close,
            serial_debug::serial_debug_send,
            serial_debug::serial_debug_state,
            serial_debug::serial_debug_session_clear,
            serial_debug::serial_debug_append_sys_line,
            serial_debug::serial_debug_filter_add,
            serial_debug::serial_debug_filter_remove,
            serial_debug::serial_debug_filter_read_matches,
            serial_debug::serial_debug_session_read_page,
            serial_debug::serial_debug_set_archive_limit,
            logs::begin_serial_export,
            logs::write_serial_export,
            logs::finish_serial_export,
            logs::append_text_file,
            logs::register_dialog_path,
            logs::list_log_files,
            logs::list_log_file_openers,
            logs::read_log_tail,
            logs::open_log_file_in_editor,
            logs::export_logs_zip,
            archive_batch_cmd,
            open_external_url,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            match event {
                RunEvent::Ready => {
                    // After the event loop is ready: layout, then show (window starts `visible: false`
                    // so the compositor / session restore does not paint a wrong geometry first).
                    let _ = window::apply_default_main_window_layout(app_handle);
                    if let Some(win) = app_handle.get_webview_window("main") {
                        let _ = win.show();
                    }
                    // Some desktops re-apply saved geometry shortly after map; re-layout once shortly after.
                    let h = app_handle.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(280));
                        let h2 = h.clone();
                        let _ = h.run_on_main_thread(move || {
                            let _ = window::apply_default_main_window_layout(&h2);
                        });
                    });
                }
                RunEvent::ExitRequested { .. } => {
                    // Stop before dropping the app: the watcher callback owns an
                    // AppHandle and must release it to avoid a state/handle cycle.
                    if let Some(state) = app_handle.try_state::<SerialHotplugState>() {
                        if let Ok(mut watcher) = state.0.lock() {
                            drop(watcher.take());
                        }
                    }
                    // Signal cancel for all batch flash threads and collect handles
                    let flash_threads: Vec<JoinHandle<()>> = {
                        let mut v = Vec::new();
                        if let Some(batch_state) = app_handle.try_state::<batch::BatchFlashState>()
                        {
                            if let Ok(mut slots) = batch_state.slots.lock() {
                                for (_, slot) in slots.drain() {
                                    slot.cancel.store(true, Ordering::SeqCst);
                                    v.push(slot.thread);
                                }
                            }
                        }
                        v
                    };
                    let auth_threads: Vec<JoinHandle<()>> = {
                        let mut v = Vec::new();
                        if let Some(auth_state) = app_handle.try_state::<batch::BatchAuthState>() {
                            if let Ok(mut slots) = auth_state.slots.lock() {
                                for (_, slot) in slots.drain() {
                                    slot.cancel.store(true, Ordering::SeqCst);
                                    v.push(slot.thread);
                                }
                            }
                        }
                        v
                    };
                    // Join with 5s total timeout — gives threads time to release serial ports
                    // and finish Excel writes before the process exits
                    let deadline = std::time::Instant::now() + Duration::from_secs(5);
                    for t in flash_threads.into_iter().chain(auth_threads) {
                        let remaining =
                            deadline.saturating_duration_since(std::time::Instant::now());
                        if remaining.is_zero() {
                            break;
                        }
                        let (tx, rx) = std::sync::mpsc::channel::<()>();
                        std::thread::spawn(move || {
                            let _ = t.join();
                            let _ = tx.send(());
                        });
                        let _ = rx.recv_timeout(remaining);
                    }
                }
                _ => {}
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_archive_folder_name_accepts_generated_names() {
        assert!(validate_archive_folder_name("batch-archive_20260717-143205_esp32").is_ok());
    }

    #[test]
    fn validate_archive_folder_name_rejects_escapes() {
        for bad in ["", "..", "a/b", "a\\b", ".hidden", "a b"] {
            assert!(validate_archive_folder_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn write_batch_archive_produces_all_files_and_merges_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let excel = dir.path().join("codes.xlsx");
        std::fs::write(&excel, b"excel-bytes").unwrap();
        let fw = dir.path().join("auth.bin");
        std::fs::write(&fw, b"abc").unwrap();
        let dest = dir.path().join("archive");

        write_batch_archive(
            &dest,
            Some(&excel),
            Some(&fw),
            r#"{"firmware":{"source":"local"},"batch":{}}"#,
            "port,status\r\nCOM3,done\r\n",
            serde_json::json!({"os": "test"}),
        )
        .unwrap();

        assert_eq!(
            std::fs::read(dest.join("codes.xlsx")).unwrap(),
            b"excel-bytes"
        );
        assert_eq!(std::fs::read(dest.join("auth.bin")).unwrap(), b"abc");
        let csv = std::fs::read(dest.join("batch-slots.csv")).unwrap();
        assert_eq!(&csv[..3], &[0xEF, 0xBB, 0xBF]);
        let written: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dest.join("batch-summary.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(written["environment"]["os"], "test");
        assert_eq!(written["firmware"]["sizeBytes"], 3);
        assert_eq!(
            written["firmware"]["sha256"],
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(written["firmware"]["archivedFileName"], "auth.bin");
    }

    #[test]
    fn write_batch_archive_without_firmware_skips_firmware_files() {
        let dir = tempfile::tempdir().unwrap();
        let excel = dir.path().join("codes.xlsx");
        std::fs::write(&excel, b"excel-bytes").unwrap();
        let dest = dir.path().join("archive");

        write_batch_archive(
            &dest,
            Some(&excel),
            None,
            r#"{"firmware":null,"batch":{}}"#,
            "port,status\r\n",
            serde_json::json!({}),
        )
        .unwrap();

        assert!(dest.join("codes.xlsx").exists());
        assert!(dest.join("batch-summary.json").exists());
        assert!(!dest.join("auth.bin").exists());
    }

    #[test]
    fn write_batch_archive_without_excel_skips_sheet_copy() {
        let dir = tempfile::tempdir().unwrap();
        let fw = dir.path().join("auth.bin");
        std::fs::write(&fw, b"abc").unwrap();
        let dest = dir.path().join("archive");

        write_batch_archive(
            &dest,
            None,
            Some(&fw),
            r#"{"firmware":{"source":"local"},"batch":{}}"#,
            "port,status\r\n",
            serde_json::json!({}),
        )
        .unwrap();

        assert!(dest.join("auth.bin").exists());
        assert!(dest.join("batch-summary.json").exists());
        assert!(!dest.join("codes.xlsx").exists());
    }

    // ── flash 命令（Tauri 无头 mock 运行时）────────────────────────────────
    //
    // 用 `tauri::test` 的 mock 运行时驱动真实的 `flash_run` / `flash_cancel`，
    // 芯片是 tyutool-core 的 `MOCK` 假设备（见本 crate 的 dev-dependency）。
    // 没有 WebView，也没有硬件。
    //
    // 盖的是 `flash_run` 里真正算逻辑的那部分——取消标志的原子替换、等待上一个
    // 任务退出、以及进度确实以 `flash-progress` 事件送到了监听者手上。979 行的
    // lib.rs 里这一段此前一行未测。
    mod flash_commands {
        use super::*;
        use std::sync::mpsc;
        use std::time::Instant;
        use tauri::test::{mock_builder, mock_context, noop_assets, MockRuntime};
        use tauri::{App, Listener};

        /// 只挂 flash 命令用得到的两个 state；其余 manage 的东西这些用例碰不到。
        fn test_app() -> App<MockRuntime> {
            mock_builder()
                .manage(FlashState {
                    cancel: tyutool_core::CancelSlot::new(),
                    thread: StdMutex::new(None),
                })
                .manage(ConfirmState {
                    slot: Arc::new(tyutool_core::ConfirmSlot::new()),
                })
                .build(mock_context(noop_assets()))
                .expect("the mock app should build")
        }

        fn mock_job() -> tyutool_core::FlashJob {
            tyutool_core::FlashJob::new(
                tyutool_core::FlashMode::Flash,
                "MOCK",
                "/dev/mock",
                115_200,
            )
        }

        /// Subscribes to `flash-progress` and forwards each payload down a channel.
        fn progress_channel(app: &App<MockRuntime>) -> mpsc::Receiver<serde_json::Value> {
            let (tx, rx) = mpsc::channel();
            app.listen("flash-progress", move |event| {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(event.payload()) {
                    let _ = tx.send(value);
                }
            });
            rx
        }

        /// Waits for the next payload whose `kind` matches, skipping the rest.
        fn wait_for(rx: &mpsc::Receiver<serde_json::Value>, kind: &str) -> serde_json::Value {
            let deadline = Instant::now() + Duration::from_secs(10);
            while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                match rx.recv_timeout(remaining) {
                    Ok(payload) => {
                        if payload.get("kind").and_then(|v| v.as_str()) == Some(kind) {
                            return payload;
                        }
                    }
                    Err(_) => break,
                }
            }
            panic!("no {kind} event arrived within the deadline");
        }

        /// 基线：任务跑得起来，而且进度真的以事件形式到达前端。
        #[test]
        fn flash_run_streams_progress_and_finishes_ok() {
            let app = test_app();
            let rx = progress_channel(&app);

            flash_run(app.handle().clone(), app.state(), app.state(), mock_job())
                .expect("flash_run should accept the job");

            let done = wait_for(&rx, "done");
            assert!(
                done.pointer("/result/ok").is_some(),
                "an uninterrupted job should finish Ok; got {done}",
            );
        }

        /// GUI 侧的取消。serve 那边同样的场景曾经是失效的（消息循环读不到 cancel）；
        /// Tauri 每个命令独立调用，所以这里应当本来就是好的——但没有测试就没有证据。
        #[test]
        fn flash_cancel_stops_a_running_job() {
            let app = test_app();
            let rx = progress_channel(&app);

            flash_run(app.handle().clone(), app.state(), app.state(), mock_job())
                .expect("flash_run should accept the job");
            // 等到任务确实在跑，免得取消只是赢在了任务开始之前。
            wait_for(&rx, "percent");

            flash_cancel(app.state(), app.state());

            let done = wait_for(&rx, "done");
            assert!(
                done.pointer("/result/cancelled").is_some(),
                "cancel was issued mid-job, but the run ended as {done}",
            );
        }

        /// `flash_run` 在互斥锁里把 cancel Arc 原子替换掉，再等旧线程退出。这条
        /// 用例盯的就是那段注释所说的性质：新任务不会把旧任务的取消清掉，两者
        /// 从不共用一个标志位。
        #[test]
        fn starting_a_second_job_cancels_the_first() {
            let app = test_app();
            let rx = progress_channel(&app);

            flash_run(app.handle().clone(), app.state(), app.state(), mock_job())
                .expect("the first job should be accepted");
            wait_for(&rx, "percent");

            flash_run(app.handle().clone(), app.state(), app.state(), mock_job())
                .expect("the second job should be accepted once the first has stopped");

            let superseded = wait_for(&rx, "done");
            assert!(
                superseded.pointer("/result/cancelled").is_some(),
                "the superseded job should end cancelled, not {superseded}",
            );
            let replacement = wait_for(&rx, "done");
            assert!(
                replacement.pointer("/result/ok").is_some(),
                "the replacing job should run to completion; got {replacement}",
            );
        }

        /// 没有待决确认时，`authorize_confirm_cmd` 必须报错而不是静默吞掉——
        /// 静默成功会让前端以为对话框已经处理了。
        #[test]
        fn authorize_confirm_without_a_pending_prompt_is_an_error() {
            let app = test_app();
            assert!(authorize_confirm_cmd(app.state(), true).is_err());
        }
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod xdg_command_tests {
    use super::*;

    #[test]
    fn no_appimage_leaves_env_untouched() {
        let spec = build_xdg_command_spec("https://example.com", "/usr/bin/xdg-open", None, None);
        assert_eq!(spec.program, "/usr/bin/xdg-open");
        assert_eq!(spec.arg, "https://example.com");
        assert!(spec.env_remove.is_empty());
        assert!(spec.env_set.is_empty());
    }

    #[test]
    fn appimage_strips_vars_and_resets_path() {
        let spec = build_xdg_command_spec(
            "https://example.com",
            "/usr/bin/xdg-open",
            Some("/tmp/.mount_app"),
            None,
        );
        assert!(spec.env_remove.contains(&"LD_LIBRARY_PATH"));
        assert!(spec.env_remove.contains(&"GTK_PATH"));
        let path = spec
            .env_set
            .iter()
            .find(|(k, _)| *k == "PATH")
            .map(|(_, v)| v.as_str());
        assert_eq!(
            path,
            Some("/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        );
        // No XDG_DATA_DIRS provided -> not set.
        assert!(spec.env_set.iter().all(|(k, _)| *k != "XDG_DATA_DIRS"));
    }

    #[test]
    fn appimage_drops_appdir_entries_from_xdg_data_dirs() {
        let spec = build_xdg_command_spec(
            "https://example.com",
            "/usr/bin/xdg-open",
            Some("/tmp/.mount_app"),
            Some("/tmp/.mount_app/usr/share:/usr/share:/usr/local/share"),
        );
        let dirs = spec
            .env_set
            .iter()
            .find(|(k, _)| *k == "XDG_DATA_DIRS")
            .map(|(_, v)| v.as_str())
            .unwrap();
        assert_eq!(dirs, "/usr/share:/usr/local/share");
    }

    #[test]
    fn appimage_falls_back_when_all_xdg_data_dirs_stripped() {
        let spec = build_xdg_command_spec(
            "https://example.com",
            "/usr/bin/xdg-open",
            Some("/tmp/.mount_app"),
            Some("/tmp/.mount_app/usr/share"),
        );
        let dirs = spec
            .env_set
            .iter()
            .find(|(k, _)| *k == "XDG_DATA_DIRS")
            .map(|(_, v)| v.as_str())
            .unwrap();
        assert_eq!(dirs, "/usr/local/share:/usr/share");
    }
}
