import type { ChipDescriptor } from "@/bindings/ChipDescriptor";
import type { ChipFamily } from "@/bindings/ChipFamily";
import type { ChipProbeResult } from "@/bindings/ChipProbeResult";
import { CHIP_CATALOG } from "@/bindings/chipCatalog";
import { isTauriRuntime } from "@/runtime";
import { usePortManagerStore } from "@/stores/port-manager";
import { wsTransport } from "@/transport/ws-transport";
import type { TauriSerialPortRow } from "@/utils/serial-port-label";
import { AUTH_ONLY_CHIP_ID, CHIP_IDS, normalizeChipId } from "./constants";

export const RECENT_CHIPS_STORAGE_KEY = "tyutool-recent-chips.v1";
const MAX_RECENT_CHIPS = 3;
const ESPRESSIF_USB_VID = 0x303a;
const VALID_FLASH_CHIP_SET = new Set<string>(CHIP_IDS);

export const FAMILY_ORDER: readonly ChipFamily[] = [
  "tuya",
  "espressif",
  "jieli",
  "other",
];

const FAMILY_SEARCH_KEYWORDS: Record<ChipFamily, readonly string[]> = {
  tuya: ["tuya", "涂鸦", "t系列", "beken", "博通"],
  espressif: ["espressif", "esp", "乐鑫"],
  jieli: ["jieli", "jl", "杰理", "usb", "massstorage", "udisk", "免串口"],
  other: ["other", "其他"],
};

const CHIP_EXTRA_VENDORS: Partial<Record<string, readonly string[]>> = {
  bk7231n: ["beken", "博通", "涂鸦", "tuya"],
  gd32h77x: ["gigadevice", "兆易", "兆易创新", "gd32"],
  gd32vw553: ["gigadevice", "兆易", "兆易创新", "gd32"],
  ln882h: ["lightning", "凌思", "凌思微"],
  rtl8711daf: ["realtek", "瑞昱", "ameba", "涂鸦", "tuya"],
};

export interface ChipPickerItem {
  value: string;
  label: string;
  family: ChipFamily;
  subtitle: string;
  spec: string;
  authOnly: boolean;
  descriptor?: ChipDescriptor;
  matchedHint?: string;
}

export interface ChipPickerGroup {
  key: string;
  label: string | null;
  authOnly: boolean;
  items: ChipPickerItem[];
}

export function normalizeSearchToken(raw: string): string {
  return raw
    .trim()
    .toLowerCase()
    .replace(/[\s_-]+/g, "");
}

export function formatBaudShort(baud: number): string {
  if (baud >= 1_000_000) {
    const m = baud / 1_000_000;
    return `${Number(m.toFixed(1))}M`;
  }
  return `${Math.floor(baud / 1000)}k`;
}

export function formatChipSpec(desc: ChipDescriptor): string {
  const bytes = Number(desc.flashSize);
  const mib = bytes / 1_048_576;
  const sizeText = mib > 0 ? `${mib} MiB` : "—";
  const linkText =
    desc.transport === "usbMassStorage"
      ? "USB"
      : desc.transport === "usbDfuOrSwd"
        ? "DFU / SWD"
        : formatBaudShort(desc.defaultBaudRate);
  return `${sizeText} · ${linkText}`;
}

export function formatChipSubtitle(desc: ChipDescriptor): string {
  const parts: string[] = [];
  if (
    normalizeSearchToken(desc.silicon) !==
    normalizeSearchToken(desc.displayName)
  ) {
    parts.push(desc.silicon);
  }
  for (const mod of desc.modules.slice(0, parts.length ? 1 : 2)) {
    parts.push(mod);
  }
  return parts.join(" · ");
}

