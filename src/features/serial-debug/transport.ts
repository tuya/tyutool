import { isTauriRuntime } from "@/runtime";
import { wsTransport } from "@/transport/ws-transport";
import type {
  ArchiveCappedPayload,
  ChunksDroppedPayload,
  DebugChunk,
  DebugConfig,
  DisconnectPayload,
  SerialDebugFilterPage,
  SerialDebugSessionPage,
  SerialDebugFilterUpdatePayload,
} from "./types";

type ChunkListener = (chunk: DebugChunk) => void;
type ChunkBatchListener = (chunks: DebugChunk[]) => void;
type DisconnectListener = (p: DisconnectPayload) => void;
type FilterListener = (payload: SerialDebugFilterUpdatePayload) => void;
type ArchiveCappedListener = (p: ArchiveCappedPayload) => void;
type ChunksDroppedListener = (p: ChunksDroppedPayload) => void;

export interface SerialDebugTransport {
  open(cfg: DebugConfig): Promise<void>;
  close(): Promise<void>;
  send(bytes: Uint8Array): Promise<void>;
  clearSession(): Promise<void>;
  /**
   * Archive one `sys` line.
   *
   * @returns the archive `lineNo` it was written as, or `null` when it was not
   * archived at all (the archive is capped, or the web backend does not report a
   * position). The store needs it because a sys line reaches the live view
   * before it reaches the archive, so `DebugChunk.archivedBefore`'s trick — read
   * the position while writing — is not available; `null` therefore means "not
   * in the archive", which keeps the line out of the auto-save discard pass.
   */
  appendSysLine(tsMs: number, text: string): Promise<number | null>;
  addFilter(
    keyword: string,
    useRegex: boolean,
    color: string,
  ): Promise<SerialDebugFilterUpdatePayload>;
  removeFilter(filterId: string): Promise<void>;
  readFilterMatches(
    filterId: string,
    start: number,
    limit: number,
  ): Promise<SerialDebugFilterPage>;
  readSessionPage(
    start: number,
    limit: number,
  ): Promise<SerialDebugSessionPage>;
  /** Push the session-archive byte cap down to Rust (0 = unlimited). */
  setArchiveLimit(maxBytes: number): Promise<void>;
  onChunk(cb: ChunkListener): () => void; // returns unsubscribe
  onChunkBatch(cb: ChunkBatchListener): () => void;
  onDisconnect(cb: DisconnectListener): () => void;
  onFilterUpdated(cb: FilterListener): () => void;
  onSessionReplaced?(cb: () => Promise<void>): () => void;
  /**
   * The session archive stopped recording. Its own event because the live view
   * is fed by the raw chunk stream and never sees archived lines — the notice
   * the archive wrote into itself would otherwise be invisible to the user.
   */
  onArchiveCapped(cb: ArchiveCappedListener): () => void;
  /**
   * Device output was dropped because the backend could not keep up. Its own
   * event for the same reason as `onArchiveCapped` — plus a second one: the live
   * view has to close its pending line buffer at the gap, or the bytes either
   * side of it get spliced into one line the device never printed.
   *
   * Optional so an older backend (or a test fake) simply reports no drops.
   */
  onChunksDropped?(cb: ChunksDroppedListener): () => void;
}

/** Lazy Tauri transport — uses @tauri-apps/api. Loads dynamically so web builds stay lean. */
class TauriTransport implements SerialDebugTransport {
  private chunkListeners = new Set<ChunkListener>();
  private chunkBatchListeners = new Set<ChunkBatchListener>();
  private disconnectListeners = new Set<DisconnectListener>();
  private filterListeners = new Set<FilterListener>();
  private archiveCappedListeners = new Set<ArchiveCappedListener>();
  private chunksDroppedListeners = new Set<ChunksDroppedListener>();
  private unlistenChunk?: () => void;
  private unlistenChunkBatch?: () => void;
  private unlistenDisconnect?: () => void;
  private unlistenFilterUpdated?: () => void;
  private unlistenArchiveCapped?: () => void;
  private unlistenChunksDropped?: () => void;
  private listenersReady: Promise<void>;

  constructor() {
    this.listenersReady = this.ensureListeners();
  }

