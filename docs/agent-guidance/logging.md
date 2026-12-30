# Logging, user files, and diagnostics

## Flash events and diagnostic logs

tyutool has two independent output channels — keep them strictly separate:

```
tyutool-core
    │
    ├─► FlashEvent callback  →  user-visible (CLI terminal / GUI / WebSocket)
    └─► log::* macros        →  developer diagnostics (file; optionally stderr)
```

**User-visible → `FlashEvent` callback**

Use `FlashEvent` whenever the user needs to see the information:
- Job metadata (firmware size, port, device) → `FlashEvent::JobSummary`
- Phase transitions → `FlashEvent::Phase(FlashPhase::*)` — use typed variants, not `Other(String)`
- Progress → `FlashEvent::Percent`
- Key milestones (connected, erase complete, etc.) → `FlashEvent::Milestone(FlashMilestone::*)`
- User action required → `FlashEvent::Warning { message }`
- Final outcome → `FlashEvent::Done`

**Developer-only → `log::*` macros**

Use `log::info!` / `log::debug!` / `log::warn!` / `log::error!` for diagnostic information:
- Protocol frame contents, byte addresses, sector offsets
- Retry counts, internal state transitions
- Any detail a user cannot act on

**Decision rule:** Ask yourself: "Can the user make a decision based on this?" → `FlashEvent`. Otherwise → `log::*`.

**Prohibited:**
- Using `log::info!` for user-visible content
- Using bare string variants (`FlashPhase::Other`) for new phases — add a typed variant instead
- Displaying `AuthReadComplete` credentials as plain log text in GUI (must use secure modal)

**Routing per platform:**

| Platform | FlashEvent | log::* |
|----------|-----------|--------|
| CLI | CliReporter → stderr | `{log_dir}/com.tyutool.cli/tyutool-<timestamp>.log` (`--verbose` also → stderr) |
| GUI (Tauri) | Tauri event → UI | tauri-plugin-log → file (level controlled by developer setting) |
| Web/IDE | WebSocket JSON → browser UI | CLI-side log file |

## Per-user file locations

`tyutool_core::paths` is the single source of truth. Two rules, and the second is the one
that keeps getting broken:

