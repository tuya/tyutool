import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

// Control wsUrl() deterministically (node env has no window).
const { getWsUrl } = vi.hoisted(() => ({
  getWsUrl: vi.fn(() => "ws://test-host:9527"),
}));
vi.mock("@/platform", () => ({
  platform: { getWsUrl, pickFile: vi.fn() },
}));
// i18n accesses localStorage at module load; mock it so node-env tests don't crash.
vi.mock("@/i18n", () => ({
  i18n: { global: { t: (key: string) => key } },
}));

import { WsTransport, wsTransport } from "./ws-transport";
import type { FlashJobPayload } from "@/features/firmware-flash/flash-ipc-types";

// ---------------------------------------------------------------------------
// Controllable mock WebSocket.
//
// Mirrors the readyState constants the production code reads (WebSocket.OPEN,
// WebSocket.CONNECTING). Records every frame sent (parsed JSON), and exposes
// helpers to drive the connection lifecycle + push server messages.
// ---------------------------------------------------------------------------
type Listener = (ev: { data: string }) => void;
type CloseListener = () => void;

class MockWebSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;

  static instances: MockWebSocket[] = [];

  readyState = MockWebSocket.CONNECTING;
  url: string;

  onopen: (() => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: (() => void) | null = null;

  sent: unknown[] = [];
  closed = false;
  sendFailure: Error | null = null;
  private messageListeners = new Set<Listener>();
  private closeListeners = new Set<CloseListener>();
  private errorListeners = new Set<CloseListener>();

  constructor(url: string) {
    this.url = url;
    MockWebSocket.instances.push(this);
  }

  addEventListener(type: string, fn: Listener | EventListener) {
    if (type === "message") this.messageListeners.add(fn as Listener);
    if (type === "close")
      this.closeListeners.add(fn as unknown as CloseListener);
    if (type === "error")
      this.errorListeners.add(fn as unknown as CloseListener);
  }
  removeEventListener(type: string, fn: Listener | EventListener) {
    if (type === "message") this.messageListeners.delete(fn as Listener);
    if (type === "close")
      this.closeListeners.delete(fn as unknown as CloseListener);
    if (type === "error")
      this.errorListeners.delete(fn as unknown as CloseListener);
  }

  send(data: string) {
    if (this.sendFailure) throw this.sendFailure;
    this.sent.push(JSON.parse(data));
  }
  close() {
    this.closed = true;
    this.readyState = MockWebSocket.CLOSED;
    for (const fn of [...this.closeListeners]) fn();
  }

  // --- test driving helpers ---
  open() {
    this.readyState = MockWebSocket.OPEN;
    this.onopen?.();
  }
  error() {
    this.onerror?.();
    for (const fn of [...this.errorListeners]) fn();
  }
  fireClose() {
    this.onclose?.();
    for (const fn of [...this.closeListeners]) fn();
  }
  /** Deliver a server frame to all registered message listeners. */
  recv(obj: unknown) {
    const ev = { data: JSON.stringify(obj) };
    for (const fn of [...this.messageListeners]) fn(ev);
  }
  /** Deliver a raw (possibly non-JSON) frame. */
  recvRaw(data: string) {
    for (const fn of [...this.messageListeners]) fn({ data });
  }
  get lastSent() {
    return this.sent[this.sent.length - 1];
  }
  get listenerCount() {
    return this.messageListeners.size;
  }
  get temporaryListenerCount() {
    return this.closeListeners.size + this.errorListeners.size;
  }
}

function latest(): MockWebSocket {
  return MockWebSocket.instances[MockWebSocket.instances.length - 1];
}

it("sends the selected QIO bytes and correlates the preview", async () => {
  const transport = new WsTransport();
  const result = transport.previewQio(new File(["QIO"], "test.bin"), true);
  await flush();
  const ws = latest();
  ws.open();
  await flush();
  const request = ws.lastSent as { request_id: string };
  expect(request).toMatchObject({
    type: "preview_qio",
    content: "UUlP",
    swd: true,
  });
  const partitions = [
    { name: "boot", address: 0x08000000, bytes: 65536, erase_only: false },
  ];
  ws.recv({ type: "qio_preview", request_id: request.request_id, partitions });
  await expect(result).resolves.toEqual(partitions);
  expect(ws.temporaryListenerCount).toBe(0);
});

describe("SWD probe requests", () => {
  it("correlates replies and cleans up listeners", async () => {
    const transport = new WsTransport();
    const result = transport.listSwdProbes("C:/SDK/python.exe");
    const ws = latest();
    ws.open();
    await flush();
    const request = ws.lastSent as { request_id: string; python: string };
    expect(request.python).toBe("C:/SDK/python.exe");
    ws.recv({ type: "swd_probes", request_id: "another-request", probes: [] });
    ws.recv({
      type: "swd_probes",
      request_id: request.request_id,
      probes: [{ id: "dap1", label: "DAP 1" }],
    });
    await expect(result).resolves.toEqual([{ id: "dap1", label: "DAP 1" }]);
    expect(ws.listenerCount).toBe(0);
    expect(ws.temporaryListenerCount).toBe(0);
  });
  it("rejects disconnections without waiting for the scan timeout", async () => {
    const transport = new WsTransport();
    const result = transport.listSwdProbes("");
    const rejected = expect(result).rejects.toThrow("connection closed");
    const ws = latest();
    ws.open();
    await flush();
    ws.fireClose();
    await rejected;
    expect(ws.listenerCount).toBe(0);
    expect(ws.temporaryListenerCount).toBe(0);
  });
});

