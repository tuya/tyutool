import { parseHexInput } from "./hex-format";
import { MAX_FAVORITE_COMMANDS } from "./constants";
import { limitSendHistory, sendHistoryKey } from "./send-history";
import type { SendHistoryEntry } from "./types";

export function favorites(history: SendHistoryEntry[]) {
  return history
    .filter((e) => e.favorite)
    .sort((a, b) => (a.quickOrder ?? Infinity) - (b.quickOrder ?? Infinity));
}

// Keep the history's recency order independent of the panel's button order.
export function orderCommands(
  history: SendHistoryEntry[],
  ordered: SendHistoryEntry[],
) {
  const ranks = new Map(ordered.map((e, i) => [sendHistoryKey(e), i]));
  return history.map((e) =>
    e.favorite ? { ...e, quickOrder: ranks.get(sendHistoryKey(e)) } : e,
  );
}

export function saveCommand(
  history: SendHistoryEntry[],
  command: SendHistoryEntry,
  original?: SendHistoryEntry,
) {
  const list = favorites(history);
  const key = sendHistoryKey(command);
  const match = history.find((e) => sendHistoryKey(e) === key);
  if (match?.favorite && match !== original) return "duplicate";
  if (!original && list.length >= MAX_FAVORITE_COMMANDS) return "limit";
  const entry = {
    ...command,
    favorite: true,
    lastSentAt: match?.lastSentAt ?? null,
    sendCount: match?.sendCount ?? 0,
  };
  if (original) list.splice(list.indexOf(original), 1, entry);
  else list.push(entry);
  // Preserve the actual sent payload in history when editing a shortcut.
  const updated = history.map((e) =>
    e === match ? entry : e === original ? { ...e, favorite: false } : e,
  );
  if (!match) updated.unshift(entry);
  return orderCommands(limitSendHistory(updated), list);
}

export function commandBytes({
  text,
  mode,
  appendCrlf,
  singleEnding,
}: Pick<SendHistoryEntry, "text" | "mode" | "appendCrlf" | "singleEnding">) {
  if (!mode || appendCrlf === null || !text) return new Uint8Array();
  if (mode === "hex") return parseHexInput(text).bytes;
  const tail = appendCrlf
    ? "\r\n"
    : singleEnding === "CR"
      ? "\r"
      : singleEnding === "LF"
        ? "\n"
        : "";
  return new TextEncoder().encode(text + tail);
}
