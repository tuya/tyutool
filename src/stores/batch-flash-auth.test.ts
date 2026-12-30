// @vitest-environment happy-dom
// src/stores/batch-flash-auth.test.ts
import { describe, it, expect, beforeEach, vi } from "vitest";
import { nextTick } from "vue";
import { setActivePinia, createPinia, disposePinia } from "pinia";
import { i18n } from "@/i18n";
import { useBatchFlashAuthStore } from "./batch-flash-auth";
import type { BatchSlotState } from "@/features/batch-flash-auth/types";

vi.mock("@/runtime", () => ({
  isTauriRuntime: () => false,
  getRuntime: () => "web",
}));

describe("OTP storage coupling", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("forces conflictPolicy to skip when OTP storage is selected", async () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "t5ai";
    store.authConfig.conflictPolicy = "overwrite";
    store.authConfig.authStorage = "otp";
    await nextTick();
    expect(store.authConfig.conflictPolicy).toBe("skip");
    expect(store.isOtpCapable).toBe(true);
  });

  it("resets authStorage to kv when switching to a non-OTP-capable chip", async () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "t5ai";
    store.authConfig.authStorage = "otp";
    await nextTick();
    store.chipId = "esp32";
    await nextTick();
    expect(store.authConfig.authStorage).toBe("kv");
    expect(store.isOtpCapable).toBe(false);
  });
});

describe("opMode", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("keeps the configured flash-then-auth intent before a firmware is selected", () => {
    const store = useBatchFlashAuthStore();
    expect(store.opMode).toBe("flash-then-auth");
  });

  it("is auth-only when chip=other regardless of firmware and excel", () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "other";
    store.firmwarePath = "/fw.bin";
    store.authConfig.excelPath = "/auth.xlsx";
    expect(store.opMode).toBe("auth-only");
  });

  it("does not fall back to auth-only when Excel is selected without firmware", () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "esp32";
    store.authConfig.excelPath = "/path/to/auth.xlsx";
    expect(store.opMode).toBe("flash-then-auth");
  });

  it("is flash-then-auth when both firmware and excel are set with supported chip", () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "esp32";
    store.firmwarePath = "/path/to/fw.bin";
    store.authConfig.excelPath = "/path/to/auth.xlsx";
    expect(store.opMode).toBe("flash-then-auth");
  });

  it("is auth-only when firmware flashing is disabled even with a firmware selected", () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "esp32";
    store.flashFirmware = false;
    store.firmwarePath = "/path/to/fw.bin";
    store.authConfig.excelPath = "/path/to/auth.xlsx";
    expect(store.opMode).toBe("auth-only");
  });

  it("keeps GD32 auth-only even when firmware and Excel are selected", async () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "gd32vw553";
    store.firmwarePath = "/fw.bin";
    store.authConfig.excelPath = "/auth.xlsx";
    expect(store.canFlash).toBe(false);
    expect(store.opMode).toBe("auth-only");

    store.authorizeEnabled = false;
    await nextTick();
    expect(store.authorizeEnabled).toBe(true);
    expect(store.opMode).toBe("auth-only");
  });
});

describe("canFlash", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("is true for esp32", () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "esp32";
    expect(store.canFlash).toBe(true);
  });

  it("is false for other", () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "other";
    expect(store.canFlash).toBe(false);
  });

  it("is false for gd32vw553", () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "gd32vw553";
    expect(store.canFlash).toBe(false);
  });
});

describe("inputsValid", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("is false with no inputs", () => {
    const store = useBatchFlashAuthStore();
    expect(store.inputsValid).toBe(false);
  });

  it("is false when firmware set but no excel", () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "esp32";
    store.firmwarePath = "/fw.bin";
    expect(store.inputsValid).toBe(false);
  });

  it("requires firmware when flashing is enabled, but allows explicit auth-only", () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "esp32";
    store.authConfig.excelPath = "/auth.xlsx";
    expect(store.inputsValid).toBe(false);
    store.flashFirmware = false;
    expect(store.inputsValid).toBe(true);
  });

  it("is true when chip=other with excel (firmware ignored)", () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "other";
    store.firmwarePath = "/fw.bin";
    store.authConfig.excelPath = "/auth.xlsx";
    expect(store.inputsValid).toBe(true);
  });
});

describe("slot state machine", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("addPorts creates idle slots", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3", "COM5"]);
    expect(store.slots).toHaveLength(2);
    expect(store.slots[0]).toMatchObject({
      port: "COM3",
      status: "idle",
      progress: 0,
    });
  });

  it("addPorts deduplicates existing ports", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.addPorts(["COM3", "COM5"]);
    expect(store.slots).toHaveLength(2);
  });

  it("removeSlot removes idle slots", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.removeSlot("COM3");
    expect(store.slots).toHaveLength(0);
  });

  it("removeSlot does not remove flashing slots", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "flashing";
    store.removeSlot("COM3");
    expect(store.slots).toHaveLength(1);
  });

  it("handleFlashProgress percent updates slot progress", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "flashing";
    store.handleFlashProgress({
      port: "COM3",
      event: { kind: "percent", value: 68 },
    });
    expect(store.slots[0].progress).toBe(68);
  });

  it("handleFlashProgress done/ok transitions slot to done and increments cumulative", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "flashing";
    store.batchStartTime = Date.now();
    store.handleFlashProgress({
      port: "COM3",
      event: { kind: "done", result: { ok: { elapsed_secs: 10 } } },
    });
    expect(store.slots[0].status).toBe("done");
    expect(store.cumulativeStats.flash.total).toBe(1);
    expect(store.cumulativeStats.flash.success).toBe(1);
    expect(store.cumulativeStats.flash.fail).toBe(0);
  });

  it("handleFlashProgress done/err transitions slot to failed and increments cumulative", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "flashing";
    store.batchStartTime = Date.now();
    store.handleFlashProgress({
      port: "COM3",
      event: {
        kind: "done",
        result: { err: { message: "timeout", elapsed_secs: 5 } },
      },
    });
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].error).toBe("timeout");
    expect(store.cumulativeStats.flash.total).toBe(1);
    expect(store.cumulativeStats.flash.fail).toBe(1);
  });

  it("handleFlashProgress done/ok clears stale probe leftovers", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "flashing";
    store.slots[0].readError = "read MAC failed";
    store.slots[0].mac = "AABBCCDDEE00";
    store.slots[0].authUuid = "uuid-old";
    store.slots[0].isAuthorized = true;
    store.batchStartTime = Date.now();
    store.handleFlashProgress({
      port: "COM3",
      event: { kind: "done", result: { ok: { elapsed_secs: 10 } } },
    });
    expect(store.slots[0].status).toBe("done");
    expect(store.slots[0].readError).toBeUndefined();
    expect(store.slots[0].mac).toBeUndefined();
    expect(store.slots[0].authUuid).toBeUndefined();
    expect(store.slots[0].isAuthorized).toBeUndefined();
  });

  it("handleFlashProgress done/err clears stale probe leftovers", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "flashing";
    store.slots[0].mac = "AABBCCDDEE00";
    store.slots[0].authUuid = "uuid-old";
    store.batchStartTime = Date.now();
    store.handleFlashProgress({
      port: "COM3",
      event: {
        kind: "done",
        result: { err: { message: "timeout", elapsed_secs: 5 } },
      },
    });
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].mac).toBeUndefined();
    expect(store.slots[0].authUuid).toBeUndefined();
  });

  it("handleAuthProgress no_code clears stale readError and credentials", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "authorizing";
    store.slots[0].readError = "read MAC failed";
    store.slots[0].authUuid = "uuid-old";
    store.slots[0].isAuthorized = true;
    store.handleAuthProgress({
      port: "COM3",
      step: "no_code",
      mac: "AABBCCDDEEFF",
    });
    expect(store.slots[0].status).toBe("no_code");
    expect(store.slots[0].readError).toBeUndefined();
    expect(store.slots[0].authUuid).toBeUndefined();
    expect(store.slots[0].isAuthorized).toBeUndefined();
  });

  it("handleAuthProgress failed clears stale credentials from a prior run", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "authorizing";
    store.slots[0].authUuid = "uuid-old";
    store.slots[0].isAuthorized = true;
    store.handleAuthProgress({
      port: "COM3",
      step: "failed",
      error: "verify failed",
      mac: "AABBCCDDEEFF",
    });
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].authUuid).toBeUndefined();
    expect(store.slots[0].isAuthorized).toBeUndefined();
  });

  it("handleAuthProgress default_mac clears stale credentials from a prior run", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "authorizing";
    store.slots[0].authUuid = "uuid-old";
    store.slots[0].isAuthorized = true;
    store.handleAuthProgress({
      port: "COM3",
      step: "default_mac",
      mac: "FFFFFFFFFFFF",
    });
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].authUuid).toBeUndefined();
    expect(store.slots[0].isAuthorized).toBeUndefined();
  });

  it("handleFlashProgress done/cancelled resets slot to idle without incrementing cumulative", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "flashing";
    store.handleFlashProgress({
      port: "COM3",
      event: { kind: "done", result: { cancelled: { elapsed_secs: 2 } } },
    });
    expect(store.slots[0].status).toBe("idle");
    expect(store.cumulativeStats.flash.total).toBe(0);
  });
});

describe("canStart / canRetry / canCancel", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
    useBatchFlashAuthStore().flashFirmware = false;
  });

  it("canStart is false when no slots", () => {
    const store = useBatchFlashAuthStore();
    store.firmwarePath = "/fw.bin";
    expect(store.canStart).toBe(false);
  });

  it("canStart is true when idle slot exists, excel is set and stats show remaining codes", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.chipId = "esp32";
    store.authConfig.excelPath = "/auth.xlsx";
    store.excelStats = {
      total: 10,
      used: 0,
      inProgress: 0,
      remaining: 10,
      invalid: 0,
    };
    expect(store.canStart).toBe(true);
  });

  it("blocks authorization with an invalid custom prefix but allows flash-only batches", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.authConfig.excelPath = "/auth.xlsx";
    store.authConfig.commandPrefixMode = "custom";
    store.authConfig.customCommandPrefix = " \n";
    store.excelStats = {
      total: 1,
      used: 0,
      inProgress: 0,
      remaining: 1,
      invalid: 0,
    };
    expect(store.commandPrefixValid).toBe(false);
    expect(store.canStart).toBe(false);
    store.firmwarePath = "/fw.bin";
    store.flashFirmware = true;
    store.authorizeEnabled = false;
    expect(store.canStart).toBe(true);
  });

  it("canStart is false when excel path is set but stats are unknown (validation pending)", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.authConfig.excelPath = "/auth.xlsx";
    // excelStats stays null until validateExcel resolves
    expect(store.canStart).toBe(false);
  });

  it("canStart is false when excel validation errored", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.authConfig.excelPath = "/bad.xlsx";
    store.excelError = "file not found";
    expect(store.canStart).toBe(false);
  });

  it("canStart stays true with remaining=0 when used rows exist (KV-loss recovery by MAC)", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.authConfig.excelPath = "/auth.xlsx";
    store.excelStats = {
      total: 10,
      used: 10,
      inProgress: 0,
      remaining: 0,
      invalid: 0,
    };
    expect(store.canStart).toBe(true);
  });

  it("canStart stays true with remaining=0 when in-progress rows exist (resume interrupted writes)", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.authConfig.excelPath = "/auth.xlsx";
    store.excelStats = {
      total: 10,
      used: 8,
      inProgress: 2,
      remaining: 0,
      invalid: 0,
    };
    expect(store.canStart).toBe(true);
  });

  it("canStart is false when the sheet has neither remaining codes nor any recorded history", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.authConfig.excelPath = "/auth.xlsx";
    store.excelStats = {
      total: 10,
      used: 0,
      inProgress: 0,
      remaining: 0,
      invalid: 10,
    };
    expect(store.canStart).toBe(false);
  });

  it("canStart is false when every slot is quarantined", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "failed";
    store.slots[0].writeUncertain = true;
    store.authConfig.excelPath = "/auth.xlsx";
    store.excelStats = {
      total: 1,
      used: 0,
      inProgress: 1,
      remaining: 0,
      invalid: 0,
    };
    expect(store.canStart).toBe(false);
  });

  it("canRetry is false when no failed slots", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    expect(store.canRetry).toBe(false);
  });

  it("canRetry is true when a slot failed and prerequisites are ready", () => {
    const store = useBatchFlashAuthStore();
    store.authConfig.excelPath = "/auth.xlsx";
    store.excelStats = {
      total: 1,
      used: 0,
      inProgress: 0,
      remaining: 1,
      invalid: 0,
    };
    store.addPorts(["COM3"]);
    store.slots[0].status = "failed";
    expect(store.canRetry).toBe(true);
  });
});

