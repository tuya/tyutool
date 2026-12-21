// @vitest-environment happy-dom
import { afterEach, beforeEach, describe, it, expect, vi } from "vitest";
import { i18n } from "@/i18n";

// Capture showConfirmDialog so auth_read milestone tests can assert on it
// without the real dialog singleton mutating global reactive state.
const { showConfirmDialog } = vi.hoisted(() => ({
  showConfirmDialog: vi.fn(async () => true),
}));
vi.mock("@/composables/confirmDialog", () => ({ showConfirmDialog }));

import { useFlashProgress } from "./useFlashProgress";

function make() {
  const appendLog = vi.fn();
  const logOperationDuration = vi.fn();
  const onOperationSettled = vi.fn();
  const getAuthorizeUuid = vi.fn(() => "new-uuid");
  const getAuthorizeAuthKey = vi.fn(() => "new-key");
  const sendAuthorizeConfirm = vi.fn(async (_confirmed: boolean) => {});
  const p = useFlashProgress({
    appendLog,
    logOperationDuration,
    onOperationSettled,
    getAuthorizeUuid,
    getAuthorizeAuthKey,
    sendAuthorizeConfirm,
  });
  return {
    p,
    appendLog,
    logOperationDuration,
    onOperationSettled,
    getAuthorizeUuid,
    getAuthorizeAuthKey,
    sendAuthorizeConfirm,
  };
}

