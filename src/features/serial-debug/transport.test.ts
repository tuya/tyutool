// @vitest-environment node
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DebugChunk, DebugConfig } from "./types";

const { isTauriRuntimeMock, invokeMock, listenMock } = vi.hoisted(() => ({
  isTauriRuntimeMock: vi.fn(() => false),
  invokeMock: vi.fn<() => Promise<unknown>>(async () => undefined),
  listenMock: vi.fn(),
}));

// Web mode → serialDebugTransport() builds a WebTransport that delegates to wsTransport.
vi.mock("@/runtime", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/runtime")>();
  return { ...actual, isTauriRuntime: isTauriRuntimeMock };
});

vi.mock("@tauri-apps/api/core", () => ({ invoke: invokeMock }));
vi.mock("@tauri-apps/api/event", () => ({ listen: listenMock }));

// Capture the callbacks WebTransport hands to wsTransport.serialDebugOpen so the
// test can drive chunk/disconnect events synchronously.
const wsState: {
  cfg: DebugConfig | null;
  onChunk: ((c: DebugChunk) => void) | null;
  onChunkBatch: ((chunks: DebugChunk[]) => void) | null;
  onDisconnect: ((reason: string) => void) | null;
  onFilterUpdated: ((payload: unknown) => void) | null;
  closed: number;
  sent: Uint8Array[];
} = {
  cfg: null,
  onChunk: null,
  onChunkBatch: null,
  onDisconnect: null,
  onFilterUpdated: null,
  closed: 0,
  sent: [],
};

vi.mock("@/transport/ws-transport", () => ({
  wsTransport: {
    onSerialDebugFilterUpdated: (cb: (payload: unknown) => void) => {
      wsState.onFilterUpdated = cb;
      return () => {
        if (wsState.onFilterUpdated === cb) wsState.onFilterUpdated = null;
      };
    },
    serialDebugOpen: vi.fn(
      async (
        cfg: DebugConfig,
        onChunk: (c: DebugChunk) => void,
        onChunkBatch: (chunks: DebugChunk[]) => void,
        onDisconnect: (reason: string) => void,
      ) => {
        wsState.cfg = cfg;
        wsState.onChunk = onChunk;
        wsState.onChunkBatch = onChunkBatch;
        wsState.onDisconnect = onDisconnect;
      },
    ),
    serialDebugClose: vi.fn(async () => {
      wsState.closed += 1;
    }),
    serialDebugSend: vi.fn(async (bytes: Uint8Array) => {
      wsState.sent.push(bytes);
    }),
    serialDebugSessionClear: vi.fn(async () => {}),
    serialDebugAppendSysLine: vi.fn(async () => {}),
    serialDebugFilterAdd: vi.fn(async () => ({
      def: { id: "filter-1", keyword: "ERR", useRegex: false, color: "#f00" },
      stats: {
        filterId: "filter-1",
        status: "complete",
        scannedUntilLineNo: 0,
        totalLinesSnapshot: 0,
        totalMatches: 0,
        error: null,
      },
    })),
    serialDebugFilterRemove: vi.fn(async () => {}),
    serialDebugFilterReadMatches: vi.fn(async (filterId: string) => ({
      filterId,
      totalMatches: 0,
      start: 0,
      items: [],
    })),
    serialDebugSessionReadPage: vi.fn(async () => ({
      totalLines: 0,
      start: 0,
      items: [],
    })),
  },
}));

import {
  __setSerialDebugTransportForTest,
  serialDebugTransport,
  type SerialDebugTransport,
} from "./transport";
import { wsTransport } from "@/transport/ws-transport";

const cfg: DebugConfig = {
  port: "/dev/ttyUSB0",
  baudRate: 115200,
  dataBits: "eight",
  parity: "none",
  stopBits: "one",
};

describe("serialDebugTransport factory", () => {
  beforeEach(() => {
    __setSerialDebugTransportForTest(null);
    wsState.cfg = null;
    wsState.onChunk = null;
    wsState.onChunkBatch = null;
    wsState.onDisconnect = null;
    wsState.onFilterUpdated = null;
    wsState.closed = 0;
    wsState.sent = [];
    vi.clearAllMocks();
  });
  afterEach(() => __setSerialDebugTransportForTest(null));

  it("returns the same singleton across calls", () => {
    const a = serialDebugTransport();
    const b = serialDebugTransport();
    expect(a).toBe(b);
  });

  it("__setSerialDebugTransportForTest replaces the singleton", () => {
    const fake = {} as SerialDebugTransport;
    __setSerialDebugTransportForTest(fake);
    expect(serialDebugTransport()).toBe(fake);
  });
});