describe("completionBanner", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("shows success banner when all done", () => {
    const store = useBatchFlashAuthStore();
    store.batchStartTime = Date.now();
    store.addPorts(["COM3", "COM5"]);
    store.slots.forEach((s) => {
      s.status = "flashing";
    });
    store.handleFlashProgress({
      port: "COM3",
      event: { kind: "done", result: { ok: { elapsed_secs: 5 } } },
    });
    store.handleFlashProgress({
      port: "COM5",
      event: { kind: "done", result: { ok: { elapsed_secs: 5 } } },
    });
    expect(store.completionBanner?.kind).toBe("all-success");
  });

  it("shows partial banner on mixed outcome", () => {
    const store = useBatchFlashAuthStore();
    store.batchStartTime = Date.now();
    store.addPorts(["COM3", "COM5"]);
    store.slots.forEach((s) => {
      s.status = "flashing";
    });
    store.handleFlashProgress({
      port: "COM3",
      event: { kind: "done", result: { ok: { elapsed_secs: 5 } } },
    });
    store.handleFlashProgress({
      port: "COM5",
      event: {
        kind: "done",
        result: { err: { message: "fail", elapsed_secs: 5 } },
      },
    });
    expect(store.completionBanner?.kind).toBe("partial");
  });
});

describe("resetFlashStats", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("resets flash cumulative to zero", () => {
    const store = useBatchFlashAuthStore();
    store.cumulativeStats.flash = { total: 10, success: 8, fail: 2 };
    store.resetFlashStats();
    expect(store.cumulativeStats.flash).toEqual({
      total: 0,
      success: 0,
      fail: 0,
    });
  });
});

const slot = (
  port: string,
  status: BatchSlotState["status"],
): BatchSlotState => ({
  port,
  status,
  progress: 0,
  currentPhase: "",
});

describe("checkBatchCompletion banner", () => {
  beforeEach(() => setActivePinia(createPinia()));

  function runWith(slots: BatchSlotState[]) {
    const store = useBatchFlashAuthStore();
    store.slots = slots;
    store.batchStartTime = 1; // non-null so checkBatchCompletion proceeds
    store.currentBatchPorts = slots.map((s) => s.port);
    store.checkBatchCompletion();
    return store.completionBanner;
  }

  it.each([0, 1])(
    "distinguishes cancellation with %i completed ports",
    (done) => {
      const store = useBatchFlashAuthStore();
      store.slots = [slot("a", "authorizing"), slot("b", "authorizing")];
      store.batchStartTime = 1;
      store.currentBatchPorts = ["a", "b"];
      store.handleAuthProgress({
        port: "a",
        step: done ? "done" : "cancelled",
      });
      store.handleAuthProgress({ port: "b", step: "cancelled" });
      expect(store.completionBanner).toMatchObject({
        kind: "cancelled",
        done,
        cancelled: 2 - done,
      });
      expect(store.cumulativeStats.auth.total).toBe(done);
    },
  );

  it("all-success when every device done", () => {
    expect(runWith([slot("a", "done"), slot("b", "done")])).toEqual({
      kind: "all-success",
      count: 2,
    });
  });

  it("all-failed when every device failed", () => {
    expect(runWith([slot("a", "failed")])).toEqual({ kind: "all-failed" });
  });

  it("all-skipped when only skipped", () => {
    expect(runWith([slot("a", "skipped"), slot("b", "skipped")])).toEqual({
      kind: "all-skipped",
      count: 2,
    });
  });

  it("partial when mixed done and failed", () => {
    expect(runWith([slot("a", "done"), slot("b", "failed")])).toEqual({
      kind: "partial",
      done: 1,
      failed: 1,
    });
  });
});

describe("web-mode no-op for default firmware", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("loadDefaultFirmwareList is a silent no-op: leaves status idle, entries empty", async () => {
    const store = useBatchFlashAuthStore();
    await store.loadDefaultFirmwareList();
    expect(store.defaultFirmwareStatus).toBe("idle");
    expect(store.defaultFirmwareEntries).toHaveLength(0);
  });

  it("downloadDefaultFirmware is a silent no-op: leaves firmwarePath empty, status idle", async () => {
    const store = useBatchFlashAuthStore();
    await store.downloadDefaultFirmware("1.0.0");
    expect(store.defaultFirmwareStatus).toBe("idle");
    expect(store.defaultFirmwareEntries).toHaveLength(0);
    expect(store.firmwarePath).toBe("");
  });
});

describe("handleAuthProgress", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("reading_mac step transitions to reading_mac status", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.handleAuthProgress({ port: "COM3", step: "reading_mac" });
    expect(store.slots[0].status).toBe("reading_mac");
    expect(store.slots[0].currentPhase).toBe("reading_mac");
  });

  it("reading_auth step transitions to authorizing with phase", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.handleAuthProgress({ port: "COM3", step: "reading_auth" });
    expect(store.slots[0].status).toBe("authorizing");
    expect(store.slots[0].currentPhase).toBe("reading_auth");
  });

  it("writing_auth step transitions to authorizing with phase", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.handleAuthProgress({ port: "COM3", step: "writing_auth" });
    expect(store.slots[0].status).toBe("authorizing");
    expect(store.slots[0].currentPhase).toBe("writing_auth");
  });

  it("verifying step transitions to authorizing with phase", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.handleAuthProgress({ port: "COM3", step: "verifying" });
    expect(store.slots[0].status).toBe("authorizing");
    expect(store.slots[0].currentPhase).toBe("verifying");
  });

  it("done step: status=done, mac saved, auth cumulative incremented", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "authorizing";
    store.batchStartTime = Date.now();
    store.handleAuthProgress({
      port: "COM3",
      step: "done",
      mac: "aabbccddeeff",
      uuid: "550e8400-e29b-41d4-a716-446655440000",
    });
    expect(store.slots[0].status).toBe("done");
    expect(store.slots[0].mac).toBe("aabbccddeeff");
    expect(store.slots[0].authUuid).toBe(
      "550e8400-e29b-41d4-a716-446655440000",
    );
    expect(store.slots[0].progress).toBe(100);
    expect(store.cumulativeStats.auth.total).toBe(1);
    expect(store.cumulativeStats.auth.success).toBe(1);
    expect(store.cumulativeStats.auth.fail).toBe(0);
  });

  it("done step overrides a stale not-authorized probe flag (device is authorized now)", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    // Pre-batch read probe on an unauthorized device left this flag behind.
    store.slots[0].isAuthorized = false;
    store.slots[0].status = "authorizing";
    store.batchStartTime = Date.now();
    // Rust's done event carries mac but no uuid.
    store.handleAuthProgress({ port: "COM3", step: "done", mac: "aabbcc" });
    expect(store.slots[0].status).toBe("done");
    expect(store.slots[0].isAuthorized).toBe(true);
  });

  it("skipped step marks the device authorized and shows its existing uuid", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].isAuthorized = false;
    store.batchStartTime = Date.now();
    store.handleAuthProgress({
      port: "COM3",
      step: "skipped",
      mac: "aabbcc",
      existingUuid: "uuid-already-on-device",
    });
    expect(store.slots[0].status).toBe("skipped");
    expect(store.slots[0].isAuthorized).toBe(true);
    expect(store.slots[0].authUuid).toBe("uuid-already-on-device");
  });

  it("done step: flash cumulative NOT incremented (only auth counter goes up)", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "authorizing";
    store.batchStartTime = Date.now();
    store.handleAuthProgress({
      port: "COM3",
      step: "done",
      mac: "aabbccddeeff",
    });
    expect(store.cumulativeStats.flash.total).toBe(0);
  });

  it("failed step: status=failed, error saved, auth fail incremented", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "authorizing";
    store.batchStartTime = Date.now();
    store.handleAuthProgress({
      port: "COM3",
      step: "failed",
      error: "verify mismatch",
    });
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].error).toBe("verify mismatch");
    expect(store.cumulativeStats.auth.total).toBe(1);
    expect(store.cumulativeStats.auth.fail).toBe(1);
    expect(store.cumulativeStats.auth.success).toBe(0);
  });

  it("failed step with no error message falls back to default", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "authorizing";
    store.batchStartTime = Date.now();
    store.handleAuthProgress({ port: "COM3", step: "failed" });
    expect(store.slots[0].error).toBe("Unknown auth error");
  });

  it("handleAuthProgress sets slot status/error/mac for failed step", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "authorizing";
    store.batchStartTime = Date.now();
    store.handleAuthProgress({
      port: "COM3",
      step: "failed",
      error: "otp lock failed",
      mac: "aabbccddeeff",
    });
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].error).toBe("otp lock failed");
    expect(store.slots[0].mac).toBe("aabbccddeeff");
  });

  it("skipped step: status=skipped, mac saved, auth cumulative NOT incremented", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "authorizing";
    store.batchStartTime = Date.now();
    store.handleAuthProgress({
      port: "COM3",
      step: "skipped",
      mac: "aabbccddeeff",
      uuid: "550e8400-e29b-41d4-a716-446655440001",
    });
    expect(store.slots[0].status).toBe("skipped");
    expect(store.slots[0].mac).toBe("aabbccddeeff");
    expect(store.slots[0].authUuid).toBe(
      "550e8400-e29b-41d4-a716-446655440001",
    );
    expect(store.slots[0].currentPhase).toBe("");
    // skipped does NOT count in auth cumulative
    expect(store.cumulativeStats.auth.total).toBe(0);
  });

  it("skipped step triggers completion banner when all ports complete", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "authorizing";
    store.batchStartTime = Date.now();
    store.currentBatchPorts = ["COM3"];
    store.handleAuthProgress({
      port: "COM3",
      step: "skipped",
      mac: "aabbccddeeff",
    });
    expect(store.completionBanner?.kind).toBe("all-skipped");
  });

  it("flashing sub-step percent: updates slot progress", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "flashing";
    store.handleAuthProgress({
      port: "COM3",
      step: "flashing",
      event: { kind: "percent", value: 55 },
    });
    expect(store.slots[0].progress).toBe(55);
  });

  it("flashing sub-step done/ok: transitions to reading_mac for auth phase", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "flashing";
    store.handleAuthProgress({
      port: "COM3",
      step: "flashing",
      event: { kind: "done", result: { ok: { elapsed_secs: 10 } } },
    });
    expect(store.slots[0].status).toBe("reading_mac");
    expect(store.slots[0].progress).toBe(0);
    expect(store.slots[0].currentPhase).toBe("reading_mac");
  });

  it("ignores events for unknown ports", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    // should not throw
    store.handleAuthProgress({ port: "COM999", step: "done", mac: "aabb" });
    expect(store.slots[0].status).toBe("idle");
  });

  it("completion banner: all-success when 2 ports both done", () => {
    const store = useBatchFlashAuthStore();
    store.batchStartTime = Date.now();
    store.addPorts(["COM3", "COM5"]);
    store.slots.forEach((s) => (s.status = "authorizing"));
    store.currentBatchPorts = ["COM3", "COM5"];
    store.handleAuthProgress({ port: "COM3", step: "done", mac: "aabb" });
    expect(store.completionBanner).toBeNull(); // COM5 still active
    store.handleAuthProgress({ port: "COM5", step: "done", mac: "ccdd" });
    expect(store.completionBanner?.kind).toBe("all-success");
  });

  it("completion banner: partial when 1 done + 1 failed", () => {
    const store = useBatchFlashAuthStore();
    store.batchStartTime = Date.now();
    store.addPorts(["COM3", "COM5"]);
    store.slots.forEach((s) => (s.status = "authorizing"));
    store.currentBatchPorts = ["COM3", "COM5"];
    store.handleAuthProgress({ port: "COM3", step: "done", mac: "aabb" });
    store.handleAuthProgress({
      port: "COM5",
      step: "failed",
      error: "timeout",
    });
    expect(store.completionBanner?.kind).toBe("partial");
  });
});

