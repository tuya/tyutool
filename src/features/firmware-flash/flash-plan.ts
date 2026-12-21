import { i18n } from "@/i18n";
import { wslDistribution } from "./wsl-path";
import { chipManifest } from "./chip-manifests";
import { formatBigIntAddrHex, parseHexAddr } from "./hex";
import type { FlashSegment, FirmwareInspection } from "./types";

const sector = 4096;
const espTargets: Record<number, string> = {
  0: "esp32",
  5: "esp32c3",
  9: "esp32s3",
  13: "esp32c6",
  18: "esp32p4",
};

export function formatBytes(n: number) {
  if (n < 1024) return n + " B";
  const mib = n >= 1048576;
  return (
    Number((n / (mib ? 1048576 : 1024)).toFixed(2)) + (mib ? " MiB" : " KiB")
  );
}

export async function inspectFirmware(
  path: string,
  file: File | null,
): Promise<FirmwareInspection> {
  if (!file) {
    const { invoke } = await import("@tauri-apps/api/core");
    const check = invoke<FirmwareInspection>("inspect_firmware", { path });
    if (!wslDistribution(path)) return check;
    // Bound UI wait time. A blocked filesystem operation may complete later,
    // but cannot overwrite the result of a subsequent check.
    let timer: ReturnType<typeof setTimeout> | undefined;
    try {
      return await Promise.race([
        check,
        new Promise<never>((_, reject) => {
          timer = setTimeout(
            () => reject(Error("WSL file check timed out")),
            15000,
          );
        }),
      ]);
    } finally {
      clearTimeout(timer);
    }
  }
  const buf = await file.arrayBuffer();
  const h = new Uint8Array(buf);
  const espId =
    h.length >= 24 &&
    h[0] === 0xe9 &&
    h[1] >= 1 &&
    h[1] <= 16 &&
    h[2] <= 3 &&
    h[23] <= 1
      ? h[12] + 256 * h[13]
      : null;
  const digest = await crypto.subtle.digest("SHA-256", buf);
  return {
    size: h.length,
    espId,
    sha256: Array.from(new Uint8Array(digest), (b) =>
      b.toString(16).padStart(2, "0"),
    ).join(""),
  };
}

interface Range {
  start: number;
  end: number;
}
export interface PlannedSegment extends Range {
  index: number;
  name: string;
  sha256: string;
  eraseStart: number;
  eraseEnd: number;
}