describe("TauriTransport close acknowledgement", () => {
  const eventHandlers = new Map<
    string,
    (event: { payload: unknown }) => void
  >();
  const unlisten = vi.fn();

  beforeEach(() => {
    __setSerialDebugTransportForTest(null);
    eventHandlers.clear();
    unlisten.mockClear();
    isTauriRuntimeMock.mockReturnValue(true);
    invokeMock.mockReset().mockResolvedValue(undefined);
    listenMock
      .mockReset()
      .mockImplementation(
        async (
          eventName: string,
          cb: (event: { payload: unknown }) => void,
        ) => {
          eventHandlers.set(eventName, cb);
          return unlisten;
        },
      );
  });

  afterEach(() => {
    isTauriRuntimeMock.mockReturnValue(false);
    __setSerialDebugTransportForTest(null);
  });

  it("waits for the final batch and serial-debug-closed event after invoke resolves", async () => {
    const tr = serialDebugTransport();
    const received: DebugChunk[][] = [];
    tr.onChunkBatch((chunks) => received.push(chunks));
    await tr.open(cfg);

    let closeDone = false;
    const closing = tr.close().then(() => {
      closeDone = true;
    });
    await vi.waitFor(() =>
      expect(invokeMock).toHaveBeenCalledWith("serial_debug_close"),
    );
    expect(closeDone).toBe(false);

    eventHandlers.get("serial-debug-chunk-batch")?.({
      payload: [{ direction: "rx", tsMs: 7, bytes: [65] }],
    });
    expect(received).toEqual([[{ direction: "rx", tsMs: 7, bytes: [65] }]]);
    eventHandlers.get("serial-debug-closed")?.({ payload: undefined });
    await closing;
    expect(closeDone).toBe(true);
    expect(unlisten).toHaveBeenCalledTimes(1);
  });

  it("unlistens and rejects when the close command fails", async () => {
    const tr = serialDebugTransport();
    await tr.open(cfg);
    invokeMock.mockImplementation(async (command?: string) => {
      if (command === "serial_debug_close") throw new Error("close failed");
      return undefined;
    });

    await expect(tr.close()).rejects.toThrow("close failed");
    expect(unlisten).toHaveBeenCalledTimes(1);
  });

  it("routes archive cap and dropped chunk payloads to active subscribers", async () => {
    const tr = serialDebugTransport();
    const capped = vi.fn();
    const dropped = vi.fn();
    const stopCapped = tr.onArchiveCapped(capped);
    const stopDropped = tr.onChunksDropped!(dropped);
    await tr.open(cfg);

    eventHandlers.get("serial-debug-archive-capped")?.({
      payload: { limitMib: 64 },
    });
    eventHandlers.get("serial-debug-chunks-dropped")?.({
      payload: { droppedBytes: 128 },
    });
    expect(capped).toHaveBeenCalledWith({ limitMib: 64 });
    expect(dropped).toHaveBeenCalledWith({ droppedBytes: 128 });

    stopCapped();
    stopDropped();
    eventHandlers.get("serial-debug-archive-capped")?.({
      payload: { limitMib: 32 },
    });
    eventHandlers.get("serial-debug-chunks-dropped")?.({
      payload: { droppedBytes: 1 },
    });
    expect(capped).toHaveBeenCalledTimes(1);
    expect(dropped).toHaveBeenCalledTimes(1);
  });

  it("routes disconnect and filter update payloads without reshaping them", async () => {
    const tr = serialDebugTransport();
    const disconnected = vi.fn();
    const updated = vi.fn();
    tr.onDisconnect(disconnected);
    tr.onFilterUpdated(updated);
    await tr.open(cfg);
    const disconnectPayload = { reason: "device removed" };
    const filterPayload = {
      def: { id: "f-7", keyword: "ERR", useRegex: true, color: "#abc" },
      stats: {
        filterId: "f-7",
        status: "scanning",
        scannedUntilLineNo: 21,
        totalLinesSnapshot: 30,
        totalMatches: 2,
        error: null,
      },
    };
    eventHandlers.get("serial-debug-disconnected")?.({
      payload: disconnectPayload,
    });
    eventHandlers.get("serial-debug-filter-updated")?.({
      payload: filterPayload,
    });
    expect(disconnected).toHaveBeenCalledWith(disconnectPayload);
    expect(updated).toHaveBeenCalledWith(filterPayload);
  });

  it("maps serial debug commands and arguments to their Tauri IPC names", async () => {
    const tr = serialDebugTransport();
    await tr.send(Uint8Array.from([0, 10, 255]));
    await tr.clearSession();
    await tr.appendSysLine(1234, "connected");
    await tr.addFilter("ERR", true, "#f00");
    await tr.removeFilter("filter-3");
    await tr.readFilterMatches("filter-3", 40, 25);
    await tr.readSessionPage(100, 75);
    await tr.setArchiveLimit(64 * 1024 * 1024);

    expect(invokeMock.mock.calls).toEqual([
      ["serial_debug_send", { bytes: [0, 10, 255] }],
      ["serial_debug_session_clear"],
      ["serial_debug_append_sys_line", { tsMs: 1234, text: "connected" }],
      [
        "serial_debug_filter_add",
        { args: { keyword: "ERR", useRegex: true, color: "#f00" } },
      ],
      ["serial_debug_filter_remove", { filterId: "filter-3" }],
      [
        "serial_debug_filter_read_matches",
        { filterId: "filter-3", start: 40, limit: 25 },
      ],
      ["serial_debug_session_read_page", { start: 100, limit: 75 }],
      ["serial_debug_set_archive_limit", { maxBytes: 64 * 1024 * 1024 }],
    ]);
  });

  it("returns null when Tauri reports no archive position for a system line", async () => {
    const tr = serialDebugTransport();
    invokeMock.mockResolvedValueOnce(null);
    await expect(tr.appendSysLine(10, "not archived")).resolves.toBeNull();
  });

  it("returns the archive position reported for a system line", async () => {
    const tr = serialDebugTransport();
    invokeMock.mockResolvedValueOnce(42);
    await expect(tr.appendSysLine(10, "archived")).resolves.toBe(42);
  });
});