describe("useBatchFlashAuthStore firmware source", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
  });

  it("defaults to local source with empty path", () => {
    const store = useBatchFlashAuthStore();
    expect(store.firmwareSource).toBe("local");
    expect(store.selectedDefaultVersion).toBe("");
  });

  it("switching source clears a previously chosen firmware path", () => {
    const store = useBatchFlashAuthStore();
    store.firmwarePath = "/tmp/local.bin";
    store.setFirmwareSource("default");
    expect(store.firmwareSource).toBe("default");
    expect(store.firmwarePath).toBe("");
  });

  it("switching back to local resets default-firmware status", () => {
    const store = useBatchFlashAuthStore();
    store.setLocalFirmwarePath("/tmp/old-chip.bin");
    store.setFirmwareSource("default");
    store.setFirmwareSource("local");
    expect(store.firmwarePath).toBe("");
    expect(store.firmwareSource).toBe("local");
    expect(store.defaultFirmwareStatus).toBe("idle");
  });
});

describe("removeSlot — additional statuses", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("cannot remove a reading_mac slot", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "reading_mac";
    store.removeSlot("COM3");
    expect(store.slots).toHaveLength(1);
  });

  it("cannot remove an authorizing slot", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "authorizing";
    store.removeSlot("COM3");
    expect(store.slots).toHaveLength(1);
  });

  it("cannot remove a failed slot", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "failed";
    store.removeSlot("COM3");
    expect(store.slots).toHaveLength(1);
  });
});

describe("slot defaults and field merging", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("initial slot has correct default fields including excelError", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    const s = store.slots[0];
    expect(s.status).toBe("idle");
    expect(s.progress).toBe(0);
    expect(s.currentPhase).toBe("");
    expect(s.mac).toBeUndefined();
    expect(s.error).toBeUndefined();
    expect(s.excelError).toBeUndefined();
  });

  it("updateSlot patch only changes named fields — mac preserved when updating phase", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].mac = "112233445566";
    store.handleAuthProgress({ port: "COM3", step: "reading_mac" });
    expect(store.slots[0].mac).toBe("112233445566");
  });

  it("excelError: undefined in patch clears the field", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].excelError = "row not found";
    store.handleAuthProgress({ port: "COM3", step: "cancelled" });
    expect(store.slots[0].excelError).toBeUndefined();
  });
});

describe("handleFlashProgress — port isolation", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("only updates the matching port", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3", "COM5"]);
    store.slots[0].status = "flashing";
    store.slots[1].status = "flashing";
    store.handleFlashProgress({
      port: "COM3",
      event: { kind: "percent", value: 75 },
    });
    expect(store.slots[0].progress).toBe(75);
    expect(store.slots[1].progress).toBe(0);
  });
});

describe("handleAuthProgress — excelError", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("skipped step propagates excelError to slot", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.batchStartTime = Date.now();
    store.handleAuthProgress({
      port: "COM3",
      step: "skipped",
      mac: "aabbccddeeff",
      excelError: "row not found in spreadsheet",
    });
    expect(store.slots[0].excelError).toBe("row not found in spreadsheet");
  });

  it("skipped step without excelError leaves excelError undefined", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.batchStartTime = Date.now();
    store.handleAuthProgress({
      port: "COM3",
      step: "skipped",
      mac: "aabbccddeeff",
    });
    expect(store.slots[0].excelError).toBeUndefined();
  });

  it("done step propagates excelError when present in event", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.batchStartTime = Date.now();
    store.handleAuthProgress({
      port: "COM3",
      step: "done",
      mac: "aabb",
      excelError: "confirm failed",
    });
    expect(store.slots[0].excelError).toBe("confirm failed");
  });
});

describe("retryFailed", () => {
  beforeEach(async () => {
    setActivePinia(createPinia());
    const store = useBatchFlashAuthStore();
    store.flashFirmware = false;
    store.authConfig.excelPath = "/auth.xlsx";
    await nextTick();
    store.excelStats = {
      total: 1,
      used: 0,
      inProgress: 0,
      remaining: 1,
      invalid: 0,
    };
  });

  it("clears excelError on failed slot", async () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "failed";
    store.slots[0].error = "some error";
    store.slots[0].excelError = "confirm_row failed";
    await store.retryFailed();
    expect(store.slots[0].excelError).toBeUndefined();
  });

  it("clears error on failed slot", async () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "failed";
    store.slots[0].error = "timeout";
    await store.retryFailed();
    expect(store.slots[0].error).toBeUndefined();
  });

  it("only resets failed slots — done and skipped are unchanged", async () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3", "COM5", "COM7"]);
    store.slots[0].status = "failed";
    store.slots[1].status = "done";
    store.slots[1].mac = "aabb";
    store.slots[2].status = "skipped";
    store.slots[2].mac = "ccdd";
    await store.retryFailed();
    expect(store.slots[0].status).toBe("idle");
    expect(store.slots[1].status).toBe("done");
    expect(store.slots[1].mac).toBe("aabb");
    expect(store.slots[2].status).toBe("skipped");
    expect(store.slots[2].mac).toBe("ccdd");
  });

  it("is a no-op when canRetry is false (no failed slots)", async () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.completionBanner = { kind: "all-success", count: 1 };
    await store.retryFailed();
    expect(store.completionBanner).not.toBeNull();
  });

  it("keeps failed diagnostics until an active batch finishes before retrying all", async () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3", "COM5"]);
    store.slots[0].status = "failed";
    store.slots[0].error = "timeout";
    store.slots[1].status = "authorizing";
    expect(store.canRetry).toBe(false);
    await store.retryFailed();
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].error).toBe("timeout");
    expect(store.slots[1].status).toBe("authorizing");
    store.slots[1].status = "done";
    expect(store.canRetry).toBe(true);
  });
});

describe("checkBatchCompletion — active slot gate", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("no-ops when any slot is still active", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3", "COM5"]);
    store.batchStartTime = Date.now();
    store.slots[0].status = "authorizing";
    store.slots[1].status = "done";
    store.checkBatchCompletion();
    expect(store.completionBanner).toBeNull();
  });

  it("banner appears only after all active slots finish", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3", "COM5"]);
    store.batchStartTime = Date.now();
    store.currentBatchPorts = ["COM3", "COM5"];
    store.slots[0].status = "authorizing";
    store.slots[1].status = "done";
    store.checkBatchCompletion();
    expect(store.completionBanner).toBeNull();
    store.slots[0].status = "done";
    store.checkBatchCompletion();
    expect(store.completionBanner?.kind).toBe("all-success");
  });
});

describe("resetAuthStats", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("resets only auth cumulative to zero, flash stats unchanged", () => {
    const store = useBatchFlashAuthStore();
    store.cumulativeStats.auth = { total: 10, success: 8, fail: 2 };
    store.cumulativeStats.flash = { total: 5, success: 4, fail: 1 };
    store.resetAuthStats();
    expect(store.cumulativeStats.auth).toEqual({
      total: 0,
      success: 0,
      fail: 0,
    });
    expect(store.cumulativeStats.flash).toEqual({
      total: 5,
      success: 4,
      fail: 1,
    });
  });

  it("subsequent auth events accumulate from zero after reset", () => {
    const store = useBatchFlashAuthStore();
    store.cumulativeStats.auth = { total: 10, success: 8, fail: 2 };
    store.resetAuthStats();
    store.addPorts(["COM3"]);
    store.batchStartTime = Date.now();
    store.handleAuthProgress({ port: "COM3", step: "done", mac: "aabb" });
    expect(store.cumulativeStats.auth.total).toBe(1);
    expect(store.cumulativeStats.auth.success).toBe(1);
  });
});

describe("addBlockedPort / removeBlockedPort", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("addBlockedPort adds to blockedPorts list", () => {
    const store = useBatchFlashAuthStore();
    store.addBlockedPort("/dev/ttyUSB0");
    expect(store.filterConfig.blockedPorts).toContain("/dev/ttyUSB0");
  });

  it("addBlockedPort removes idle slot that matches the newly blocked port", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["/dev/ttyUSB0", "/dev/ttyUSB1"]);
    store.addBlockedPort("/dev/ttyUSB0");
    expect(store.slots.map((s) => s.port)).not.toContain("/dev/ttyUSB0");
    expect(store.slots.map((s) => s.port)).toContain("/dev/ttyUSB1");
  });

  it("addBlockedPort does NOT remove an active slot", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["/dev/ttyUSB0"]);
    store.slots[0].status = "authorizing";
    store.addBlockedPort("/dev/ttyUSB0");
    expect(store.slots).toHaveLength(1);
  });

  it("addBlockedPort is idempotent — no duplicates in blocklist", () => {
    const store = useBatchFlashAuthStore();
    store.addBlockedPort("/dev/ttyUSB0");
    store.addBlockedPort("/dev/ttyUSB0");
    expect(
      store.filterConfig.blockedPorts.filter((p) => p === "/dev/ttyUSB0"),
    ).toHaveLength(1);
  });

  it("removeBlockedPort removes from blockedPorts list", () => {
    const store = useBatchFlashAuthStore();
    store.addBlockedPort("/dev/ttyUSB0");
    store.removeBlockedPort("/dev/ttyUSB0");
    expect(store.filterConfig.blockedPorts).not.toContain("/dev/ttyUSB0");
  });

  it("filterActive reflects blockedPorts non-empty state", () => {
    const store = useBatchFlashAuthStore();
    expect(store.filterActive).toBe(false);
    store.addBlockedPort("/dev/ttyUSB0");
    expect(store.filterActive).toBe(true);
    store.removeBlockedPort("/dev/ttyUSB0");
    expect(store.filterActive).toBe(false);
  });
});

describe("isBusy computed", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("is false when all slots are terminal (done / failed / skipped / idle)", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3", "COM5"]);
    store.slots[0].status = "done";
    store.slots[1].status = "failed";
    expect(store.isBusy).toBe(false);
  });

  it("is true for each active status", () => {
    for (const status of ["flashing", "reading_mac", "authorizing"] as const) {
      setActivePinia(createPinia());
      const s = useBatchFlashAuthStore();
      s.addPorts(["COM3"]);
      s.slots[0].status = status;
      expect(s.isBusy).toBe(true);
    }
  });
});