  private async ensureListeners(): Promise<void> {
    if (
      this.unlistenChunk &&
      this.unlistenChunkBatch &&
      this.unlistenDisconnect &&
      this.unlistenFilterUpdated &&
      this.unlistenArchiveCapped &&
      this.unlistenChunksDropped
    ) {
      return;
    }
    const { listen } = await import("@tauri-apps/api/event");
    this.unlistenChunk = await listen<DebugChunk>(
      "serial-debug-chunk",
      (ev) => {
        this.chunkListeners.forEach((l) => l(ev.payload));
      },
    );
    this.unlistenChunkBatch = await listen<DebugChunk[]>(
      "serial-debug-chunk-batch",
      (ev) => {
        if (this.chunkBatchListeners.size > 0) {
          this.chunkBatchListeners.forEach((l) => l(ev.payload));
          return;
        }
        for (const chunk of ev.payload) {
          this.chunkListeners.forEach((l) => l(chunk));
        }
      },
    );
    this.unlistenDisconnect = await listen<DisconnectPayload>(
      "serial-debug-disconnected",
      (ev) => {
        this.disconnectListeners.forEach((l) => l(ev.payload));
      },
    );
    this.unlistenFilterUpdated = await listen<SerialDebugFilterUpdatePayload>(
      "serial-debug-filter-updated",
      (ev) => {
        this.filterListeners.forEach((l) => l(ev.payload));
      },
    );
    this.unlistenArchiveCapped = await listen<ArchiveCappedPayload>(
      "serial-debug-archive-capped",
      (ev) => {
        this.archiveCappedListeners.forEach((l) => l(ev.payload));
      },
    );
    this.unlistenChunksDropped = await listen<ChunksDroppedPayload>(
      "serial-debug-chunks-dropped",
      (ev) => {
        this.chunksDroppedListeners.forEach((l) => l(ev.payload));
      },
    );
  }

  async open(cfg: DebugConfig): Promise<void> {
    await this.listenersReady;
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("serial_debug_open", { cfg });
  }

  async close(): Promise<void> {
    await this.listenersReady;
    const { listen } = await import("@tauri-apps/api/event");
    const { invoke } = await import("@tauri-apps/api/core");
    let unlisten: (() => void) | null = null;
    let resolveClosed!: () => void;
    const closed = new Promise<void>((resolve) => {
      resolveClosed = resolve;
    });
    unlisten = await listen("serial-debug-closed", () => resolveClosed());
    try {
      await invoke("serial_debug_close");
      await closed;
    } finally {
      unlisten?.();
    }
  }

  async send(bytes: Uint8Array): Promise<void> {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("serial_debug_send", { bytes: Array.from(bytes) });
  }

  async clearSession(): Promise<void> {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("serial_debug_session_clear");
  }

  async appendSysLine(tsMs: number, text: string): Promise<number | null> {
    const { invoke } = await import("@tauri-apps/api/core");
    return (
      (await invoke<number | null>("serial_debug_append_sys_line", {
        tsMs,
        text,
      })) ?? null
    );
  }

  async addFilter(
    keyword: string,
    useRegex: boolean,
    color: string,
  ): Promise<SerialDebugFilterUpdatePayload> {
    const { invoke } = await import("@tauri-apps/api/core");
    return await invoke("serial_debug_filter_add", {
      args: { keyword, useRegex, color },
    });
  }

  async removeFilter(filterId: string): Promise<void> {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("serial_debug_filter_remove", { filterId });
  }

  async readFilterMatches(
    filterId: string,
    start: number,
    limit: number,
  ): Promise<SerialDebugFilterPage> {
    const { invoke } = await import("@tauri-apps/api/core");
    return await invoke("serial_debug_filter_read_matches", {
      filterId,
      start,
      limit,
    });
  }

  async readSessionPage(
    start: number,
    limit: number,
  ): Promise<SerialDebugSessionPage> {
    const { invoke } = await import("@tauri-apps/api/core");
    return await invoke("serial_debug_session_read_page", { start, limit });
  }

  async setArchiveLimit(maxBytes: number): Promise<void> {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("serial_debug_set_archive_limit", { maxBytes });
  }

  onChunk(cb: ChunkListener): () => void {
    this.chunkListeners.add(cb);
    return () => {
      this.chunkListeners.delete(cb);
    };
  }

  onChunkBatch(cb: ChunkBatchListener): () => void {
    this.chunkBatchListeners.add(cb);
    return () => {
      this.chunkBatchListeners.delete(cb);
    };
  }

  onDisconnect(cb: DisconnectListener): () => void {
    this.disconnectListeners.add(cb);
    return () => {
      this.disconnectListeners.delete(cb);
    };
  }

  onFilterUpdated(cb: FilterListener): () => void {
    this.filterListeners.add(cb);
    return () => {
      this.filterListeners.delete(cb);
    };
  }

  onArchiveCapped(cb: ArchiveCappedListener): () => void {
    this.archiveCappedListeners.add(cb);
    return () => {
      this.archiveCappedListeners.delete(cb);
    };
  }