it("keeps filter updates independent of a live port across socket replacements", async () => {
  const t = new WsTransport();
  const updated = vi.fn(),
    replaced = vi.fn();
  const stop = t.onSerialDebugFilterUpdated(updated);
  t.onSessionReplaced(replaced);
  const frame = {
    type: "serial_debug_filter_updated",
    def: { id: "f" },
    stats: { status: "complete" },
  };
  for (let n = 0; n < 2; n++) {
    const ready = t.isAvailable();
    const ws = latest();
    ws.open();
    await ready;
    expect(replaced).toHaveBeenCalledTimes(n);
    ws.recv(frame);
    expect(updated).toHaveBeenCalledTimes(n + 1);
    if (n === 0) ws.fireClose();
  }
  stop();
  latest().recv(frame);
  expect(updated).toHaveBeenCalledTimes(2);
});

describe("filter creation request lifecycle", () => {
  it.each(["close", "error", "send"])(
    "rejects and removes temporary listeners after %s failure",
    async (kind) => {
      const t = new WsTransport();
      const p = t.serialDebugFilterAdd("ERROR", false, "#ef4444");
      const rejection = expect(p).rejects.toThrow();
      await flush();
      const ws = latest();
      if (kind === "send") ws.sendFailure = new Error("send failed");
      ws.open();
      await flush();
      if (kind === "close") ws.fireClose();
      if (kind === "error") ws.error();
      await rejection;
      expect(ws.listenerCount).toBe(0);
      expect(ws.temporaryListenerCount).toBe(0);
    },
  );
});

/** Wait a macrotask so connect()'s onopen-resolved promise chain flushes. */
function flush() {
  return new Promise((r) => setTimeout(r, 0));
}

