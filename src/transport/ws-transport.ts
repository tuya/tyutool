/**
 * WebSocket transport for browser-mode flashing.
 *
 * Connects to the local tyutool-cli serve process on the current page host.
 * Used automatically when isTauriRuntime() === false.
 */

import type { ChipProbeResult } from "@/bindings/ChipProbeResult";
import type { JieliDeviceInfo } from "@/bindings/JieliDeviceInfo";
import type {
  FlashJobPayload,
  QioPartition,
  FlashProgressPayload,
} from "@/features/firmware-flash/flash-ipc-types";
import type {
  SerialDebugFilterPage,
  SerialDebugSessionPage,
  SerialDebugFilterUpdatePayload,
} from "@/features/serial-debug/types";
import type { TauriSerialPortRow } from "@/utils/serial-port-label";
import { platform } from "@/platform";
import { i18n } from "@/i18n";

const WS_PORT = "9527";

type WsReply = { type: string; request_id?: string | null; message?: string };

// Older serve versions reject the command during deserialization, before
// reading request_id or starting any device I/O. Match the rejected command
// itself, never a name in the list of expected variants.
function rejectsDeviceInfo(msg: WsReply): boolean {
  return (
    msg.request_id == null &&
    msg.type === "error" &&
    typeof msg.message === "string" &&
    msg.message.startsWith("unknown variant `jieli_device_info`")
  );
}

function belongsToRequest(msg: WsReply): boolean {
  return msg.request_id != null || rejectsDeviceInfo(msg);
}

function wsUrl(): string {
  const injected = platform.getWsUrl();
  if (injected) return injected;
  const host =
    typeof window !== "undefined" && window.location.hostname
      ? window.location.hostname
      : "127.0.0.1";
  return `ws://${host}:${WS_PORT}`;
}

export interface WsProgressEvent {
  payload: FlashProgressPayload;
  fileContent?: { name: string; content: string } | null;
}

export class WsTransport {
  async listSwdProbes(
    python: string,
  ): Promise<Array<{ id: string; label: string }>> {
    return this.requestData(
      { type: "list_swd_probes", python },
      "swd_probes",
      "probes",
    );
  }

  async previewQio(file: File, swd: boolean): Promise<QioPartition[]> {
    const content = bufferToBase64(await file.arrayBuffer());
    return this.requestData(
      { type: "preview_qio", content, swd },
      "qio_preview",
      "partitions",
    );
  }

  private async requestData<T>(
    request:
      | { type: "probe_chip"; port: string | null }
      | { type: "jieli_device_info"; port: string; baud: number }
      | { type: "list_swd_probes"; python: string }
      | { type: "preview_qio"; content: string; swd: boolean },
    responseType: string,
    field: "probes" | "partitions" | "result",
  ): Promise<T> {
    const ws = await this.connect();
    const requestId = this.newRequestId(request.type);
    return new Promise((resolve, reject) => {
      const finish = () => {
        clearTimeout(timer);
        ws.removeEventListener("message", handler);
        ws.removeEventListener("close", closed);
        ws.removeEventListener("error", closed);
      };
      const closed = () => {
        finish();
        reject(new Error("Local request connection closed"));
      };
      // The probe owns the serial port until the bounded worker finishes.
      // A UI timer cannot interrupt a blocking driver call.
      const timer =
        request.type === "probe_chip" || request.type === "jieli_device_info"
          ? undefined
          : setTimeout(() => {
              finish();
              reject(new Error("Local request timed out"));
            }, 65000);
      const handler = (event: MessageEvent) => {
        let msg: {
          type: string;
          request_id?: string;
          result?: T;
          probes?: T;
          partitions?: T;
          message?: string;
        };
        try {
          msg = JSON.parse(event.data as string) as typeof msg;
        } catch {
          return;
        }
        if (request.type === "jieli_device_info" && rejectsDeviceInfo(msg)) {
          finish();
          reject(new Error("serveOutdated"));
          return;
        }
        if (msg.request_id !== requestId) return;
        if (msg.type === responseType) {
          finish();
          const result = msg[field];
          if (result) resolve(result);
          else reject(new Error("Missing response data"));
        } else if (msg.type === "error") {
          finish();
          reject(new Error(msg.message));
        }
      };
      ws.addEventListener("message", handler);
      ws.addEventListener("close", closed);
      ws.addEventListener("error", closed);
      try {
        ws.send(
          JSON.stringify({
            ...request,
            request_id: requestId,
          }),
        );
      } catch (error) {
        finish();
        reject(error);
      }
    });
  }
  private connectedBefore = false;
  private sessionListeners = new Set<() => void>();
  private filterListeners = new Set<
    (payload: SerialDebugFilterUpdatePayload) => void
  >();

