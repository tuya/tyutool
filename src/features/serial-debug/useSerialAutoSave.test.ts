// @vitest-environment happy-dom
import { createPinia, setActivePinia } from "pinia";
import { createApp, defineComponent, h, KeepAlive, nextTick, ref } from "vue";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { SerialDebugTransport } from "./transport";
import { __setSerialDebugTransportForTest } from "./transport";
import {
  AUTO_SAVE_BACKFILL_PAGE_SIZE,
  AUTO_SAVE_FLUSH_MAX_CHARS,
  AUTO_SAVE_QUEUE_MAX_LINES,
} from "./constants";
import { useSerialDebugStore } from "@/stores/serial-debug";
import { useSerialAutoSave } from "./useSerialAutoSave";
import { formatTs } from "./utils";
import type {
  DebugChunk,
  SerialDebugLine,
  SerialDebugSessionPage,
} from "./types";

const invokeSpy = vi.hoisted(() => vi.fn());

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeSpy,
}));

vi.mock("vue-i18n", async (importOriginal) => {
  const actual = await importOriginal<typeof import("vue-i18n")>();
  return {
    ...actual,
    useI18n: () => ({
      t: (key: string, params?: { msg?: string }) =>
        params?.msg ? `${key}: ${params.msg}` : key,
    }),
  };
});

type SessionPageHandler = (
  start: number,
  limit: number,
) => Promise<SerialDebugSessionPage>;

/** Default: no session archive at all (port never opened). */
const noArchive: SessionPageHandler = async () => {
  throw new Error("no session");
};

let sessionPageHandler: SessionPageHandler = noArchive;

/**
 * What the fake archive answers when the store archives a `sys` line: the
 * `lineNo` it was written as, or null for "not archived". Set per test.
 */
let sysLineArchivePosition: number | null = null;

/** Holds the sys-line archive write open, to model a slow round trip. */
let sysLineGate: Promise<void> | null = null;
let clearSessionCalls = 0;
let chunkBatchListener: ((chunks: DebugChunk[]) => void) | null = null;
let closingChunkBatch: DebugChunk[] | null = null;

/** Serve `lines` as an archive; `growBy` fakes a session that keeps growing. */
function archivePages(
  lines: readonly SerialDebugLine[],
  growBy = 0,
): SessionPageHandler {
  let calls = 0;
  return async (start, limit) => {
    const totalLines = lines.length + calls * growBy;
    calls += 1;
    return {
      totalLines,
      start,
      items: lines.slice(start, start + limit),
    };
  };
}

function fakeTransport(): SerialDebugTransport {
  return {
    async open() {},
    async close() {
      if (closingChunkBatch) chunkBatchListener?.(closingChunkBatch);
    },
    async send() {},
    async clearSession() {
      clearSessionCalls += 1;
    },
    async appendSysLine() {
      if (sysLineGate) await sysLineGate;
      return sysLineArchivePosition;
    },
    async addFilter() {
      throw new Error("not implemented");
    },
    async removeFilter() {},
    async readFilterMatches() {
      throw new Error("not implemented");
    },
    async readSessionPage(start, limit) {
      return await sessionPageHandler(start, limit);
    },
    async setArchiveLimit() {},
    onChunk() {
      return () => {};
    },
    onChunkBatch(listener) {
      chunkBatchListener = listener;
      return () => {};
    },
    onDisconnect() {
      return () => {};
    },
    onFilterUpdated() {
      return () => {};
    },
    onArchiveCapped() {
      return () => {};
    },
  };
}

async function flushMicrotasks(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
  await nextTick();
}

/** Enough microtask rounds for a multi-page backfill to run to completion. */
async function settle(rounds = 12): Promise<void> {
  for (let i = 0; i < rounds; i += 1) {
    await flushMicrotasks();
  }
}

const BACKLOG_LINE_CHARS = 512;
// Mirrors the store's estimatedChars (text.length + 48) and the drain budget.
const BACKLOG_LINES_PER_APPEND = Math.floor(
  AUTO_SAVE_FLUSH_MAX_CHARS / (BACKLOG_LINE_CHARS + 48),
);

/** Feed `lineCount` lines of BACKLOG_LINE_CHARS chars through the store. */
function feedBacklog(
  s: ReturnType<typeof useSerialDebugStore>,
  lineCount: number,
): void {
  const sliceLines = 200;
  for (let sent = 0; sent < lineCount; sent += sliceLines) {
    const n = Math.min(sliceLines, lineCount - sent);
    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from(`${"x".repeat(BACKLOG_LINE_CHARS)}\n`.repeat(n))],
    });
  }
}

