import { ref } from "vue";
import { i18n } from "@/i18n";
import { showConfirmDialog } from "@/composables/confirmDialog";
import { rLog } from "@/utils/log";
import { PHASE_STYLES, phaseKey } from "@/features/firmware-flash/phase-styles";
import type {
  FlashPhase,
  OpKind,
  FlashOperationSnapshot,
  FlashFailure,
  FlashOperationResult,
} from "@/features/firmware-flash/types";
import type { FlashProgressPayload } from "@/features/firmware-flash/flash-ipc-types";

const t = i18n.global.t;

/** Stable fragments of the beken connection/verify errors, mirroring the
 *  `*_MARKER` constants in `crates/tyutool-core/src/plugins/beken/frame.rs`.
 *  The backend prose is already actionable (it is what the CLI prints); these
 *  let the GUI show the same advice in the user's language. */
const BACKEND_MESSAGE_MARKERS: ReadonlyArray<[marker: string, key: string]> = [
  [
    "did not answer the download-mode handshake",
    "flash.err.handshakeNoResponse",
  ],
  ["stopped responding after the switch to", "flash.err.baudSwitchFailed"],
  ["flash verification failed", "flash.err.verifyFailed"],
];

/** Maps a backend error message to a user-facing string. */
function mapBackendUserMessage(raw: string | undefined): string {
  const msg = raw?.trim() ?? "";
  const lower = msg.toLowerCase();
  const marker = BACKEND_MESSAGE_MARKERS.find(([m]) => lower.includes(m));
  if (marker) {
    return t(marker[1]);
  }
  const serialAccessDenied =
    lower.includes("serial i/o") &&
    (lower.includes("access is denied") ||
      lower.includes("permission denied") ||
      msg.includes("拒绝访问"));
  if (serialAccessDenied) {
    return t("flash.err.portAccessDenied");
  }
  return msg;
}

export interface FlashProgressDeps {
  appendLog: (line: string) => void;
  logOperationDuration: () => void;
  /** Teardown after an operation settles (success/error/cancel): release the
   *  serial port and sync connection state. Lives in the store. */
  onOperationSettled: () => void;
  /** Returns current authorize UUID input value (for conflict dialog). */
  getAuthorizeUuid: () => string;
  /** Returns current authorize AuthKey input value (for conflict dialog). */
  getAuthorizeAuthKey: () => string;
  /** Send user's overwrite confirmation response to backend. */
  sendAuthorizeConfirm: (confirmed: boolean) => Promise<void>;
}

/** Flash progress/phase state + the backend progress-event reducer. Owns its
 *  own refs; the store destructures them back so existing call sites stay
 *  unchanged. Cross-subsystem effects (connection teardown) are injected. */