describe("cancelledAfterWrite (B1 OTP-brick safety)", () => {
  beforeEach(async () => {
    setActivePinia(createPinia());
    const store = useBatchFlashAuthStore();
    store.flashFirmware = false;
    store.authConfig.excelPath = "/auth.xlsx";
    await nextTick();
    store.excelStats = {
      total: 1,
      used: 0,
      inProgress: 0,
      remaining: 1,
      invalid: 0,
    };
  });

  it("handleAuthProgress sets cancelledAfterWrite and emits failed status when payload step is cancelled_after_write", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "authorizing";
    store.batchStartTime = Date.now();
    store.handleAuthProgress({
      port: "COM3",
      step: "cancelled_after_write",
      mac: "aabbccddeeff",
      uuid: "uuid-abc-123",
    });
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].cancelledAfterWrite).toBe(true);
    expect(store.slots[0].mac).toBe("aabbccddeeff");
    expect(store.slots[0].authUuid).toBe("uuid-abc-123");
    expect(store.slots[0].error).toBe(
      "Cancelled after auth write — device may carry credential",
    );
    expect(store.cumulativeStats.auth.total).toBe(1);
    expect(store.cumulativeStats.auth.fail).toBe(1);
  });

  it("canRetry is false when only cancelledAfterWrite slots remain", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "failed";
    store.slots[0].cancelledAfterWrite = true;
    expect(store.canRetry).toBe(false);
  });

  it("retryFailed does not reset cancelledAfterWrite slots", async () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3", "COM5"]);
    // cancelledAfterWrite slot
    store.slots[0].status = "failed";
    store.slots[0].cancelledAfterWrite = true;
    store.slots[0].error =
      "Cancelled after auth write — device may carry credential";
    // normal failed slot
    store.slots[1].status = "failed";
    store.slots[1].error = "timeout";
    await store.retryFailed();
    // cancelledAfterWrite slot must remain unchanged
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].cancelledAfterWrite).toBe(true);
    // normal failed slot must be reset to idle
    expect(store.slots[1].status).toBe("idle");
    expect(store.slots[1].error).toBeUndefined();
  });

  it("retryPort refuses to restart a cancelledAfterWrite slot", async () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "failed";
    store.slots[0].cancelledAfterWrite = true;
    store.slots[0].error =
      "Cancelled after auth write — device may carry credential";
    await store.retryPort("COM3");
    // slot must remain in failed state — not reset to idle
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].cancelledAfterWrite).toBe(true);
  });
});

describe("writeUncertain (auth command outcome safety)", () => {
  beforeEach(async () => {
    setActivePinia(createPinia());
    const store = useBatchFlashAuthStore();
    store.flashFirmware = false;
    store.authConfig.excelPath = "/auth.xlsx";
    await nextTick();
    store.excelStats = {
      total: 1,
      used: 0,
      inProgress: 0,
      remaining: 1,
      invalid: 0,
    };
  });

  it("marks a failed auth write as uncertain without claiming user cancellation", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "authorizing";
    store.handleAuthProgress({
      port: "COM3",
      step: "write_uncertain",
      mac: "aabbccddeeff",
      uuid: "uuid-abc-123",
      error: "synthetic serial write error",
    });
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].cancelledAfterWrite).toBeUndefined();
    expect(store.slots[0].writeUncertain).toBe(true);
    expect(store.slots[0].error).toBe("synthetic serial write error");
    expect(store.slots[0].mac).toBe("aabbccddeeff");
    expect(store.canRetry).toBe(false);
  });

  it("excludes uncertain slots from bulk and single-port retries", async () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3", "COM5"]);
    store.slots[0].status = "failed";
    store.slots[0].writeUncertain = true;
    store.slots[0].error = "serial send outcome uncertain";
    store.slots[1].status = "failed";
    store.slots[1].error = "pre-write timeout";

    await store.retryFailed();
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].writeUncertain).toBe(true);
    expect(store.slots[1].status).toBe("idle");

    await store.retryPort("COM3");
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].writeUncertain).toBe(true);
  });
});

describe("startBatch / cancelAll / cancelPort — web mode no-ops", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("startBatch does not throw and leaves slots unchanged", async () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["COM3"]);
    store.authConfig.excelPath = "/auth.xlsx";
    await store.startBatch();
    expect(store.slots[0].status).toBe("idle");
  });

  it("cancelAll does not throw", async () => {
    const store = useBatchFlashAuthStore();
    await expect(store.cancelAll()).resolves.toBeUndefined();
  });

  it("cancelPort does not throw", async () => {
    const store = useBatchFlashAuthStore();
    await expect(store.cancelPort("COM3")).resolves.toBeUndefined();
  });
});

describe("startBatch — firmware toggle in Tauri mode", () => {
  beforeEach(() => {
    vi.resetModules();
    setActivePinia(createPinia());
  });

  it("omits firmware fields when firmware flashing is disabled", async () => {
    const invoke = vi.fn().mockImplementation(async (cmd: string) => {
      if (cmd === "validate_excel_cmd") {
        return {
          total: 1,
          used: 0,
          inProgress: 0,
          remaining: 1,
          invalid: 0,
        };
      }
      return undefined;
    });
    vi.doMock("@/runtime", () => ({
      isTauriRuntime: () => true,
      getRuntime: () => "tauri",
    }));
    vi.doMock("@tauri-apps/api/core", () => ({ invoke }));
    vi.doMock("@/stores/batch-flash-auth-workspace", () => ({
      loadBatchFlashAuthWorkspace: vi.fn(),
      saveBatchFlashAuthCumulative: vi.fn(),
      saveBatchFlashAuthFilterConfig: vi.fn(),
      saveBatchFlashAuthFirmwareConfig: vi.fn(),
      saveBatchFlashAuthConfig: vi.fn(),
      saveBatchFlashAuthSharedConfig: vi.fn(),
    }));

    const { useBatchFlashAuthStore: useStore } =
      await import("./batch-flash-auth");
    const store = useStore();
    store.addPorts(["COM3"]);
    store.chipId = "esp32";
    store.flashFirmware = false;
    store.firmwarePath = "/path/to/fw.bin";
    store.authConfig.excelPath = "/auth.xlsx";
    store.excelStats = {
      total: 1,
      used: 0,
      inProgress: 0,
      remaining: 1,
      invalid: 0,
    };

    await vi.waitFor(() =>
      expect(invoke).toHaveBeenCalledWith("validate_excel_cmd", {
        path: "/auth.xlsx",
      }),
    );
    invoke.mockClear();
    await store.startBatch();

    expect(invoke).toHaveBeenCalledWith("batch_auth_start", {
      ports: ["COM3"],
      config: expect.objectContaining({
        firmwarePath: undefined,
        flashStartHex: undefined,
        flashEndHex: undefined,
      }),
    });
  });
});

describe("batch_auth_start rejection — slots must not hang in reading_mac", () => {
  beforeEach(() => {
    vi.resetModules();
    setActivePinia(createPinia());
  });

  async function setupStore(startError: string) {
    const invoke = vi.fn().mockImplementation(async (cmd: string) => {
      if (cmd === "batch_auth_start") throw startError;
      if (cmd === "validate_excel_cmd")
        return { total: 1, used: 0, inProgress: 0, remaining: 1, invalid: 0 };
      return undefined;
    });
    vi.doMock("@/runtime", () => ({
      isTauriRuntime: () => true,
      getRuntime: () => "tauri",
    }));
    vi.doMock("@tauri-apps/api/core", () => ({ invoke }));
    vi.doMock("@/stores/batch-flash-auth-workspace", () => ({
      loadBatchFlashAuthWorkspace: vi.fn(),
      saveBatchFlashAuthCumulative: vi.fn(),
      saveBatchFlashAuthFilterConfig: vi.fn(),
      saveBatchFlashAuthFirmwareConfig: vi.fn(),
      saveBatchFlashAuthConfig: vi.fn(),
      saveBatchFlashAuthSharedConfig: vi.fn(),
    }));
    const { useBatchFlashAuthStore: useStore } =
      await import("./batch-flash-auth");
    const store = useStore();
    store.addPorts(["COM3", "COM5"]);
    store.chipId = "esp32";
    store.flashFirmware = false;
    store.authConfig.excelPath = "/auth.xlsx";
    store.excelStats = {
      total: 1,
      used: 0,
      inProgress: 0,
      remaining: 1,
      invalid: 0,
    };
    // Prime the mocked module and let the excelPath watcher settle: the
    // store resolves "@tauri-apps/api/core" lazily, and the very first
    // resolution after vi.doMock can still yield the real module. Importing
    // it here (and flushing pending microtasks) guarantees startAuth's own
    // lazy import hits the mock.
    await import("@tauri-apps/api/core");
    await new Promise((r) => setTimeout(r, 0));
    return { store, invoke };
  }

  it("startAuth rejection with a known sentinel fails all started slots with the localized message", async () => {
    const { store } = await setupStore("excel.locked");
    await store.startAuth();
    const expected = i18n.global.t("batchFlashAuth.errors.excel.locked");
    for (const slot of store.slots) {
      expect(slot.status).toBe("failed");
      expect(slot.error).toBe(expected);
    }
  });

  it("startAuth rejection with an unknown error passes the raw string through", async () => {
    const { store } = await setupStore("some raw backend error");
    await store.startAuth();
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].error).toBe("some raw backend error");
  });

  it("retryPort rejection fails only that port", async () => {
    const { store } = await setupStore("excel.locked");
    store.slots[0].status = "failed";
    await store.retryPort("COM3");
    const expected = i18n.global.t("batchFlashAuth.errors.excel.locked");
    expect(store.slots[0].status).toBe("failed");
    expect(store.slots[0].error).toBe(expected);
    expect(store.slots[1].status).toBe("idle");
  });
});

