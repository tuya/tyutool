import { computed, ref, watch } from "vue";
import { MAX_FAVORITE_COMMANDS } from "./constants";
import type { SendMode, SendHistoryEntry } from "./types";
import { commandBytes, favorites, orderCommands } from "./quick-commands";
import {
  limitSendHistory,
  recordSendHistory,
  sendHistoryKey,
} from "@/features/serial-debug/send-history";

/** A completed write may update history, but only its own draft can be cleared. */
export function useSerialDebugSend(deps: {
  canSend: () => boolean;
  write: (bytes: Uint8Array) => Promise<void>;
  reportFailure: (message: string) => Promise<void>;
}) {
  const sendMode = ref<SendMode>("ascii");
  const sendAppendCrlf = ref(true);
  const singleEnding = ref<"CR" | "LF">();
  const ending = computed({
    get: () => (sendAppendCrlf.value ? "CRLF" : (singleEnding.value ?? "none")),
    set: (v: string) => {
      sendAppendCrlf.value = v === "CRLF";
      singleEnding.value = v === "CR" || v === "LF" ? v : undefined;
    },
  });
  const tail = computed(
    () => ({ CRLF: "\r\n", CR: "\r", LF: "\n", none: "" })[ending.value] ?? "",
  );
  const sendInput = ref("");
  const sendHistory = ref<SendHistoryEntry[]>([]);
  const sending = ref(false);
  const sendError = ref<
    { kind: "invalidHex" } | { kind: "failed"; message: string } | null
  >(null);
  let sendDraftRevision = 0;
  watch(
    [sendInput, sendMode, sendAppendCrlf, singleEnding],
    () => {
      sendDraftRevision += 1;
      sendError.value = null;
    },
    { flush: "sync" },
  );

  async function send(
    keepDraft = false,
    command?: SendHistoryEntry,
  ): Promise<boolean> {
    if (!deps.canSend() || sending.value) return false;
    if (command && (!command.mode || command.appendCrlf === null)) return false;
    const raw = command?.text ?? sendInput.value;
    if (!raw) return false;
    const mode = command?.mode ?? sendMode.value;
    const appendCrlf = command?.appendCrlf ?? sendAppendCrlf.value;
    const single = command ? command.singleEnding : singleEnding.value;
    const draftRevision = sendDraftRevision;
    sending.value = true;
    sendError.value = null;
    try {
      const bytes = commandBytes({
        text: raw,
        mode,
        appendCrlf,
        singleEnding: single,
      });
      if (!bytes.length) {
        sendError.value = { kind: "invalidHex" };
        return false;
      }
      await deps.write(bytes);
      sendHistory.value = recordSendHistory(
        sendHistory.value,
        raw,
        mode,
        appendCrlf,
        Date.now(),
        single,
      );
      if (!command && !keepDraft && sendDraftRevision === draftRevision)
        sendInput.value = "";
      return true;
    } catch (e) {
      const msg = e instanceof Error ? e.message : String(e);
      if (sendDraftRevision === draftRevision)
        sendError.value = { kind: "failed", message: msg };
      await deps.reportFailure(msg);
      return false;
    } finally {
      sending.value = false;
    }
  }

  function toggleFavoriteCommand(key: string): boolean {
    const entry = sendHistory.value.find(
      (item) => sendHistoryKey(item) === key,
    );
    if (!entry) return false;
    if (
      !entry.favorite &&
      sendHistory.value.filter((item) => item.favorite).length >=
        MAX_FAVORITE_COMMANDS
    )
      return false;
    sendHistory.value = limitSendHistory(
      sendHistory.value.map((item) =>
        item === entry ? { ...item, favorite: !item.favorite } : item,
      ),
    );
    sendHistory.value = orderCommands(
      sendHistory.value,
      favorites(sendHistory.value),
    );
    return true;
  }

  function renameHistoryCommand(key: string, name: string): void {
    sendHistory.value = sendHistory.value.map((item) =>
      sendHistoryKey(item) === key
        ? { ...item, name: name.trim().slice(0, 80) }
        : item,
    );
  }

  function deleteHistoryCommand(key: string): void {
    sendHistory.value = sendHistory.value.filter(
      (item) => sendHistoryKey(item) !== key,
    );
  }

  return {
    sendMode,
    sendAppendCrlf,
    singleEnding,
    ending,
    tail,
    sendInput,
    sendHistory,
    sending,
    sendError,
    send,
    toggleFavoriteCommand,
    renameHistoryCommand,
    deleteHistoryCommand,
  };
}
