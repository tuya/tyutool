import { i18n } from "@/i18n";
import { wslDistribution } from "./wsl-path";
import { chipDescriptor, chipManifest } from "./chip-manifests";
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

export interface DetectedFirmwareChip {
  chipId: string;
  confidence: "high" | "medium";
  segmentIndex: number;
}

export function formatBytes(n: number) {
  if (n < 1024) return n + " B";
  const mib = n >= 1048576;
  return (
    Number((n / (mib ? 1048576 : 1024)).toFixed(2)) + (mib ? " MiB" : " KiB")
  );
}

function fileBasename(path: string): string {
  const slash = Math.max(
    path.lastIndexOf("/"),
    path.lastIndexOf(String.fromCharCode(92)),
  );
  return slash >= 0 ? path.slice(slash + 1) : path;
}

/** Browser-mode filename hint mirroring `tyutool_core::detect_chip_from_filename`. */
export function detectChipFromFilename(path: string): string | null {
  const base = fileBasename(path);
  const dot = base.lastIndexOf(".");
  const stem = (dot > 0 ? base.slice(0, dot) : base).toUpperCase();
  const rawTokens = stem.split(/[^A-Z0-9]+/).filter(Boolean);
  if (!rawTokens.length) return null;

  let matched: string | null = null;
  const record = (chip: string): boolean => {
    if (matched === null) {
      matched = chip;
      return true;
    }
    return matched === chip;
  };

  for (let i = 0; i < rawTokens.length;) {
    const tok = rawTokens[i];
    const next = rawTokens[i + 1];
    let chip: string | null = null;
    let step = 1;

    if (tok === "ESP32" && next === "S3") [chip, step] = ["esp32s3", 2];
    else if (tok === "ESP32" && next === "C3") [chip, step] = ["esp32c3", 2];
    else if (tok === "ESP32" && next === "C6") [chip, step] = ["esp32c6", 2];
    else if (tok === "ESP32" && next === "P4") [chip, step] = ["esp32p4", 2];
    else if (tok === "JIELI" && next === "WL82")
      [chip, step] = ["jieli-wl82", 2];
    else if (tok === "JIELI" && next === "WL83")
      [chip, step] = ["jieli-wl83", 2];
    else if (tok === "T5" && (next === "E1" || next === "E2" || next === "E3"))
      [chip, step] = ["t5ai", 2];
    else if (
      tok === "T3" &&
      (next === "U" || next === "E2" || next === "2S" || next === "3S")
    )
      [chip, step] = ["t3", 2];
    else if (tok === "T2" && next === "U") [chip, step] = ["t2", 2];
    else if (tok === "T1" && (next === "U" || next === "2S" || next === "3S"))
      [chip, step] = ["t1", 2];
    else if (tok === "T9" && next === "E1") [chip, step] = ["t9", 2];
    else if (tok === "ESP32S3") chip = "esp32s3";
    else if (tok === "ESP32C3") chip = "esp32c3";
    else if (tok === "ESP32C6") chip = "esp32c6";
    else if (tok === "ESP32P4") chip = "esp32p4";
    else if (tok === "ESP32") chip = "esp32";
    else if (tok === "T5AI" || tok === "BK7258") chip = "t5ai";
    else if (tok === "T3" || tok === "BK7236") chip = "t3";
    else if (tok === "T2") chip = "t2";
    else if (tok === "T1" || tok === "BK7238") chip = "t1";
    else if (tok === "T9") chip = "t9";
    else if (
      tok === "BK7231N" ||
      tok === "CB3S" ||
      tok === "CB2S" ||
      tok === "CBU" ||
      tok === "CB3L" ||
      tok === "CB2L" ||
      tok === "WB3S"
    )
      chip = "bk7231n";
    else if (tok === "GD32VW553") chip = "gd32vw553";
    else if (tok === "LN882H" || tok === "LN882HKI") chip = "ln882h";
    else if (
      tok === "RTL8711DAF" ||
      tok === "WBR3" ||
      tok === "WBR2" ||
      tok === "WBRU"
    )
      chip = "rtl8711daf";
    else if (
      tok === "WL82" ||
      tok === "AC791" ||
      tok === "AC791N" ||
      tok === "AC7911B" ||
      tok === "AC7916A"
    )
      chip = "jieli-wl82";
    else if (
      tok === "WL83" ||
      tok === "AC792" ||
      tok === "AC792N" ||
      tok === "AC7925B" ||
      tok === "AC7926A"
    )
      chip = "jieli-wl83";

    if (chip && !record(chip)) return null;
    i += step;
  }

  return matched;
}