describe("default firmware list — per-chip isolation", () => {
  beforeEach(() => {
    vi.resetModules();
    setActivePinia(createPinia());
  });

  const T5AI_MANIFEST = {
    firmwares: [
      {
        version: "1.1.0",
        chip: "t5ai",
        url: "https://x/t5ai-1.1.0.bin",
        sha256: "aa",
      },
      {
        version: "1.0.0",
        chip: "t5ai",
        url: "https://x/t5ai-1.0.0.bin",
        sha256: "bb",
      },
    ],
  };

  async function setupStore(downloadImpl?: () => Promise<string>) {
    vi.doMock("@/runtime", () => ({
      isTauriRuntime: () => true,
      getRuntime: () => "tauri",
    }));
    vi.doMock("@/stores/batch-flash-auth-workspace", () => ({
      loadBatchFlashAuthWorkspace: vi.fn(),
      saveBatchFlashAuthCumulative: vi.fn(),
      saveBatchFlashAuthFilterConfig: vi.fn(),
      saveBatchFlashAuthFirmwareConfig: vi.fn(),
      saveBatchFlashAuthConfig: vi.fn(),
      saveBatchFlashAuthSharedConfig: vi.fn(),
    }));
    vi.doMock("@/features/batch-flash-auth/auth-firmware", async () => {
      const actual = await vi.importActual<
        typeof import("@/features/batch-flash-auth/auth-firmware")
      >("@/features/batch-flash-auth/auth-firmware");
      return {
        ...actual,
        fetchAuthFirmwareManifest: vi.fn(async () => ({
          sourceId: "github" as const,
          manifest: T5AI_MANIFEST,
        })),
        downloadAuthFirmware: vi.fn(
          downloadImpl ?? (async () => "/cache/fw.bin"),
        ),
      };
    });
    const { useBatchFlashAuthStore: useStore } =
      await import("./batch-flash-auth");
    const store = useStore();
    return store;
  }

  const settle = () => new Promise((r) => setTimeout(r, 0));

  it("chip switch clears the previous chip's list and reloads for the new chip", async () => {
    const store = await setupStore();
    store.chipId = "t5ai";
    store.firmwareSource = "default";
    await settle();
    await store.loadDefaultFirmwareList();
    expect(store.defaultFirmwareEntries).toHaveLength(2);
    store.firmwarePath = "/cache/t5ai.bin";

    store.chipId = "esp32";
    await settle();
    // Manifest has no esp32 firmware: list must be empty, stale path gone.
    expect(store.defaultFirmwareEntries).toHaveLength(0);
    expect(store.firmwarePath).toBe("");
  });

  it("chip switch with a local firmware source leaves the path alone", async () => {
    const store = await setupStore();
    store.chipId = "t5ai";
    store.firmwareSource = "local";
    store.firmwarePath = "/my/local.bin";
    await settle();

    store.chipId = "esp32";
    await settle();
    expect(store.firmwarePath).toBe("/my/local.bin");
  });

  it("blocks the old binary during a version change, including retries", async () => {
    let finish!: (path: string) => void;
    const store = await setupStore(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    store.chipId = "t5ai";
    store.authorizeEnabled = false;
    store.addPorts(["COM3"]);
    store.slots[0].status = "failed";
    store.setFirmwareSource("default");
    await store.loadDefaultFirmwareList();
    const first = store.downloadDefaultFirmware("1.0.0");
    finish("/old.bin");
    await first;
    expect(store.canStart).toBe(true);
    const second = store.downloadDefaultFirmware("1.1.0");
    expect(store.firmwarePath).toBe("");
    expect(store.canStart).toBe(false);
    expect(store.canRetry).toBe(false);
    finish("/new.bin");
    await second;
    expect(store.firmwarePath).toBe("/new.bin");
    expect(store.canStart).toBe(true);
  });

  it("ignores stale completions and errors after A → B → A or local selection", async () => {
    const pending: Array<{
      resolve: (path: string) => void;
      reject: (err: Error) => void;
    }> = [];
    const store = await setupStore(
      () => new Promise((resolve, reject) => pending.push({ resolve, reject })),
    );
    store.chipId = "t5ai";
    store.setFirmwareSource("default");
    await store.loadDefaultFirmwareList();
    const a = store.downloadDefaultFirmware("1.0.0");
    const b = store.downloadDefaultFirmware("1.1.0");
    const c = store.downloadDefaultFirmware("1.0.0");
    pending[0].resolve("/stale.bin");
    await a;
    expect(store.firmwarePath).toBe("");
    expect(store.firmwareDownloadProgress).toBe(0);
    pending[2].resolve("/new.bin");
    await c;
    pending[1].reject(new Error("late failure"));
    await b;
    expect(store.firmwarePath).toBe("/new.bin");
    expect(store.defaultFirmwareStatus).toBe("ready");
    const d = store.downloadDefaultFirmware("1.1.0");
    store.setFirmwareSource("local");
    store.setLocalFirmwarePath("/local.bin");
    pending[3].resolve("/obsolete.bin");
    await d;
    expect(store.firmwarePath).toBe("/local.bin");
    expect(store.defaultFirmwareStatus).toBe("idle");
  });

  it("a download that finishes after a chip switch does not set the firmware path", async () => {
    let resolveDownload!: (path: string) => void;
    const store = await setupStore(
      () => new Promise<string>((r) => (resolveDownload = r)),
    );
    store.chipId = "t5ai";
    store.firmwareSource = "default";
    await settle();
    await store.loadDefaultFirmwareList();

    const download = store.downloadDefaultFirmware("1.1.0");
    store.chipId = "esp32";
    await settle();
    resolveDownload("/cache/t5ai-1.1.0.bin");
    await download;
    expect(store.firmwarePath).toBe("");
  });
});

describe("autoAssign — stale slot pruning in Tauri mode", () => {
  beforeEach(() => {
    vi.resetModules();
    setActivePinia(createPinia());
  });

  async function setupStore(currentPorts: string[]) {
    const invoke = vi
      .fn()
      .mockResolvedValue(currentPorts.map((path) => ({ path })));
    vi.doMock("@/runtime", () => ({
      isTauriRuntime: () => true,
      getRuntime: () => "tauri",
    }));
    vi.doMock("@tauri-apps/api/core", () => ({ invoke }));
    vi.doMock("@/stores/batch-flash-auth-workspace", () => ({
      loadBatchFlashAuthWorkspace: vi.fn(),
      saveBatchFlashAuthCumulative: vi.fn(),
      saveBatchFlashAuthFilterConfig: vi.fn(),
      saveBatchFlashAuthFirmwareConfig: vi.fn(),
      saveBatchFlashAuthConfig: vi.fn(),
      saveBatchFlashAuthSharedConfig: vi.fn(),
    }));
    const { useBatchFlashAuthStore: useStore } =
      await import("./batch-flash-auth");
    return useStore();
  }

  it("removes idle slots whose port is no longer enumerated", async () => {
    const store = await setupStore(["COM4", "COM14"]);
    store.addPorts(["COM39", "COM40"]);
    await store.autoAssign();
    expect(store.slots.map((s) => s.port)).toEqual(["COM4", "COM14"]);
  });

  it("keeps active slots even if their port disappears from enumeration", async () => {
    const store = await setupStore(["COM4"]);
    store.addPorts(["COM39", "COM40"]);
    store.slots[0].status = "authorizing";
    await store.autoAssign();
    expect(store.slots.map((s) => s.port)).toEqual(["COM39", "COM4"]);
  });

  it("removes stale done/failed slots on refresh", async () => {
    const store = await setupStore(["COM4"]);
    store.addPorts(["COM39", "COM40"]);
    store.slots[0].status = "done";
    store.slots[1].status = "failed";
    await store.autoAssign();
    expect(store.slots.map((s) => s.port)).toEqual(["COM4"]);
  });
  it("shows enumeration failure without discarding usable slots", async () => {
    const store = await setupStore(["COM3"]);
    await store.autoAssign();
    const { invoke } = await import("@tauri-apps/api/core");
    vi.mocked(invoke).mockRejectedValue(new Error("Scan refused"));
    await store.autoAssign();
    expect(store.portsError).toBe("Scan refused");
    expect(store.portsLoading).toBe(false);
    expect(store.slots.map((slot) => slot.port)).toEqual(["COM3"]);
  });
  it("distinguishes an empty scan from ports removed by filters", async () => {
    const store = await setupStore(["COM3"]);
    store.filterConfig.blockedPorts = ["COM3"];
    await store.autoAssign();
    expect(store.slots).toHaveLength(0);
    expect(store.lastScannedPorts).toEqual(["COM3"]);
    const { invoke } = await import("@tauri-apps/api/core");
    vi.mocked(invoke).mockResolvedValue([]);
    await store.autoAssign();
    expect(store.lastScannedPorts).toEqual([]);
  });
});

describe("loadPersistedData — web mode", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("is a no-op — returns without throwing", async () => {
    const store = useBatchFlashAuthStore();
    await expect(store.loadPersistedData()).resolves.toBeUndefined();
  });

  it("does not alter state", async () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "t5ai";
    store.authConfig.excelPath = "/my/path.xlsx";
    await store.loadPersistedData();
    expect(store.authConfig.excelPath).toBe("/my/path.xlsx");
  });
});

describe("dismissBanner", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("clears the completion banner", () => {
    const store = useBatchFlashAuthStore();
    store.completionBanner = { kind: "all-success", count: 1 };
    store.dismissBanner();
    expect(store.completionBanner).toBeNull();
  });
});

describe("currentStats computed", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("counts active / done / failed / skipped correctly", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["a", "b", "c", "d", "e"]);
    store.slots[0].status = "authorizing";
    store.slots[1].status = "done";
    store.slots[2].status = "failed";
    store.slots[3].status = "skipped";
    expect(store.currentStats).toEqual({
      active: 1,
      done: 1,
      failed: 1,
      skipped: 1,
    });
  });
});

describe("addPorts — cross-call deduplication", () => {
  beforeEach(() => setActivePinia(createPinia()));

  it("deduplicates ports across multiple addPorts calls", () => {
    const store = useBatchFlashAuthStore();
    store.addPorts(["/dev/ttyUSB0", "/dev/ttyUSB1"]);
    store.addPorts(["/dev/ttyUSB1", "/dev/ttyUSB2"]);
    expect(store.slots).toHaveLength(3);
    expect(store.slots.map((s) => s.port)).toEqual([
      "/dev/ttyUSB0",
      "/dev/ttyUSB1",
      "/dev/ttyUSB2",
    ]);
  });
});

describe("loadPersistedData — legacy lockOtpAfterAuth key does not leak in", () => {
  beforeEach(() => {
    vi.resetModules();
    setActivePinia(createPinia());
  });

  // OTP lock was removed to match TuyaOpen firmware; a legacy persisted
  // `lockOtpAfterAuth` key must be dropped rather than spread back into config.
  it("strips the removed field while keeping the other persisted values", async () => {
    vi.doMock("@/stores/batch-flash-auth-workspace", () => ({
      loadBatchFlashAuthWorkspace: vi.fn().mockResolvedValue({
        authConfig: {
          excelPath: "/persisted/path.xlsx",
          conflictPolicy: "overwrite",
          authStorage: "otp",
          lockOtpAfterAuth: true,
        },
        sharedConfig: {
          chipId: "t5ai",
          baudRate: 921600,
          authBaudRate: 115200,
        },
      }),
      saveBatchFlashAuthCumulative: vi.fn(),
      saveBatchFlashAuthFilterConfig: vi.fn(),
      saveBatchFlashAuthFirmwareConfig: vi.fn(),
      saveBatchFlashAuthConfig: vi.fn(),
      saveBatchFlashAuthSharedConfig: vi.fn(),
    }));
    vi.doMock("@/runtime", () => ({
      isTauriRuntime: () => true,
      getRuntime: () => "tauri",
    }));
    const { useBatchFlashAuthStore: useStore } =
      await import("./batch-flash-auth");
    const store = useStore();
    await store.loadPersistedData();
    expect(store.authConfig.excelPath).toBe("/persisted/path.xlsx");
    expect(store.authConfig.authStorage).toBe("otp");
    expect(store.authConfig.commandPrefixMode).toBe("none");
    expect(store.authConfig.customCommandPrefix).toBe("");
    expect(
      (store.authConfig as Record<string, unknown>).lockOtpAfterAuth,
    ).toBeUndefined();
  });
});