describe("useSerialAutoSave", () => {
  let app: ReturnType<typeof createApp> | null = null;
  let host: HTMLDivElement | null = null;

  beforeEach(() => {
    vi.useFakeTimers();
    invokeSpy.mockReset();
    sessionPageHandler = noArchive;
    sysLineArchivePosition = null;
    sysLineGate = null;
    clearSessionCalls = 0;
    chunkBatchListener = null;
    closingChunkBatch = null;
    setActivePinia(createPinia());
    __setSerialDebugTransportForTest(fakeTransport());
  });

  afterEach(() => {
    app?.unmount();
    host?.remove();
    app = null;
    host = null;
    __setSerialDebugTransportForTest(null);
    vi.useRealTimers();
  });

  function mountAutoSave(s: ReturnType<typeof useSerialDebugStore>): void {
    host = document.createElement("div");
    document.body.appendChild(host);
    app = createApp(
      defineComponent({
        setup() {
          useSerialAutoSave(s);
          return () => null;
        },
      }),
    );
    app.mount(host);
  }

  /**
   * Same composable, but inside a `<KeepAlive>` so that navigating away from and
   * back to the page runs the real `onDeactivated` / `onActivated` hooks.
   */
  function mountKeptAlive(s: ReturnType<typeof useSerialDebugStore>): {
    deactivate: () => Promise<void>;
    activate: () => Promise<void>;
  } {
    host = document.createElement("div");
    document.body.appendChild(host);
    const shown = ref(true);
    const Page = defineComponent({
      setup() {
        useSerialAutoSave(s);
        return () => null;
      },
    });
    app = createApp(
      defineComponent({
        setup() {
          return () => h(KeepAlive, null, [shown.value ? h(Page) : h("div")]);
        },
      }),
    );
    app.mount(host);
    return {
      async deactivate() {
        shown.value = false;
        await nextTick();
      },
      async activate() {
        shown.value = true;
        await nextTick();
      },
    };
  }

  /**
   * The file-writing invokes only — starting a session also invokes
   * `register_dialog_path` to renew the write authorization.
   */
  function appendCalls(): unknown[][] {
    return invokeSpy.mock.calls.filter(
      (call) => call[0] === "append_text_file",
    );
  }

  function registerCalls(): unknown[][] {
    return invokeSpy.mock.calls.filter(
      (call) => call[0] === "register_dialog_path",
    );
  }

  function writtenContents(): string[] {
    return appendCalls().map(
      (call) => (call[1] as { content: string }).content,
    );
  }

  it("starts for an already open post-flash port and saves the first line exactly once", async () => {
    const s = useSerialDebugStore();
    s.port = "COM3";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    mountAutoSave(s);
    await settle();
    expect(s.sessionAutoSavePath).not.toBeNull();
    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("boot-1\n")],
    });
    s.open = false;
    await nextTick();
    await settle();
    await settle();
    expect(
      writtenContents()
        .join("")
        .match(/boot-1/g),
    ).toHaveLength(1);
  });

  it("waits for an in-flight flush to finish before dropping the session path", async () => {
    const s = useSerialDebugStore();
    host = document.createElement("div");
    document.body.appendChild(host);
    app = createApp(
      defineComponent({
        setup() {
          useSerialAutoSave(s);
          return () => null;
        },
      }),
    );
    app.mount(host);

    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();
    // Let the session-start authorization renewal land before the per-call
    // mocks below, so they apply to the file writes.
    await settle();
    expect(s.sessionAutoSavePath).not.toBeNull();

    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("first\n")],
    });

    let releaseFirstWrite: (() => void) | null = null;
    invokeSpy
      .mockImplementationOnce(
        () =>
          new Promise<void>((resolve) => {
            releaseFirstWrite = resolve;
          }),
      )
      .mockResolvedValueOnce(undefined);

    await vi.advanceTimersByTimeAsync(5000);
    expect(appendCalls()).toHaveLength(1);

    s.appendChunk({
      direction: "rx",
      tsMs: 1001,
      bytes: [...Buffer.from("second\n")],
    });
    s.open = false;
    await nextTick();

    expect(s.sessionAutoSavePath).not.toBeNull();

    (releaseFirstWrite as (() => void) | null)?.();
    await flushMicrotasks();
    await vi.waitFor(() => expect(s.sessionAutoSavePath).toBeNull());

    expect(appendCalls()).toHaveLength(2);
    expect(s.sessionAutoSavePath).toBeNull();
  });

  it.each([
    [
      "auto-save is disabled",
      (s: ReturnType<typeof useSerialDebugStore>) => {
        s.autoSave = false;
      },
    ],
    [
      "the auto-save directory is cleared",
      (s: ReturnType<typeof useSerialDebugStore>) => {
        s.autoSaveDir = "";
      },
    ],
  ])(
    "flushes pending lines and closes the session when %s",
    async (_reason, stopAutoSave) => {
      const s = useSerialDebugStore();
      mountAutoSave(s);
      invokeSpy.mockResolvedValue(undefined);

      s.port = "/dev/ttyUSB0";
      s.autoSave = true;
      s.autoSaveDir = "/logs";
      s.open = true;
      await nextTick();
      await settle();

      s.appendChunk({
        direction: "rx",
        tsMs: 1000,
        bytes: [...Buffer.from("pending\n")],
      });
      stopAutoSave(s);
      await nextTick();
      await settle();

      expect(writtenContents()).toEqual([
        `[${formatTs(1000)}] [RX ] pending\n`,
      ]);
      expect(s.sessionAutoSavePath).toBeNull();
    },
  );

  it("stops auto-save and reports a write failure", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockImplementation(async (cmd: string) => {
      if (cmd === "append_text_file") throw new Error("disk full");
    });

    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();

    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("will fail\n")],
    });
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    expect(s.sessionAutoSavePath).toBeNull();
    expect(
      s.lines.some(
        (line) => line.text === "serialDebug.autoSave.errWrite: disk full",
      ),
    ).toBe(true);

    const failedWrites = appendCalls().length;
    await vi.advanceTimersByTimeAsync(10000);
    expect(appendCalls()).toHaveLength(failedWrites);
  });

  it("drains a large close-time backlog in bounded append batches", async () => {
    const s = useSerialDebugStore();
    host = document.createElement("div");
    document.body.appendChild(host);
    app = createApp(
      defineComponent({
        setup() {
          useSerialAutoSave(s);
          return () => null;
        },
      }),
    );
    app.mount(host);

    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();

    const lineText = "x".repeat(2048);
    const lineCount = Math.ceil(AUTO_SAVE_FLUSH_MAX_CHARS / 2048) + 8;
    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from(`${`${lineText}\n`.repeat(lineCount)}`)],
    });

    invokeSpy.mockResolvedValue(undefined);

    s.open = false;
    await nextTick();
    // The final flush first awaits the (empty) archive backfill, so give it more
    // than a couple of microtask rounds.
    await settle();
    await vi.waitFor(() => expect(s.sessionAutoSavePath).toBeNull());

    expect(appendCalls().length).toBeGreaterThan(1);
    expect(s.sessionAutoSavePath).toBeNull();
    for (const call of appendCalls()) {
      expect((call[1] as { content: string }).content.length).toBeLessThan(
        AUTO_SAVE_FLUSH_MAX_CHARS * 2,
      );
    }
  });

  it("drains the whole backlog within one periodic tick", async () => {
    const s = useSerialDebugStore();
    host = document.createElement("div");
    document.body.appendChild(host);
    app = createApp(
      defineComponent({
        setup() {
          useSerialAutoSave(s);
          return () => null;
        },
      }),
    );
    app.mount(host);

    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();

    invokeSpy.mockResolvedValue(undefined);
    feedBacklog(s, BACKLOG_LINES_PER_APPEND * 5 + 10);

    await vi.advanceTimersByTimeAsync(5000);
    await flushMicrotasks();

    // A single append per tick would leave most of this behind forever.
    expect(appendCalls().length).toBeGreaterThanOrEqual(5);
    expect(s.drainPendingAutoSaveLines(Infinity)).toEqual([]);
  });

  it("continues beyond the per-turn append cap on zero-delay turns", async () => {
    const s = useSerialDebugStore();
    host = document.createElement("div");
    document.body.appendChild(host);
    app = createApp(
      defineComponent({
        setup() {
          useSerialAutoSave(s);
          return () => null;
        },
      }),
    );
    app.mount(host);

    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();

    const taskEvents: string[] = [];
    invokeSpy.mockImplementation(async (cmd: string) => {
      if (cmd === "append_text_file") taskEvents.push("write");
    });
    feedBacklog(s, BACKLOG_LINES_PER_APPEND * 20);
    setTimeout(() => taskEvents.push("marker"), 0);

    await vi.advanceTimersByTimeAsync(1);
    await settle(20);

    const markerIndex = taskEvents.indexOf("marker");
    expect(
      taskEvents.slice(0, markerIndex).filter((event) => event === "write"),
    ).toHaveLength(16);
    expect(
      taskEvents.slice(markerIndex + 1).filter((event) => event === "write"),
    ).toHaveLength(4);
    expect(appendCalls()).toHaveLength(20);
    expect(s.drainPendingAutoSaveLines(Infinity)).toEqual([]);
  });

  it("coalesces a high-rate short-line burst into batched writes without a 5 s wait", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();

    for (let round = 0; round < 50; round += 1) {
      for (let i = 0; i < 1000; i += 1) {
        s.appendChunk({
          direction: "rx",
          tsMs: round * 1000 + i,
          bytes: [0x78, 0x0a],
        });
      }
      await vi.advanceTimersByTimeAsync(20);
      await settle(4);
    }
    await vi.advanceTimersByTimeAsync(1);
    await settle(30);

    expect(s.autoSave).toBe(true);
    expect(appendCalls().length).toBeLessThan(100);
    expect(
      writtenContents()
        .join("")
        .match(/\[RX \] x\n/g),
    ).toHaveLength(50000);
    expect(s.pendingAutoSaveStats()).toEqual({
      queueCount: 0,
      estimatedChars: 0,
    });
  });

  it("bounds a stalled writer, warns once, and drains accepted lines to the old file", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    let releaseWrite!: () => void;
    let heldFirstWrite = false;
    invokeSpy.mockImplementation(async (cmd: string) => {
      if (cmd === "append_text_file" && !heldFirstWrite) {
        heldFirstWrite = true;
        await new Promise<void>((resolve) => (releaseWrite = resolve));
      }
    });
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/old";
    s.open = true;
    await nextTick();
    await settle();
    const oldPath = s.sessionAutoSavePath;

    for (let i = 0; i < 256; i += 1) {
      s.appendChunk({ direction: "rx", tsMs: i, bytes: [0x78, 0x0a] });
    }
    await vi.advanceTimersByTimeAsync(1);
    await settle();
    expect(appendCalls()).toHaveLength(1);

    for (let i = 256; i < AUTO_SAVE_QUEUE_MAX_LINES + 1; i += 1) {
      s.appendChunk({ direction: "rx", tsMs: i, bytes: [0x78, 0x0a] });
    }
    expect(s.pendingAutoSaveStats().queueCount).toBeLessThanOrEqual(
      AUTO_SAVE_QUEUE_MAX_LINES,
    );
    expect(s.autoSave).toBe(false);
    expect(
      s.lines.filter(
        (line) => line.text === "serialDebug.autoSave.queueOverflow",
      ),
    ).toHaveLength(1);
    expect(s.lines.some((line) => line.text === "x")).toBe(true);

    releaseWrite();
    await settle(100);
    expect(s.pendingAutoSaveStats()).toEqual({
      queueCount: 0,
      estimatedChars: 0,
    });
    const writes = appendCalls().map(
      (call) => call[1] as { path: string; content: string },
    );
    expect(writes.every((write) => write.path === oldPath)).toBe(true);
    expect(
      writes
        .map((write) => write.content)
        .join("")
        .match(/\[RX \] x\n/g),
    ).toHaveLength(AUTO_SAVE_QUEUE_MAX_LINES);
  });

  it("cancels a queued continuation at clear and preserves its fixed sequence boundary", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();

    feedBacklog(s, BACKLOG_LINES_PER_APPEND * 18);
    let clearing: Promise<void> | null = null;
    setTimeout(() => {
      expect(appendCalls()).toHaveLength(16);
      clearing = s.clear();
      s.appendChunk({
        direction: "rx",
        tsMs: 2000,
        bytes: [...Buffer.from("after-clear\n")],
      });
    }, 0);
    await vi.advanceTimersByTimeAsync(1);
    await settle(20);
    expect(clearing).not.toBeNull();
    await clearing;

    const writes = writtenContents();
    expect(writes.join("")).not.toContain("after-clear");
    await vi.advanceTimersByTimeAsync(5000);
    await settle();
    expect(writtenContents().join("")).toContain("after-clear");
  });

  it("cancels a queued ready task before clear and leaves later seq for the next interval", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();

    for (let i = 0; i < 256; i += 1) {
      s.appendChunk({ direction: "rx", tsMs: i, bytes: [0x78, 0x0a] });
    }
    // The threshold has scheduled a ready task, but it has not run yet.
    expect(appendCalls()).toHaveLength(0);
    const clearing = s.clear();
    s.appendChunk({ direction: "rx", tsMs: 1000, bytes: [0x79, 0x0a] });
    await clearing;

    expect(writtenContents().join("")).not.toContain("[RX ] y\n");
    await vi.advanceTimersByTimeAsync(5000);
    await settle();
    expect(writtenContents().join("")).toContain("[RX ] y\n");
  });

  it("backfills the session archive when auto-save is enabled mid-session", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);

    s.port = "/dev/ttyUSB0";
    s.open = true;
    await nextTick();
    expect(s.sessionAutoSavePath).toBeNull();

    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("before-1\n")],
    });
    // The leak fix means these lines were never held in memory — the archive is
    // the only place they can be recovered from.
    expect(s.drainPendingAutoSaveLines(Infinity)).toEqual([]);

    sessionPageHandler = archivePages([
      { lineNo: 1, tsMs: 1000, direction: "rx", text: "before-1" },
      { lineNo: 2, tsMs: 1001, direction: "tx", text: "before-2" },
      { lineNo: 3, tsMs: 1002, direction: "sys", text: "before-3" },
    ]);
    invokeSpy.mockResolvedValue(undefined);

    s.autoSave = true;
    s.autoSaveDir = "/logs";
    await nextTick();
    await settle();

    expect(s.sessionAutoSavePath).not.toBeNull();
    expect(appendCalls()).toHaveLength(1);
    expect(invokeSpy).toHaveBeenCalledWith("append_text_file", {
      path: s.sessionAutoSavePath,
      content:
        `[${formatTs(1000)}] [RX ] before-1\n` +
        `[${formatTs(1001)}] [TX ] before-2\n` +
        `[${formatTs(1002)}] [SYS] before-3\n`,
    });
  });

  it("writes backfilled and live lines in the same format, oldest first", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);

    s.port = "/dev/ttyUSB0";
    // The format switch must apply to both halves of the file, not just live.
    s.autoSaveTimestamp = false;
    s.open = true;
    await nextTick();

    sessionPageHandler = archivePages([
      { lineNo: 1, tsMs: 1000, direction: "rx", text: "old" },
    ]);
    invokeSpy.mockResolvedValue(undefined);

    s.autoSave = true;
    s.autoSaveDir = "/logs";
    await nextTick();
    await settle();

    s.appendChunk({
      direction: "rx",
      tsMs: 2000,
      bytes: [...Buffer.from("new\n")],
    });
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    expect(writtenContents()).toEqual(["old\n", "new\n"]);
  });

  // The archive stores the cap notice as a sentinel so the wording can come from
  // the i18n catalogue; the saved file must contain the translation, never the
  // marker. Both halves of the file are checked — the pre-enable backfill and
  // the live queue.
  it("translates the archive cap sentinel on both the backfill and the live route", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);

    // Mirrors serial_debug_archive_cap_sentinel in
    // crates/tyutool-core/src/serial_debug.rs.
    const SOH = String.fromCharCode(1);
    const sentinel = `${SOH}tyutool:archive-capped:128${SOH}`;

    s.port = "/dev/ttyUSB0";
    s.open = true;
    await nextTick();

    sessionPageHandler = archivePages([
      { lineNo: 1, tsMs: 1000, direction: "sys", text: sentinel },
    ]);
    invokeSpy.mockResolvedValue(undefined);

    s.autoSave = true;
    s.autoSaveDir = "/logs";
    await nextTick();
    await settle();

    await s.appendSysLine(sentinel);
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    const contents = writtenContents();
    expect(contents).toHaveLength(2);
    for (const content of contents) {
      expect(content).not.toContain(SOH);
      expect(content).not.toContain("archive-capped");
      expect(content).toContain("128 MiB");
    }
  });

  it("pages the backfill and stops at the snapshot taken when auto-save started", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);

    s.port = "/dev/ttyUSB0";
    s.open = true;
    await nextTick();

    const archived: SerialDebugLine[] = Array.from(
      { length: AUTO_SAVE_BACKFILL_PAGE_SIZE + 250 },
      (_, i) => ({
        lineNo: i + 1,
        tsMs: 1000,
        direction: "rx" as const,
        text: `a-${i}`,
      }),
    );
    // totalLines keeps growing while the backfill pages through the archive; the
    // snapshot from the first page is what caps the backfilled half.
    sessionPageHandler = archivePages(archived, 100);
    invokeSpy.mockResolvedValue(undefined);

    s.autoSave = true;
    s.autoSaveDir = "/logs";
    await nextTick();
    await settle();

    const lineCounts = writtenContents().map(
      (content) => content.trimEnd().split("\n").length,
    );
    expect(lineCounts).toEqual([AUTO_SAVE_BACKFILL_PAGE_SIZE, 250]);
  });

  it("holds live lines back until the backfill has been written", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);

    s.port = "/dev/ttyUSB0";
    s.open = true;
    await nextTick();

    let releasePage: ((page: SerialDebugSessionPage) => void) | null = null;
    sessionPageHandler = () =>
      new Promise<SerialDebugSessionPage>((resolve) => {
        releasePage = resolve;
      });
    invokeSpy.mockResolvedValue(undefined);

    s.autoSave = true;
    s.autoSaveDir = "/logs";
    await nextTick();
    await settle();

    s.appendChunk({
      direction: "rx",
      tsMs: 2000,
      bytes: [...Buffer.from("live\n")],
    });
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    // The periodic flush fired but must not overtake the pending backfill.
    expect(appendCalls()).toHaveLength(0);

    (releasePage as ((page: SerialDebugSessionPage) => void) | null)?.({
      totalLines: 1,
      start: 0,
      items: [{ lineNo: 1, tsMs: 1000, direction: "rx", text: "old" }],
    });
    await settle();

    expect(writtenContents()).toEqual([
      `[${formatTs(1000)}] [RX ] old\n`,
      `[${formatTs(2000)}] [RX ] live\n`,
    ]);
  });

  /**
   * The handoff race, from the duplicate side: a line the archive already held
   * when the snapshot was taken, but whose chunk event only reached the frontend
   * after the session file existed. It is in the backfilled half *and* in the
   * live queue, and only its `archivedBefore` says so.
   */
  it("writes a line archived before the snapshot but delivered after it exactly once", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);

    s.port = "/dev/ttyUSB0";
    s.open = true;
    await nextTick();

    let releasePage: ((page: SerialDebugSessionPage) => void) | null = null;
    sessionPageHandler = () =>
      new Promise<SerialDebugSessionPage>((resolve) => {
        releasePage = resolve;
      });
    invokeSpy.mockResolvedValue(undefined);

    s.autoSave = true;
    s.autoSaveDir = "/logs";
    await nextTick();
    await settle();

    // Archived as line 3 (so the archive held 2 lines before its chunk), which
    // is inside the snapshot below — the backfill will write it.
    s.appendChunk({
      direction: "rx",
      tsMs: 2000,
      bytes: [...Buffer.from("straddler\n")],
      archivedBefore: 2,
    });

    (releasePage as ((page: SerialDebugSessionPage) => void) | null)?.({
      totalLines: 3,
      start: 0,
      items: [
        { lineNo: 1, tsMs: 1000, direction: "rx", text: "a" },
        { lineNo: 2, tsMs: 1001, direction: "rx", text: "b" },
        { lineNo: 3, tsMs: 2000, direction: "rx", text: "straddler" },
      ],
    });
    await settle();
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    const file = writtenContents().join("");
    expect(file.split("straddler")).toHaveLength(2); // i.e. exactly one hit
    expect(file).toBe(
      `[${formatTs(1000)}] [RX ] a\n` +
        `[${formatTs(1001)}] [RX ] b\n` +
        `[${formatTs(2000)}] [RX ] straddler\n`,
    );
  });

  /**
   * The same race from the gap side: a line archived *after* the snapshot is the
   * live half's responsibility, and the discard pass must leave it alone even
   * though it arrived while the backfill was still running.
   */
  it("keeps a line archived after the snapshot that arrived during the backfill", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);

    s.port = "/dev/ttyUSB0";
    s.open = true;
    await nextTick();

    let releasePage: ((page: SerialDebugSessionPage) => void) | null = null;
    sessionPageHandler = () =>
      new Promise<SerialDebugSessionPage>((resolve) => {
        releasePage = resolve;
      });
    invokeSpy.mockResolvedValue(undefined);

    s.autoSave = true;
    s.autoSaveDir = "/logs";
    await nextTick();
    await settle();

    // The archive held 2 lines before this chunk, i.e. it became line 3 — one
    // past the snapshot of 2 that the backfill is about to report.
    s.appendChunk({
      direction: "rx",
      tsMs: 2000,
      bytes: [...Buffer.from("after-snapshot\n")],
      archivedBefore: 2,
    });

    (releasePage as ((page: SerialDebugSessionPage) => void) | null)?.({
      totalLines: 2,
      start: 0,
      items: [
        { lineNo: 1, tsMs: 1000, direction: "rx", text: "a" },
        { lineNo: 2, tsMs: 1001, direction: "rx", text: "b" },
      ],
    });
    await settle();
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    expect(writtenContents().join("")).toBe(
      `[${formatTs(1000)}] [RX ] a\n` +
        `[${formatTs(1001)}] [RX ] b\n` +
        `[${formatTs(2000)}] [RX ] after-snapshot\n`,
    );
  });

  /**
   * A sys line reaches the live queue before it reaches the archive, so its
   * position is only known once the backend answers. The discard has to wait for
   * that answer — here it is still outstanding when the backfill finishes.
   */
  it("waits for an in-flight sys line's archive position before discarding", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);

    s.port = "/dev/ttyUSB0";
    s.open = true;
    await nextTick();

    let releasePage: ((page: SerialDebugSessionPage) => void) | null = null;
    sessionPageHandler = () =>
      new Promise<SerialDebugSessionPage>((resolve) => {
        releasePage = resolve;
      });
    invokeSpy.mockResolvedValue(undefined);

    s.autoSave = true;
    s.autoSaveDir = "/logs";
    await nextTick();
    await settle();

    let releaseSysLine: (() => void) | null = null;
    sysLineGate = new Promise<void>((resolve) => {
      releaseSysLine = resolve;
    });
    sysLineArchivePosition = 2; // archived as line 2, inside the snapshot
    void s.appendSysLine("connected");
    await settle();

    (releasePage as ((page: SerialDebugSessionPage) => void) | null)?.({
      totalLines: 2,
      start: 0,
      items: [
        { lineNo: 1, tsMs: 1000, direction: "rx", text: "a" },
        { lineNo: 2, tsMs: 1001, direction: "sys", text: "connected" },
      ],
    });
    await settle();

    (releaseSysLine as (() => void) | null)?.();
    await settle();
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    const file = writtenContents().join("");
    expect(file.split("connected")).toHaveLength(2); // exactly one hit
    expect(file).toBe(
      `[${formatTs(1000)}] [RX ] a\n` + `[${formatTs(1001)}] [SYS] connected\n`,
    );
  });

  /**
   * A sys line the archive refused (it is capped) exists only in the live view,
   * so the backfill can never hold a copy and it must survive the discard.
   */
  it("keeps a sys line the capped archive refused", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);

    s.port = "/dev/ttyUSB0";
    s.open = true;
    await nextTick();

    let releasePage: ((page: SerialDebugSessionPage) => void) | null = null;
    sessionPageHandler = () =>
      new Promise<SerialDebugSessionPage>((resolve) => {
        releasePage = resolve;
      });
    invokeSpy.mockResolvedValue(undefined);

    s.autoSave = true;
    s.autoSaveDir = "/logs";
    await nextTick();
    await settle();

    sysLineArchivePosition = null; // archive capped: nothing was written
    await s.appendSysLine("port closed");

    (releasePage as ((page: SerialDebugSessionPage) => void) | null)?.({
      totalLines: 1,
      start: 0,
      items: [{ lineNo: 1, tsMs: 1000, direction: "rx", text: "a" }],
    });
    await settle();
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    expect(writtenContents().join("")).toContain("[SYS] port closed\n");
  });

  /**
   * Once the archive is capped its line count freezes, so every later chunk
   * reports the same `archivedBefore` — which is exactly the snapshot. The
   * predicate is `<`, so those lines are kept and the file keeps growing where
   * the archive stopped.
   */
  it("keeps recording live lines after the archive has stopped at its cap", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);

    // Mirrors serial_debug_archive_cap_sentinel in
    // crates/tyutool-core/src/serial_debug.rs.
    const SOH = String.fromCharCode(1);
    const sentinel = `${SOH}tyutool:archive-capped:16${SOH}`;

    s.port = "/dev/ttyUSB0";
    s.open = true;
    await nextTick();

    // A capped archive: 2 lines, frozen there for the rest of the session.
    sessionPageHandler = archivePages([
      { lineNo: 1, tsMs: 1000, direction: "rx", text: "a" },
      { lineNo: 2, tsMs: 1001, direction: "sys", text: sentinel },
    ]);
    invokeSpy.mockResolvedValue(undefined);

    s.autoSave = true;
    s.autoSaveDir = "/logs";
    await nextTick();
    await settle();

    // Frozen counter: both chunks report the same position as the snapshot.
    s.appendChunk({
      direction: "rx",
      tsMs: 2000,
      bytes: [...Buffer.from("after-cap-1\n")],
      archivedBefore: 2,
    });
    s.appendChunk({
      direction: "rx",
      tsMs: 2001,
      bytes: [...Buffer.from("after-cap-2\n")],
      archivedBefore: 2,
    });
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    const written = writtenContents().join("").trimEnd().split("\n");
    expect(written).toHaveLength(4);
    expect(written[0]).toBe(`[${formatTs(1000)}] [RX ] a`);
    // The cap notice is translated on the way out, never the raw sentinel.
    expect(written[1]).toContain("16 MiB");
    expect(written[1]).not.toContain(SOH);
    expect(written.slice(2)).toEqual([
      `[${formatTs(2000)}] [RX ] after-cap-1`,
      `[${formatTs(2001)}] [RX ] after-cap-2`,
    ]);
  });

  it("starts recording normally when there is no session archive", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);

    // sessionPageHandler defaults to rejecting — port never opened, no archive.
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();

    expect(s.sessionAutoSavePath).not.toBeNull();
    expect(appendCalls()).toHaveLength(0);
    expect(
      s.lines.some((line) =>
        line.text.startsWith("serialDebug.autoSave.errWrite"),
      ),
    ).toBe(false);

    invokeSpy.mockResolvedValue(undefined);
    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("live\n")],
    });
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    expect(writtenContents()).toEqual([`[${formatTs(1000)}] [RX ] live\n`]);
  });

  /**
   * The Rust-side dialog-path grant expires 10 min after the last authorized
   * write, and is otherwise only handed out when the user picks the directory.
   * A session starting after a long idle gap must renew it, or every append is
   * refused and auto-save shuts itself down mid-session.
   */
  it("renews the write authorization for the auto-save dir on session start", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);

    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();

    expect(invokeSpy).toHaveBeenCalledWith("register_dialog_path", {
      path: "/logs",
    });
    expect(registerCalls()).toHaveLength(1);

    // Closed and reopened later — by then the previous grant may be long gone.
    s.open = false;
    await nextTick();
    await settle();
    s.open = true;
    await nextTick();
    await settle();

    expect(registerCalls()).toHaveLength(2);
  });

  it("keeps recording when the authorization renewal fails", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockImplementation(async (cmd: string) => {
      if (cmd === "register_dialog_path") throw new Error("nope");
    });

    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();

    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("live\n")],
    });
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    expect(writtenContents()).toEqual([`[${formatTs(1000)}] [RX ] live\n`]);
    expect(
      s.lines.some((line) =>
        line.text.startsWith("serialDebug.autoSave.errWrite"),
      ),
    ).toBe(false);
  });

  it("keeps the session interval running across page deactivation", async () => {
    const s = useSerialDebugStore();
    const page = mountKeptAlive(s);
    invokeSpy.mockResolvedValue(undefined);

    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();

    expect(registerCalls()).toHaveLength(1);
    const sessionPath = s.sessionAutoSavePath;
    expect(sessionPath).not.toBeNull();

    await page.deactivate();
    await settle();
    // The port is still open, so the session file survives the navigation.
    expect(s.sessionAutoSavePath).toBe(sessionPath);

    s.appendChunk({
      direction: "rx",
      tsMs: 3000,
      bytes: [...Buffer.from("back\n")],
    });
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    await page.activate();
    await settle();

    expect(writtenContents()).toEqual([`[${formatTs(3000)}] [RX ] back\n`]);
  });

  it("continues saving and drains the live queue while the page is deactivated", async () => {
    const s = useSerialDebugStore();
    const page = mountKeptAlive(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();
    const path = s.sessionAutoSavePath;

    await page.deactivate();
    await settle();
    // More than the visible window: retaining only what is on screen would
    // hide both the missing writes and the growing auto-save backlog.
    feedBacklog(s, 10_000);
    await vi.advanceTimersByTimeAsync(60_000);
    await settle();

    expect(s.sessionAutoSavePath).toBe(path);
    const savedLines = writtenContents().flatMap((content) =>
      content.trimEnd().split("\n"),
    );
    expect(savedLines).toHaveLength(10_000);
    expect(s.drainPendingAutoSaveLines(Infinity)).toEqual([]);
  });

  it("saves pending live lines before clearing the display and archive", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();

    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("before-clear\n")],
    });
    // Clear inside the five-second save interval, while the line is only
    // queued. The archive is reset too, so there is no later backfill source.
    await s.clear();
    s.appendChunk({
      direction: "rx",
      tsMs: 2000,
      bytes: [...Buffer.from("after-clear\n")],
    });
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    expect(writtenContents().join("")).toBe(
      `[${formatTs(1000)}] [RX ] before-clear\n` +
        `[${formatTs(2000)}] [RX ] after-clear\n`,
    );
  });

  it("keeps clear from deleting lines queued after its save boundary", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();

    let releaseWrite!: () => void;
    let holdFirstWrite = true;
    invokeSpy.mockImplementation(async (cmd: string) => {
      if (cmd === "append_text_file" && holdFirstWrite) {
        holdFirstWrite = false;
        await new Promise<void>((resolve) => (releaseWrite = resolve));
      }
    });
    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("before\n")],
    });
    const clearing = s.clear();
    await settle();
    s.appendChunk({
      direction: "rx",
      tsMs: 2000,
      bytes: [...Buffer.from("during\n")],
    });
    releaseWrite();
    await clearing;
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    expect(writtenContents().join("")).toContain("before\n");
    expect(writtenContents().join("")).toContain("during\n");
    expect(s.drainPendingAutoSaveLines(Infinity)).toEqual([]);
  });

  it("captures real queued chunks and the pending tail that arrive during clear's slow write", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    await s.openPort();
    await nextTick();
    await settle();

    let releaseWrite!: () => void;
    let holdFirstWrite = true;
    invokeSpy.mockImplementation(async (cmd: string) => {
      if (cmd === "append_text_file" && holdFirstWrite) {
        holdFirstWrite = false;
        await new Promise<void>((resolve) => (releaseWrite = resolve));
      }
    });
    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("before\n")],
    });
    const clearing = s.clear();
    await settle();

    chunkBatchListener?.([
      {
        direction: "rx",
        tsMs: 2000,
        bytes: [...Buffer.from("late-complete\nlate-tail")],
      },
    ]);
    releaseWrite();
    await clearing;
    expect(s.lines).toEqual([]);

    await vi.advanceTimersByTimeAsync(5000);
    await settle();
    const saved = writtenContents().join("");
    expect(saved).toContain("before\n");
    expect(saved).toContain("late-complete\n");
    expect(saved).toContain("late-tail\n");
    expect(s.drainPendingAutoSaveLines(Infinity)).toEqual([]);
  });

  it("auto-saves the final close batch when another feature takes the port", async () => {
    const { usePortManagerStore } = await import("@/stores/port-manager");
    const pm = usePortManagerStore();
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.autoRelease = true;
    await s.openPort();
    await nextTick();
    await settle();
    expect(s.sessionAutoSavePath).not.toBeNull();

    closingChunkBatch = [
      {
        direction: "rx",
        tsMs: 3000,
        bytes: [...Buffer.from("flash-final\nflash-tail")],
      },
    ];
    await pm.acquire({
      id: "flash",
      port: "/dev/ttyUSB0",
      onReleaseRequest: async () => false,
      onReleased: () => {},
    });
    await settle();

    expect(writtenContents().join("")).toContain("flash-final\n");
    expect(writtenContents().join("")).toContain("flash-tail\n");
    expect(s.drainPendingAutoSaveLines(Infinity)).toEqual([]);
  });

  it("aborts clear and preserves queued lines when the pre-clear write fails", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();
    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("keep-me\n")],
    });
    invokeSpy.mockImplementation(async (cmd: string) => {
      if (cmd === "append_text_file") throw new Error("disk full");
    });

    await expect(s.clear()).rejects.toThrow("disk full");
    expect(s.lines.map((line) => line.text)).toContain("keep-me");
    await expect(s.clear()).rejects.toThrow("disk full");
    expect(s.lines.map((line) => line.text)).toContain("keep-me");
    const queued = s
      .drainPendingAutoSaveLines(Infinity)
      .map((line) => line.text);
    expect(queued[0]).toBe("keep-me");
    expect(queued[1]).toContain("serialDebug.autoSave.errWrite");
  });

  it("keeps an in-flight periodic append bounded to the clear-time watermark", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();

    let releaseWrite!: () => void;
    invokeSpy.mockImplementation(async (cmd: string) => {
      if (cmd === "append_text_file") {
        await new Promise<void>((resolve) => (releaseWrite = resolve));
      }
    });
    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("before\n")],
    });
    await vi.advanceTimersByTimeAsync(5000);
    await settle();
    expect(appendCalls()).toHaveLength(1);
    const clearing = s.clear();
    await settle();
    s.appendChunk({
      direction: "rx",
      tsMs: 2000,
      bytes: [...Buffer.from("after-boundary\n")],
    });
    releaseWrite();
    await clearing;

    expect(clearSessionCalls).toBe(1);
    expect(writtenContents().join("")).toContain("before\n");
    expect((appendCalls()[0][1] as { content: string }).content).not.toContain(
      "after-boundary",
    );
    await vi.advanceTimersByTimeAsync(5000);
    await settle();
    expect(writtenContents().join("")).toContain("after-boundary\n");
  });

  it("rejects clear when an in-flight periodic append fails", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();

    let rejectWrite!: (error: Error) => void;
    invokeSpy.mockImplementation(async (cmd: string) => {
      if (cmd === "append_text_file") {
        await new Promise<void>((_resolve, reject) => (rejectWrite = reject));
      }
    });
    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("preserve\n")],
    });
    await vi.advanceTimersByTimeAsync(5000);
    await settle();
    expect(appendCalls()).toHaveLength(1);
    const clearing = s.clear();
    await settle();
    rejectWrite(new Error("disk full"));
    await expect(clearing).rejects.toThrow("disk full");

    expect(clearSessionCalls).toBe(0);
    expect(s.lines.map((line) => line.text)).toContain("preserve");
    const queued = s
      .drainPendingAutoSaveLines(Infinity)
      .map((line) => line.text);
    expect(queued[0]).toBe("preserve");
    expect(queued[1]).toContain("serialDebug.autoSave.errWrite");
  });

  it("writes subsequent lines to the newly selected auto-save directory", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/old";
    s.open = true;
    await nextTick();
    await settle();

    s.autoSaveDir = "/new";
    await nextTick();
    await settle();
    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("new-directory\n")],
    });
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    const writes = appendCalls().map(
      (call) => call[1] as { path: string; content: string },
    );
    const write = writes.find((entry) =>
      entry.content.includes("new-directory"),
    );
    expect(write).toBeDefined();
    expect(write?.path).toMatch(/^\/new\//);
  });

  it("finishes old queued writes in the old directory before switching", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/old";
    s.open = true;
    await nextTick();
    await settle();

    let releaseOldWrite!: () => void;
    invokeSpy.mockImplementation(async (cmd: string) => {
      if (cmd === "append_text_file") {
        await new Promise<void>((resolve) => (releaseOldWrite = resolve));
      }
    });
    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("old-pending\n")],
    });
    s.autoSaveDir = "/new";
    await nextTick();
    await settle();
    expect(appendCalls()).toHaveLength(1);
    s.appendChunk({
      direction: "rx",
      tsMs: 2000,
      bytes: [...Buffer.from("during-switch\n")],
    });
    releaseOldWrite();
    await settle(30);

    const writes = appendCalls().map(
      (call) => call[1] as { path: string; content: string },
    );
    expect(writes[0].path).toMatch(/^\/old\//);
    expect(writes[0].content).toContain("old-pending");
    expect(s.sessionAutoSavePath).toMatch(/^\/new\//);

    invokeSpy.mockResolvedValue(undefined);
    s.appendChunk({
      direction: "rx",
      tsMs: 3000,
      bytes: [...Buffer.from("new-directory\n")],
    });
    await vi.advanceTimersByTimeAsync(5000);
    await settle();
    const newFileWrites = appendCalls()
      .map((call) => call[1] as { path: string; content: string })
      .filter((entry) => entry.path.startsWith("/new/"));
    expect(
      newFileWrites.some((entry) => entry.content.includes("during-switch")),
    ).toBe(true);
    expect(
      newFileWrites.some((entry) => entry.content.includes("new-directory")),
    ).toBe(true);
  });

  it("switches from a child auto-save directory to its parent", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs/child";
    s.open = true;
    await nextTick();
    await settle();
    const oldPath = s.sessionAutoSavePath;

    s.autoSaveDir = "/logs";
    await nextTick();
    await settle();

    expect(s.sessionAutoSavePath).not.toBe(oldPath);
    expect(s.sessionAutoSavePath).toMatch(/^\/logs\/dev_ttyUSB0\//);
  });

  it("switches between sibling auto-save directories", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs/one";
    s.open = true;
    await nextTick();
    await settle();
    const oldPath = s.sessionAutoSavePath;

    s.autoSaveDir = "/logs/two";
    await nextTick();
    await settle();

    expect(s.sessionAutoSavePath).not.toBe(oldPath);
    expect(s.sessionAutoSavePath).toMatch(/^\/logs\/two\/dev_ttyUSB0\//);
  });

  it("uses the latest directory after consecutive changes during an old-file write", async () => {
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs/first";
    s.open = true;
    await nextTick();
    await settle();

    let releaseOldWrite!: () => void;
    let holdFirstWrite = true;
    invokeSpy.mockImplementation(async (cmd: string) => {
      if (cmd === "append_text_file" && holdFirstWrite) {
        holdFirstWrite = false;
        await new Promise<void>((resolve) => (releaseOldWrite = resolve));
      }
    });
    s.appendChunk({
      direction: "rx",
      tsMs: 1000,
      bytes: [...Buffer.from("first-directory\n")],
    });
    s.autoSaveDir = "/logs/second";
    await nextTick();
    await settle();
    expect(appendCalls()).toHaveLength(1);

    s.appendChunk({
      direction: "rx",
      tsMs: 2000,
      bytes: [...Buffer.from("during-switch\n")],
    });
    s.autoSaveDir = "/logs/final";
    await nextTick();
    releaseOldWrite();
    await settle(30);

    expect(s.sessionAutoSavePath).toMatch(/^\/logs\/final\/dev_ttyUSB0\//);
    invokeSpy.mockResolvedValue(undefined);
    await vi.advanceTimersByTimeAsync(5000);
    await settle();

    const writes = appendCalls().map(
      (call) => call[1] as { path: string; content: string },
    );
    expect(writes[0].path).toMatch(/^\/logs\/first\//);
    expect(writes[0].content).toContain("first-directory");
    expect(
      writes.some(
        (write) =>
          write.path.startsWith("/logs/final/") &&
          write.content.includes("during-switch"),
      ),
    ).toBe(true);
  });

  it("does not append archive history twice when auto-save restarts in the same second", async () => {
    vi.setSystemTime(new Date(2026, 9, 19, 12, 0, 0));
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    sessionPageHandler = archivePages([
      { lineNo: 1, tsMs: 1000, direction: "rx", text: "archived-once" },
    ]);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();
    const firstPath = s.sessionAutoSavePath;

    s.autoSave = false;
    await nextTick();
    await settle();
    s.autoSave = true;
    await nextTick();
    await settle();

    const writes = appendCalls().map(
      (call) => call[1] as { path: string; content: string },
    );
    expect(
      writes.filter(
        (write) =>
          write.path === firstPath && write.content.includes("archived-once"),
      ),
    ).toHaveLength(1);
  });

  it("creates a distinct file when the port closes and reopens in the same second", async () => {
    vi.setSystemTime(new Date(2026, 9, 19, 12, 0, 0));
    const s = useSerialDebugStore();
    mountAutoSave(s);
    invokeSpy.mockResolvedValue(undefined);
    sessionPageHandler = archivePages([
      { lineNo: 1, tsMs: 1000, direction: "rx", text: "first-session" },
    ]);
    s.port = "/dev/ttyUSB0";
    s.autoSave = true;
    s.autoSaveDir = "/logs";
    s.open = true;
    await nextTick();
    await settle();
    const firstPath = s.sessionAutoSavePath;

    s.open = false;
    await nextTick();
    await settle();
    await vi.waitFor(() => expect(s.sessionAutoSavePath).toBeNull());

    sessionPageHandler = archivePages([
      { lineNo: 1, tsMs: 2000, direction: "rx", text: "second-session" },
    ]);
    s.open = true;
    await nextTick();
    await settle();
    const secondPath = s.sessionAutoSavePath;

    expect(secondPath).not.toBe(firstPath);
    const writes = appendCalls().map(
      (call) => call[1] as { path: string; content: string },
    );
    expect(
      writes.some(
        (write) =>
          write.path === firstPath && write.content.includes("first-session"),
      ),
    ).toBe(true);
    expect(
      writes.some(
        (write) =>
          write.path === secondPath && write.content.includes("second-session"),
      ),
    ).toBe(true);
  });
});