describe("useFlashProgress reducer", () => {
  beforeEach(() => {
    showConfirmDialog.mockClear();
    showConfirmDialog.mockResolvedValue(true);
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("clamps percent into [0,100]", () => {
    const { p } = make();
    p.handleFlashProgressPayload({ kind: "percent", value: 150 } as never);
    expect(p.flashProgress.value).toBe(100);
    p.handleFlashProgressPayload({ kind: "percent", value: -10 } as never);
    expect(p.flashProgress.value).toBe(0);
  });

  it("ignores job_summary", () => {
    const { p } = make();
    p.handleFlashProgressPayload({ kind: "job_summary" } as never);
    expect(p.flashPhase.value).toBe("idle");
  });

  it("keeps an immutable operation snapshot and the backend elapsed time", () => {
    const { p } = make();
    const snapshot = {
      op: "read" as const,
      chipId: "t5ai",
      port: "COM3",
      baud: 123456,
      outputPath: "/original.bin",
      authRead: false,
    };
    p.beginOperation(snapshot);
    p.runningOp.value = "read";
    snapshot.port = "COM99";
    snapshot.outputPath = "/changed.bin";
    p.handleFlashProgressPayload({
      kind: "done",
      result: { ok: { elapsed_secs: 3.25 } },
    });
    expect(p.operationResult.value).toMatchObject({
      op: "read",
      port: "COM3",
      baud: 123456,
      outputPath: "/original.bin",
      elapsedSecs: 3.25,
      status: "success",
    });
    p.beginOperation({ ...snapshot, op: "flash" });
    expect(p.operationResult.value).toBeNull();
  });

  it.each(["error", "cancelled"] as const)(
    "records a distinct %s outcome",
    (status) => {
      const { p } = make();
      p.beginOperation({
        op: "erase",
        chipId: "t5ai",
        port: "COM3",
        baud: 921600,
        outputPath: null,
        authRead: false,
      });
      p.runningOp.value = "erase";
      p.handleFlashProgressPayload({
        kind: "done",
        result:
          status === "error"
            ? { err: { message: "boom", elapsed_secs: 2 } }
            : { cancelled: { elapsed_secs: 2 } },
      });
      expect(p.operationResult.value).toMatchObject({ status, elapsedSecs: 2 });
      p.clearOperationResult();
      expect(p.operationResult.value).toBeNull();
    },
  );

  it("distinguishes authorization reading without including credentials in the result", () => {
    const { p } = make();
    p.beginOperation({
      op: "authorize",
      chipId: "t5ai",
      port: "COM3",
      baud: 115200,
      outputPath: null,
      authRead: true,
    });
    p.runningOp.value = "authorize";
    p.authOpIsRead.value = true;
    p.handleFlashProgressPayload({
      kind: "milestone",
      milestone: {
        auth_read_complete: { uuid: "private-uuid", authkey: "private-key" },
      },
    });
    p.handleFlashProgressPayload({
      kind: "done",
      result: { ok: { elapsed_secs: 1 } },
    });
    expect(p.operationResult.value?.authRead).toBe(true);
    expect(p.flashMessage.value).toBe(i18n.global.t("flash.msg.authReadDone"));
    expect(JSON.stringify(p.operationResult.value)).not.toContain("private-");
  });

  it("on done/ok sets success, 100%, and runs teardown", () => {
    const { p, logOperationDuration, onOperationSettled } = make();
    p.runningOp.value = "flash";
    p.handleFlashProgressPayload({
      kind: "done",
      result: { ok: { elapsed_secs: 1.2 } },
    } as never);
    expect(p.flashPhase.value).toBe("success");
    expect(p.flashProgress.value).toBe(100);
    expect(p.runningOp.value).toBeNull();
    expect(logOperationDuration).toHaveBeenCalledOnce();
    expect(onOperationSettled).toHaveBeenCalledOnce();
  });

  it("on done/err sets error and maps the message via appendLog", () => {
    const { p, appendLog, onOperationSettled } = make();
    p.runningOp.value = "flash";
    p.handleFlashProgressPayload({
      kind: "done",
      result: { err: { message: "boom" } },
    } as never);
    expect(p.flashPhase.value).toBe("error");
    expect(appendLog).toHaveBeenCalled();
    expect(onOperationSettled).toHaveBeenCalledOnce();
  });

  it("maps serial access denied into a clearer user-facing message", () => {
    const { p, appendLog } = make();
    p.runningOp.value = "flash";
    p.handleFlashProgressPayload({
      kind: "done",
      result: { err: { message: "serial I/O: 拒绝访问。" } },
    } as never);
    const expected = i18n.global.t("flash.err.portAccessDenied");
    expect(p.flashMessage.value).toBe(expected);
    expect(appendLog).toHaveBeenCalledWith(
      i18n.global.t("flash.err.withMsg", { msg: expected }),
    );
  });

  it("maps English serial access denied into the same clearer message", () => {
    const { p } = make();
    p.runningOp.value = "flash";
    p.handleFlashProgressPayload({
      kind: "done",
      result: {
        err: { message: "serial I/O: Access is denied." },
      },
    } as never);
    expect(p.flashMessage.value).toBe(
      i18n.global.t("flash.err.portAccessDenied"),
    );
  });

  // Each case is a real message from crates/tyutool-core/src/plugins/beken/,
  // so the marker fragments stay pinned to the prose the backend emits.
  const BACKEND_ERROR_CASES: ReadonlyArray<[string, string, string]> = [
    [
      "handshake never answered",
      "T5AI did not answer the download-mode handshake — the serial port opened and 10 " +
        "reset attempts were sent, but the chip never replied, so nothing was written to it. " +
        "Check that the selected port is the board's flash UART (a USB adapter often exposes " +
        "two ports) and that the selected chip type matches the board, then power-cycle the " +
        "board and start again",
      "flash.err.handshakeNoResponse",
    ],
    [
      "link dies at the target baud rate",
      "T5AI stopped responding after the switch to 2000000 baud — it answered at 115200 " +
        "baud, so the board is connected and nothing was written to it, but the link does " +
        "not hold at 2000000. Lower the baud rate and try again (a long or unshielded " +
        "USB-serial cable will not carry the highest rates)",
      "flash.err.baudSwitchFailed",
    ],
    [
      "written data does not match the file",
      "flash verification failed: the chip reports checksum 0x12345678 where the firmware " +
        "is 0xdeadbeef, so what was written does not match the file. The write itself " +
        "reported success, which usually means an unreliable link: lower the baud rate and " +
        "flash again",
      "flash.err.verifyFailed",
    ],
  ];

  it.each(BACKEND_ERROR_CASES)(
    "maps the backend error for %s into a localized message",
    (_name, backendMessage, key) => {
      // Guard: a missing key would make t() echo the key back, and the
      // assertion below would still pass.
      expect(i18n.global.te(key)).toBe(true);
      const { p } = make();
      p.runningOp.value = "flash";
      p.handleFlashProgressPayload({
        kind: "done",
        result: { err: { message: backendMessage } },
      } as never);
      expect(p.flashMessage.value).toBe(i18n.global.t(key));
    },
  );

  it("on done/cancelled sets error and still runs teardown", () => {
    const { p, onOperationSettled } = make();
    p.runningOp.value = "erase";
    p.handleFlashProgressPayload({
      kind: "done",
      result: { cancelled: {} },
    } as never);
    expect(p.flashPhase.value).toBe("error");
    expect(onOperationSettled).toHaveBeenCalledOnce();
  });

  // ── phase transitions ──────────────────────────────────────────

  it("registers a known phase (string variant) and resets phase progress", () => {
    const { p } = make();
    p.phaseProgress.value = 42;
    p.handleFlashProgressPayload({ kind: "phase", phase: "write" } as never);
    expect(p.currentBackendPhase.value).toBe("write");
    expect(p.phaseProgress.value).toBe(0);
    expect(p.phaseIndeterminate.value).toBe(false);
  });

  it("switches from verification to writing for a segment phase", () => {
    const { p } = make();
    p.handleFlashProgressPayload({ kind: "phase", phase: "verify" } as never);
    p.phaseProgress.value = 100;
    p.handleFlashProgressPayload({
      kind: "phase",
      phase: { write_segment: { current: 1, total: 3 } },
    } as never);
    expect(p.currentBackendPhase.value).toBe("write");
    expect(p.phaseProgress.value).toBe(0);
  });

  it("logs each bounded transfer and waits without inventing percent progress", () => {
    vi.useFakeTimers();
    const { p, appendLog } = make();
    p.handleFlashProgressPayload({
      kind: "phase",
      phase: {
        transfer: { operation: "write", address: 0x08200000, bytes: 131072 },
      },
    });
    expect(p.currentBackendPhase.value).toBe("write");
    expect(appendLog).toHaveBeenCalledWith(
      expect.stringContaining("0x08200000"),
    );
    vi.advanceTimersByTime(2000);
    expect(p.phaseIndeterminate.value).toBe(true);
    expect(p.phaseProgress.value).toBe(0);
    p.handleFlashProgressPayload({ kind: "percent", value: 100 });
    expect(p.phaseIndeterminate.value).toBe(false);
    expect(appendLog).toHaveBeenCalledTimes(2);
    p.handleFlashProgressPayload({ kind: "percent", value: 100 });
    expect(appendLog).toHaveBeenCalledTimes(2);
    p.handleFlashProgressPayload({ kind: "phase", phase: "reboot" });
    expect(p.currentBackendPhase.value).toBe("reboot");
    p.cancelIndeterminateCheck();
  });

  it("ignores an unregistered string phase (handshake) and keeps bar state", () => {
    const { p } = make();
    p.currentBackendPhase.value = "write";
    p.phaseProgress.value = 70;
    p.handleFlashProgressPayload({
      kind: "phase",
      phase: "handshake",
    } as never);
    expect(p.currentBackendPhase.value).toBe("write");
    expect(p.phaseProgress.value).toBe(70);
  });

  it("percent updates phaseProgress only while inside a registered phase", () => {
    const { p } = make();
    // No phase registered yet: phaseProgress untouched
    p.handleFlashProgressPayload({ kind: "percent", value: 30 } as never);
    expect(p.flashProgress.value).toBe(30);
    expect(p.phaseProgress.value).toBe(0);

    // Enter a registered phase, then percent should drive phaseProgress
    p.handleFlashProgressPayload({ kind: "phase", phase: "write" } as never);
    p.handleFlashProgressPayload({ kind: "percent", value: 55 } as never);
    expect(p.flashProgress.value).toBe(55);
    expect(p.phaseProgress.value).toBe(55);
    expect(p.phaseIndeterminate.value).toBe(false);
  });

  // ── indeterminate timer ─────────────────────────────────────────

  it("flips phaseIndeterminate after 2s of no percent while in a phase", () => {
    vi.useFakeTimers();
    try {
      const { p } = make();
      p.handleFlashProgressPayload({ kind: "phase", phase: "write" } as never);
      expect(p.phaseIndeterminate.value).toBe(false);
      vi.advanceTimersByTime(2000);
      expect(p.phaseIndeterminate.value).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  it("a percent tick cancels the pending indeterminate flip", () => {
    vi.useFakeTimers();
    try {
      const { p } = make();
      p.handleFlashProgressPayload({ kind: "phase", phase: "write" } as never);
      p.handleFlashProgressPayload({ kind: "percent", value: 10 } as never);
      vi.advanceTimersByTime(2000);
      expect(p.phaseIndeterminate.value).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it("cancelIndeterminateCheck stops a pending flip", () => {
    vi.useFakeTimers();
    try {
      const { p } = make();
      p.handleFlashProgressPayload({ kind: "phase", phase: "write" } as never);
      p.cancelIndeterminateCheck();
      vi.advanceTimersByTime(2000);
      expect(p.phaseIndeterminate.value).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  // ── milestones ──────────────────────────────────────────────────

  // `verify_passed` is deliberately un-translated here: it must stay a milestone
  // with no `flash.log.milestone.*` key so the fallback path keeps being tested.
  // (`handshake_complete` used to play this role until it got a real key.)
  it("string milestone with no i18n key logs a bracketed fallback", () => {
    const { p, appendLog } = make();
    p.handleFlashProgressPayload({
      kind: "milestone",
      milestone: "future_milestone",
    } as never);
    expect(appendLog).toHaveBeenCalledWith("[future_milestone]");
  });

  it("string milestone with an i18n key logs the translated text", () => {
    const { p, appendLog } = make();
    p.handleFlashProgressPayload({
      kind: "milestone",
      milestone: "handshake_complete",
    } as never);
    // Not the `[handshake_complete]` fallback — a real translation. (Locale
    // resolves from the environment, so compare against the same lookup the
    // other tests in this file use.)
    expect(appendLog).toHaveBeenCalledWith(
      i18n.global.t("flash.log.milestone.handshake_complete"),
    );
  });

  it("flash_id_read milestone logs the MID as 0x-padded hex", () => {
    const { p, appendLog } = make();
    p.handleFlashProgressPayload({
      kind: "milestone",
      milestone: { flash_id_read: { mid: 0xc86015 } },
    } as never);
    expect(appendLog).toHaveBeenCalledWith(
      i18n.global.t("flash.log.milestone.flash_id_read_with_mid", {
        mid: "0x00c86015",
      }),
    );
  });

  it("flash_id_read milestone without a MID falls back to the plain text", () => {
    const { p, appendLog } = make();
    p.handleFlashProgressPayload({
      kind: "milestone",
      milestone: { flash_id_read: { mid: null } },
    } as never);
    expect(appendLog).toHaveBeenCalledWith(
      i18n.global.t("flash.log.milestone.flash_id_read"),
    );
  });

  it("connected milestone logs the device information", () => {
    const { p, appendLog } = make();
    p.handleFlashProgressPayload({
      kind: "milestone",
      milestone: { connected: { chip_info: "BK7231N" } },
    } as never);
    expect(appendLog).toHaveBeenCalledWith(
      `${i18n.global.t("flash.log.milestone.connected")}: BK7231N`,
    );
  });

  it("auth_read_complete milestone shows the secure modal and logs", () => {
    const { p, appendLog } = make();
    p.handleFlashProgressPayload({
      kind: "milestone",
      milestone: {
        auth_read_complete: { uuid: "uuid-123", authkey: "key-456" },
      },
    } as never);
    expect(showConfirmDialog).toHaveBeenCalledTimes(1);
    expect(showConfirmDialog).toHaveBeenCalledWith(
      expect.objectContaining({ showCancel: false }),
    );
    expect(appendLog).toHaveBeenCalled();
  });

  it("auth_read_empty milestone shows a warning modal and logs", () => {
    const { p, appendLog } = make();
    p.handleFlashProgressPayload({
      kind: "milestone",
      milestone: "auth_read_empty",
    } as never);
    expect(showConfirmDialog).toHaveBeenCalledWith(
      expect.objectContaining({ kind: "warning", showCancel: false }),
    );
    expect(appendLog).toHaveBeenCalled();
  });

  it("auth_conflict milestone shows confirm dialog and calls sendAuthorizeConfirm", async () => {
    showConfirmDialog.mockResolvedValueOnce(true);
    const { p, sendAuthorizeConfirm } = make();
    p.handleFlashProgressPayload({
      kind: "milestone",
      milestone: {
        auth_conflict: {
          existing_uuid: "old-uuid",
          existing_authkey: "old-key",
        },
      },
    } as never);
    // The handler is async inside a void IIFE; flush the microtask queue
    await Promise.resolve();
    await Promise.resolve();
    expect(showConfirmDialog).toHaveBeenCalledWith(
      expect.objectContaining({ kind: "warning" }),
    );
    expect(sendAuthorizeConfirm).toHaveBeenCalledWith(true);
  });

  // ── warning ─────────────────────────────────────────────────────

  it("warning is logged with a warning glyph prefix", () => {
    const { p, appendLog } = make();
    p.handleFlashProgressPayload({
      kind: "warning",
      message: "press boot button",
    } as never);
    expect(appendLog).toHaveBeenCalledWith("⚠ press boot button");
  });

  // ── done variants for non-flash ops ─────────────────────────────

  it("done/ok sets the op-specific success message (erase, read, authorize)", () => {
    for (const op of ["erase", "read", "authorize"] as const) {
      const { p } = make();
      p.runningOp.value = op;
      p.handleFlashProgressPayload({
        kind: "done",
        result: { ok: { elapsed_secs: 0.5 } },
      } as never);
      expect(p.flashPhase.value).toBe("success");
      expect(p.flashMessage.value).not.toBe("");
    }
  });

  it("done clears phase state and resets authOpIsRead", () => {
    const { p } = make();
    p.runningOp.value = "authorize";
    p.authOpIsRead.value = true;
    p.handleFlashProgressPayload({ kind: "phase", phase: "write" } as never);
    p.handleFlashProgressPayload({
      kind: "done",
      result: { ok: { elapsed_secs: 1 } },
    } as never);
    expect(p.currentBackendPhase.value).toBeNull();
    expect(p.phaseIndeterminate.value).toBe(false);
    expect(p.authOpIsRead.value).toBe(false);
  });

  it("done/err with no message still sets error and logs", () => {
    const { p, appendLog } = make();
    p.runningOp.value = "flash";
    p.handleFlashProgressPayload({
      kind: "done",
      result: { err: { message: "" } },
    } as never);
    expect(p.flashPhase.value).toBe("error");
    expect(appendLog).toHaveBeenCalled();
  });
});
