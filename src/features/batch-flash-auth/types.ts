// src/features/batch-flash-auth/types.ts
import type { FlashProgressPayload } from "@/features/firmware-flash/flash-ipc-types";

/** Chips available in the batch auth tool (all support the auth serial protocol). */
export const BATCH_AUTH_TOOL_CHIP_OPTIONS = [
  "esp32",
  "t5ai",
  "t9",
  "gd32vw553",
  "other",
] as const;

/** Subset of BATCH_AUTH_TOOL_CHIP_OPTIONS supported by the batch-flash flow. */
export const BATCH_FLASH_CAPABLE_CHIPS = ["esp32", "t5ai", "t9"] as const;

/** Chips whose firmware supports OTP (write-once eFuse) auth storage.
 *  Only these expose the OTP option; for any other chip the tool writes KV. */
export const OTP_CAPABLE_CHIPS = ["t5ai"] as const;

export type BatchOpMode = "auth-only" | "flash-then-auth" | "flash-only";

/** Sentinel error strings from Rust Excel commands → i18n keys. Unknown
 *  errors fall through and are shown verbatim. */
export const EXCEL_ERROR_CODES: Record<string, string> = {
  "excel.fileNotFound": "batchFlashAuth.errors.excel.fileNotFound",
  "excel.notXlsxFormat": "batchFlashAuth.errors.excel.notXlsxFormat",
  "excel.locked": "batchFlashAuth.errors.excel.locked",
  "excel.changedWhileRunning":
    "batchFlashAuth.errors.excel.changedWhileRunning",
};

export type BatchSlotStatus =
  | "idle"
  | "reading"
  | "flashing"
  | "reading_mac"
  | "authorizing"
  | "done"
  | "failed"
  | "skipped"
  | "no_code";

export interface BatchSlotState {
  port: string;
  status: BatchSlotStatus;
  progress: number; // 0–100
  currentPhase: string;
  mac?: string;
  /** UUID from auth-read (set after a successful read probe). */
  authUuid?: string;
  /** true = authorized, false = not authorized, undefined = never probed. */
  isAuthorized?: boolean;
  /** Error message from the last read probe (if it failed). */
  readError?: string;
  error?: string;
  excelError?: string;
  /**
   * true ⇒ the auth-write intent was saved to Excel but cancellation arrived
   * before verification. The command may or may not have reached the device.
   * Operator must physically isolate this device until manually verified.
   */
  cancelledAfterWrite?: boolean;
  /** A failure occurred after an auth-write intent was saved; the command may
   * have reached the device, so its authorization state is unverified. */
  writeUncertain?: boolean;
}

export interface CumulativeStats {
  flash: { total: number; success: number; fail: number };
  auth: { total: number; success: number; fail: number };
}

export interface PortFilterConfig {
  blockedPorts: string[];
}

export interface BatchAuthConfigData {
  excelPath: string;
  conflictPolicy: "skip" | "overwrite";
  authStorage: "kv" | "otp";
  commandPrefixMode: "none" | "ap_cmd" | "custom";
  customCommandPrefix: string;
}

/** Returns the normalized IPC prefix, or null when custom input is invalid. */
export function resolveCommandPrefix(
  config: Pick<
    BatchAuthConfigData,
    "commandPrefixMode" | "customCommandPrefix"
  >,
): string | null {
  if (config.commandPrefixMode === "none") return "";
  if (config.commandPrefixMode === "ap_cmd") return "ap_cmd";
  if (/[\u0000-\u001f\u007f-\u009f]/u.test(config.customCommandPrefix)) {
    return null;
  }
  const prefix = config.customCommandPrefix.trim();
  return prefix || null;
}

/** `batch-flash-progress` event payload from Rust. */
export interface BatchFlashProgressEvent {
  port: string;
  event: FlashProgressPayload;
}

/** `batch-auth-progress` event from Rust. */
export interface BatchAuthProgressEvent {
  port: string;
  step:
    | "flashing"
    | "reading_mac"
    | "reading_auth"
    | "writing_auth"
    | "verifying"
    | "done"
    | "failed"
    | "skipped"
    | "no_code"
    | "cancelled"
    | "cancelled_after_write"
    | "write_uncertain"
    | "default_mac";
  mac?: string;
  uuid?: string;
  existingUuid?: string;
  error?: string;
  excelError?: string;
  event?: unknown;
}

/** `batch-auth-read-progress` event from Rust (read-only probe). */
export interface BatchAuthReadProgressEvent {
  port: string;
  step: "done" | "failed" | "cancelled";
  mac?: string;
  uuid?: string;
  error?: string;
}

/** Mirrors Rust BatchAuthStartConfig. */
export interface BatchAuthStartConfig {
  chipId: string;
  baudRate: number;
  authBaudRate: number;
  firmwarePath?: string;
  /** Flash start address for the firmware (e.g. "0x00000000"). Required when firmwarePath is set. */
  flashStartHex?: string;
  /** Flash end address for the firmware (e.g. "0x001EDFFF"). Required when firmwarePath is set. */
  flashEndHex?: string;
  excelPath: string;
  conflictPolicy: "skip" | "overwrite";
  /** Auth storage destination. Only T5AI supports "otp"; defaults to "kv". */
  authStorage?: "kv" | "otp";
  commandPrefix: string;
  /** false ⇒ flash-only batch: Rust skips the Excel session and the auth step. */
  authorizeEnabled: boolean;
}

// Mirrors src_tauri::batch_auth::ExcelStats
export interface ExcelStats {
  total: number;
  used: number;
  /** Rows in MacRead/AuthWritten state: code allocated but auth not yet confirmed. */
  inProgress: number;
  remaining: number;
  /** Rows whose UUID/AuthKey fail the firmware length rules; never allocated. */
  invalid: number;
}

/** Discriminated by `kind`; carries the counts the UI needs to render a
 *  localized message (no preformatted string — translation happens in the view). */
export type CompletionBanner =
  | {
      kind: "cancelled";
      done: number;
      failed: number;
      skipped: number;
      cancelled: number;
    }
  | { kind: "all-skipped"; count: number }
  | { kind: "all-success"; count: number }
  | { kind: "all-failed" }
  | { kind: "partial"; done: number; failed: number };

/** Firmware source mode for the batch auth tool. */
export type BatchFirmwareSource = "local" | "default";

/** One downloadable authorization firmware version.
 *  Mirrors an entry in the `auth-firmware.json` release manifest. */
export interface AuthFirmwareEntry {
  version: string;
  chip: string;
  url: string;
  sha256: string;
  size?: number;
  notes?: string;
}

/** Top-level shape of `auth-firmware.json`. */
export interface AuthFirmwareManifest {
  firmwares: AuthFirmwareEntry[];
}