// All ranges are half-open. Count the union only once, even while editing
// overlapping segments. A gap says nothing about the contents of the device.
export function planFlash(chip: string, segments: FlashSegment[]) {
  const t = i18n.global.t;
  const manifest = chipManifest(chip);
  const capacity = Number(manifest.flashSize);
  const ranges: PlannedSegment[] = [];
  const conflicts: Range[] = [];
  const errors: string[] = [];
  const unreadable: number[] = [];
  const warnings: string[] = [];
  const packaged = chip.startsWith("jieli") || chip === "gd32h77x";
  const mapped = chip === "gd32vw553" || chip === "rtl8711daf";
  const { authInfo } = manifest.erasePresets;
  const reserved = authInfo
    ? Number(authInfo.start)
    : chip === "t1"
      ? 0x1d8000
      : capacity;
  if (chip === "gd32vw553" && segments.length > 1)
    errors.push(t("flash.plan.single"));
  for (const [index, seg] of segments.entries()) {
    if (!seg.firmwarePath.trim()) continue;
    const n = index + 1;
    const startRaw = parseHexAddr(seg.startAddr),
      endRaw = parseHexAddr(seg.endAddr);
    if (seg.inspecting) {
      errors.push(t("flash.plan.checking", { n }));
      continue;
    }
    const size = seg.inspection?.size;
    if (size === undefined || !seg.inspection) {
      unreadable.push(n);
      continue;
    }
    if (seg.expectedSha256 && seg.inspection.sha256 !== seg.expectedSha256) {
      errors.push(t("flash.plan.changed", { n }));
    }
    if (!size) {
      errors.push(t("flash.plan.empty", { n }));
      continue;
    }
    // The QIO preview validates physical partitions. Hidden raw segment addresses
    // may belong to the previous chip and do not describe the package.
    if (chip === "gd32h77x") continue;
    if (startRaw === null || endRaw === null) {
      errors.push(t("flash.plan.invalid", { n }));
      continue;
    }
    const base = mapped && startRaw >= 0x08000000n ? 0x08000000n : 0n;
    const start = Number(startRaw - base);
    const end = start + size;
    if (
      start >= capacity ||
      end > capacity ||
      endRaw - base > BigInt(capacity)
    ) {
      errors.push(
        t("flash.plan.overflow", {
          n,
          limit: formatBigIntAddrHex(base + BigInt(capacity)),
        }),
      );
    } else if (endRaw < startRaw + BigInt(size)) {
      errors.push(
        t("flash.plan.short", {
          n,
          end: formatBigIntAddrHex(startRaw + BigInt(size)),
        }),
      );
    }
    if (start >= capacity) continue;
    if (chip === "rtl8711daf" && start % sector)
      errors.push(t("flash.plan.alignment", { n }));
    const eraseStart = Math.floor(start / sector) * sector;
    const eraseEnd =
      chip === "ln882h"
        ? start + Math.ceil(size / sector) * sector
        : Math.ceil(end / sector) * sector;
    if (chip === "ln882h" && eraseEnd > capacity && end <= capacity)
      errors.push(t("flash.plan.overflow", { n, limit: manifest.flashSize }));
    if (reserved < capacity && eraseEnd > reserved)
      warnings.push(
        t("flash.plan.reserved", {
          n,
          start: formatBigIntAddrHex(BigInt(reserved)),
        }),
      );
    const target =
      seg.inspection.espId == null ? null : espTargets[seg.inspection.espId];
    if (target && target !== chip)
      warnings.push(
        t("flash.plan.mismatch", {
          n,
          target: target.toUpperCase(),
          chip: chip.toUpperCase(),
        }),
      );
    for (const prev of ranges) {
      const a = Math.max(start, prev.start),
        b = Math.min(end, prev.end);
      const left = Math.max(eraseStart, prev.eraseStart),
        right = Math.min(eraseEnd, prev.eraseEnd);
      if (left >= right) continue;
      const bytes = a < b;
      const conflict = { start: bytes ? a : left, end: bytes ? b : right };
      conflicts.push(conflict);
      const params = {
        first: prev.index + 1,
        second: n,
        start: formatBigIntAddrHex(BigInt(conflict.start)),
        size: formatBytes(conflict.end - conflict.start),
      };
      errors.push(
        bytes
          ? t("flash.plan.overlap", params)
          : t("flash.plan.sector", params),
      );
    }
    ranges.push({
      index,
      name: seg.firmwarePath.split(/[\\/]/).pop()!,
      start,
      end,
      eraseStart,
      eraseEnd,
      sha256: seg.inspection.sha256,
    });
  }
  if (unreadable.length === 1) {
    errors.push(t("flash.plan.unreadable", { n: unreadable[0] }));
  } else if (unreadable.length > 1) {
    errors.push(
      t("flash.plan.unreadableSegments", {
        segments: unreadable.join(
          i18n.global.locale.value === "zh-CN" ? "、" : ", ",
        ),
      }),
    );
  }
  let used = 0,
    edge = 0;
  for (const r of [...ranges].sort((a, b) => a.start - b.start)) {
    const right = Math.min(capacity, r.end);
    used += Math.max(0, right - Math.max(edge, r.start));
    edge = Math.max(edge, right);
  }
  return {
    capacity,
    used,
    ranges,
    conflicts,
    errors,
    warnings,
    reserved,
    packaged,
    complete: ranges.length === segments.length,
  };
}