describe("authorizeEnabled — flash-only mode", () => {
  beforeEach(() => setActivePinia(createPinia()));

  function flashOnlyStore() {
    const store = useBatchFlashAuthStore();
    store.chipId = "esp32";
    store.firmwarePath = "/fw.bin";
    store.authorizeEnabled = false;
    return store;
  }

  it("opMode is flash-only when authorization is disabled", () => {
    const store = flashOnlyStore();
    expect(store.opMode).toBe("flash-only");
  });

  it("inputsValid requires firmware instead of excel in flash-only mode", () => {
    const store = flashOnlyStore();
    expect(store.inputsValid).toBe(true);
    store.firmwarePath = "";
    expect(store.inputsValid).toBe(false);
  });

  it("canStart ignores excel state in flash-only mode", () => {
    const store = flashOnlyStore();
    store.addPorts(["COM3"]);
    // no excelPath, no excelStats — would block an auth batch
    expect(store.canStart).toBe(true);
  });

  it("canStart is false in flash-only mode without a firmware", () => {
    const store = flashOnlyStore();
    store.addPorts(["COM3"]);
    store.firmwarePath = "";
    expect(store.canStart).toBe(false);
  });

  it("re-enables authorization when firmware flashing is turned off", async () => {
    const store = flashOnlyStore();
    store.flashFirmware = false;
    await nextTick();
    expect(store.authorizeEnabled).toBe(true);
  });

  it("re-enables authorization when switching to a chip without a flash plugin", async () => {
    const store = flashOnlyStore();
    store.chipId = "other";
    await nextTick();
    expect(store.authorizeEnabled).toBe(true);
  });

  it("flashing done event is terminal: slot done, flash counter incremented, auth untouched", () => {
    const store = flashOnlyStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "flashing";
    store.batchStartTime = Date.now();
    store.handleAuthProgress({
      port: "COM3",
      step: "flashing",
      event: { kind: "done", result: { ok: null } },
    });
    expect(store.slots[0].status).toBe("done");
    expect(store.slots[0].progress).toBe(100);
    expect(store.cumulativeStats.flash).toEqual({
      total: 1,
      success: 1,
      fail: 0,
    });
    expect(store.cumulativeStats.auth.total).toBe(0);
  });

  it("flashing done event drops probe leftovers (mac/uuid belong to the probed device)", () => {
    const store = flashOnlyStore();
    store.addPorts(["COM3"]);
    store.slots[0].mac = "aabbcc";
    store.slots[0].authUuid = "stale-uuid";
    store.slots[0].isAuthorized = true;
    store.slots[0].status = "flashing";
    store.batchStartTime = Date.now();
    store.handleAuthProgress({
      port: "COM3",
      step: "flashing",
      event: { kind: "done", result: { ok: null } },
    });
    expect(store.slots[0].mac).toBeUndefined();
    expect(store.slots[0].authUuid).toBeUndefined();
    expect(store.slots[0].isAuthorized).toBeUndefined();
  });

  it("failed step counts against flash stats, not auth stats", () => {
    const store = flashOnlyStore();
    store.addPorts(["COM3"]);
    store.slots[0].status = "flashing";
    store.batchStartTime = Date.now();
    store.handleAuthProgress({
      port: "COM3",
      step: "failed",
      error: "handshake timeout",
    });
    expect(store.slots[0].status).toBe("failed");
    expect(store.cumulativeStats.flash).toEqual({
      total: 1,
      success: 0,
      fail: 1,
    });
    expect(store.cumulativeStats.auth.total).toBe(0);
  });

  it("flashing done event still transitions to reading_mac when authorization is enabled", () => {
    const store = useBatchFlashAuthStore();
    store.chipId = "esp32";
    store.firmwarePath = "/fw.bin";
    store.addPorts(["COM3"]);
    store.slots[0].status = "flashing";
    store.handleAuthProgress({
      port: "COM3",
      step: "flashing",
      event: { kind: "done", result: { ok: null } },
    });
    expect(store.slots[0].status).toBe("reading_mac");
    expect(store.cumulativeStats.flash.total).toBe(0);
  });
});

describe("startAuth — flash-only in Tauri mode", () => {
  beforeEach(() => {
    vi.resetModules();
    setActivePinia(createPinia());
  });

  it("passes authorizeEnabled=false and marks slots flashing without excel checks", async () => {
    const invoke = vi.fn().mockResolvedValue(undefined);
    vi.doMock("@/runtime", () => ({
      isTauriRuntime: () => true,
      getRuntime: () => "tauri",
    }));
    vi.doMock("@tauri-apps/api/core", () => ({ invoke }));
    vi.doMock("@/stores/batch-flash-auth-workspace", () => ({
      loadBatchFlashAuthWorkspace: vi.fn(),
      saveBatchFlashAuthCumulative: vi.fn(),
      saveBatchFlashAuthFilterConfig: vi.fn(),
      saveBatchFlashAuthFirmwareConfig: vi.fn(),
      saveBatchFlashAuthConfig: vi.fn(),
      saveBatchFlashAuthSharedConfig: vi.fn(),
    }));

    const { useBatchFlashAuthStore: useStore } =
      await import("./batch-flash-auth");
    const store = useStore();
    store.addPorts(["COM3"]);
    store.chipId = "esp32";
    store.firmwarePath = "/path/to/fw.bin";
    store.authorizeEnabled = false;

    await store.startBatch();

    expect(store.slots[0].status).toBe("flashing");
    expect(invoke).toHaveBeenCalledWith("batch_auth_start", {
      ports: ["COM3"],
      config: expect.objectContaining({
        authorizeEnabled: false,
        firmwarePath: "/path/to/fw.bin",
      }),
    });
  });
});