export function useFlashProgress(deps: FlashProgressDeps) {
  const flashProgress = ref(0);
  const flashPhase = ref<FlashPhase>("idle");
  const flashMessage = ref("");
  const runningOp = ref<OpKind | null>(null);
  const operationResult = ref<FlashOperationResult | null>(null);
  let operationSnapshot: FlashOperationSnapshot | null = null;

  // The progress bar tracks only four phases. Diagnostics also need connection,
  // baud changes and the segment that was active before Done reset the bar.
  let lastPhase: string | undefined;
  let segment: FlashFailure["segment"];

  function beginOperation(snapshot: FlashOperationSnapshot): void {
    lastPhase = undefined;
    segment = undefined;
    operationSnapshot = { ...snapshot };
    operationResult.value = null;
  }

  function clearOperationResult(): void {
    operationSnapshot = null;
    operationResult.value = null;
  }

  function recordOperationResult(
    status: FlashOperationResult["status"],
    elapsedSecs: number | null,
    raw = flashMessage.value,
    phase = lastPhase,
  ): void {
    if (!operationSnapshot) return;
    operationResult.value = {
      ...operationSnapshot,
      status,
      elapsedSecs,
      message: flashMessage.value,
      ...(status === "error" && operationSnapshot.op === "flash"
        ? { failure: { raw, phase, segment } }
        : {}),
    };
    operationSnapshot = null;
  }

  // Phase-aware progress tracking
  const currentBackendPhase = ref<string | null>(null);
  const phaseProgress = ref(0);
  const phaseIndeterminate = ref(false);
  /** True while a read-only auth operation started by startAuthRead() is in flight. */
  const authOpIsRead = ref(false);

  let indeterminateTimer: ReturnType<typeof setTimeout> | null = null;
  let transferLog: string | null = null;

  function scheduleIndeterminateCheck(): void {
    cancelIndeterminateCheck();
    indeterminateTimer = setTimeout(() => {
      if (currentBackendPhase.value !== null) {
        phaseIndeterminate.value = true;
      }
    }, 2000);
  }

  function cancelIndeterminateCheck(): void {
    if (indeterminateTimer !== null) {
      clearTimeout(indeterminateTimer);
      indeterminateTimer = null;
    }
  }

  function handleFlashProgressPayload(p: FlashProgressPayload): void {
    if (p.kind === "job_summary") {
      return;
    }

    if (p.kind === "percent") {
      flashProgress.value = Math.min(100, Math.max(0, p.value));
      // Only update phase progress when we're in a registered phase
      if (currentBackendPhase.value !== null) {
        phaseIndeterminate.value = false;
        cancelIndeterminateCheck();
        phaseProgress.value = Math.min(100, Math.max(0, p.value));
      }
      if (p.value === 100 && transferLog) {
        deps.appendLog(t("flash.transferComplete", { transfer: transferLog }));
        transferLog = null;
      }
      return;
    }

    if (p.kind === "phase") {
      transferLog = null;
      const key = phaseKey(p.phase);
      lastPhase = key;
      if (
        typeof p.phase === "object" &&
        p.phase &&
        "write_segment" in p.phase
      ) {
        segment = { ...p.phase.write_segment };
      } else if (!["write", "erase", "verify"].includes(key)) {
        segment = undefined;
      }
      if (typeof p.phase === "object" && "transfer" in p.phase) {
        const { operation, address, bytes } = p.phase.transfer;
        const labels = {
          erase: t("flash.transferErase"),
          write: t("flash.transferWrite"),
          verify: t("flash.transferVerify"),
        };
        transferLog = `${labels[operation]} 0x${address.toString(16).padStart(8, "0").toUpperCase()} (${bytes.toLocaleString()} B)`;
        deps.appendLog(t("flash.transferStarted", { transfer: transferLog }));
      } else if (typeof p.phase === "object" && "write_segment" in p.phase) {
        deps.appendLog(t("flash.writeSegmentStarted", p.phase.write_segment));
      } else if (p.phase === "reboot") {
        deps.appendLog(t("flash.rebootStarted"));
      }
      if (key in PHASE_STYLES) {
        currentBackendPhase.value = key;
        phaseProgress.value = 0;
        phaseIndeterminate.value = false;
        scheduleIndeterminateCheck();
      }
      // Other unregistered phases retain the current bar state.
      return;
    }

    if (p.kind === "milestone") {
      const m = p.milestone;
      if (typeof m === "object" && "connected" in m) {
        deps.appendLog(
          `${t("flash.log.milestone.connected")}${m.connected.chip_info ? `: ${m.connected.chip_info}` : ""}`,
        );
        return;
      }
      if (typeof m === "object" && "auth_read_complete" in m) {
        const { uuid, authkey } = m.auth_read_complete;
        const copyText = `UUID:${uuid}\nAuthKey:${authkey}`;
        void showConfirmDialog({
          title: t("flash.confirm.authReadTitle"),
          message: t("flash.confirm.authReadBody", { uuid, authkey }),
          kind: "info",
          extraActionLabel: t("flash.confirm.authReadCopyCmd"),
          onExtraAction: async () => {
            try {
              await navigator.clipboard.writeText(copyText);
              deps.appendLog(t("flash.log.authReadCopied"));
            } catch (error) {
              deps.appendLog(t("flash.log.copyFailed"));
              throw error;
            }
          },
          okLabel: t("flash.confirm.authReadOk"),
          showCancel: false,
        });
        deps.appendLog(t("flash.log.authReadShown"));
        return;
      }
      if (m === "auth_read_empty") {
        void showConfirmDialog({
          title: t("flash.confirm.authReadEmptyTitle"),
          message: t("flash.confirm.authReadEmptyBody"),
          kind: "warning",
          okLabel: t("flash.confirm.authReadEmptyOk"),
          showCancel: false,
        });
        deps.appendLog(t("flash.log.authReadEmpty"));
        return;
      }
      if (typeof m === "object" && "auth_conflict" in m) {
        const {
          existing_uuid: existingUuid,
          existing_authkey: existingAuthkey,
        } = m.auth_conflict;
        const nu = deps.getAuthorizeUuid();
        const nk = deps.getAuthorizeAuthKey();
        void (async () => {
          try {
            const confirmed = await showConfirmDialog({
              title: t("flash.confirm.authOverwriteTitle"),
              message: t("flash.confirm.authOverwriteBody", {
                existingUuid,
                existingAuthkey,
                newUuid: nu,
                newAuthkey: nk,
              }),
              kind: "warning",
              okLabel: t("flash.confirm.authOverwriteOk"),
              cancelLabel: t("flash.confirm.authOverwriteCancel"),
            });
            deps.appendLog(
              confirmed
                ? t("flash.log.authOverwritePrompt")
                : t("flash.log.authOverwriteCancelled"),
            );
            await deps.sendAuthorizeConfirm(confirmed);
          } catch (e) {
            // If the dialog or invoke fails, try to unblock the auth thread with `false`.
            deps.appendLog(`auth conflict handler failed: ${String(e)}`);
            try {
              await deps.sendAuthorizeConfirm(false);
            } catch {
              // best-effort
            }
          }
        })();
        return;
      }
      if (typeof m === "object" && "flash_id_read" in m) {
        const { mid } = m.flash_id_read;
        // Same rendering as the CLI reporter's `{:#010x}` so a GUI log and a
        // CLI log quote the same Flash ID string back in a bug report.
        deps.appendLog(
          mid === null
            ? t("flash.log.milestone.flash_id_read")
            : t("flash.log.milestone.flash_id_read_with_mid", {
                mid: `0x${mid.toString(16).padStart(8, "0")}`,
              }),
        );
        return;
      }
      const milestoneKey = typeof m === "string" ? m : Object.keys(m)[0];
      const i18nKey = `flash.log.milestone.${milestoneKey}`;
      deps.appendLog(
        i18n.global.te(i18nKey) ? t(i18nKey) : `[${milestoneKey}]`,
      );
      return;
    }

    if (p.kind === "warning") {
      deps.appendLog(`⚠ ${p.message}`);
      return;
    }

    if (p.kind === "done") {
      transferLog = null;
      cancelIndeterminateCheck();
      phaseIndeterminate.value = false;
      currentBackendPhase.value = null;
      const op = runningOp.value;
      const isAuthRead = operationSnapshot?.authRead ?? authOpIsRead.value;
      runningOp.value = null;
      authOpIsRead.value = false;

      const result = p.result;
      if ("ok" in result) {
        flashPhase.value = "success";
        flashProgress.value = 100;
        if (op === "flash") {
          flashMessage.value = t("flash.msg.flashDone");
          deps.appendLog(t("flash.log.verifyOk"));
        } else if (op === "erase") {
          flashMessage.value = t("flash.msg.eraseDone");
          deps.appendLog(t("flash.log.eraseDoneLog"));
        } else if (op === "read") {
          flashMessage.value = t("flash.msg.readDone");
          deps.appendLog(t("flash.log.readDoneLog"));
        } else if (op === "authorize") {
          flashMessage.value = t(
            isAuthRead ? "flash.msg.authReadDone" : "flash.msg.authDone",
          );
          deps.appendLog(t("flash.log.authOkLog"));
        }
        rLog.info(
          `[Flash] Operation '${op}' completed in ${result.ok.elapsed_secs.toFixed(1)}s`,
        );
      } else if ("cancelled" in result) {
        flashPhase.value = "error";
        flashMessage.value = t("flash.msg.cancelled");
        rLog.info(`[Flash] Operation '${op}' cancelled`);
      } else {
        flashPhase.value = "error";
        const displayMsg = result.err.message
          ? mapBackendUserMessage(result.err.message)
          : t("flash.err.withMsg", { msg: "unknown" });
        flashMessage.value = displayMsg;
        deps.appendLog(t("flash.err.withMsg", { msg: displayMsg }));
        rLog.error(`[Flash] Operation '${op}' failed: ${flashMessage.value}`);
      }
      const outcome =
        "ok" in result
          ? result.ok
          : "cancelled" in result
            ? result.cancelled
            : result.err;
      recordOperationResult(
        "ok" in result
          ? "success"
          : "cancelled" in result
            ? "cancelled"
            : "error",
        outcome.elapsed_secs ?? null,
        "err" in result ? result.err.message : undefined,
      );
      deps.logOperationDuration();
      deps.onOperationSettled();
    }
  }

  return {
    flashProgress,
    flashPhase,
    flashMessage,
    runningOp,
    operationResult,
    beginOperation,
    clearOperationResult,
    recordOperationResult,
    currentBackendPhase,
    phaseProgress,
    phaseIndeterminate,
    authOpIsRead,
    cancelIndeterminateCheck,
    handleFlashProgressPayload,
  };
}