  onChunksDropped(cb: ChunksDroppedListener): () => void {
    this.chunksDroppedListeners.add(cb);
    return () => {
      this.chunksDroppedListeners.delete(cb);
    };
  }
}

/** Web mode transport — talks to `tyutool-cli serve` over WebSocket via wsTransport. */
class WebTransport implements SerialDebugTransport {
  private chunkListeners = new Set<ChunkListener>();
  private chunkBatchListeners = new Set<ChunkBatchListener>();
  private disconnectListeners = new Set<DisconnectListener>();
  private archiveCappedListeners = new Set<ArchiveCappedListener>();
  private chunksDroppedListeners = new Set<ChunksDroppedListener>();
  private isOpen = false;

  async open(cfg: DebugConfig): Promise<void> {
    await wsTransport.serialDebugOpen(
      cfg,
      (chunk) => this.chunkListeners.forEach((l) => l(chunk)),
      (chunks) => {
        if (this.chunkBatchListeners.size > 0) {
          this.chunkBatchListeners.forEach((l) => l(chunks));
          return;
        }
        for (const chunk of chunks) {
          this.chunkListeners.forEach((l) => l(chunk));
        }
      },
      (reason) => this.disconnectListeners.forEach((l) => l({ reason })),
      (payload) => this.archiveCappedListeners.forEach((l) => l(payload)),
      (payload) => this.chunksDroppedListeners.forEach((l) => l(payload)),
    );
    this.isOpen = true;
  }

  async close(): Promise<void> {
    if (!this.isOpen) return;
    await wsTransport.serialDebugClose();
    this.isOpen = false;
  }

  async send(bytes: Uint8Array): Promise<void> {
    await wsTransport.serialDebugSend(bytes);
  }

  async clearSession(): Promise<void> {
    await wsTransport.serialDebugSessionClear();
  }

  async appendSysLine(tsMs: number, text: string): Promise<number | null> {
    await wsTransport.serialDebugAppendSysLine(tsMs, text);
    // The WS message is fire-and-forget, so the archive position never comes
    // back. Harmless: auto-save — the only consumer of the position — writes
    // through `invoke("append_text_file")` and so never runs in web mode.
    return null;
  }

  async addFilter(
    keyword: string,
    useRegex: boolean,
    color: string,
  ): Promise<SerialDebugFilterUpdatePayload> {
    return await wsTransport.serialDebugFilterAdd(keyword, useRegex, color);
  }

  async removeFilter(filterId: string): Promise<void> {
    await wsTransport.serialDebugFilterRemove(filterId);
  }

  async readFilterMatches(
    filterId: string,
    start: number,
    limit: number,
  ): Promise<SerialDebugFilterPage> {
    return await wsTransport.serialDebugFilterReadMatches(
      filterId,
      start,
      limit,
    );
  }

  async readSessionPage(
    start: number,
    limit: number,
  ): Promise<SerialDebugSessionPage> {
    return await wsTransport.serialDebugSessionReadPage(start, limit);
  }

  async setArchiveLimit(maxBytes: number): Promise<void> {
    await wsTransport.serialDebugSetArchiveLimit(maxBytes);
  }

  onChunk(cb: ChunkListener): () => void {
    this.chunkListeners.add(cb);
    return () => {
      this.chunkListeners.delete(cb);
    };
  }

  onChunkBatch(cb: ChunkBatchListener): () => void {
    this.chunkBatchListeners.add(cb);
    return () => {
      this.chunkBatchListeners.delete(cb);
    };
  }

  onDisconnect(cb: DisconnectListener): () => void {
    this.disconnectListeners.add(cb);
    return () => {
      this.disconnectListeners.delete(cb);
    };
  }

  onFilterUpdated(cb: FilterListener): () => void {
    return wsTransport.onSerialDebugFilterUpdated(cb);
  }

  onSessionReplaced(cb: () => Promise<void>): () => void {
    return wsTransport.onSessionReplaced(cb);
  }

  onArchiveCapped(cb: ArchiveCappedListener): () => void {
    this.archiveCappedListeners.add(cb);
    return () => {
      this.archiveCappedListeners.delete(cb);
    };
  }

  onChunksDropped(cb: ChunksDroppedListener): () => void {
    this.chunksDroppedListeners.add(cb);
    return () => {
      this.chunksDroppedListeners.delete(cb);
    };
  }
}

let singleton: SerialDebugTransport | null = null;
export function serialDebugTransport(): SerialDebugTransport {
  if (!singleton) {
    singleton = isTauriRuntime() ? new TauriTransport() : new WebTransport();
  }
  return singleton;
}

// Test helper — tests can inject a fake.
export function __setSerialDebugTransportForTest(
  t: SerialDebugTransport | null,
) {
  singleton = t;
}