  onSessionReplaced(cb: () => void) {
    this.sessionListeners.add(cb);
    return () => {
      this.sessionListeners.delete(cb);
    };
  }

  onSerialDebugFilterUpdated(
    cb: (payload: SerialDebugFilterUpdatePayload) => void,
  ) {
    this.filterListeners.add(cb);
    this.ws?.addEventListener("message", this.handleSessionEvent);
    return () => {
      this.filterListeners.delete(cb);
      if (!this.filterListeners.size && !this.serialPortsChanged.size)
        this.ws?.removeEventListener("message", this.handleSessionEvent);
    };
  }

  private serialPortsChanged = new Set<() => void>();

  async onSerialPortsChanged(callback: () => void): Promise<() => void> {
    this.serialPortsChanged.add(callback);
    try {
      const ws = await this.connect();
      ws.removeEventListener("message", this.handleSessionEvent);
      ws.addEventListener("message", this.handleSessionEvent);
    } catch (error) {
      this.serialPortsChanged.delete(callback);
      throw error;
    }
    return () => {
      this.serialPortsChanged.delete(callback);
      if (!this.serialPortsChanged.size && !this.filterListeners.size) {
        this.ws?.removeEventListener("message", this.handleSessionEvent);
      }
    };
  }

  private handleSessionEvent = (event: MessageEvent) => {
    let message: { type?: string } & Partial<SerialDebugFilterUpdatePayload>;
    try {
      message = JSON.parse(event.data as string) as typeof message;
    } catch {
      return;
    }
    if (
      message.type === "serial_debug_filter_updated" &&
      message.def &&
      message.stats
    ) {
      for (const cb of this.filterListeners)
        cb({ def: message.def, stats: message.stats });
    }
    if (message.type === "serial_ports_changed") {
      for (const callback of this.serialPortsChanged) callback();
    }
  };

  private ws: WebSocket | null = null;
  private connectPromise: Promise<WebSocket> | null = null;
  private activeSerialDebugChunkHandler: ((ev: MessageEvent) => void) | null =
    null;
  private detachDisconnect?: () => void;
  private activeSerialDebugCloseResolve: (() => void) | null = null;
  private serialDebugClosePromise: Promise<void> | null = null;
  private nextRequestId = 1;

  private newRequestId(prefix: string): string {
    const id = `${prefix}-${this.nextRequestId}`;
    this.nextRequestId += 1;
    return id;
  }

  closeCurrentConnection(): void {
    const ws = this.ws;
    this.ws = null;
    this.connectPromise = null;
    if (
      ws &&
      (ws.readyState === WebSocket.OPEN ||
        ws.readyState === WebSocket.CONNECTING)
    ) {
      ws.close();
    }
  }