// ── Port-manager integration ───────────────────────────────────────────────
// batch-auth must claim ports via usePortManagerStore before opening them in
// Rust, and release them once a slot reaches a terminal state. These tests
// drive the real port-manager store (no Tauri dependency) through the public
// store methods and assert ownership transitions.
describe("port-manager integration", () => {
  let authProgressCb:
    ((ev: { payload: { port: string; step: string } }) => void) | null = null;
  let readProgressCb: ((ev: unknown) => void) | null = null;

  beforeEach(() => {
    vi.resetModules();
    setActivePinia(createPinia());
    authProgressCb = null;
    readProgressCb = null;
  });

  /** Build a fresh store in Tauri mode with core+event mocked. Returns the
   *  store, the invoke spy, and a helper to emit an auth-progress event. */
  async function setupStore() {
    const invoke = vi.fn().mockImplementation(async (cmd: string) => {
      if (cmd === "validate_excel_cmd")
        return { total: 1, used: 0, inProgress: 0, remaining: 1, invalid: 0 };
      return undefined;
    });
    vi.doMock("@/runtime", () => ({
      isTauriRuntime: () => true,
      getRuntime: () => "tauri",
    }));
    vi.doMock("@tauri-apps/api/core", () => ({ invoke }));
    vi.doMock("@/composables/confirmDialog", () => ({
      showConfirmDialog: vi.fn().mockResolvedValue(false),
    }));
    vi.doMock("@tauri-apps/api/event", () => ({
      listen: vi.fn(async (_ev: string, cb: (e: unknown) => void) => {
        // Capture the auth-progress callback so tests can drive terminal states.
        if (_ev === "batch-auth-progress") {
          authProgressCb = cb as typeof authProgressCb;
        } else if (_ev === "batch-auth-read-progress") {
          readProgressCb = cb as typeof readProgressCb;
        }
        return () => {};
      }),
    }));
    vi.doMock("@/stores/batch-flash-auth-workspace", () => ({
      loadBatchFlashAuthWorkspace: vi.fn(),
      saveBatchFlashAuthCumulative: vi.fn(),
      saveBatchFlashAuthFilterConfig: vi.fn(),
      saveBatchFlashAuthFirmwareConfig: vi.fn(),
      saveBatchFlashAuthConfig: vi.fn(),
      saveBatchFlashAuthSharedConfig: vi.fn(),
    }));

    const { useBatchFlashAuthStore: useStore } =
      await import("./batch-flash-auth");
    const { usePortManagerStore: usePM } =
      await import("@/stores/port-manager");
    const store = useStore();
    const pm = usePM();
    store.addPorts(["COM3", "COM5"]);
    store.chipId = "esp32";
    store.flashFirmware = false;
    store.authConfig.excelPath = "/auth.xlsx";
    store.excelStats = {
      total: 1,
      used: 0,
      inProgress: 0,
      remaining: 1,
      invalid: 0,
    };
    await import("@tauri-apps/api/core");
    await new Promise((r) => setTimeout(r, 0));
    return { store, pm, invoke };
  }

  it("retries only eligible failures in the desktop IPC and the new run", async () => {
    const { store, pm, invoke } = await setupStore();
    store.addPorts(["COM7", "COM8", "COM9", "COM10"]);
    store.slots[0].status = "failed";
    store.slots[1].status = "done";
    store.slots[2].status = "skipped";
    store.slots[3].status = "no_code";
    store.slots[4].status = "failed";
    store.slots[4].writeUncertain = true;
    await store.retryFailed();
    expect(invoke).toHaveBeenCalledWith("batch_auth_start", {
      ports: ["COM3", "COM8"],
      config: expect.anything(),
    });
    expect(store.currentBatchPorts).toEqual(["COM3", "COM8"]);
    expect(store.slots.map((s) => s.status)).toEqual([
      "reading_mac",
      "done",
      "skipped",
      "reading_mac",
      "failed",
      "idle",
    ]);
    expect(pm.currentOwner("COM5")).toBeNull();
    store.cleanup();
  });

  it("keeps the finished slot intact while the other port is running", async () => {
    const { store, invoke } = await setupStore();
    await store.startBatch();
    store.handleAuthProgress({ port: "COM3", step: "done" });
    await store.readPort("COM3");
    expect(invoke).not.toHaveBeenCalledWith(
      "batch_auth_read_ports",
      expect.anything(),
    );
    store.handleAuthProgress({ port: "COM5", step: "done" });
    expect(store.completionBanner).toEqual({ kind: "all-success", count: 2 });
    expect(store.canArchive).toBe(true);
    store.cleanup();
  });

  it("waits for an independent read before reopening the previous batch", async () => {
    const { store, invoke } = await setupStore();
    await store.startBatch();
    store.handleAuthProgress({
      port: "COM3",
      step: "failed",
      error: "timeout",
    });
    store.handleAuthProgress({ port: "COM5", step: "done" });
    const finished = store.batchEndTime;
    expect(finished).toEqual(expect.any(Number));
    await vi.waitFor(() => expect(store.excelLoading).toBe(false));
    expect(store.readDisabledReason).toBeNull();
    await store.readPort("COM5");
    expect(store.slots[1].status).toBe("reading");
    expect(store.retryPortDisabledReason).toBe(
      "batchFlashAuth.toolbar.batchInProgress",
    );
    invoke.mockClear();
    await store.retryPort("COM3");
    expect(invoke).not.toHaveBeenCalledWith(
      "batch_auth_start",
      expect.anything(),
    );
    expect(store.batchEndTime).toBe(finished);
    expect(store.slots[0].status).toBe("failed");
    store.handleReadProgress({ port: "COM5", step: "done" });
    await store.retryPort("COM3");
    expect(invoke).toHaveBeenCalledWith("batch_auth_start", {
      config: expect.anything(),
      ports: ["COM3"],
    });
    store.cleanup();
  });

  it.each(["readAll", "readPort"] as const)(
    "rolls back %s after a rejected desktop call",
    async (action) => {
      const { store, invoke, pm } = await setupStore();
      store.slots[0].status = "done";
      invoke.mockRejectedValueOnce(new Error("port still closing"));
      await store[action]("COM3");
      expect(store.isBusy).toBe(false);
      expect(store.slots[0]).toMatchObject({
        status: "done",
        readError: "port still closing",
      });
      expect(pm.currentOwner("COM3")).toBeNull();
      expect(pm.currentOwner("COM5")).toBeNull();
      expect(store.canReadAll).toBe(true);
      store.cleanup();
    },
  );

  it("startAuth acquires free ports before invoking batch_auth_start", async () => {
    const { store, pm, invoke } = await setupStore();
    store.chipId = "other";
    store.baudRate = 921_600;
    store.authBaudRate = 230_400;
    store.authConfig.conflictPolicy = "overwrite";
    await store.startBatch();
    expect(pm.currentOwner("COM3")).toBe("batch-auth");
    expect(pm.currentOwner("COM5")).toBe("batch-auth");
    const batchStartCalls = invoke.mock.calls.filter(
      ([command]) => command === "batch_auth_start",
    );
    expect(batchStartCalls).toHaveLength(1);
    expect(batchStartCalls[0][1]).toStrictEqual({
      ports: ["COM3", "COM5"],
      config: {
        chipId: "other",
        baudRate: 921_600,
        authBaudRate: 230_400,
        firmwarePath: undefined,
        flashStartHex: undefined,
        flashEndHex: undefined,
        excelPath: "/auth.xlsx",
        conflictPolicy: "overwrite",
        authStorage: "kv",
        commandPrefix: "",
        authorizeEnabled: true,
      },
    });
  });

  it("passes a trimmed multiword custom prefix to batch start", async () => {
    const { store, invoke } = await setupStore();
    store.authConfig.commandPrefixMode = "custom";
    store.authConfig.customCommandPrefix = "  vendor auth  ";
    await store.startBatch();
    expect(invoke).toHaveBeenCalledWith("batch_auth_start", {
      ports: ["COM3", "COM5"],
      config: expect.objectContaining({ commandPrefix: "vendor auth" }),
    });
  });

  it("passes the resolved prefix when retrying one port", async () => {
    const { store, invoke } = await setupStore();
    store.authConfig.commandPrefixMode = "ap_cmd";
    store.slots[0].status = "failed";
    store.slots[0].error = "previous failure";
    await store.retryPort("COM3");
    expect(invoke).toHaveBeenCalledWith("batch_auth_start", {
      ports: ["COM3"],
      config: expect.objectContaining({ commandPrefix: "ap_cmd" }),
    });
  });

  it("does not start a batch after a custom prefix becomes invalid", async () => {
    const { store, invoke } = await setupStore();
    store.authConfig.commandPrefixMode = "custom";
    store.authConfig.customCommandPrefix = "\r\n";
    await store.startBatch();
    expect(invoke).not.toHaveBeenCalledWith(
      "batch_auth_start",
      expect.anything(),
    );
  });

  it("does not start or claim any ports when every port is occupied", async () => {
    const { store, pm, invoke } = await setupStore();
    for (const port of ["COM3", "COM5"]) {
      await pm.acquire({
        id: "serial-debug",
        port,
        onReleaseRequest: async () => true,
        onReleased: async () => {},
      });
    }

    await store.startBatch();

    expect(
      invoke.mock.calls.filter(([command]) => command === "batch_auth_start"),
    ).toHaveLength(0);
    expect(pm.currentOwner("COM3")).toBe("serial-debug");
    expect(pm.currentOwner("COM5")).toBe("serial-debug");
    expect(store.slots.map((slot) => slot.status)).toEqual([
      "skipped",
      "skipped",
    ]);
  });

  it("Read All probes only free ports and releases their claims on completion", async () => {
    const { store, pm, invoke } = await setupStore();
    store.authConfig.commandPrefixMode = "ap_cmd";
    await store.ensureListener();
    await pm.acquire({
      id: "serial-debug",
      port: "COM5",
      onReleaseRequest: async () => true,
      onReleased: async () => {},
    });

    await store.readAll();

    const readPortCalls = invoke.mock.calls.filter(
      ([command]) => command === "batch_auth_read_ports",
    );
    expect(readPortCalls).toHaveLength(1);
    expect(readPortCalls[0][1]).toStrictEqual({
      config: {
        chipId: "esp32",
        baudRate: 115_200,
        authStorage: "kv",
        commandPrefix: "ap_cmd",
      },
      ports: ["COM3"],
    });
    expect(store.slots.map((slot) => slot.status)).toEqual(["reading", "idle"]);
    expect(pm.currentOwner("COM3")).toBe("batch-auth");
    expect(pm.currentOwner("COM5")).toBe("serial-debug");
    expect(readProgressCb).not.toBeNull();

    readProgressCb!({
      payload: {
        port: "COM3",
        step: "done",
        mac: "aabbccddeeff",
        uuid: "uuid-abc-123",
      },
    });

    expect(store.slots[0].status).toBe("idle");
    expect(pm.currentOwner("COM3")).toBeNull();
    expect(pm.currentOwner("COM5")).toBe("serial-debug");
  });

  it("includes a custom prefix in read IPC and does not require an Excel sheet", async () => {
    const { store, invoke } = await setupStore();
    store.authConfig.excelPath = "";
    store.authConfig.commandPrefixMode = "custom";
    store.authConfig.customCommandPrefix = " vendor read ";
    await store.readPort("COM3");
    expect(invoke).toHaveBeenCalledWith("batch_auth_read_ports", {
      config: {
        chipId: "esp32",
        baudRate: 115_200,
        authStorage: "kv",
        commandPrefix: "vendor read",
      },
      ports: ["COM3"],
    });
  });

  it("blocks single-port and batch reads with an invalid custom prefix", async () => {
    const { store, invoke } = await setupStore();
    store.authConfig.commandPrefixMode = "custom";
    store.authConfig.customCommandPrefix = "\n";
    await store.readPort("COM3");
    await store.readAll();
    expect(invoke).not.toHaveBeenCalledWith(
      "batch_auth_read_ports",
      expect.anything(),
    );
  });

  it.each(["cancelledAfterWrite", "writeUncertain"] as const)(
    "startAuth keeps %s slots out of a later batch",
    async (flag) => {
      const { store, invoke } = await setupStore();
      store.slots[0].status = "failed";
      store.slots[0][flag] = true;
      store.slots[0].error = "authorization state uncertain";

      await store.startBatch();

      expect(store.slots[0].status).toBe("failed");
      expect(store.slots[0][flag]).toBe(true);
      expect(invoke).toHaveBeenCalledWith(
        "batch_auth_start",
        expect.objectContaining({ ports: ["COM5"] }),
      );
    },
  );

  it.each(["cancelledAfterWrite", "writeUncertain"] as const)(
    "a read-only probe does not clear %s or re-enable batch start",
    async (flag) => {
      const { store, invoke } = await setupStore();
      store.slots[0].status = "failed";
      store.slots[0][flag] = true;
      await store.readPort("COM3");
      store.handleReadProgress({
        port: "COM3",
        step: "done",
        mac: "aabbccddeeff",
        uuid: "uuid-abc-123",
      });
      expect(store.slots[0].status).toBe("idle");
      expect(store.slots[0][flag]).toBe(true);

      await store.startBatch();
      expect(invoke).toHaveBeenCalledWith(
        "batch_auth_start",
        expect.objectContaining({ ports: ["COM5"] }),
      );
    },
  );

  it("startAuth skips ports held by another owner and does not preempt them", async () => {
    const { store, pm, invoke } = await setupStore();
    // Simulate serial-debug already owning COM5.
    await pm.acquire({
      id: "serial-debug",
      port: "COM5",
      onReleaseRequest: async () => true,
      onReleased: async () => {},
    });
    await store.startBatch();
    // COM3 acquired by batch-auth; COM5 left to serial-debug (not preempted).
    expect(pm.currentOwner("COM3")).toBe("batch-auth");
    expect(pm.currentOwner("COM5")).toBe("serial-debug");
    expect(invoke).toHaveBeenCalledWith(
      "batch_auth_start",
      expect.objectContaining({ ports: ["COM3"] }),
    );
    // COM5 was marked skipped, not started.
    const com5 = store.slots.find((s) => s.port === "COM5");
    expect(com5?.status).toBe("skipped");
  });

  it("releases a port when its slot reaches a terminal auth state", async () => {
    const { store, pm } = await setupStore();
    await store.startBatch();
    expect(pm.currentOwner("COM3")).toBe("batch-auth");
    // Register listeners (captures the auth-progress callback), then drive the
    // slot to terminal "done".
    await store.ensureListener();
    expect(authProgressCb).not.toBeNull();
    authProgressCb!({ payload: { port: "COM3", step: "done" } });
    await nextTick();
    expect(pm.currentOwner("COM3")).toBeNull();
  });

  it("never yields a claimed port to a preempting requester", async () => {
    const { store, pm } = await setupStore();
    await store.startBatch();
    // Another owner tries to take COM3 from batch-auth — must be denied.
    const outcome = await pm.acquire({
      id: "flash",
      port: "COM3",
      onReleaseRequest: async () => true,
      onReleased: async () => {},
    });
    expect(outcome).toBe("denied");
    expect(pm.currentOwner("COM3")).toBe("batch-auth");
  });

  it("releases ports when batch_auth_start rejects", async () => {
    const invoke = vi.fn().mockImplementation(async (cmd: string) => {
      if (cmd === "batch_auth_start") throw "excel.locked";
      if (cmd === "validate_excel_cmd")
        return { total: 1, used: 0, inProgress: 0, remaining: 1, invalid: 0 };
      return undefined;
    });
    vi.doMock("@/runtime", () => ({
      isTauriRuntime: () => true,
      getRuntime: () => "tauri",
    }));
    vi.doMock("@tauri-apps/api/core", () => ({ invoke }));
    vi.doMock("@/composables/confirmDialog", () => ({
      showConfirmDialog: vi.fn().mockResolvedValue(false),
    }));
    vi.doMock("@/stores/batch-flash-auth-workspace", () => ({
      loadBatchFlashAuthWorkspace: vi.fn(),
      saveBatchFlashAuthCumulative: vi.fn(),
      saveBatchFlashAuthFilterConfig: vi.fn(),
      saveBatchFlashAuthFirmwareConfig: vi.fn(),
      saveBatchFlashAuthConfig: vi.fn(),
      saveBatchFlashAuthSharedConfig: vi.fn(),
    }));
    const { useBatchFlashAuthStore: useStore } =
      await import("./batch-flash-auth");
    const { usePortManagerStore: usePM } =
      await import("@/stores/port-manager");
    const store = useStore();
    const pm = usePM();
    store.addPorts(["COM3"]);
    store.chipId = "esp32";
    store.flashFirmware = false;
    store.authConfig.excelPath = "/auth.xlsx";
    store.excelStats = {
      total: 1,
      used: 0,
      inProgress: 0,
      remaining: 1,
      invalid: 0,
    };
    await import("@tauri-apps/api/core");
    await new Promise((r) => setTimeout(r, 0));
    await store.startBatch();
    // Acquired then released on rejection — no claim leaked.
    expect(pm.currentOwner("COM3")).toBeNull();
    expect(store.slots[0].status).toBe("failed");
  });

  it("readPort acquires the port transiently and releases when the probe ends", async () => {
    let readCb:
      ((ev: { payload: { port: string; step: string } }) => void) | null = null;
    const invoke = vi.fn().mockImplementation(async (cmd: string) => {
      if (cmd === "validate_excel_cmd")
        return { total: 1, used: 0, inProgress: 0, remaining: 1, invalid: 0 };
      return undefined;
    });
    vi.doMock("@/runtime", () => ({
      isTauriRuntime: () => true,
      getRuntime: () => "tauri",
    }));
    vi.doMock("@tauri-apps/api/core", () => ({ invoke }));
    vi.doMock("@/composables/confirmDialog", () => ({
      showConfirmDialog: vi.fn().mockResolvedValue(false),
    }));
    vi.doMock("@tauri-apps/api/event", () => ({
      listen: vi.fn(async (_ev: string, cb: (e: unknown) => void) => {
        if (_ev === "batch-auth-read-progress") {
          readCb = cb as typeof readCb;
        }
        return () => {};
      }),
    }));
    vi.doMock("@/stores/batch-flash-auth-workspace", () => ({
      loadBatchFlashAuthWorkspace: vi.fn(),
      saveBatchFlashAuthCumulative: vi.fn(),
      saveBatchFlashAuthFilterConfig: vi.fn(),
      saveBatchFlashAuthFirmwareConfig: vi.fn(),
      saveBatchFlashAuthConfig: vi.fn(),
      saveBatchFlashAuthSharedConfig: vi.fn(),
    }));
    const { useBatchFlashAuthStore: useStore } =
      await import("./batch-flash-auth");
    const { usePortManagerStore: usePM } =
      await import("@/stores/port-manager");
    const store = useStore();
    const pm = usePM();
    store.addPorts(["COM3"]);
    store.chipId = "esp32";
    await store.ensureListener();
    await store.readPort("COM3");
    expect(pm.currentOwner("COM3")).toBe("batch-auth");
    // Probe completes → port released.
    readCb!({ payload: { port: "COM3", step: "done" } });
    await nextTick();
    expect(pm.currentOwner("COM3")).toBeNull();
  });
});