1. **One reverse-DNS id per shipped product**, used unchanged wherever that product
   writes: `com.tyutool.desktop` (the GUI's real Tauri identifier), `com.tyutool.cli`,
   `com.tyutool.bridge` (the bridge's packager identifier). `com.tyutool.shared` covers
   what no single product owns — today the RAM loader cache and the serial-debug archive,
   both written by more than one binary.
2. **The OS directory is chosen by what the data *is*, never by convenience.** Logs go in
   the log location, user configuration where the system backs it up, re-fetchable data in
   the cache location the system is free to reclaim. A program being "spread across three
   directories" is correct and must not be tidied into one: merging them either backs up a
   re-downloadable cache on every Time Machine run or lets a disk sweep delete a
   credential. `paths::log_dir` reproduces Tauri's `app_log_dir()` formula exactly so the
   GUI (which resolves through Tauri) and the other two land in the same shape.

Three things are **not** paths and must not be renamed along with them: the Tauri
`identifier` (bundle identity, code signing, and the Windows/Linux WebView profile
directory), the bridge's `AUTOSTART_APP_NAME` (a LaunchAgent label / `.desktop` file name /
`HKCU\Run` value — renaming orphans every existing registration, which nothing repairs),
and the GUI's `tauri-plugin-store` file names.

Never merge two binaries' logs into one directory: `pick_active_log` resolves "the active
log" as the newest `*.log` by mtime, and `prune_log_files` budgets are per-directory, so a
shared directory would let one binary's files shadow and evict the other's. A directory
rename that carries user configuration needs a one-time migration beside it —
`tyutool-bridge`'s `migrate_legacy_config_files` is the model: move named files, never the
directory; a file already at the destination always wins; failure warns and continues.

## Issue-reporting support

Logs exist partly so users can file good bug reports. Preserve these guarantees:

- **Locatable & exportable:** the GUI in-app log viewer (`read_log_tail`) and zip export
  (`export_logs_zip`) must keep working. Don't break `appLogDir`/log-dir path assumptions.
  Logs are per-session files named `tyutool-<timestamp>.log`; the active file is resolved by
  `pick_active_log` (newest `*.log` by mtime). Don't change that naming/resolution scheme
  without updating `pick_active_log` and the issue template.
- **Startup banner parity:** CLI and GUI must emit the same banner via the single shared
  helper `tyutool_core::diagnostics::log_session_banner` (name, type, version, OS, session
  id). Never re-inline a per-platform banner.
- **Bounded growth:** each session log is size-capped at 10 MB and rolls over when exceeded
  (CLI: `SessionLogWriter` → `tyutool-<ts>-N.log`; GUI: `tauri-plugin-log` `max_file_size` +
  `RotationStrategy::KeepAll`). Across sessions, `prune_log_files` trims old files at startup
  (CLI/GUI ≤100 files / ≤100 MB total; **bridge deliberately tighter at ≤20 files / ≤50 MB**,
  because it is a resident process). New log sinks must stay bounded too. The algorithm lives
  once in `tyutool_core::prune_log_files`; each binary passes its own `LogRetention`. Change the
  algorithm there, and the budgets at the call site — never fork the function again.
- **Bounded growth — serial-debug session archive:** the serial-debug archive
  (`{temp_dir}/com.tyutool.shared/serial-debug/serial-debug-session-<ts>-<pid>-<seq>.ndjson`
  plus its `.idx` index and `.lock` file) is a *third* file family with its own bounds.
  The per-session cap covers the encoded NDJSON rows including their newline
  delimiters. The index takes another 16 bytes per row. The cap is configurable
  (default 256 MiB, user-settable 16–4096 MiB via
  `serial_debug_set_archive_limit` / the `serial_debug_set_archive_limit` WS
  message). The policy is **stopWriting**: on reaching the cap the archive keeps
  what it has, appends one `Sys` line announcing the cap, and drops everything
  after — it never renumbers or rewrites, because line numbers are the `.idx`
  offsets (`(line_no - 1) * 16`). `dropOldest` would require a cursor-based
  paging contract and is deliberately not implemented. That `Sys` line is a
  **sentinel**, not prose (`serial_debug_archive_cap_sentinel`): the wording is
  user-visible and belongs in the frontend i18n catalogue
  (`serialDebug.log.archiveCapped`), and translating at read time makes an
  archive re-read after a language switch show the notice in the new language.
  Every frontend path that surfaces archive text — filter tabs, log export,
  auto-save — goes through the single `localizeArchiveLineText` helper in
  `src/features/serial-debug/archive-line-text.ts`; the live view, which is fed
  by raw chunks and never reads the archive, is told separately by the
  `serial-debug-archive-capped` Tauri event / `serial_debug_archive_capped` WS
  message. Across sessions,
  `prune_serial_debug_archives` runs from `SerialDebugArchive::create` and trims
  the directory toward ≤20 sessions / ≤1 GiB, oldest mtime first.
  Active writers and snapshot readers hold the session lock across processes.
  Pruning skips locked sessions even if the budget is temporarily exceeded. It selects on the
  `serial-debug-session-` **stem prefix**, never on the `.idx` extension: live
  filter match indexes (unique timestamp, PID and sequence per filter) share the directory and an
  extension-keyed sweep would delete them mid-session.
- **Archive isolation:** the session archive is deliberately *not* in
  `app_log_dir()` and has neither a `.log` extension nor a `tyutool-` prefix, so
  `pick_active_log` / `collect_log_files` / `list_log_files_impl` /
  `export_logs_zip` / `prune_log_files` all ignore it — structurally the same
  arrangement as `batch-auth-*.trace`. It is a paging store for the UI, not a
  diagnostic log, and it never lands in an export or archive zip. Do not move it
  into the log dir. TX/RX rows store `rawBytes` as a standard padded Base64
  string in NDJSON. It preserves binary bytes and original line endings and
  excludes any synthetic LF. Sys rows omit this field. The archive reader
  also accepts legacy byte arrays. Tauri and WebSocket history and filter
  pages continue to send byte arrays. For older text-only rows the renderer
  falls back to normalized text because the original bytes are unavailable.
- **Credential isolation (two-channel model):** batch-auth plaintext interaction data
  (verify comparison UUID/AuthKey values) is written to `batch-auth-<ts>.trace` via
  `tyutool_core::BatchAuthTraceWriter`, **never** into `tyutool-*.log`. The writer sits
  directly beside `prune_trace_files` in `core/diagnostics.rs` on purpose: naming and
  retention are one contract, and splitting them across crates let one be changed
  without the other. The `.trace` file uses a non-`.log`
  extension and non-`tyutool-` prefix on purpose — `collect_log_files`/`prune_log_files`/
  `list_log_files_impl`/`pick_active_log` all ignore it, so it can never land in an export or
  archive zip. It is the operator's local diagnosis record. `prune_trace_files` bounds growth
  (≤20 files). UUID shape is **not** assumed (devices return 12/16/20+ chars); redaction on
  the export path (`write_logs_zip` `mask = true`) matches the prefixes tyutool itself emits
  (`uuid=`/`authkey=`/`existing_uuid=`/`otp_uuid=`), not UUID value patterns. The archive
  path (`mask = false`) intentionally keeps plaintext — it is the user's local bundle.
- **Custom-command ACL:** new Tauri commands for logs need no capability entry — register
  them only in `invoke_handler`. Don't add redundant `fs`/`dialog` permissions.
- Any change to log file locations must update `.github/ISSUE_TEMPLATE/bug_report.yml`.