  private async connect(): Promise<WebSocket> {
    if (this.ws?.readyState === WebSocket.OPEN) return this.ws;
    if (this.connectPromise) return this.connectPromise;

    this.connectPromise = new Promise<WebSocket>((resolve, reject) => {
      const url = wsUrl();
      const ws = new WebSocket(url);
      this.ws = ws;
      if (this.serialPortsChanged.size || this.filterListeners.size) {
        ws.addEventListener("message", this.handleSessionEvent);
      }
      const timeout = setTimeout(() => {
        fail();
        ws.close();
      }, 10000);
      const fail = () => {
        clearTimeout(timeout);
        ws.removeEventListener("message", this.handleSessionEvent);
        if (this.ws === ws) {
          this.ws = null;
          this.connectPromise = null;
        }
        reject(new Error(i18n.global.t("serialDebug.tools.offline")));
      };
      ws.onopen = () => {
        if (this.ws !== ws) {
          ws.close();
          return;
        }
        clearTimeout(timeout);
        this.connectPromise = null;
        resolve(ws);
        // serve owns one archive per socket, even between port opens.
        if (this.connectedBefore) {
          for (const cb of this.sessionListeners) cb();
        }
        this.connectedBefore = true;
      };
      ws.onerror = fail;
      ws.onclose = () => {
        fail();
      };
    });

    return this.connectPromise;
  }

  async isAvailable(): Promise<boolean> {
    try {
      await this.connect();
      return true;
    } catch {
      return false;
    }
  }

  async probeChip(port: string | null): Promise<ChipProbeResult> {
    return this.requestData(
      { type: "probe_chip", port },
      "probe_chip_result",
      "result",
    );
  }

  async jieliDeviceInfo(port: string, baud: number): Promise<JieliDeviceInfo> {
    return this.requestData(
      { type: "jieli_device_info", port, baud },
      "jieli_device_info_result",
      "result",
    );
  }

  async deviceReset(port: string, chipId: string): Promise<void> {
    const ws = await this.connect();
    return new Promise((resolve, reject) => {
      const finish = (fn: () => void) => {
        clearTimeout(timeout);
        ws.removeEventListener("message", handler);
        fn();
      };

      const timeout = setTimeout(() => {
        ws.removeEventListener("message", handler);
        reject(new Error(i18n.global.t("flash.log.deviceResetTimeout")));
      }, 15000);

      const handler = (ev: MessageEvent) => {
        let msg: {
          type: string;
          request_id?: string;
          ok?: boolean;
          error?: string;
          message?: string;
        };
        try {
          msg = JSON.parse(ev.data as string) as typeof msg;
        } catch {
          return;
        }
        if (belongsToRequest(msg)) return;
        if (msg.type === "error") {
          finish(() => reject(new Error(msg.message ?? "server error")));
          return;
        }
        if (msg.type === "device_reset_result") {
          finish(() => {
            if (msg.ok) {
              resolve();
            } else {
              reject(new Error(msg.error ?? "device reset failed"));
            }
          });
        }
      };
      ws.addEventListener("message", handler);
      ws.send(JSON.stringify({ type: "device_reset", port, chip_id: chipId }));
    });
  }

  async serialDebugDeviceReset(chipId: string): Promise<void> {
    const ws = await this.connect();
    return new Promise((resolve, reject) => {
      const finish = (fn: () => void) => {
        clearTimeout(timeout);
        ws.removeEventListener("message", handler);
        fn();
      };

      const timeout = setTimeout(() => {
        ws.removeEventListener("message", handler);
        reject(
          new Error(i18n.global.t("flash.log.serialDebugDeviceResetTimeout")),
        );
      }, 15000);

      const handler = (ev: MessageEvent) => {
        let msg: {
          type: string;
          request_id?: string;
          ok?: boolean;
          error?: string;
          message?: string;
        };
        try {
          msg = JSON.parse(ev.data as string) as typeof msg;
        } catch {
          return;
        }
        if (belongsToRequest(msg)) return;
        if (msg.type === "error") {
          finish(() => reject(new Error(msg.message ?? "server error")));
          return;
        }
        if (msg.type === "serial_debug_device_reset_result") {
          finish(() => {
            if (msg.ok) {
              resolve();
            } else {
              reject(
                new Error(msg.error ?? "serial debug device reset failed"),
              );
            }
          });
        }
      };
      ws.addEventListener("message", handler);
      ws.send(
        JSON.stringify({
          type: "serial_debug_device_reset",
          chip_id: chipId,
        }),
      );
    });
  }

