import { CHIP_CATALOG } from "@/bindings/chipCatalog";

/** Supported chip identifiers (UI list sorted by ASCII string order, kept in lockstep with Rust `CHIP_CATALOG`). */
export const CHIP_IDS = [
  "bk7231n",
  "esp32",
  "esp32c3",
  "esp32c6",
  "esp32p4",
  "esp32s3",
  "gd32h77x",
  "gd32vw553",
  "jieli-wl82",
  "jieli-wl83",
  "ln882h",
  "rtl8711daf",
  "t1",
  "t2",
  "t3",
  "t5ai",
  "t9",
] as const;

export type ChipId = (typeof CHIP_IDS)[number];

/** SWD clock presets in Hz, shared by the selector and workspace restore. */
export const SWD_FREQUENCIES = [
  100_000, 1_000_000, 5_000_000, 10_000_000, 20_000_000,
];

/** Map legacy chip ids (kept in saved workspaces, scripts, deep links) to their
 *  current canonical id. Mirrors `tyutool_core::normalize_chip_id` on the Rust
 *  side — apply to any chip id that crossed a persistence or user-input
 *  boundary before using it as a `ChipId`.
 *
 *  Deliberately surgical: only the known legacy spellings (`t5` / `T5`) and
 *  JieLi aliases are rewritten. Other inputs pass through unchanged so
 *  case-sensitive callers (e.g. `chipManifest("OTHER")` correctly throwing
 *  "Unknown chip") keep the same contract they had before. */
const JIELI_WL82_ALIASES = new Set([
  "jieli",
  "jieli-wl82",
  "wl82",
  "ac791",
  "ac791n",
  "791",
]);

const JIELI_WL83_ALIASES = new Set([
  "jieli-wl83",
  "wl83",
  "ac792",
  "ac792n",
  "792",
]);

const PORT_FREE_CHIP_IDS = new Set(
  CHIP_CATALOG.filter((c) => c.transport !== "uart").map((c) => c.id),
);

export function normalizeChipId(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed === "t5" || trimmed === "T5") return "t5ai";
  const lower = trimmed.toLowerCase();
  if (JIELI_WL82_ALIASES.has(lower)) return "jieli-wl82";
  if (JIELI_WL83_ALIASES.has(lower)) return "jieli-wl83";
  return trimmed;
}

export function isPortFreeChipId(chipId?: string | null): boolean {
  if (!chipId) return false;
  return PORT_FREE_CHIP_IDS.has(normalizeChipId(chipId));
}

/**
 * UART-only authorization placeholder for platforms without a flash plugin.
 * Shown in the authorize tab chip list only — not in flash/erase/read tabs.
 */
export const AUTH_ONLY_CHIP_ID = "other" as const;

/** Chip options on the authorize tab (standard chips + {@link AUTH_ONLY_CHIP_ID}). */
export const AUTH_CHIP_IDS = [...CHIP_IDS, AUTH_ONLY_CHIP_ID] as const;

/** Default chip when no saved workspace exists (first launch). */
export const DEFAULT_CHIP_ID: ChipId = "t5ai";

/** Initially empty; populated at runtime by Tauri serial port scan. */
export const SERIAL_PORT_OPTIONS: Array<{ value: string; label: string }> = [];

export const BAUD_RATE_OPTIONS = [
  115200, 460800, 921600, 1000000, 1500000, 2000000,
] as const;