export function buildChipPickerItems(
  includeAuthOnly: boolean,
  t: (key: string) => string,
): ChipPickerItem[] {
  const items: ChipPickerItem[] = CHIP_CATALOG.map((desc) => ({
    value: desc.id,
    label: t(`flash.chips.${desc.id}`),
    family: desc.family,
    subtitle: formatChipSubtitle(desc),
    spec: formatChipSpec(desc),
    authOnly: false,
    descriptor: desc,
  }));

  if (includeAuthOnly) {
    items.push({
      value: AUTH_ONLY_CHIP_ID,
      label: t(`flash.chips.${AUTH_ONLY_CHIP_ID}`),
      family: "other",
      subtitle: "",
      spec: "UART",
      authOnly: true,
    });
  }

  return items;
}

interface MatchResult {
  score: number;
  hint?: string;
}

function scoreTokenAgainstItem(
  item: ChipPickerItem,
  token: string,
): MatchResult | null {
  const idNorm = normalizeSearchToken(item.value);
  const labelNorm = normalizeSearchToken(item.label);

  if (idNorm === token || labelNorm === token) return { score: 100 };
  if (idNorm.startsWith(token) || labelNorm.startsWith(token)) {
    return { score: 85 };
  }
  if (idNorm.includes(token) || labelNorm.includes(token)) {
    return { score: 70 };
  }

  const desc = item.descriptor;
  if (!desc) {
    // Auth-only "other" option
    if ("other其他".includes(token)) return { score: 40 };
    return null;
  }

  // Exact or substring match against module silkscreen part numbers (e.g. T3-U, CB3S, T5-E1).
  for (const mod of desc.modules) {
    const modNorm = normalizeSearchToken(mod);
    if (modNorm === token) return { score: 92, hint: mod };
    if (modNorm.startsWith(token)) return { score: 78, hint: mod };
    if (modNorm.includes(token)) return { score: 62, hint: mod };
  }

  // Silicon & aliases (e.g. BK7258, AC791N, WL82, S3).
  const siliconNorm = normalizeSearchToken(desc.silicon);
  if (siliconNorm === token) return { score: 90, hint: desc.silicon };
  if (siliconNorm.includes(token)) return { score: 65, hint: desc.silicon };

  for (const alias of desc.aliases) {
    const aliasNorm = normalizeSearchToken(alias);
    if (aliasNorm === token) return { score: 88, hint: alias };
    if (aliasNorm.startsWith(token)) return { score: 72, hint: alias };
    if (aliasNorm.includes(token)) return { score: 58, hint: alias };
  }

  // Family / vendor keywords (EN + ZH).
  const vendorKeywords = [
    ...FAMILY_SEARCH_KEYWORDS[desc.family],
    ...(CHIP_EXTRA_VENDORS[desc.id] ?? []),
  ];
  for (const kw of vendorKeywords) {
    if (normalizeSearchToken(kw).includes(token)) return { score: 45 };
  }

  // Transport & nominal flash size (e.g. usb, uart, 4m, 8mib, 16m).
  const mib = Number(desc.flashSize) / 1_048_576;
  const specTokens = [
    ...(desc.transport === "usbDfuOrSwd"
      ? ["usb", "dfu", "swd"]
      : [desc.transport === "usbMassStorage" ? "usb" : "uart"]),
    `${mib}m`,
    `${mib}mb`,
    `${mib}mib`,
  ];
  if (specTokens.some((s) => s === token || s.startsWith(token))) {
    return { score: 40 };
  }

  return null;
}

export function filterChipItems(
  items: readonly ChipPickerItem[],
  rawQuery: string,
): ChipPickerItem[] {
  const tokens = rawQuery
    .trim()
    .split(/\s+/)
    .map(normalizeSearchToken)
    .filter(Boolean);

  if (tokens.length === 0) {
    return items.map((item) => ({ ...item, matchedHint: undefined }));
  }

  const scored: Array<{ item: ChipPickerItem; score: number }> = [];
  for (const item of items) {
    let totalScore = 0;
    let bestHint: string | undefined;
    let matchedAll = true;
    for (const tok of tokens) {
      const res = scoreTokenAgainstItem(item, tok);
      if (!res) {
        matchedAll = false;
        break;
      }
      totalScore += res.score;
      if (res.hint && !bestHint) {
        bestHint = res.hint;
      }
    }
    if (matchedAll) {
      scored.push({
        item: { ...item, matchedHint: bestHint },
        score: totalScore,
      });
    }
  }

  scored.sort(
    (a, b) => b.score - a.score || a.item.value.localeCompare(b.item.value),
  );
  return scored.map((entry) => entry.item);
}

