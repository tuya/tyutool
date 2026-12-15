// @vitest-environment happy-dom
import { describe, expect, it } from "vitest";
import { planFlash } from "./flash-plan";
import type { FlashSegment } from "./types";

function segment(start: number, size: number): FlashSegment {
  return {
    id: String(start),
    firmwarePath: "test.bin",
    firmwareFile: null,
    startAddr: "0x" + start.toString(16),
    endAddr: "0x" + (start + size).toString(16),
    inspection: { size, sha256: "0".repeat(64), espId: null },
  };
}

describe("flash preflight", () => {
  it("allows adjacent sectors ending exactly at capacity", () => {
    const plan = planFlash("t5ai", [
      segment(0, 4096),
      segment(4096, 0x800000 - 4096),
    ]);
    expect(plan.errors).toEqual([]);
    expect(plan.used).toBe(plan.capacity);
    expect(plan.warnings).toHaveLength(1);
    expect(planFlash("t5ai", [segment(0x7fffff, 2)]).errors).toHaveLength(1);
  });
  it("uses actual bytes even with a short end and counts overlaps once", () => {
    const first = segment(0, 8192);
    first.endAddr = "0x1000";
    const plan = planFlash("t5ai", [first, segment(4096, 8192)]);
    expect(plan.used).toBe(12288);
    expect(plan.errors).toHaveLength(2);
    expect(plan.conflicts).toEqual([{ start: 4096, end: 8192 }]);
  });
  it("detects erase conflicts between disjoint byte ranges", () => {
    const plan = planFlash("t5ai", [segment(0, 8), segment(16, 8)]);
    expect(plan.conflicts).toEqual([{ start: 0, end: 4096 }]);
    expect(plan.used).toBe(16);
  });
  it("blocks unreadable, pending and empty images", () => {
    const row = segment(0, 0);
    for (const current of [
      row,
      { ...row, inspection: undefined },
      { ...row, inspecting: true },
    ]) {
      expect(planFlash("t5ai", [current]).errors).toHaveLength(1);
    }
  });
  it("normalizes mapped addresses before checking conflicts", () => {
    const plan = planFlash("rtl8711daf", [
      segment(0x08001000, 4096),
      segment(4096, 4096),
    ]);
    expect(plan.conflicts).toEqual([{ start: 4096, end: 8192 }]);
  });
  it("warns at the T1 data boundary and for a recognized ESP mismatch", () => {
    expect(planFlash("t1", [segment(0x1d7000, 4096)]).warnings).toEqual([]);
    expect(planFlash("t1", [segment(0x1d8000, 4096)]).warnings).toHaveLength(1);
    const row = segment(0, 4096);
    row.inspection!.espId = 9;
    expect(planFlash("esp32s3", [row]).warnings).toEqual([]);
    expect(planFlash("esp32c3", [row]).warnings[0]).toContain("ESP32S3");
  });
});