  async listPorts(): Promise<TauriSerialPortRow[]> {
    // Reuse an open socket instead of forcibly resetting it. A previous
    // implementation called closeCurrentConnection() here, which tore down the
    // shared WebSocket and orphaned the active serial-debug chunk handler
    // (registered via addEventListener on the old socket — it was never
    // re-attached on reconnect), silently stopping serial-debug RX/TX after a
    // device refresh. Only reset when the socket is in a bad (non-OPEN,
    // non-CONNECTING) state; otherwise connect() returns the live one.
    if (
      !this.ws ||
      (this.ws.readyState !== WebSocket.OPEN &&
        this.ws.readyState !== WebSocket.CONNECTING)
    ) {
      this.closeCurrentConnection();
    }
    const ws = await this.connect();
    return new Promise<TauriSerialPortRow[]>((resolve, reject) => {
      const cleanup = () => {
        clearTimeout(timeout);
        ws.removeEventListener("message", handler);
        ws.removeEventListener("close", closed);
        ws.removeEventListener("error", closed);
      };
      const closed = () => {
        cleanup();
        reject(new Error(i18n.global.t("flash.log.wsConnectFailed")));
      };
      const timeout = setTimeout(() => {
        cleanup();
        reject(new Error("listPorts timeout"));
      }, 5000);
      const handler = (ev: MessageEvent) => {
        let msg: {
          type: string;
          ports?: Array<string | TauriSerialPortRow>;
          message?: string;
        };
        try {
          msg = JSON.parse(ev.data as string) as typeof msg;
        } catch {
          return;
        }
        if (msg.type === "ports_error") {
          cleanup();
          const error = new Error(
            msg.message ?? i18n.global.t("flash.log.portsListFailed"),
          );
          error.name = "PortEnumerationError";
          reject(error);
        } else if (msg.type === "ports") {
          cleanup();
          resolve(
            (msg.ports ?? []).map((p) =>
              typeof p === "string" ? { path: p } : p,
            ),
          );
        }
      };
      ws.addEventListener("message", handler);
      ws.addEventListener("close", closed);
      ws.addEventListener("error", closed);
      try {
        ws.send(JSON.stringify({ type: "list_ports" }));
      } catch (error) {
        cleanup();
        reject(error);
      }
    });
  }