export function groupChipItems(
  items: readonly ChipPickerItem[],
  t: (key: string) => string,
): ChipPickerGroup[] {
  const groups: ChipPickerGroup[] = [];
  for (const family of FAMILY_ORDER) {
    const members = items.filter((i) => !i.authOnly && i.family === family);
    if (members.length > 0) {
      groups.push({
        key: family,
        label: t(`chipPicker.groups.${family}`),
        authOnly: false,
        items: members,
      });
    }
  }
  const authItems = items.filter((i) => i.authOnly);
  if (authItems.length > 0) {
    groups.push({
      key: "auth-only",
      label: null,
      authOnly: true,
      items: authItems,
    });
  }
  return groups;
}

export function loadRecentChips(): string[] {
  try {
    const raw = globalThis.localStorage?.getItem(RECENT_CHIPS_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    const seen = new Set<string>();
    const out: string[] = [];
    for (const entry of parsed) {
      if (typeof entry !== "string") continue;
      const id = normalizeChipId(entry);
      if (VALID_FLASH_CHIP_SET.has(id) && !seen.has(id)) {
        seen.add(id);
        out.push(id);
        if (out.length >= MAX_RECENT_CHIPS) break;
      }
    }
    return out;
  } catch {
    return [];
  }
}

export function recordRecentChip(chipId: string): string[] {
  const id = normalizeChipId(chipId);
  if (!VALID_FLASH_CHIP_SET.has(id)) return loadRecentChips();
  const next = [id, ...loadRecentChips().filter((x) => x !== id)].slice(
    0,
    MAX_RECENT_CHIPS,
  );
  try {
    globalThis.localStorage?.setItem(
      RECENT_CHIPS_STORAGE_KEY,
      JSON.stringify(next),
    );
  } catch {
    // Storage unavailable (private window / restricted context) — ignore cleanly.
  }
  return next;
}

/** Passive, zero-I/O USB enumeration hint for the currently selected port. */
export function usbChipCandidates(
  rows: readonly TauriSerialPortRow[],
  selectedPort: string,
): string[] {
  if (!selectedPort || selectedPort === "auto") return [];
  const row = rows.find((r) => r.path === selectedPort);
  if (row?.usbVid === ESPRESSIF_USB_VID) {
    return ["esp32c3", "esp32c6", "esp32s3", "esp32p4"];
  }
  return [];
}

let nextProbeId = 0;

/** Explicit, opt-in hardware chip probe triggered only by the user's Detect button. */
export async function probeChipTarget(
  port: string | null | undefined,
): Promise<ChipProbeResult> {
  const name = port?.trim();
  const target = name && name !== "auto" ? name : null;
  const manager = usePortManagerStore();
  const id = `chip-probe-${++nextProbeId}`;
  let unplugged = false;
  if (target) {
    const holder = manager.currentOwner(target);
    if (
      holder ||
      (await manager.acquire({
        id,
        port: target,
        onReleaseRequest: async () => false,
        onReleased: () => {
          unplugged = true;
        },
      })) !== "ok"
    ) {
      return {
        status: "portBusy",
        chipId: null,
        candidates: [],
        method: null,
        detail: holder,
      };
    }
  }
  const stale: ChipProbeResult = { status: "notFound", candidates: [] };
  try {
    let result: ChipProbeResult;
    if (isTauriRuntime()) {
      const { invoke } = await import("@tauri-apps/api/core");
      if (unplugged) return stale;
      result = await invoke<ChipProbeResult>("probe_chip_cmd", {
        port: target,
      });
    } else {
      if (unplugged) return stale;
      result = await wsTransport.probeChip(target);
    }
    return unplugged ? stale : result;
  } finally {
    if (target) manager.release(target, id);
  }
}