beforeEach(() => {
  MockWebSocket.instances = [];
  getWsUrl.mockReturnValue("ws://test-host:9527");
  vi.stubGlobal("WebSocket", MockWebSocket as unknown as typeof WebSocket);
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

describe("wsUrl resolution", () => {
  it("uses the injected platform.getWsUrl() value", async () => {
    getWsUrl.mockReturnValue("ws://injected:1234");
    const t = new WsTransport();
    const p = t.isAvailable();
    await flush();
    latest().open();
    await p;
    expect(latest().url).toBe("ws://injected:1234");
  });

  it("falls back to 127.0.0.1:9527 when no URL is injected (node env, no window)", async () => {
    getWsUrl.mockReturnValue("");
    const t = new WsTransport();
    const p = t.isAvailable();
    await flush();
    latest().open();
    await p;
    expect(latest().url).toBe("ws://127.0.0.1:9527");
  });
});

describe("connect lifecycle (isAvailable)", () => {
  it("resolves true once the socket opens", async () => {
    const t = new WsTransport();
    const p = t.isAvailable();
    await flush();
    latest().open();
    await expect(p).resolves.toBe(true);
  });

  it("resolves false when the socket errors before opening", async () => {
    const t = new WsTransport();
    const p = t.isAvailable();
    await flush();
    latest().error();
    await expect(p).resolves.toBe(false);
  });

  it("reuses an already-open connection instead of opening a second socket", async () => {
    const t = new WsTransport();
    const p1 = t.isAvailable();
    await flush();
    latest().open();
    await p1;
    expect(MockWebSocket.instances.length).toBe(1);

    // Second call should reuse the open ws (no new instance).
    await expect(t.isAvailable()).resolves.toBe(true);
    expect(MockWebSocket.instances.length).toBe(1);
  });

  it("clears cached connection on close", async () => {
    const t = new WsTransport();
    const p = t.isAvailable();
    await flush();
    const ws = latest();
    ws.open();
    await p;

    ws.fireClose();
    // After close the cached ws is dropped; next connect opens a fresh socket.
    const p2 = t.isAvailable();
    await flush();
    latest().open();
    await p2;
    expect(MockWebSocket.instances.length).toBe(2);
  });
});

it("correlates concurrent probes and cleans up on disconnect", async () => {
  const t = new WsTransport();
  const first = t.probeChip("COM4");
  const ws = latest();
  ws.open();
  await flush();
  const second = t.probeChip("COM5");
  await flush();
  const { request_id } = ws.lastSent as { request_id: string };
  expect(request_id).toBeTruthy();
  ws.recv({ type: "error", message: "unrelated" });
  ws.recv({
    type: "probe_chip_result",
    request_id,
    result: { status: "notFound", candidates: [] },
  });
  expect((await second).status).toBe("notFound");
  ws.fireClose();
  await expect(first).rejects.toThrow(/connection closed/);
  expect(ws.temporaryListenerCount).toBe(0);
});

it("routes a legacy serve rejection to device info without ending a reset", async () => {
  const t = new WsTransport();
  const query = t.jieliDeviceInfo("auto", 921600);
  const ws = latest();
  ws.open();
  await flush();
  const reset = t.deviceReset("COM9", "T5AI");
  await flush();
  const outcomes = Promise.allSettled([query, reset]);
  ws.recv({
    type: "error",
    message:
      "unknown variant `jieli_device_info`, expected one of `list_ports`, `probe_chip` at line 1 column 27",
  });
  ws.recv({ type: "device_reset_result", ok: true });
  expect(ws.temporaryListenerCount).toBe(0);
  expect(await outcomes).toEqual([
    { status: "rejected", reason: new Error("serveOutdated") },
    { status: "fulfilled", value: undefined },
  ]);
});

it("matches JieLi replies and errors to their request and releases listeners", async () => {
  const t = new WsTransport();
  const first = t.jieliDeviceInfo("COM9", 460800);
  const ws = latest();
  ws.open();
  await flush();
  const request = ws.lastSent as { request_id: string };
  expect(request).toMatchObject({
    type: "jieli_device_info",
    port: "COM9",
    baud: 460800,
  });
  const second = t.jieliDeviceInfo("auto", 921600);
  await flush();
  const { request_id } = ws.lastSent as { request_id: string };
  ws.recv({
    type: "error",
    message: "unknown variant `other`, expected one of `jieli_device_info`",
  });
  const result = {
    chipModel: "JL UDISK",
    mode: "usbApplication",
    usbNode: "E:",
  };
  ws.recv({ type: "jieli_device_info_result", request_id, result });
  await expect(second).resolves.toEqual(result);
  ws.recv({
    type: "error",
    request_id: request.request_id,
    message: "uartFailed",
  });
  await expect(first).rejects.toThrow("uartFailed");
  expect(ws.temporaryListenerCount).toBe(0);
  const interrupted = t.jieliDeviceInfo("COM9", 460800);
  await flush();
  ws.fireClose();
  await expect(interrupted).rejects.toThrow(/connection closed/);
  expect(ws.temporaryListenerCount).toBe(0);
});

describe("deviceReset", () => {
  it("sends a device_reset frame and resolves on ok result", async () => {
    const t = new WsTransport();
    const p = t.deviceReset("/dev/ttyUSB0", "BK7231N");
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    expect(ws.lastSent).toEqual({
      type: "device_reset",
      port: "/dev/ttyUSB0",
      chip_id: "BK7231N",
    });
    ws.recv({
      type: "error",
      request_id: "jieli_device_info-1",
      message: "usbFailed",
    });
    ws.recv({ type: "device_reset_result", ok: true });
    await expect(p).resolves.toBeUndefined();
    expect(ws.listenerCount).toBe(0); // handler removed
  });

  it("rejects when result.ok is false", async () => {
    const t = new WsTransport();
    const p = t.deviceReset("/dev/ttyUSB0", "T5AI");
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({ type: "device_reset_result", ok: false, error: "boom" });
    await expect(p).rejects.toThrow("boom");
  });

  it("rejects on an error frame", async () => {
    const t = new WsTransport();
    const p = t.deviceReset("/dev/ttyUSB0", "T5AI");
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({ type: "error", message: "server exploded" });
    await expect(p).rejects.toThrow("server exploded");
  });

  it("ignores non-JSON frames and resolves on the later valid result", async () => {
    const t = new WsTransport();
    const p = t.deviceReset("/dev/ttyUSB0", "T5AI");
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recvRaw("not json");
    ws.recv({ type: "device_reset_result", ok: true });
    await expect(p).resolves.toBeUndefined();
  });

  it("rejects after the 15s timeout when no response arrives", async () => {
    vi.useFakeTimers();
    const t = new WsTransport();
    const p = t.deviceReset("/dev/ttyUSB0", "T5AI");
    // connect() resolves via microtasks; advance them.
    await vi.advanceTimersByTimeAsync(0);
    latest().open();
    await vi.advanceTimersByTimeAsync(0);
    const rejected = expect(p).rejects.toThrow(
      /flash\.log\.deviceResetTimeout/,
    );
    await vi.advanceTimersByTimeAsync(15000);
    await rejected;
  });
});

describe("serialDebugDeviceReset", () => {
  it("sends serial_debug_device_reset and resolves on success", async () => {
    const t = new WsTransport();
    const p = t.serialDebugDeviceReset("T5AI");
    await flush();
    const ws = latest();
    ws.open();
    await flush();

    expect(ws.lastSent).toEqual({
      type: "serial_debug_device_reset",
      chip_id: "T5AI",
    });

    ws.recv({
      type: "error",
      request_id: "jieli_device_info-2",
      message: "uartFailed",
    });
    ws.recv({ type: "serial_debug_device_reset_result", ok: true });
    await expect(p).resolves.toBeUndefined();
  });

  it("rejects with the backend error when serial_debug_device_reset fails", async () => {
    const t = new WsTransport();
    const p = t.serialDebugDeviceReset("T5AI");
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({
      type: "serial_debug_device_reset_result",
      ok: false,
      error: "serial debug not open",
    });
    await expect(p).rejects.toThrow("serial debug not open");
  });
});

describe("listPorts", () => {
  it("reports enumeration failure separately from a successful empty scan", async () => {
    const t = new WsTransport();
    const p = t.listPorts();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({ type: "ports_error", message: "scan unavailable" });
    expect(ws.listenerCount).toBe(0);
    await expect(p).rejects.toThrow("scan unavailable");
    const retry = t.listPorts();
    await flush();
    ws.recv({ type: "ports", ports: [] });
    expect(await retry).toEqual([]);
  });
  it("sends list_ports and normalizes string entries to {path}", async () => {
    const t = new WsTransport();
    const p = t.listPorts();
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    expect(ws.lastSent).toEqual({ type: "list_ports" });
    ws.recv({
      type: "ports",
      ports: ["/dev/ttyUSB0", { path: "/dev/ttyUSB1", productName: "X" }],
    });
    await expect(p).resolves.toEqual([
      { path: "/dev/ttyUSB0" },
      { path: "/dev/ttyUSB1", productName: "X" },
    ]);
  });

  it("resolves to [] when ports is omitted", async () => {
    const t = new WsTransport();
    const p = t.listPorts();
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({ type: "ports" });
    await expect(p).resolves.toEqual([]);
  });

  it("reuses an open connection instead of closing it (keeps serial-debug alive)", async () => {
    const t = new WsTransport();
    // Establish an initial open connection.
    const a = t.isAvailable();
    await flush();
    const first = latest();
    first.open();
    await a;

    // listPorts must reuse the live socket — closing it would orphan any
    // active serial-debug chunk handler bound via addEventListener.
    const p = t.listPorts();
    await flush();
    expect(first.closed).toBe(false);
    expect(MockWebSocket.instances.length).toBe(1);
    first.recv({ type: "ports", ports: [] });
    await expect(p).resolves.toEqual([]);
  });

  it("forces a reconnect when the socket is in a bad state (closed)", async () => {
    const t = new WsTransport();
    // Establish an initial open connection, then drop it (server closed).
    const a = t.isAvailable();
    await flush();
    const first = latest();
    first.open();
    await a;
    first.fireClose(); // onclose clears this.ws → bad state
    await flush();

    // listPorts should detect the dead socket and open a fresh one.
    const p = t.listPorts();
    await flush();
    expect(MockWebSocket.instances.length).toBe(2);
    const second = latest();
    second.open();
    await flush();
    second.recv({ type: "ports", ports: [] });
    await expect(p).resolves.toEqual([]);
  });

  it("rejects after the 5s timeout", async () => {
    vi.useFakeTimers();
    const t = new WsTransport();
    const p = t.listPorts();
    await vi.advanceTimersByTimeAsync(0);
    latest().open();
    await vi.advanceTimersByTimeAsync(0);
    const rejected = expect(p).rejects.toThrow("listPorts timeout");
    await vi.advanceTimersByTimeAsync(5000);
    await rejected;
  });
});

function makeJob(mode: FlashJobPayload["mode"]): FlashJobPayload {
  return {
    mode,
    chipId: "BK7231N",
    port: "/dev/ttyUSB0",
    baudRate: 921600,
    segments: null,
    flashStartHex: null,
    flashEndHex: null,
    eraseStartHex: null,
    eraseEndHex: null,
    readStartHex: null,
    readEndHex: null,
    readFilePath: null,
    firmwarePath: null,
    authorizeUuid: null,
    authorizeKey: null,
  };
}

describe("runJob", () => {
  it.each(["close", "error", "send"])(
    "settles and removes job listeners on %s",
    async (reason) => {
      const t = new WsTransport();
      const p = t.runJob(makeJob("erase"), [], () => {});
      const rejected = expect(p).rejects.toThrow();
      const ws = latest();
      if (reason === "send") ws.sendFailure = new Error("send failed");
      ws.open();
      await flush();
      if (reason === "close") ws.fireClose();
      if (reason === "error") ws.error();
      expect(ws.listenerCount).toBe(0);
      expect(ws.temporaryListenerCount).toBe(0);
      await rejected;
    },
  );

  it("keeps SWD settings and ignores errors owned by a filter request", async () => {
    const t = new WsTransport();
    const job = {
      ...makeJob("flash"),
      chipId: "GD32H77X",
      port: "probe",
      swd: { python: "py", pack: "file", frequencyHz: 2_000_000 },
    };
    const p = t.runJob(job, [], () => {});
    const ws = latest();
    ws.open();
    await flush();
    expect(ws.lastSent).toMatchObject({ job });
    ws.recv({ type: "error", request_id: "filter", message: "invalid regex" });
    ws.recv({
      type: "progress",
      payload: { kind: "done", result: { ok: { elapsed_secs: 1 } } },
    });
    await p;
    expect(ws.listenerCount).toBe(0);
  });

  it.each(["read", "erase", "authorize"] as const)(
    "does not load a leftover file during %s",
    async (mode) => {
      const file = new File(["old"], "old.bin");
      const read = vi.spyOn(file, "arrayBuffer");
      const t = new WsTransport();
      const p = t.runJob(makeJob(mode), [file], () => {});
      const ws = latest();
      ws.open();
      await flush();
      expect(read).not.toHaveBeenCalled();
      expect(ws.lastSent).not.toHaveProperty("file_content");
      if (mode === "read")
        ws.recv({
          type: "progress",
          payload: { kind: "file_content", content: "AAEC" },
        });
      ws.recv({
        type: "progress",
        payload: { kind: "done", result: { ok: { elapsed_secs: 1 } } },
      });
      await p;
    },
  );

  it("rejects a missing read output or malformed done without reporting success", async () => {
    for (const result of [undefined, { ok: { elapsed_secs: 1 } }]) {
      const t = new WsTransport(),
        progress = vi.fn();
      const p = t.runJob(makeJob("read"), [], progress);
      const ws = latest();
      ws.open();
      await flush();
      ws.recv({ type: "progress", payload: { kind: "done", result } });
      await expect(p).rejects.toThrow();
      expect(progress).not.toHaveBeenCalled();
      expect(ws.listenerCount + ws.temporaryListenerCount).toBe(0);
    }
  });

  it("streams progress then resolves on done.ok", async () => {
    const t = new WsTransport();
    const progress: unknown[] = [];
    const p = t.runJob(makeJob("erase"), [], (ev) => progress.push(ev));
    await flush();
    const ws = latest();
    ws.open();
    await flush();

    const sent = ws.lastSent as { type: string; job: { mode: string } };
    expect(sent.type).toBe("run_job");
    expect(sent.job.mode).toBe("erase");

    ws.recv({ type: "progress", payload: { kind: "phase", phase: "erase" } });
    ws.recv({ type: "progress", payload: { kind: "percent", value: 50 } });
    ws.recv({
      type: "progress",
      payload: { kind: "done", result: { ok: { elapsed_secs: 1 } } },
    });

    await expect(p).resolves.toBeUndefined();
    expect(progress.length).toBe(3);
    expect(progress[1]).toMatchObject({
      payload: { kind: "percent", value: 50 },
    });
    expect(ws.listenerCount).toBe(0);
    expect(ws.temporaryListenerCount).toBe(0);
  });

  it("buffers a file_content frame and attaches it to the next progress event", async () => {
    const t = new WsTransport();
    const progress: Array<{
      payload: { kind: string };
      fileContent?: { name: string; content: string } | null;
    }> = [];
    const p = t.runJob(makeJob("read"), [], (ev) => progress.push(ev as never));
    await flush();
    const ws = latest();
    ws.open();
    await flush();

    // file_content does not itself produce a progress callback.
    ws.recv({
      type: "progress",
      payload: { kind: "file_content", name: "dump.bin", content: "QUJD" },
    });
    expect(progress.length).toBe(0);

    // Next progress event carries the buffered file content.
    ws.recv({
      type: "progress",
      payload: { kind: "done", result: { ok: { elapsed_secs: 1 } } },
    });
    await p;
    expect(progress.length).toBe(1);
    expect(progress[0].fileContent).toEqual({
      name: "dump.bin",
      content: "QUJD",
    });
  });

  it("defaults file_content name/content when omitted", async () => {
    const t = new WsTransport();
    const progress: Array<{ fileContent?: { name: string } | null }> = [];
    const p = t.runJob(makeJob("read"), [], (ev) => progress.push(ev as never));
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({ type: "progress", payload: { kind: "file_content" } });
    ws.recv({
      type: "progress",
      payload: { kind: "done", result: { ok: { elapsed_secs: 1 } } },
    });
    await p;
    expect(progress[0].fileContent).toEqual({ name: "read.bin", content: "" });
  });

  it("rejects with 'Cancelled' on a done.cancelled result", async () => {
    const t = new WsTransport();
    const p = t.runJob(makeJob("flash"), [], () => {});
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({
      type: "progress",
      payload: { kind: "done", result: { cancelled: { elapsed_secs: 1 } } },
    });
    await expect(p).rejects.toThrow("Cancelled");
  });

  it("rejects with the error message on a done.err result", async () => {
    const t = new WsTransport();
    const p = t.runJob(makeJob("flash"), [], () => {});
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({
      type: "progress",
      payload: {
        kind: "done",
        result: { err: { message: "write failed", elapsed_secs: 1 } },
      },
    });
    await expect(p).rejects.toThrow("write failed");
  });

  it("rejects on a top-level error frame", async () => {
    const t = new WsTransport();
    const p = t.runJob(makeJob("flash"), [], () => {});
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({ type: "error", message: "abort" });
    await expect(p).rejects.toThrow("abort");
    expect(ws.listenerCount).toBe(0);
  });

  it("base64-encodes a single firmware file into file_content", async () => {
    const t = new WsTransport();
    const file = new File([new Uint8Array([65, 66, 67])], "fw.bin"); // "ABC"
    const p = t.runJob(makeJob("flash"), [file], () => {});
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    const sent = ws.lastSent as { file_content?: string };
    expect(sent.file_content).toBe("QUJD"); // base64("ABC")
    ws.recv({
      type: "progress",
      payload: { kind: "done", result: { ok: { elapsed_secs: 1 } } },
    });
    await p;
  });

  it("base64-encodes multiple segment files into file_contents", async () => {
    const t = new WsTransport();
    const job = makeJob("flash");
    job.segments = [
      { firmwarePath: "a", startAddr: "0x0", endAddr: "0x10" },
      { firmwarePath: "b", startAddr: "0x20", endAddr: "0x30" },
    ];
    const fileA = new File([new Uint8Array([65, 66, 67])], "a.bin"); // ABC
    const p = t.runJob(job, [fileA, null], () => {});
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    const sent = ws.lastSent as { file_contents?: string[] };
    expect(sent.file_contents).toEqual(["QUJD", ""]);
    ws.recv({
      type: "progress",
      payload: { kind: "done", result: { ok: { elapsed_secs: 1 } } },
    });
    await p;
  });
});

describe("authorizeConfirm", () => {
  it("sends authorize_confirm frame when socket is open", async () => {
    const t = new WsTransport();
    const a = t.isAvailable();
    await flush();
    const ws = latest();
    ws.open();
    await a;
    t.authorizeConfirm(true);
    expect(ws.lastSent).toEqual({ type: "authorize_confirm", confirmed: true });
  });

  it("sends authorize_confirm false when user declines", async () => {
    const t = new WsTransport();
    const a = t.isAvailable();
    await flush();
    const ws = latest();
    ws.open();
    await a;
    t.authorizeConfirm(false);
    expect(ws.lastSent).toEqual({
      type: "authorize_confirm",
      confirmed: false,
    });
  });

  it("is a no-op when there is no open socket", () => {
    const t = new WsTransport();
    expect(() => t.authorizeConfirm(true)).not.toThrow();
  });
});

describe("cancelJob", () => {
  it("sends a cancel frame when the socket is open", async () => {
    const t = new WsTransport();
    const a = t.isAvailable();
    await flush();
    const ws = latest();
    ws.open();
    await a;
    t.cancelJob();
    expect(ws.lastSent).toEqual({ type: "cancel" });
  });

  it("is a no-op when there is no open socket", () => {
    const t = new WsTransport();
    expect(() => t.cancelJob()).not.toThrow();
  });
});

describe("serialDebugOpen / send / close", () => {
  it("resolves on serial_debug_opened and routes chunks to onChunk", async () => {
    const t = new WsTransport();
    const chunks: unknown[] = [];
    const chunkBatches: unknown[] = [];
    const disconnects: string[] = [];
    const cfg = { port: "/dev/ttyUSB0", baudRate: 115200 } as never;
    const p = t.serialDebugOpen(
      cfg,
      (c) => chunks.push(c),
      (batch) => chunkBatches.push(batch),
      (r) => disconnects.push(r),
      () => {},
    );
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    expect(ws.lastSent).toEqual({ type: "serial_debug_open", cfg });

    ws.recv({ type: "serial_debug_opened" });
    await expect(p).resolves.toBeUndefined();

    const chunk = { direction: "rx", tsMs: 1, bytes: [1, 2, 3] };
    ws.recv({ type: "serial_debug_chunk", chunk });
    expect(chunks).toEqual([chunk]);
    expect(chunkBatches).toEqual([]);

    ws.recv({ type: "serial_debug_disconnected", reason: "unplugged" });
    expect(disconnects).toEqual(["unplugged"]);
  });

  it("routes serial_debug_chunk_batch frames to onChunkBatch in order", async () => {
    const t = new WsTransport();
    const chunks: unknown[] = [];
    const chunkBatches: unknown[] = [];
    const p = t.serialDebugOpen(
      { port: "x" } as never,
      (c) => chunks.push(c),
      (batch) => chunkBatches.push(batch),
      () => {},
      () => {},
    );
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({ type: "serial_debug_opened" });
    await p;

    ws.recv({
      type: "serial_debug_chunk_batch",
      chunks: [
        { direction: "rx", tsMs: 1, bytes: [1] },
        { direction: "rx", tsMs: 2, bytes: [2, 3] },
      ],
    });

    expect(chunks).toEqual([]);
    expect(chunkBatches).toEqual([
      [
        { direction: "rx", tsMs: 1, bytes: [1] },
        { direction: "rx", tsMs: 2, bytes: [2, 3] },
      ],
    ]);
  });

  it("routes serial_debug_archive_capped and maps limit_mib to limitMib", async () => {
    const t = new WsTransport();
    const capped: unknown[] = [];
    const p = t.serialDebugOpen(
      { port: "x" } as never,
      () => {},
      () => {},
      () => {},
      (payload) => capped.push(payload),
    );
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({ type: "serial_debug_opened" });
    await p;

    ws.recv({ type: "serial_debug_archive_capped", limit_mib: 256 });
    expect(capped).toEqual([{ limitMib: 256 }]);

    // A malformed frame must not synthesise a NaN notice.
    ws.recv({ type: "serial_debug_archive_capped" });
    expect(capped).toHaveLength(1);
  });

  it("rejects serialDebugOpen on an error frame", async () => {
    const t = new WsTransport();
    const p = t.serialDebugOpen(
      { port: "x" } as never,
      () => {},
      () => {},
      () => {},
      () => {},
    );
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({ type: "error", message: "open failed" });
    await expect(p).rejects.toThrow("open failed");
  });

  it("serialDebugSend sends a serial_debug_send frame with byte array", async () => {
    const t = new WsTransport();
    const p = t.serialDebugSend(new Uint8Array([10, 20, 30]));
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    const { request_id } = ws.lastSent as { request_id: string };
    ws.recv({ type: "serial_debug_sent", request_id });
    await p;
    expect(ws.lastSent).toEqual({
      request_id: expect.any(String),
      type: "serial_debug_send",
      bytes: [10, 20, 30],
    });
  });

  it("rejects only the matching failed write and detects socket loss", async () => {
    const t = new WsTransport();
    const disconnected = vi.fn();
    const opening = t.serialDebugOpen(
      { port: "x" } as never,
      vi.fn(),
      vi.fn(),
      disconnected,
      vi.fn(),
    );
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({ type: "serial_debug_opened" });
    await opening;
    const send = t.serialDebugSend(Uint8Array.of(1));
    await flush();
    ws.recv({ type: "serial_debug_sent", request_id: "other" });
    ws.recv({
      type: "error",
      message: "write failed",
      request_id: (ws.lastSent as { request_id: string }).request_id,
    });
    await expect(send).rejects.toThrow("write failed");
    ws.close();
    expect(disconnected).toHaveBeenCalledTimes(1);
  });
  it("rejects an interrupted open", async () => {
    const t = new WsTransport();
    const opening = t.serialDebugOpen(
      { port: "x" } as never,
      vi.fn(),
      vi.fn(),
      vi.fn(),
      vi.fn(),
    );
    const ws = latest();
    ws.open();
    await flush();
    ws.close();
    await expect(opening).rejects.toThrow();
  });
  it("waits for the final batch and close acknowledgement before detaching", async () => {
    const t = new WsTransport();
    const chunks: unknown[] = [];
    const batches: unknown[] = [];
    const p = t.serialDebugOpen(
      { port: "x" } as never,
      (c) => chunks.push(c),
      (items) => batches.push(...items),
      () => {},
      () => {},
    );
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({ type: "serial_debug_opened" });
    await p;

    const closing = t.serialDebugClose();
    expect(ws.lastSent).toEqual({ type: "serial_debug_close" });
    let settled = false;
    void closing.then(() => (settled = true));
    await flush();
    expect(settled).toBe(false);

    ws.recv({
      type: "serial_debug_chunk_batch",
      chunks: [{ direction: "rx", bytes: [65] }],
    });
    ws.recv({ type: "serial_debug_closed" });
    await closing;
    expect(batches).toEqual([{ direction: "rx", bytes: [65] }]);

    ws.recv({ type: "serial_debug_chunk", chunk: { direction: "rx" } });
    expect(chunks).toEqual([]);
  });

  it.each(["error", "close", "send"] as const)(
    "settles a failed close on socket %s and removes temporary listeners",
    async (failure) => {
      const t = new WsTransport();
      const opening = t.serialDebugOpen(
        { port: "x" } as never,
        () => {},
        () => {},
        () => {},
        () => {},
      );
      await flush();
      const ws = latest();
      ws.open();
      await flush();
      ws.recv({ type: "serial_debug_opened" });
      await opening;

      if (failure === "send") ws.sendFailure = new Error("send failed");
      const closing = t.serialDebugClose();
      const closingResult = expect(closing).rejects.toThrow(
        failure === "send"
          ? "send failed"
          : "closed before serial-debug drain acknowledgement",
      );
      const repeated = t.serialDebugClose();
      const repeatedResult = expect(repeated).rejects.toThrow(
        failure === "send"
          ? "send failed"
          : "closed before serial-debug drain acknowledgement",
      );
      expect(
        ws.sent.filter(
          (frame) => (frame as { type: string }).type === "serial_debug_close",
        ),
      ).toHaveLength(failure === "send" ? 0 : 1);
      if (failure === "error") ws.error();
      else if (failure === "close") ws.fireClose();
      await closingResult;
      await repeatedResult;
      expect(ws.listenerCount).toBe(0);
      expect(ws.temporaryListenerCount).toBe(0);
    },
  );
});

describe("serialDebugSessionReadPage", () => {
  it("requests a session page and resolves on serial_debug_session_page", async () => {
    const t = new WsTransport();
    const p = t.serialDebugSessionReadPage(100, 50);
    await flush();
    const ws = latest();
    ws.open();
    await flush();

    expect(ws.lastSent).toMatchObject({
      type: "serial_debug_session_read_page",
      start: 100,
      limit: 50,
    });
    const request = ws.lastSent as { request_id?: string };
    expect(request.request_id).toBeTruthy();

    ws.recv({
      type: "serial_debug_session_page",
      request_id: request.request_id,
      page: {
        totalLines: 123,
        start: 100,
        items: [{ id: 1, tsMs: 1, direction: "rx", text: "line" }],
      },
    });

    await expect(p).resolves.toEqual({
      totalLines: 123,
      start: 100,
      items: [{ id: 1, tsMs: 1, direction: "rx", text: "line" }],
    });
  });

  it("correlates concurrent session page responses by request_id", async () => {
    const t = new WsTransport();
    const first = t.serialDebugSessionReadPage(0, 10);
    const second = t.serialDebugSessionReadPage(10, 10);
    await flush();
    const ws = latest();
    ws.open();
    await flush();

    const firstRequest = ws.sent[ws.sent.length - 2] as {
      request_id?: string;
      start: number;
      limit: number;
    };
    const secondRequest = ws.sent[ws.sent.length - 1] as {
      request_id?: string;
      start: number;
      limit: number;
    };

    expect(firstRequest.request_id).toBeTruthy();
    expect(secondRequest.request_id).toBeTruthy();
    expect(firstRequest.request_id).not.toBe(secondRequest.request_id);

    ws.recv({
      type: "serial_debug_session_page",
      request_id: secondRequest.request_id,
      page: {
        totalLines: 20,
        start: 10,
        items: [{ id: 2, tsMs: 2, direction: "rx", text: "second" }],
      },
    });
    ws.recv({
      type: "serial_debug_session_page",
      request_id: firstRequest.request_id,
      page: {
        totalLines: 20,
        start: 0,
        items: [{ id: 1, tsMs: 1, direction: "rx", text: "first" }],
      },
    });

    await expect(first).resolves.toEqual({
      totalLines: 20,
      start: 0,
      items: [{ id: 1, tsMs: 1, direction: "rx", text: "first" }],
    });
    await expect(second).resolves.toEqual({
      totalLines: 20,
      start: 10,
      items: [{ id: 2, tsMs: 2, direction: "rx", text: "second" }],
    });
  });
});

describe("serialDebugFilterAdd", () => {
  it("waits for the matching request_id and ignores unrelated filter updates", async () => {
    const t = new WsTransport();
    const pending = t.serialDebugFilterAdd("ERR", false, "#f00");
    await flush();
    const ws = latest();
    ws.open();
    await flush();

    const request = ws.lastSent as {
      request_id?: string;
      keyword: string;
      use_regex: boolean;
      color: string;
    };
    expect(request.request_id).toBeTruthy();

    ws.recv({
      type: "serial_debug_filter_updated",
      request_id: "different-request",
      def: {
        id: "filter-other",
        keyword: "OTHER",
        useRegex: false,
        color: "#0f0",
      },
      stats: {
        filterId: "filter-other",
        status: "pending",
        scannedUntilLineNo: 0,
        totalLinesSnapshot: 0,
        totalMatches: 0,
      },
    });
    ws.recv({
      type: "serial_debug_filter_updated",
      request_id: request.request_id,
      def: {
        id: "filter-1",
        keyword: "ERR",
        useRegex: false,
        color: "#f00",
      },
      stats: {
        filterId: "filter-1",
        status: "pending",
        scannedUntilLineNo: 0,
        totalLinesSnapshot: 0,
        totalMatches: 0,
      },
    });

    await expect(pending).resolves.toEqual({
      def: {
        id: "filter-1",
        keyword: "ERR",
        useRegex: false,
        color: "#f00",
      },
      stats: {
        filterId: "filter-1",
        status: "pending",
        scannedUntilLineNo: 0,
        totalLinesSnapshot: 0,
        totalMatches: 0,
      },
    });
  });
});

describe("serial-debug request edge cases", () => {
  const filterPage = {
    filterId: "f",
    totalMatches: 1,
    start: 0,
    items: [{ lineNo: 1, tsMs: 100, direction: "rx" as const, text: "line" }],
  };
  const debugConfig = {
    port: "loopback",
    baudRate: 115200,
    dataBits: "eight" as const,
    parity: "none" as const,
    stopBits: "one" as const,
  };

  it("correlates concurrent filter pages by request_id", async () => {
    const t = new WsTransport();
    const first = t.serialDebugFilterReadMatches("f", 0, 10);
    const second = t.serialDebugFilterReadMatches("f", 10, 10);
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    const requests = ws.sent.slice(-2) as Array<{ request_id: string }>;
    expect(requests[0].request_id).not.toBe(requests[1].request_id);

    ws.recv({
      type: "serial_debug_filter_page",
      request_id: requests[1].request_id,
      page: {
        ...filterPage,
        start: 10,
        items: [{ ...filterPage.items[0], lineNo: 2, text: "second" }],
      },
    });
    ws.recv({
      type: "serial_debug_filter_page",
      request_id: requests[0].request_id,
      page: filterPage,
    });
    await expect(first).resolves.toEqual(filterPage);
    await expect(second).resolves.toEqual({
      ...filterPage,
      start: 10,
      items: [{ ...filterPage.items[0], lineNo: 2, text: "second" }],
    });
  });

  it.each(["filter", "session"] as const)(
    "propagates a request-scoped server error from %s paging",
    async (kind) => {
      const t = new WsTransport();
      const pending =
        kind === "filter"
          ? t.serialDebugFilterReadMatches("f", 0, 1)
          : t.serialDebugSessionReadPage(0, 1);
      const rejected = expect(pending).rejects.toThrow("page failed");
      await flush();
      const ws = latest();
      ws.open();
      await flush();
      const request = ws.lastSent as { request_id: string };
      ws.recv({
        type: "error",
        request_id: request.request_id,
        message: "page failed",
      });
      await rejected;
    },
  );

  it.each([
    ["filter", "close"],
    ["filter", "error"],
    ["filter", "send"],
    ["session", "close"],
    ["session", "error"],
    ["session", "send"],
  ] as const)(
    "rejects and cleans up a %s page request after socket %s",
    async (kind, failure) => {
      const t = new WsTransport();
      const pending =
        kind === "filter"
          ? t.serialDebugFilterReadMatches("f", 0, 1)
          : t.serialDebugSessionReadPage(0, 1);
      const rejected = expect(pending).rejects.toThrow(
        failure === "close"
          ? /WebSocket closed/
          : failure === "error"
            ? /WebSocket error/
            : "send failed",
      );
      await flush();
      const ws = latest();
      if (failure === "send") ws.sendFailure = new Error("send failed");
      ws.open();
      await flush();
      if (failure === "close") ws.fireClose();
      else if (failure === "error") ws.error();
      await rejected;
      expect(ws.listenerCount).toBe(0);
      expect(ws.temporaryListenerCount).toBe(0);
    },
  );

  it("rejects a pending session page immediately on close", async () => {
    const t = new WsTransport();
    const pending = t.serialDebugSessionReadPage(0, 1);
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    let settled = false;
    void pending.then(
      () => {
        settled = true;
      },
      () => {
        settled = true;
      },
    );
    ws.fireClose();
    await flush();
    expect(settled).toBe(true);
    await expect(pending).rejects.toThrow(/WebSocket closed/);
  });

  it("maps dropped-byte notifications and archived_before", async () => {
    const t = new WsTransport();
    const dropped: unknown[] = [];
    const opening = t.serialDebugOpen(
      debugConfig,
      () => {},
      () => {},
      () => {},
      () => {},
      (p) => dropped.push(p),
    );
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({ type: "serial_debug_opened" });
    await opening;
    ws.recv({
      type: "serial_debug_chunks_dropped",
      dropped_bytes: 42,
      archived_before: 19,
    });
    expect(dropped).toEqual([{ droppedBytes: 42, archivedBefore: 19 }]);
  });

  it("maps archived_before on archive-cap notifications", async () => {
    const t = new WsTransport();
    const capped: unknown[] = [];
    const opening = t.serialDebugOpen(
      debugConfig,
      () => {},
      () => {},
      () => {},
      (p) => capped.push(p),
    );
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({ type: "serial_debug_opened" });
    await opening;
    ws.recv({
      type: "serial_debug_archive_capped",
      limit_mib: 32,
      archived_before: 7,
    });
    expect(capped).toEqual([{ limitMib: 32, archivedBefore: 7 }]);
  });

  it("does not retain the previous chunk subscriber after close and reopen", async () => {
    const t = new WsTransport();
    const oldChunks: unknown[] = [];
    const newChunks: unknown[] = [];
    const open = (sink: unknown[]) =>
      t.serialDebugOpen(
        debugConfig,
        (c) => sink.push(c),
        () => {},
        () => {},
        () => {},
      );
    const first = open(oldChunks);
    await flush();
    const ws = latest();
    ws.open();
    await flush();
    ws.recv({ type: "serial_debug_opened" });
    await first;
    const closing = t.serialDebugClose();
    ws.recv({ type: "serial_debug_closed" });
    await closing;

    const second = open(newChunks);
    await flush();
    ws.recv({ type: "serial_debug_opened" });
    await second;
    const chunk = { direction: "rx", tsMs: 1, bytes: [1] };
    ws.recv({ type: "serial_debug_chunk", chunk });
    expect(oldChunks).toEqual([]);
    expect(newChunks).toEqual([chunk]);
  });
});

describe("singleton export", () => {
  it("exports a ready-to-use wsTransport instance", () => {
    expect(wsTransport).toBeInstanceOf(WsTransport);
  });
});

describe("serial device notifications", () => {
  it("reattaches on reconnect and removes its listener when unsubscribed", async () => {
    const transport = new WsTransport();
    const changed = vi.fn();
    const subscribed = transport.onSerialPortsChanged(changed);
    await flush();
    const first = latest();
    first.open();
    const stop = await subscribed;
    first.recv({ type: "serial_ports_changed" });
    expect(changed).toHaveBeenCalledOnce();
    first.fireClose();
    const ports = transport.listPorts();
    await flush();
    const second = latest();
    second.open();
    await flush();
    second.recv({ type: "ports", ports: ["COM3"] });
    await ports;
    second.recv({ type: "serial_ports_changed" });
    expect(changed).toHaveBeenCalledTimes(2);
    stop();
    expect(second.listenerCount).toBe(0);
    second.recv({ type: "serial_ports_changed" });
    expect(changed).toHaveBeenCalledTimes(2);
  });
});