describe("configured batch prerequisites", () => {
  let invoke: ReturnType<typeof vi.fn>;

  beforeEach(() => {
    vi.resetModules();
    setActivePinia(createPinia());
    invoke = vi.fn(async (command: string) =>
      command === "validate_excel_cmd"
        ? { total: 1, used: 0, inProgress: 0, remaining: 1, invalid: 0 }
        : undefined,
    );
    vi.doMock("@/runtime", () => ({
      isTauriRuntime: () => true,
      getRuntime: () => "tauri",
    }));
    vi.doMock("@tauri-apps/api/core", () => ({ invoke }));
  });

  async function setup() {
    const { useBatchFlashAuthStore: useStore } =
      await import("./batch-flash-auth");
    const { usePortManagerStore: usePM } = await import("./port-manager");
    const store = useStore();
    store.addPorts(["COM31"]);
    store.authConfig.excelPath = "/auth.xlsx";
    await vi.waitFor(() => expect(store.excelStats?.remaining).toBe(1));
    invoke.mockClear();
    return { store, pm: usePM() };
  }

  it.each(["startBatch", "startAuth", "retryFailed", "retryPort"] as const)(
    "%s blocks missing firmware without discarding results or claiming ports",
    async (action) => {
      const { store, pm } = await setup();
      store.slots[0].status = "failed";
      store.slots[0].error = "Keep this diagnostic";
      store.completionBanner = { kind: "partial", done: 0, failed: 1 };
      const before = JSON.stringify(store.slots);
      const banner = store.completionBanner;
      await store[action]("COM31");
      expect(invoke).not.toHaveBeenCalled();
      expect(JSON.stringify(store.slots)).toBe(before);
      expect(store.completionBanner).toBe(banner);
      expect(pm.currentOwner("COM31")).toBeNull();
      expect(store.canStart).toBe(false);
      expect(store.canRetry).toBe(false);
    },
  );

  it.each(["retryFailed", "retryPort"] as const)(
    "%s uses the same Excel gates as Start",
    async (action) => {
      const { store } = await setup();
      store.firmwarePath = "/fw.bin";
      store.slots[0].status = "failed";
      for (const state of ["pending", "invalid", "exhausted"] as const) {
        store.excelError = state === "invalid" ? "excel.locked" : null;
        store.excelStats =
          state === "pending"
            ? null
            : {
                total: 1,
                used: 0,
                inProgress: 0,
                remaining: state === "exhausted" ? 0 : 1,
                invalid: 0,
              };
        expect(store.canStart).toBe(false);
        expect(store.canRetry).toBe(false);
        await store[action]("COM31");
        expect(invoke).not.toHaveBeenCalled();
        expect(store.slots[0].status).toBe("failed");
      }
    },
  );

  it("allows a single failed port retry while another port is active", async () => {
    const { store, pm } = await setup();
    store.firmwarePath = "/fw.bin";
    store.slots[0].status = "failed";
    store.addPorts(["COM33"]);
    store.slots[1].status = "authorizing";
    expect(store.canStart).toBe(false);
    expect(store.canRetry).toBe(false);
    await store.retryPort("COM31");
    expect(invoke).toHaveBeenCalledWith("batch_auth_start", {
      ports: ["COM31"],
      config: expect.objectContaining({
        firmwarePath: "/fw.bin",
        authorizeEnabled: true,
      }),
    });
    expect(store.slots[1].status).toBe("authorizing");
    expect(pm.currentOwner("COM31")).toBe("batch-auth");
    store.cleanup();
  });

  it.each(["other", "gd32vw553", "esp32"])(
    "keeps true auth-only %s starts available without firmware",
    async (chip) => {
      const { store } = await setup();
      store.chipId = chip;
      if (chip === "esp32") store.flashFirmware = false;
      expect(store.opMode).toBe("auth-only");
      expect(store.canStart).toBe(true);
      await store.startBatch();
      expect(invoke).toHaveBeenCalledWith("batch_auth_start", {
        ports: ["COM31"],
        config: expect.objectContaining({
          firmwarePath: undefined,
          authorizeEnabled: true,
        }),
      });
      store.cleanup();
    },
  );

  it("still permits a read probe without firmware or Excel", async () => {
    const { store } = await setup();
    store.authConfig.excelPath = "";
    await nextTick();
    invoke.mockClear();
    expect(store.canReadAll).toBe(true);
    await store.readAll();
    expect(invoke).toHaveBeenCalledWith("batch_auth_read_ports", {
      ports: ["COM31"],
      config: expect.objectContaining({ chipId: "esp32" }),
    });
    store.cleanup();
  });
});

describe("Excel validation follows the selected file", () => {
  beforeEach(() => {
    vi.resetModules();
    setActivePinia(createPinia());
  });

  async function setup() {
    const pending = new Map<
      string,
      { resolve: (value: unknown) => void; reject: (error: Error) => void }
    >();
    const invoke = vi.fn((cmd: string, args: { path: string }) =>
      cmd === "validate_excel_cmd"
        ? new Promise((resolve, reject) =>
            pending.set(args.path, { resolve, reject }),
          )
        : Promise.resolve(undefined),
    );
    vi.doMock("@/runtime", () => ({
      isTauriRuntime: () => true,
      getRuntime: () => "tauri",
    }));
    vi.doMock("@tauri-apps/api/core", () => ({ invoke }));
    const { useBatchFlashAuthStore: useStore } =
      await import("./batch-flash-auth");
    const s = useStore();
    s.flashFirmware = false;
    s.addPorts(["COM31"]);
    const select = async (path: string) => {
      s.authConfig.excelPath = path;
      await vi.waitFor(() => expect(pending.has(path)).toBe(true));
    };
    const stats = (remaining: number) => ({
      total: remaining,
      used: 0,
      inProgress: 0,
      remaining,
      invalid: 0,
    });
    return { s, pending, select, stats };
  }

  it("blocks starts and drops old statistics immediately when a new file needs validation", async () => {
    const { s, pending, select, stats } = await setup();
    await select("A.xlsx");
    pending.get("A.xlsx")!.resolve(stats(100));
    await vi.waitFor(() => expect(s.canStart).toBe(true));
    await select("B.xlsx");
    expect(s.canStart).toBe(false);
    expect(s.excelStats).toBeNull();
    pending.get("B.xlsx")!.resolve(stats(3));
    await vi.waitFor(() => expect(s.excelStats?.remaining).toBe(3));
    s.cleanup();
  });

  it.each(["success", "failure"])(
    "ignores a late %s from the previously selected file",
    async (outcome) => {
      const { s, pending, select, stats } = await setup();
      await select("A.xlsx");
      await select("B.xlsx");
      pending.get("B.xlsx")!.resolve(stats(3));
      await vi.waitFor(() => expect(s.excelStats?.remaining).toBe(3));
      if (outcome === "success") pending.get("A.xlsx")!.resolve(stats(99));
      else pending.get("A.xlsx")!.reject(new Error("old failure"));
      await new Promise((r) => setTimeout(r, 0));
      expect(s.excelStats?.remaining).toBe(3);
      expect(s.excelError).toBeNull();
      expect(s.canStart).toBe(true);
      s.cleanup();
    },
  );

  it("invalidates an in-flight validation when the selected path is cleared", async () => {
    const { s, pending, select, stats } = await setup();
    await select("A.xlsx");
    s.authConfig.excelPath = "";
    await nextTick();
    pending.get("A.xlsx")!.resolve(stats(100));
    await new Promise((r) => setTimeout(r, 0));
    expect(s.excelStats).toBeNull();
    expect(s.canStart).toBe(false);
    s.cleanup();
  });
});

describe("batch serial device notifications", () => {
  const devices = { enumerate: vi.fn(), stop: vi.fn(), changed: () => {} };
  let useDeviceStore: typeof useBatchFlashAuthStore;
  beforeEach(async () => {
    vi.resetModules();
    devices.enumerate.mockReset();
    devices.stop.mockReset();
    vi.doMock("@/runtime", () => ({
      isTauriRuntime: () => false,
      getRuntime: () => "web",
    }));
    const { createSerialPortDiscovery } = await vi.importActual<
      typeof import("@/features/serial-port-indicators/discovery")
    >("@/features/serial-port-indicators/discovery");
    vi.doMock("@/features/serial-port-indicators/discovery", () => ({
      serialPortDiscovery: createSerialPortDiscovery({
        enumerate: devices.enumerate,
        async listen(changed) {
          devices.changed = changed;
          return devices.stop;
        },
      }),
    }));
    ({ useBatchFlashAuthStore: useDeviceStore } =
      await import("./batch-flash-auth"));
    setActivePinia(createPinia());
    devices.enumerate.mockResolvedValue([{ path: "COM1" }]);
  });

  it("updates idle slots, applies filters and preserves active tasks and results", async () => {
    const store = useDeviceStore();
    await store.ensureListener();
    store.addPorts(["COM1", "COM2", "COM3", "COM4"]);
    store.slots[1].status = "authorizing";
    store.slots[2].status = "done";
    store.slots[3].status = "failed";
    const active = store.slots[1];
    store.filterConfig.blockedPorts = ["COM6"];
    devices.enumerate.mockResolvedValue([{ path: "COM5" }, { path: "COM6" }]);
    devices.changed();
    await vi.waitFor(() => expect(store.portsLoading).toBe(false));
    expect(store.slots.map((slot) => slot.port)).toEqual([
      "COM2",
      "COM3",
      "COM4",
      "COM5",
    ]);
    expect(store.slots[0]).toBe(active);
    expect(store.slots[3].status).toBe("idle");
    expect(store.lastScannedPorts).toEqual(["COM5", "COM6"]);
    await store.autoAssign();
    expect(devices.enumerate).toHaveBeenCalledTimes(1);
    store.cleanup();
  });

  it("keeps usable slots on event scan failure and retries on the next event", async () => {
    const store = useDeviceStore();
    await store.ensureListener();
    store.addPorts(["COM1"]);
    devices.enumerate.mockRejectedValueOnce(new Error("Device scan failed"));
    devices.changed();
    await vi.waitFor(() => expect(store.portsError).toBe("Device scan failed"));
    expect(store.slots.map((slot) => slot.port)).toEqual(["COM1"]);
    devices.enumerate.mockResolvedValue([]);
    devices.changed();
    await vi.waitFor(() => expect(store.slots).toEqual([]));
    expect(store.portsError).toBe("");
    store.cleanup();
  });

  it("preserves a cancelled current-run slot and an uncertain write", async () => {
    const store = useDeviceStore();
    await store.ensureListener();
    store.addPorts(["COM1", "COM2", "COM3"]);
    store.currentBatchPorts = ["COM1"];
    store.slots[1].writeUncertain = true;
    devices.enumerate.mockResolvedValue([]);
    devices.changed();
    await vi.waitFor(() => expect(store.portsLoading).toBe(false));
    expect(store.slots.map((slot) => slot.port)).toEqual(["COM1", "COM2"]);
    store.cleanup();
  });

  it("subscribes once and ignores an in-flight scan after cleanup", async () => {
    const store = useDeviceStore();
    await store.ensureListener();
    await store.ensureListener();
    store.addPorts(["COM1"]);
    let finish!: (rows: { path: string }[]) => void;
    devices.enumerate.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          finish = resolve;
        }),
    );
    devices.changed();
    expect(devices.enumerate).toHaveBeenCalledTimes(1);
    store.cleanup();
    finish([{ path: "COM2" }]);
    await vi.waitFor(() => expect(devices.stop).toHaveBeenCalledTimes(1));
    expect(store.slots.map((slot) => slot.port)).toEqual(["COM1"]);
    devices.changed();
    expect(devices.enumerate).toHaveBeenCalledTimes(1);
  });

  it("releases device subscription when the store is disposed", async () => {
    const pinia = createPinia();
    setActivePinia(pinia);
    const store = useDeviceStore();
    await store.ensureListener();
    disposePinia(pinia);
    await vi.waitFor(() => expect(devices.stop).toHaveBeenCalledTimes(1));
  });
});
