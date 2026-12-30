import type { ChipDescriptor } from "@/bindings/ChipDescriptor";
import type { ErasePresetSpec } from "@/bindings/ErasePresetSpec";
import { CHIP_CATALOG } from "@/bindings/chipCatalog";
import { AUTH_ONLY_CHIP_ID, normalizeChipId, type ChipId } from "./constants";
import type { ErasePresetKind } from "./types";

export { CHIP_CATALOG };
export type { ChipDescriptor };

interface ErasePreset {
  start: string;
  end: string;
  labelKey?: string;
}

const ERASE_PRESET_LABEL_KEYS: Record<ErasePresetKind, string> = {
  authInfo: "flash.eraseAuthInfo",
  fullChipNoRf: "flash.eraseFullChipNoRf",
  fullChip: "flash.eraseFullChip",
};

export function erasePresetLabelKey(
  kind: ErasePresetKind,
  preset?: ErasePreset,
): string {
  return preset?.labelKey ?? ERASE_PRESET_LABEL_KEYS[kind];
}

export interface ChipManifest {
  /** Rust registry plugin id in `tyutool_core::FlashPluginRegistry`. */
  rustPluginId: string;
  /** Default baud rate for this chip's flash protocol. */
  defaultBaudRate: number;
  /** Default baud rate for TuyaOpen UART authorization (independent of flash baud). */
  defaultAuthBaudRate: number;
  /** Default baud rate for serial debug / log monitor. */
  defaultLogBaudRate: number;
  /** Total flash size (used as default read end address). */
  flashSize: string;
  /** Standalone flash dumps, separate from reading device authorization. */
  supportsFlashRead: boolean;
  /**
   * When true, erase UI validates half-open `[start,end)` against 4 KiB alignment
   * (ESP + Beken families).
   */
  eraseRequires4KAlignment: boolean;
  /** Predefined erase address ranges (chip-family specific; may not include all kinds). */
  erasePresets: Partial<Record<ErasePresetKind, ErasePreset>>;
}

function toErasePreset(spec?: ErasePresetSpec | null): ErasePreset | undefined {
  if (!spec) return undefined;
  return {
    start: spec.start,
    end: spec.end,
    ...(spec.labelKey ? { labelKey: spec.labelKey } : {}),
  };
}

function descriptorToManifest(desc: ChipDescriptor): ChipManifest {
  const erasePresets: Partial<Record<ErasePresetKind, ErasePreset>> = {};
  const authInfo = toErasePreset(desc.erasePresets.authInfo);
  const fullChipNoRf = toErasePreset(desc.erasePresets.fullChipNoRf);
  const fullChip = toErasePreset(desc.erasePresets.fullChip);
  if (authInfo) erasePresets.authInfo = authInfo;
  if (fullChipNoRf) erasePresets.fullChipNoRf = fullChipNoRf;
  if (fullChip) erasePresets.fullChip = fullChip;
  return {
    rustPluginId: desc.rustPluginId,
    defaultBaudRate: desc.defaultBaudRate,
    defaultAuthBaudRate: desc.defaultAuthBaudRate,
    defaultLogBaudRate: desc.defaultLogBaudRate,
    flashSize: desc.flashSize,
    supportsFlashRead: desc.capabilities.supportsFlashRead,
    eraseRequires4KAlignment: desc.capabilities.eraseRequires4kAlignment,
    erasePresets,
  };
}

const DESCRIPTOR_BY_ID = new Map<string, ChipDescriptor>(
  CHIP_CATALOG.map((desc) => [desc.id, desc]),
);

/** Single source of truth for per-chip parameters, derived from Rust `CHIP_CATALOG`. */
export const CHIP_MANIFEST: Record<ChipId, ChipManifest> = Object.fromEntries(
  CHIP_CATALOG.map((desc) => [desc.id, descriptorToManifest(desc)]),
) as Record<ChipId, ChipManifest>;

/** Look up the full declarative Rust-generated descriptor for a chip id. */
export function chipDescriptor(chipId: string): ChipDescriptor | undefined {
  return DESCRIPTOR_BY_ID.get(normalizeChipId(chipId));
}

/** Manifest for {@link AUTH_ONLY_CHIP_ID} — authorize tab only (no flash plugin). */
const AUTH_ONLY_CHIP_MANIFEST: ChipManifest = {
  rustPluginId: "OTHER",
  defaultBaudRate: 115200,
  defaultAuthBaudRate: 115200,
  defaultLogBaudRate: 115200,
  flashSize: "0x00000000",
  supportsFlashRead: false,
  eraseRequires4KAlignment: false,
  erasePresets: {},
};

/** Get manifest for a chip id; throws if unknown. Accepts legacy ids via
 *  {@link normalizeChipId} (e.g. `t5` → `t5ai`). */
export function chipManifest(chipId: string): ChipManifest {
  const id = normalizeChipId(chipId);
  if (id === AUTH_ONLY_CHIP_ID) {
    return AUTH_ONLY_CHIP_MANIFEST;
  }
  const m = CHIP_MANIFEST[id as ChipId];
  if (!m) throw new Error(`Unknown chip: ${chipId}`);
  return m;
}

/** Maps UI chip id to Rust registry id. Accepts legacy ids via
 *  {@link normalizeChipId} (e.g. `t5` → `t5ai`). */
export function rustPluginIdForChip(uiId: string): string {
  const id = normalizeChipId(uiId);
  if (id === AUTH_ONLY_CHIP_ID) {
    return chipManifest(AUTH_ONLY_CHIP_ID).rustPluginId;
  }
  return (
    CHIP_MANIFEST[id as ChipId]?.rustPluginId ??
    id.toUpperCase().replace(/-/g, "")
  );
}