describe("WebTransport (web mode delegates to wsTransport)", () => {
  beforeEach(() => {
    __setSerialDebugTransportForTest(null);
    wsState.cfg = null;
    wsState.onChunk = null;
    wsState.onChunkBatch = null;
    wsState.onDisconnect = null;
    wsState.onFilterUpdated = null;
    wsState.closed = 0;
    wsState.sent = [];
    vi.clearAllMocks();
  });
  afterEach(() => __setSerialDebugTransportForTest(null));

  it("open forwards the config to wsTransport.serialDebugOpen", async () => {
    const tr = serialDebugTransport();
    await tr.open(cfg);
    expect(wsTransport.serialDebugOpen).toHaveBeenCalledTimes(1);
    expect(wsState.cfg).toEqual(cfg);
  });

  it("onChunk subscribers receive chunks emitted by wsTransport", async () => {
    const tr = serialDebugTransport();
    const received: DebugChunk[] = [];
    const unsub = tr.onChunk((c) => received.push(c));
    await tr.open(cfg);

    const chunk: DebugChunk = { direction: "rx", tsMs: 1, bytes: [0x61] };
    wsState.onChunk?.(chunk);
    expect(received).toEqual([chunk]);

    // unsubscribe stops further delivery
    unsub();
    wsState.onChunk?.({ direction: "rx", tsMs: 2, bytes: [0x62] });
    expect(received.length).toBe(1);
  });

  it("onChunkBatch subscribers receive chunk batches emitted by wsTransport", async () => {
    const tr = serialDebugTransport();
    const received: DebugChunk[][] = [];
    const unsub = tr.onChunkBatch((chunks) => received.push(chunks));
    await tr.open(cfg);

    const batch: DebugChunk[] = [
      { direction: "rx", tsMs: 1, bytes: [0x61] },
      { direction: "rx", tsMs: 2, bytes: [0x62, 0x63] },
    ];
    wsState.onChunkBatch?.(batch);
    expect(received).toEqual([batch]);

    unsub();
    wsState.onChunkBatch?.([{ direction: "rx", tsMs: 3, bytes: [0x64] }]);
    expect(received).toHaveLength(1);
  });

  it("chunk batch input falls back to onChunk delivery when no batch listener is registered", async () => {
    const tr = serialDebugTransport();
    const received: DebugChunk[] = [];
    tr.onChunk((chunk) => received.push(chunk));
    await tr.open(cfg);

    wsState.onChunkBatch?.([
      { direction: "rx", tsMs: 1, bytes: [0x61] },
      { direction: "rx", tsMs: 2, bytes: [0x62, 0x63] },
    ]);

    expect(received).toEqual([
      { direction: "rx", tsMs: 1, bytes: [0x61] },
      { direction: "rx", tsMs: 2, bytes: [0x62, 0x63] },
    ]);
  });

  it("onDisconnect subscribers receive the reason wrapped as a payload", async () => {
    const tr = serialDebugTransport();
    const reasons: string[] = [];
    const unsub = tr.onDisconnect((p) => reasons.push(p.reason));
    await tr.open(cfg);

    wsState.onDisconnect?.("unplugged");
    expect(reasons).toEqual(["unplugged"]);

    unsub();
    wsState.onDisconnect?.("again");
    expect(reasons.length).toBe(1);
  });

  it("unsubscribes filter update listeners independently", async () => {
    const tr = serialDebugTransport();
    const first = vi.fn();
    const second = vi.fn();
    const stopFirst = tr.onFilterUpdated(first);
    tr.onFilterUpdated(second);
    await tr.open(cfg);
    const payload = {
      def: { id: "f", keyword: "x", useRegex: false, color: "red" },
      stats: {
        filterId: "f",
        status: "complete",
        scannedUntilLineNo: 1,
        totalLinesSnapshot: 1,
        totalMatches: 1,
        error: null,
      },
    };
    stopFirst();
    wsState.onFilterUpdated?.(payload);
    expect(first).not.toHaveBeenCalled();
    expect(second).toHaveBeenCalledWith(payload);
  });

  it("routes archive cap and dropped byte events to web subscribers", async () => {
    const tr = serialDebugTransport();
    const capped = vi.fn();
    const dropped = vi.fn();
    tr.onArchiveCapped(capped);
    tr.onChunksDropped!(dropped);
    await tr.open(cfg);
    const capPayload = { limitMib: 128 };
    const dropPayload = { droppedBytes: 4096 };
    // The websocket mock captures these callbacks through serialDebugOpen.
    const openMock = vi.mocked(wsTransport.serialDebugOpen);
    const callbacks = openMock.mock.calls[openMock.mock.calls.length - 1];
    callbacks?.[4]?.(capPayload);
    callbacks?.[5]?.(dropPayload);
    expect(capped).toHaveBeenCalledWith(capPayload);
    expect(dropped).toHaveBeenCalledWith(dropPayload);
  });

  it("send forwards bytes to wsTransport.serialDebugSend", async () => {
    const tr = serialDebugTransport();
    const bytes = Uint8Array.from([1, 2, 3]);
    await tr.send(bytes);
    expect(wsTransport.serialDebugSend).toHaveBeenCalledTimes(1);
    expect(wsState.sent[0]).toBe(bytes);
  });

  it("readSessionPage delegates to wsTransport.serialDebugSessionReadPage", async () => {
    const tr = serialDebugTransport();
    await tr.readSessionPage(200, 100);
    expect(wsTransport.serialDebugSessionReadPage).toHaveBeenCalledWith(
      200,
      100,
    );
  });

  it("close calls wsTransport.serialDebugClose only when open", async () => {
    const tr = serialDebugTransport();
    // close before open → no-op (isOpen false guard)
    await tr.close();
    expect(wsTransport.serialDebugClose).not.toHaveBeenCalled();

    await tr.open(cfg);
    await tr.close();
    expect(wsTransport.serialDebugClose).toHaveBeenCalledTimes(1);
    expect(wsState.closed).toBe(1);

    // closing again is a no-op
    await tr.close();
    expect(wsTransport.serialDebugClose).toHaveBeenCalledTimes(1);
  });
});