/** Browser-mode lightweight JieLi FLASH_HEAD_V2 PID marker check (bytes 4..8 == "0.01", 16..32 contains AC791/AC792). */
function detectJieliHeaderHint(bytes: Uint8Array): string | null {
  if (bytes.length < 0x100) return null;
  if (
    bytes[4] !== 0x30 ||
    bytes[5] !== 0x2e ||
    bytes[6] !== 0x30 ||
    bytes[7] !== 0x31
  ) {
    return null;
  }
  const pid = String.fromCharCode(...bytes.slice(16, 32));
  if (pid.includes("AC792")) return "jieli-wl83";
  if (pid.includes("AC791")) return "jieli-wl82";
  return null;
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
  const espChip = espId == null ? null : (espTargets[espId] ?? null);
  const jieliChip = espChip ? null : detectJieliHeaderHint(h);
  const nameChip =
    espChip || jieliChip ? null : detectChipFromFilename(path || file.name);
  const detectedChip = espChip ?? jieliChip ?? nameChip ?? null;
  const detectedConfidence: "high" | "medium" | null =
    espChip || jieliChip ? "high" : nameChip ? "medium" : null;
  const digest = await crypto.subtle.digest("SHA-256", buf);
  return {
    size: h.length,
    espId,
    detectedChip,
    detectedConfidence,
    sha256: Array.from(new Uint8Array(digest), (b) =>
      b.toString(16).padStart(2, "0"),
    ).join(""),
  };
}

function resolveSegmentDetection(
  inspection: FirmwareInspection,
  firmwarePath: string,
): { chipId: string; confidence: "high" | "medium" } | null {
  if (inspection.detectedChip && inspection.detectedConfidence) {
    return {
      chipId: inspection.detectedChip,
      confidence: inspection.detectedConfidence,
    };
  }
  if (inspection.espId != null && espTargets[inspection.espId]) {
    return { chipId: espTargets[inspection.espId], confidence: "high" };
  }
  const nameChip = detectChipFromFilename(firmwarePath);
  if (nameChip) {
    return { chipId: nameChip, confidence: "medium" };
  }
  return null;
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
  const caps = chipDescriptor(chip)?.capabilities;
  const capacity = Number(manifest.flashSize);
  const ranges: PlannedSegment[] = [];
  const conflicts: Range[] = [];
  const errors: string[] = [];
  const unreadable: number[] = [];
  const warnings: string[] = [];
  let detectedChip: DetectedFirmwareChip | null = null;
  const packaged = caps?.packagedImage ?? chip.startsWith("jieli");
  const xipBase = caps?.xipBaseAddr ? BigInt(caps.xipBaseAddr) : 0n;
  const { authInfo } = manifest.erasePresets;
  const reserved = authInfo
    ? Number(authInfo.start)
    : caps?.reservedDataStart
      ? Number(caps.reservedDataStart)
      : capacity;
  if (caps?.singleSegmentOnly && segments.length > 1)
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
    const base = xipBase > 0n && startRaw >= xipBase ? xipBase : 0n;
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
    if (caps?.sectorAlignedStart && start % sector)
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
    const detected = resolveSegmentDetection(seg.inspection, seg.firmwarePath);
    if (detected && detected.chipId !== chip) {
      if (
        !detectedChip ||
        (detectedChip.confidence === "medium" && detected.confidence === "high")
      ) {
        detectedChip = {
          chipId: detected.chipId,
          confidence: detected.confidence,
          segmentIndex: index,
        };
      }
      if (detected.confidence === "high") {
        warnings.push(
          t("flash.plan.mismatch", {
            n,
            target: detected.chipId.toUpperCase(),
            chip: chip.toUpperCase(),
          }),
        );
      }
    }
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
      name: fileBasename(seg.firmwarePath),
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
    detectedChip,
    complete: ranges.length === segments.length,
  };
}