  authorizeConfirm(confirmed: boolean): void {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ type: "authorize_confirm", confirmed }));
    }
  }

  async runJob(
    job: FlashJobPayload,
    firmwareFiles: Array<File | null>,
    onProgress: (ev: WsProgressEvent) => void,
  ): Promise<void> {
    const ws = await this.connect();

    let fileContentUpload: string | undefined;
    let fileContents: string[] | undefined;

    if (job.mode === "flash" && job.segments && job.segments.length > 0) {
      fileContents = [];
      for (const file of firmwareFiles) {
        if (file) {
          const buf = await file.arrayBuffer();
          fileContents.push(bufferToBase64(buf));
        } else {
          fileContents.push("");
        }
      }
    } else if (job.mode === "flash" && firmwareFiles[0]) {
      const buf = await firmwareFiles[0].arrayBuffer();
      fileContentUpload = bufferToBase64(buf);
    }

    // File conversion can outlive the socket. Never submit to a replacement
    // connection or wait for a close event which has already happened.
    if (ws.readyState !== WebSocket.OPEN || this.ws !== ws)
      throw new Error(i18n.global.t("flash.log.wsConnectFailed"));

    return new Promise<void>((resolve, reject) => {
      let fileContent: WsProgressEvent["fileContent"] = null;
      const cleanup = () => {
        ws.removeEventListener("message", handler);
        ws.removeEventListener("close", closed);
        ws.removeEventListener("error", closed);
      };
      const fail = (error: unknown) => {
        cleanup();
        reject(error);
      };
      const closed = () =>
        fail(new Error(i18n.global.t("flash.log.jobDisconnected")));
      const handler = (ev: MessageEvent) => {
        let msg: {
          type: string;
          payload?: Record<string, unknown>;
          message?: string;
          request_id?: string | null;
        };
        try {
          msg = JSON.parse(ev.data as string) as typeof msg;
        } catch {
          return;
        }
        // Job frames are unnumbered. Errors from correlated requests on
        // this shared socket belong exclusively to their request handlers.
        if (!msg || belongsToRequest(msg)) return;
        if (msg.type === "error") {
          fail(new Error(msg.message ?? "unknown error"));
          return;
        }
        if (msg.type !== "progress" || !msg.payload) return;
        const p = msg.payload;
        if (p.kind === "file_content") {
          if (job.mode === "read") {
            fileContent = {
              name: typeof p.name === "string" ? p.name : "read.bin",
              content: typeof p.content === "string" ? p.content : "",
            };
          }
          return;
        }
        const payload = p as unknown as FlashProgressPayload;
        if (payload.kind !== "done") {
          onProgress({ payload, fileContent: null });
          return;
        }
        cleanup();
        const result = payload.result;
        if (
          !result ||
          typeof result !== "object" ||
          !("ok" in result || "err" in result || "cancelled" in result)
        ) {
          reject(new Error(i18n.global.t("flash.log.invalidJobResult")));
          return;
        }
        if ("ok" in result && job.mode === "read" && !fileContent) {
          reject(new Error(i18n.global.t("flash.log.missingReadFile")));
          return;
        }
        try {
          onProgress({
            payload,
            fileContent: "ok" in result ? fileContent : null,
          });
        } catch (error) {
          reject(error);
          return;
        }
        if ("ok" in result) resolve();
        else if ("cancelled" in result) reject(new Error("Cancelled"));
        else reject(new Error(result.err?.message ?? "operation failed"));
      };
      ws.addEventListener("message", handler);
      ws.addEventListener("close", closed);
      ws.addEventListener("error", closed);
      try {
        ws.send(
          JSON.stringify({
            type: "run_job",
            job,
            ...(fileContentUpload ? { file_content: fileContentUpload } : {}),
            ...(fileContents ? { file_contents: fileContents } : {}),
          }),
        );
      } catch (error) {
        fail(error);
      }
    });
  }

  cancelJob(): void {
    if (this.ws?.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify({ type: "cancel" }));
    }
  }

  async serialDebugOpen(
    cfg: import("@/features/serial-debug/types").DebugConfig,
    onChunk: (
      chunk: import("@/features/serial-debug/types").DebugChunk,
    ) => void,
    onChunkBatch: (
      chunks: import("@/features/serial-debug/types").DebugChunk[],
    ) => void,
    onDisconnect: (reason: string) => void,
    onArchiveCapped: (
      payload: import("@/features/serial-debug/types").ArchiveCappedPayload,
    ) => void,
    onChunksDropped?: (
      payload: import("@/features/serial-debug/types").ChunksDroppedPayload,
    ) => void,
  ): Promise<void> {
    const ws = await this.connect();
    return new Promise((resolve, reject) => {
      const handler = (ev: MessageEvent) => {
        let msg: {
          type: string;
          chunk?: { direction: "tx" | "rx"; tsMs: number; bytes: number[] };
          reason?: string;
          message?: string;
        };
        try {
          msg = JSON.parse(ev.data as string);
        } catch {
          return;
        }
        switch (msg.type) {
          case "serial_debug_opened":
            clearTimeout(deadline);
            opened = true;
            ws.addEventListener("message", chunkHandler);
            ws.removeEventListener("message", handler);
            resolve();
            break;
          case "error":
            if (!belongsToRequest(msg))
              fail(new Error(msg.message ?? "ws error"));
            break;
        }
      };
      let opened = false;
      const offline = () =>
        new Error(i18n.global.t("serialDebug.tools.offline"));
      const lost = () => {
        if (!opened) return fail(offline());
        detach();
        ws.removeEventListener("message", chunkHandler);
        this.activeSerialDebugChunkHandler = null;
        if (!this.activeSerialDebugCloseResolve)
          onDisconnect(offline().message);
      };
      const detach = () => {
        ws.removeEventListener("close", lost);
        ws.removeEventListener("error", lost);
        this.detachDisconnect = undefined;
      };
      const fail = (err: unknown) => {
        clearTimeout(deadline);
        detach();
        ws.removeEventListener("message", handler);
        this.activeSerialDebugChunkHandler = null;
        reject(err);
      };
      const deadline = setTimeout(() => {
        fail(offline());
        ws.close();
      }, 10000);
      this.detachDisconnect = detach;
      ws.addEventListener("close", lost);
      ws.addEventListener("error", lost);
      const chunkHandler = (ev: MessageEvent) => {
        try {
          const m = JSON.parse(ev.data as string) as {
            type: string;
            chunk?: import("@/features/serial-debug/types").DebugChunk;
            chunks?: import("@/features/serial-debug/types").DebugChunk[];
            reason?: string;
            // snake_case on the wire like every other ServerMessage field.
            // (`archivedBefore` inside `chunk`/`chunks` is the exception: it is
            // flattened into the chunk object, which is camelCase already.)
            limit_mib?: number;
            dropped_bytes?: number;
            archived_before?: number;
          };
          if (m.type === "serial_debug_chunk" && m.chunk) onChunk(m.chunk);
          else if (m.type === "serial_debug_chunk_batch" && m.chunks)
            onChunkBatch(m.chunks);
          else if (m.type === "serial_debug_disconnected")
            onDisconnect(m.reason ?? "");
          else if (
            m.type === "serial_debug_archive_capped" &&
            typeof m.limit_mib === "number"
          )
            onArchiveCapped({
              limitMib: m.limit_mib,
              archivedBefore: m.archived_before,
            });
          else if (
            m.type === "serial_debug_chunks_dropped" &&
            typeof m.dropped_bytes === "number"
          )
            onChunksDropped?.({
              droppedBytes: m.dropped_bytes,
              archivedBefore: m.archived_before,
            });
          else if (m.type === "serial_debug_closed")
            this.activeSerialDebugCloseResolve?.();
        } catch {
          /* ignore */
        }
      };
      this.activeSerialDebugChunkHandler = chunkHandler;
      ws.addEventListener("message", handler);
      try {
        ws.send(JSON.stringify({ type: "serial_debug_open", cfg }));
      } catch (error) {
        fail(error);
      }
    });
  }

  async serialDebugClose(): Promise<void> {
    if (this.serialDebugClosePromise) return this.serialDebugClosePromise;
    const closing = this.performSerialDebugClose();
    this.serialDebugClosePromise = closing;
    try {
      await closing;
    } finally {
      if (this.serialDebugClosePromise === closing) {
        this.serialDebugClosePromise = null;
      }
    }
  }

  private async performSerialDebugClose(): Promise<void> {
    const ws = this.ws;
    this.detachDisconnect?.();
    const handler = this.activeSerialDebugChunkHandler;
    if (!ws || !handler || ws.readyState !== WebSocket.OPEN) {
      if (ws && handler) ws.removeEventListener("message", handler);
      this.activeSerialDebugChunkHandler = null;
      return;
    }
    await new Promise<void>((resolve, reject) => {
      let done = false;
      let closeListener: EventListener;
      let errorListener: EventListener;
      const cleanup = () => {
        if (done) return;
        done = true;
        ws.removeEventListener("close", closeListener);
        ws.removeEventListener("error", errorListener);
        clearTimeout(deadline);
        this.activeSerialDebugCloseResolve = null;
        ws.removeEventListener("message", handler);
        this.activeSerialDebugChunkHandler = null;
      };
      const finish = () => {
        cleanup();
        resolve();
      };
      const fail = (reason?: unknown) => {
        cleanup();
        reject(
          reason ??
            new Error(
              "WebSocket closed before serial-debug drain acknowledgement",
            ),
        );
      };
      closeListener = fail as EventListener;
      errorListener = fail as EventListener;
      const deadline = setTimeout(() => {
        fail();
        ws.close();
      }, 10000);
      this.activeSerialDebugCloseResolve = finish;
      ws.addEventListener("close", closeListener, { once: true });
      ws.addEventListener("error", errorListener, { once: true });
      try {
        ws.send(JSON.stringify({ type: "serial_debug_close" }));
      } catch (e) {
        fail(e);
      }
    });
  }

  async serialDebugSend(bytes: Uint8Array): Promise<void> {
    const ws = await this.connect();
    const request_id = this.newRequestId("send");
    await new Promise<void>((resolve, reject) => {
      const finish = (error?: unknown) => {
        clearTimeout(timer);
        ws.removeEventListener("message", receive);
        ws.removeEventListener("close", lost);
        ws.removeEventListener("error", lost);
        if (error) reject(error);
        else resolve();
      };
      const lost = () =>
        finish(new Error(i18n.global.t("serialDebug.tools.unconfirmed")));
      const timer = setTimeout(lost, 10000);
      const receive = (event: MessageEvent) => {
        let msg;
        try {
          msg = JSON.parse(event.data);
        } catch {
          return;
        }
        if (msg?.request_id !== request_id) return;
        if (msg.type === "error") finish(new Error(msg.message));
        if (msg.type === "serial_debug_sent") finish();
      };
      ws.addEventListener("message", receive);
      ws.addEventListener("close", lost);
      ws.addEventListener("error", lost);
      try {
        ws.send(
          JSON.stringify({
            type: "serial_debug_send",
            bytes: Array.from(bytes),
            request_id,
          }),
        );
      } catch (error) {
        finish(error);
      }
    });
  }

  async serialDebugSessionClear(): Promise<void> {
    const ws = await this.connect();
    ws.send(JSON.stringify({ type: "serial_debug_session_clear" }));
  }

  async serialDebugSetArchiveLimit(maxBytes: number): Promise<void> {
    const ws = await this.connect();
    ws.send(
      JSON.stringify({
        type: "serial_debug_set_archive_limit",
        max_bytes: maxBytes,
      }),
    );
  }

  async serialDebugAppendSysLine(tsMs: number, text: string): Promise<void> {
    const ws = await this.connect();
    ws.send(
      JSON.stringify({
        type: "serial_debug_append_sys_line",
        ts_ms: tsMs,
        text,
      }),
    );
  }

  async serialDebugFilterAdd(
    keyword: string,
    useRegex: boolean,
    color: string,
  ): Promise<SerialDebugFilterUpdatePayload> {
    const ws = await this.connect();
    const requestId = this.newRequestId("serial-debug-filter-add");
    return new Promise((resolve, reject) => {
      const cleanup = () => {
        ws.removeEventListener("message", handler);
        ws.removeEventListener("close", onClose);
        ws.removeEventListener("error", onError);
      };
      const onClose = () => {
        cleanup();
        reject(
          new Error(
            "WebSocket closed before serial-debug filter creation response",
          ),
        );
      };
      const onError = () => {
        cleanup();
        reject(
          new Error(
            "WebSocket error before serial-debug filter creation response",
          ),
        );
      };
      const handler = (ev: MessageEvent) => {
        let msg: {
          type: string;
          def?: SerialDebugFilterUpdatePayload["def"];
          stats?: SerialDebugFilterUpdatePayload["stats"];
          message?: string;
          request_id?: string;
        };
        try {
          msg = JSON.parse(ev.data as string);
        } catch {
          return;
        }
        if (msg.request_id !== requestId) {
          return;
        }
        if (msg.type === "error") {
          cleanup();
          reject(new Error(msg.message ?? "ws error"));
          return;
        }
        if (
          msg.type === "serial_debug_filter_updated" &&
          msg.def &&
          msg.stats
        ) {
          cleanup();
          resolve({ def: msg.def, stats: msg.stats });
        }
      };
      ws.addEventListener("message", handler);
      ws.addEventListener("close", onClose, { once: true });
      ws.addEventListener("error", onError, { once: true });
      try {
        ws.send(
          JSON.stringify({
            type: "serial_debug_filter_add",
            keyword,
            use_regex: useRegex,
            color,
            request_id: requestId,
          }),
        );
      } catch (error) {
        cleanup();
        reject(error);
      }
    });
  }

  async serialDebugFilterRemove(filterId: string): Promise<void> {
    const ws = await this.connect();
    ws.send(
      JSON.stringify({
        type: "serial_debug_filter_remove",
        filter_id: filterId,
      }),
    );
  }

  async serialDebugFilterReadMatches(
    filterId: string,
    start: number,
    limit: number,
  ): Promise<SerialDebugFilterPage> {
    const ws = await this.connect();
    const requestId = this.newRequestId("serial-debug-filter-page");
    return new Promise((resolve, reject) => {
      const cleanup = () => {
        ws.removeEventListener("message", handler);
        ws.removeEventListener("close", onClose);
        ws.removeEventListener("error", onError);
      };
      const onClose = () => {
        cleanup();
        reject(
          new Error(
            "WebSocket closed before serial-debug filter page response",
          ),
        );
      };
      const onError = () => {
        cleanup();
        reject(
          new Error("WebSocket error before serial-debug filter page response"),
        );
      };
      const handler = (ev: MessageEvent) => {
        let msg: {
          type: string;
          page?: SerialDebugFilterPage;
          message?: string;
          request_id?: string;
        };
        try {
          msg = JSON.parse(ev.data as string);
        } catch {
          return;
        }
        if (msg.request_id !== requestId) {
          return;
        }
        if (msg.type === "error") {
          cleanup();
          reject(new Error(msg.message ?? "ws error"));
          return;
        }
        if (msg.type === "serial_debug_filter_page" && msg.page) {
          cleanup();
          resolve(msg.page);
        }
      };
      ws.addEventListener("message", handler);
      ws.addEventListener("close", onClose, { once: true });
      ws.addEventListener("error", onError, { once: true });
      try {
        ws.send(
          JSON.stringify({
            type: "serial_debug_filter_read_matches",
            filter_id: filterId,
            start,
            limit,
            request_id: requestId,
          }),
        );
      } catch (error) {
        cleanup();
        reject(error);
      }
    });
  }

  async serialDebugSessionReadPage(
    start: number,
    limit: number,
  ): Promise<SerialDebugSessionPage> {
    const ws = await this.connect();
    const requestId = this.newRequestId("serial-debug-session-page");
    return new Promise((resolve, reject) => {
      const cleanup = () => {
        ws.removeEventListener("message", handler);
        ws.removeEventListener("close", onClose);
        ws.removeEventListener("error", onError);
      };
      const onClose = () => {
        cleanup();
        reject(
          new Error(
            "WebSocket closed before serial-debug session page response",
          ),
        );
      };
      const onError = () => {
        cleanup();
        reject(
          new Error(
            "WebSocket error before serial-debug session page response",
          ),
        );
      };
      const handler = (ev: MessageEvent) => {
        let msg: {
          type: string;
          page?: SerialDebugSessionPage;
          message?: string;
          request_id?: string;
        };
        try {
          msg = JSON.parse(ev.data as string);
        } catch {
          return;
        }
        if (msg.request_id !== requestId) {
          return;
        }
        if (msg.type === "error") {
          cleanup();
          reject(new Error(msg.message ?? "ws error"));
          return;
        }
        if (msg.type === "serial_debug_session_page" && msg.page) {
          cleanup();
          resolve(msg.page);
        }
      };
      ws.addEventListener("message", handler);
      ws.addEventListener("close", onClose, { once: true });
      ws.addEventListener("error", onError, { once: true });
      try {
        ws.send(
          JSON.stringify({
            type: "serial_debug_session_read_page",
            start,
            limit,
            request_id: requestId,
          }),
        );
      } catch (error) {
        cleanup();
        reject(error);
      }
    });
  }
}

function bufferToBase64(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer);
  let binary = "";
  for (let i = 0; i < bytes.byteLength; i++) {
    binary += String.fromCharCode(bytes[i]);
  }
  return btoa(binary);
}

/** Singleton for use across flash store lifecycle. */
export const wsTransport = new WsTransport();
