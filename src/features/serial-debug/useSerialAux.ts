import { onBeforeUnmount, onMounted, ref, nextTick, useTemplateRef } from "vue";
import { useI18n } from "vue-i18n";
import { usePortManagerStore } from "@/stores/port-manager";
import { useSerialDebugStore } from "@/stores/serial-debug";
import { serialPortDiscovery } from "@/features/serial-port-indicators/discovery";
import { isTauriRuntime } from "@/runtime";
import { WsTransport } from "@/transport/ws-transport";
import { parseHexInput, hexString } from "./hex-format";
import type { DebugChunk } from "./types";

export function useSerialAux() {
  const { t } = useI18n();
  const pm = usePortManagerStore(),
    main = useSerialDebugStore();
  const ports = ref<string[]>([]),
    port = ref(""),
    baud = ref(115200);
  const draft = ref(""),
    hex = ref(false),
    output = ref(""),
    error = ref("");
  const pane = useTemplateRef<HTMLElement>("pane");
  const busy = ref(false),
    opened = ref(false),
    writing = ref(false);
  const ws = isTauriRuntime() ? null : new WsTransport();
  const owner = "serial-debug-aux";
  let epoch = 0;
  let disposed = false,
    stopScan: (() => void) | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let decoder = new TextDecoder();
  let closing: Promise<void> | undefined;
  async function scan() {
    try {
      const rows = await serialPortDiscovery.listPorts();
      ports.value = rows.map((r) => r.path);
      if (!busy.value && !opened.value && !ports.value.includes(port.value))
        port.value =
          ports.value.find((p) => p !== main.port && !pm.currentOwner(p)) ?? "";
    } catch (e) {
      error.value = String(e);
    }
  }
  onMounted(() => {
    void scan();
    stopScan = serialPortDiscovery.subscribe(() => void scan());
  });
  function append(text: string) {
    output.value = (output.value + text).slice(-16384);
    void nextTick(() => {
      if (pane.value) pane.value.scrollTop = pane.value.scrollHeight;
    });
  }
  function receive(chunk: DebugChunk) {
    const bytes = Uint8Array.from(chunk.bytes);
    if (chunk.direction === "tx") return;
    append(
      hex.value
        ? hexString(bytes) + " "
        : decoder.decode(bytes, { stream: true }),
    );
  }
  async function native<T>(name: string, args?: Record<string, unknown>) {
    const { invoke } = await import("@tauri-apps/api/core");
    return invoke<T>(name, args);
  }
  function lost(reason: string) {
    error.value = reason;
    if (opened.value) void close();
  }
  async function poll(run: number) {
    try {
      const data = await native<{
        bytes: number[];
        lost: number;
        error: string | null;
      }>("serial_aux_read");
      if (run !== epoch || !opened.value) return;
      if (data.bytes.length)
        receive({ direction: "rx", tsMs: Date.now(), bytes: data.bytes });
      if (data.lost)
        error.value = t("serialDebug.log.chunksDropped", { bytes: data.lost });
      if (data.error) {
        lost(data.error);
        return;
      }
      timer = setTimeout(() => void poll(run), 100);
    } catch (e) {
      if (run === epoch) lost(String(e));
    }
  }
  async function open() {
    if (busy.value || opened.value || !port.value) return;
    error.value = "";
    busy.value = true;
    const target = port.value;
    try {
      if (
        pm.currentOwner(target) ||
        (await pm.acquire({
          id: owner,
          port: target,
          onReleaseRequest: async () => false,
          onReleased: () => close(),
        })) !== "ok"
      ) {
        error.value = t("serialDebug.tools.busy");
        return;
      }
      const cfg = {
        port: target,
        baudRate: baud.value,
        dataBits: main.dataBits,
        stopBits: main.stopBits,
        parity: main.parity,
      };
      decoder = new TextDecoder();
      output.value = "";
      if (ws)
        await ws.serialDebugOpen(
          cfg,
          receive,
          (chunks) => chunks.forEach(receive),
          lost,
          () => {},
          ({ droppedBytes }) => {
            error.value = t("serialDebug.log.chunksDropped", {
              bytes: droppedBytes,
            });
          },
        );
      else await native("serial_aux_open", { cfg });
      opened.value = true;
      if (disposed || pm.currentOwner(target) !== owner) {
        await close();
        return;
      }
      if (!ws) void poll(++epoch);
    } catch (e) {
      error.value = String(e);
      ws?.closeCurrentConnection();
      pm.release(target, owner);
    } finally {
      busy.value = false;
    }
  }
  async function close() {
    if (closing) return closing;
    if (!opened.value) return;
    busy.value = true;
    opened.value = false;
    epoch++;
    clearTimeout(timer);
    closing = (async () => {
      try {
        if (ws) await ws.serialDebugClose();
        else await native("serial_aux_close");
      } catch (e) {
        error.value = String(e);
      } finally {
        ws?.closeCurrentConnection();
        pm.release(port.value, owner);
        busy.value = false;
        closing = undefined;
      }
    })();
    return closing;
  }
  async function send() {
    if (!opened.value || writing.value || !draft.value) return;
    const bytes = hex.value
      ? parseHexInput(draft.value).bytes
      : new TextEncoder().encode(draft.value + main.tail);
    if (!bytes.length) {
      error.value = t("serialDebug.send.invalidHex");
      return;
    }
    if (await write(bytes, draft.value)) draft.value = "";
  }
  async function write(bytes: Uint8Array, label: string) {
    if (!opened.value || busy.value || writing.value || !bytes.length)
      return false;
    const run = epoch;
    writing.value = true;
    error.value = "";
    try {
      if (ws) await ws.serialDebugSend(bytes);
      else await native("serial_aux_send", { bytes: Array.from(bytes) });
      if (run !== epoch) return false;
      append("\nTX › " + label + "\n");
      return true;
    } catch (e) {
      error.value = String(e);
      return false;
    } finally {
      writing.value = false;
    }
  }
  onBeforeUnmount(() => {
    disposed = true;
    stopScan?.();
    void close();
  });

  return {
    t,
    pm,
    main,
    ports,
    port,
    baud,
    draft,
    hex,
    output,
    error,
    busy,
    opened,
    writing,
    open,
    close,
    send,
    write,
  };
}
