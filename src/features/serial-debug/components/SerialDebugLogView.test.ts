// @vitest-environment happy-dom
// Auto-scroll ("follow tail") behaviour and viewport virtualization of the log
// pane. happy-dom has no layout engine, so the scroll geometry of the pane
// element is stubbed and every write to scrollTop is recorded.
import { createPinia, setActivePinia } from "pinia";
import {
  createApp,
  defineComponent,
  h,
  KeepAlive,
  nextTick,
  ref,
  type ComponentPublicInstance,
} from "vue";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const { t, tauriMode, saveDialog, invokeTauri } = vi.hoisted(() => ({
  t: (key: string): string => key,
  tauriMode: { value: false },
  saveDialog: vi.fn(
    async (..._args: unknown[]) => "/tmp/serial-debug.txt" as string | null,
  ),
  invokeTauri: vi.fn(
    async (..._args: unknown[]): Promise<unknown> => undefined,
  ),
}));

vi.mock("vue-i18n", () => ({
  useI18n: () => ({ t }),
  createI18n: () => ({
    global: { t, te: () => true, locale: { value: "en" } },
  }),
}));

vi.mock("@/runtime", () => ({
  isTauriRuntime: () => tauriMode.value,
  getRuntime: () => (tauriMode.value ? "tauri" : "web"),
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  save: saveDialog,
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: invokeTauri,
}));

import { __setSerialDebugTransportForTest } from "@/features/serial-debug/transport";
import type { SerialDebugTransport } from "@/features/serial-debug/transport";
import { useSerialDebugStore } from "@/stores/serial-debug";
import { SerialDebugLogLineRenderer } from "@/features/serial-debug/log-line-renderer";
import { formatHexDumpFromChunks } from "@/features/serial-debug/hex-format";
import {
  EXPORT_PAGE_SIZE,
  FILTER_PAGE_SIZE,
  HISTORY_ENTRY_PAGES,
  HISTORY_PAGE_SIZE,
} from "@/features/serial-debug/constants";
import type {
  DebugLogLine,
  HexBytesPerRow,
} from "@/features/serial-debug/types";
import SerialDebugLogView from "./SerialDebugLogView.vue";

const VIEWPORT_HEIGHT = 200;
// Mirrors the component: overscan rows above/below the viewport, and the
// vertical inset of the hex dump inside its pane.
const OVERSCAN_ROWS = 10;
const HEX_DUMP_INSET_Y = 12;

// Synthetic Rust session archive / filter index for the paging tests. Both
// default to 0, which reproduces the "nothing archived" transport the rest of
// the suite was written against.
let sessionArchiveTotal = 0;
let filterMatchTotal = 0;

/** Dense 1-based archive lines, like `SerialDebugArchive::read_page` returns. */
function archivePage(
  start: number,
  limit: number,
  total: number,
  textPrefix: string,
) {
  // Mirrors Rust: an out-of-range `start` is silently clamped to `total`, and
  // the clamped value — not the requested one — comes back in `page.start`.
  const from = Math.min(Math.max(start, 0), total);
  const to = Math.min(from + limit, total);
  return {
    start: from,
    items: Array.from({ length: Math.max(0, to - from) }, (_, i) => ({
      lineNo: from + i + 1,
      tsMs: 1_700_000_000_000 + from + i,
      direction: "rx" as const,
      text: `${textPrefix}${from + i + 1}`,
    })),
  };
}

function fakeTransport(): SerialDebugTransport {
  const noopUnsub = (): void => {};
  return {
    open: async () => {},
    close: async () => {},
    send: async () => {},
    clearSession: async () => {},
    appendSysLine: async () => {},
    addFilter: async () => {
      throw new Error("not used");
    },
    removeFilter: async () => {},
    readFilterMatches: async (
      filterId: string,
      start: number,
      limit: number,
    ) => ({
      filterId,
      totalMatches: filterMatchTotal,
      ...archivePage(start, limit, filterMatchTotal, "m-"),
    }),
    readSessionPage: async (start: number, limit: number) => ({
      totalLines: sessionArchiveTotal,
      ...archivePage(start, limit, sessionArchiveTotal, "arch-"),
    }),
    onChunk: () => noopUnsub,
    onChunkBatch: () => noopUnsub,
    onDisconnect: () => noopUnsub,
    onFilterUpdated: () => noopUnsub,
  } as unknown as SerialDebugTransport;
}

async function flush(): Promise<void> {
  await new Promise((resolve) => setTimeout(resolve, 0));
  await nextTick();
}

describe("SerialDebugLogView auto-scroll", () => {
  let app: ReturnType<typeof createApp> | null = null;
  let host: HTMLDivElement | null = null;
  // Refs, not mount arguments: the hex tests change these after mounting.
  const hexBytesPerRow = ref<HexBytesPerRow>(16);
  const hexViewProp = ref(false);
  // Drives the KeepAlive wrapper below: false = "the user navigated away".
  const keptAliveShown = ref(true);

  beforeEach(() => {
    setActivePinia(createPinia());
    __setSerialDebugTransportForTest(fakeTransport());
    sessionArchiveTotal = 0;
    filterMatchTotal = 0;
    tauriMode.value = false;
    saveDialog.mockReset();
    saveDialog.mockResolvedValue("/tmp/serial-debug.txt");
    invokeTauri.mockReset();
    invokeTauri.mockResolvedValue(undefined);
    hexBytesPerRow.value = 16;
    hexViewProp.value = false;
    keptAliveShown.value = true;
    host = document.createElement("div");
    document.body.appendChild(host);
  });

  afterEach(() => {
    app?.unmount();
    host?.remove();
    app = null;
    host = null;
    __setSerialDebugTransportForTest(null);
    vi.restoreAllMocks();
  });

  function mountComponent(hexView = false): ComponentPublicInstance {
    hexViewProp.value = hexView;
    app = createApp(
      defineComponent({
        setup() {
          return () =>
            h(SerialDebugLogView, {
              hexView: hexViewProp.value,
              hexBytesPerRow: hexBytesPerRow.value,
              ansiEnabled: false,
            });
        },
      }),
    );
    app.component(
      "FontAwesomeIcon",
      defineComponent({
        setup() {
          return () => h("i");
        },
      }),
    );
    return app.mount(host!);
  }

  /**
   * Same component behind a `<KeepAlive>`, which is how the router mounts it.
   * `onActivated` / `onDeactivated` — where the leave/return scroll restore
   * lives — only run for a cached instance. Toggling `keptAliveShown`
   * deactivates and reactivates the *same* instance, so the DOM node (and the
   * geometry stub installed on it) survives the round trip.
   */
  function mountKeptAlive(): void {
    keptAliveShown.value = true;
    app = createApp(
      defineComponent({
        setup() {
          return () =>
            h(KeepAlive, () =>
              keptAliveShown.value
                ? h(SerialDebugLogView, {
                    hexView: hexViewProp.value,
                    hexBytesPerRow: hexBytesPerRow.value,
                    ansiEnabled: false,
                  })
                : null,
            );
        },
      }),
    );
    app.component(
      "FontAwesomeIcon",
      defineComponent({
        setup() {
          return () => h("i");
        },
      }),
    );
    app.mount(host!);
  }

  /**
   * Give the pane a fake layout: scrollHeight comes from the virtual spacer
   * (which carries the height of the whole buffer, not of the mounted slice),
   * and every scrollTop write is recorded so we can tell "the component tried
   * to follow the tail" from "the component did nothing".
   */
  function stubGeometry(el: HTMLElement): { writes: number[] } {
    const writes: number[] = [];
    let scrollTop = 0;
    const scrollHeight = (): number =>
      Math.max(VIEWPORT_HEIGHT, spacerHeight());
    Object.defineProperty(el, "clientHeight", {
      get: () => VIEWPORT_HEIGHT,
      configurable: true,
    });
    Object.defineProperty(el, "scrollHeight", {
      get: scrollHeight,
      configurable: true,
    });
    Object.defineProperty(el, "scrollTop", {
      get: () => scrollTop,
      set: (v: number) => {
        // Clamp both ends like a real scroll box: the component asks for a
        // position and reads back what the DOM actually accepted.
        scrollTop = Math.max(0, Math.min(v, scrollHeight() - VIEWPORT_HEIGHT));
        writes.push(scrollTop);
      },
      configurable: true,
    });
    return { writes };
  }

  // Feed through the store's real write path. `lines` is a shallowRef, so a
  // direct `s.lines.push(...)` would mutate the array without notifying any
  // watcher — only the store publishes its own writes.
  function appendLine(
    s: ReturnType<typeof useSerialDebugStore>,
    id: number,
  ): void {
    s.appendChunk({
      direction: "rx",
      tsMs: 1_700_000_000_000 + id,
      bytes: [...Buffer.from(`L${id}\n`)],
    });
  }

  function pane(): HTMLElement {
    const el = host!.querySelector(".pane");
    if (!el) throw new Error("log pane not rendered");
    return el as HTMLElement;
  }

  /** Full virtual height of the buffer, as published by the component. */
  function spacerHeight(): number {
    const el = host!.querySelector<HTMLElement>(".virt-spacer");
    return el ? parseFloat(el.style.height) || 0 : 0;
  }

  /** The rows actually mounted (the probe row is not one of them). */
  function renderedRows(): HTMLElement[] {
    return [...host!.querySelectorAll<HTMLElement>(".line:not(.line-probe)")];
  }

  function renderedIds(): number[] {
    return renderedRows().map((el) => Number(el.dataset.lineId));
  }

  /** The hex dump text actually mounted (the probe row is not part of it). */
  function mountedDump(): string {
    const el = host!.querySelector<HTMLElement>(".virt-window pre");
    if (!el) throw new Error("hex dump not rendered");
    return el.textContent ?? "";
  }

  /**
   * The dump the whole visible buffer would produce — the pre-virtualization
   * output. Every mounted window must be a verbatim row-aligned slice of it,
   * which is what keeps the hex view one continuous dump.
   */
  function fullDumpRows(
    lines: readonly DebugLogLine[],
    bytesPerRow: HexBytesPerRow = hexBytesPerRow.value,
  ): string[] {
    const chunks = lines.map((l) => {
      if (l.rawBytes !== undefined) return l.rawBytes;
      return Uint8Array.from([...new TextEncoder().encode(l.text), 0x0a]);
    });
    const dump = formatHexDumpFromChunks(chunks, bytesPerRow);
    return dump === "" ? [] : dump.split("\n");
  }

  /** Row index the mounted window starts at, verifying it is a verbatim slice. */
  function mountedWindowStartRow(rows: string[]): number {
    const dump = rows.join("\n");
    const at = dump.indexOf(mountedDump());
    expect(at).toBeGreaterThanOrEqual(0);
    expect(at === 0 || dump[at - 1] === "\n").toBe(true);
    return at === 0 ? 0 : dump.slice(0, at).split("\n").length - 1;
  }

  function hexRowHeight(rows: number): number {
    // contentHeight = rows * rowHeight + 2 * inset (happy-dom has no layout, so
    // the component falls back to its font-size estimate).
    return (spacerHeight() - 2 * HEX_DUMP_INSET_Y) / rows;
  }

  /** Open the Ctrl+F bar and type a query. */
  async function searchFor(query: string): Promise<void> {
    const container = host!.querySelector<HTMLElement>('[tabindex="0"]')!;
    container.dispatchEvent(
      new KeyboardEvent("keydown", { key: "f", ctrlKey: true }),
    );
    await flush();
    const input = host!.querySelector<HTMLInputElement>(".search-input")!;
    input.value = query;
    input.dispatchEvent(new Event("input"));
    await flush();
  }

  it("leaves find navigation and dismissal alone during IME confirmation", async () => {
    const s = useSerialDebugStore();
    s.lines = [1, 2].map((id) => ({
      id,
      direction: "rx" as const,
      tsMs: id,
      text: `hit-${id}`,
    }));
    mountComponent();
    await searchFor("hit");
    const input = host!.querySelector<HTMLInputElement>(".search-input")!;
    const before = host!.textContent;
    const beforeMatch = host!.querySelector(
      ".line-search-current",
    )?.textContent;
    for (const key of ["Enter", "Escape"]) {
      for (const options of [{ isComposing: true }, { keyCode: 229 }]) {
        const event = new KeyboardEvent("keydown", {
          key,
          bubbles: true,
          cancelable: true,
          ...options,
        });
        input.dispatchEvent(event);
        await flush();
        expect(event.defaultPrevented).toBe(false);
        expect(host!.querySelector(".search-input")).toBe(input);
        expect(host!.textContent).toBe(before);
        expect(host!.querySelector(".line-search-current")?.textContent).toBe(
          beforeMatch,
        );
      }
    }
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter" }));
    await flush();
    expect(host!.querySelector(".line-search-current")?.textContent).not.toBe(
      beforeMatch,
    );
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    await flush();
    expect(host!.querySelector(".search-input")).toBeNull();
  });

  it("commits binary export only after the last RX bytes", async () => {
    tauriMode.value = true;
    const transport = fakeTransport();
    transport.readSessionPage = async () => ({
      start: 0,
      totalLines: 1,
      items: [
        {
          lineNo: 1,
          tsMs: 1,
          direction: "rx",
          text: "",
          rawBytes: [0, 255, 10],
        },
      ],
      pending: [
        { lineNo: 0, tsMs: 2, direction: "rx", text: "", rawBytes: [13] },
      ],
    });
    __setSerialDebugTransportForTest(transport);
    useSerialDebugStore().rxBytes = 4;
    invokeTauri.mockImplementation(async (command) =>
      command === "begin_serial_export" ? "save-1" : undefined,
    );
    mountComponent();
    host!
      .querySelector<HTMLButtonElement>(
        'button[aria-label="serialDebug.tools.raw"]',
      )!
      .click();
    await vi.waitFor(() =>
      expect(host!.textContent).toContain("serialDebug.log.exportSuccess"),
    );
    expect(invokeTauri.mock.calls.slice(-3)).toEqual([
      ["write_serial_export", { id: "save-1", chunk: [0, 255, 10] }],
      ["write_serial_export", { id: "save-1", chunk: [13] }],
      ["finish_serial_export", { id: "save-1", commit: true }],
    ]);
  });

  it("locks export before the save dialog and makes a failed write retryable", async () => {
    tauriMode.value = true;
    sessionArchiveTotal = 1;
    useSerialDebugStore().lines = [
      { id: 1, direction: "rx", tsMs: 1, text: "live" },
    ];
    let release!: (path: string | null) => void;
    saveDialog.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          release = resolve;
        }),
    );
    invokeTauri.mockImplementation(async (cmd) => {
      if (cmd === "write_serial_export") throw new Error("disk full");
    });
    mountComponent();
    const button = host!.querySelector<HTMLButtonElement>(
      'button[aria-label="serialDebug.log.saveLog"]',
    )!;
    button.click();
    button.click();
    await vi.waitFor(() => expect(saveDialog).toHaveBeenCalledTimes(1));
    expect(button.disabled).toBe(true);
    expect(button.getAttribute("aria-busy")).toBe("true");
    release("/tmp/log.txt");
    await vi.waitFor(() =>
      expect(host!.textContent).toContain("serialDebug.log.exportFailed"),
    );
    expect(button.disabled).toBe(false);
    expect(invokeTauri).toHaveBeenCalledWith(
      "finish_serial_export",
      expect.objectContaining({ commit: false }),
    );
    invokeTauri.mockResolvedValue(undefined);
    button.click();
    await vi.waitFor(() =>
      expect(host!.textContent).toContain("serialDebug.log.exportSuccess"),
    );
    expect(saveDialog).toHaveBeenCalledTimes(2);
  });

  /**
   * Hand the component its viewport geometry. happy-dom never fires a scroll
   * event on its own, and the component reads clientHeight from the scroll
   * handler / ResizeObserver, so one synthetic scroll bootstraps the model.
   * Scrolling to the very bottom keeps auto-scroll unlocked.
   */
  async function scrollTo(el: HTMLElement, top: number): Promise<void> {
    el.scrollTop = top;
    el.dispatchEvent(new Event("scroll"));
    await flush();
  }

  it("exposes timestamp and direction toggle state to assistive technology", async () => {
    const s = useSerialDebugStore();
    mountComponent();
    await flush();

    const timestamp = host!.querySelector<HTMLButtonElement>(
      '[aria-label="serialDebug.log.toggleTimestamp"]',
    )!;
    const direction = host!.querySelector<HTMLButtonElement>(
      '[aria-label="serialDebug.log.toggleDirBadge"]',
    )!;

    expect(timestamp.getAttribute("aria-pressed")).toBe("true");
    expect(direction.getAttribute("aria-pressed")).toBe("true");

    timestamp.click();
    await flush();
    expect(timestamp.getAttribute("aria-pressed")).toBe("false");
    expect(direction.getAttribute("aria-pressed")).toBe("true");

    direction.click();
    await flush();
    expect(direction.getAttribute("aria-pressed")).toBe("false");
    expect(s.showTimestamp).toBe(false);
    expect(s.showDirBadge).toBe(false);
  });

  it("keeps the same rendered live lines while paused even after the ring buffer trims them", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 500;
    for (let i = 0; i < 500; i++) appendLine(s, i);
    mountComponent();
    await flush();
    const el = pane();
    stubGeometry(el);
    await scrollTo(el, 2400);
    const before = renderedRows().map((row) => row.textContent);
    for (let i = 500; i < 1100; i++) appendLine(s, i);
    await flush();
    expect(renderedRows().map((row) => row.textContent)).toEqual(before);
    host!.querySelector<HTMLElement>(".paused-badge")!.click();
    await flush();
    expect(host!.textContent).toContain("L1099");
  });

  it("renders appendChunk previews in ASCII and Hex, then completes them once", async () => {
    const s = useSerialDebugStore();
    mountComponent();
    s.appendChunk({ direction: "rx", tsMs: 7, bytes: [0x3e] });
    await flush();
    expect(
      renderedRows()
        .map((row) => row.textContent)
        .join(" "),
    ).toContain(">");

    hexViewProp.value = true;
    await flush();
    expect(mountedDump()).toContain("3e");
    expect(s.activeDisplayLines()[0].rawBytes).toEqual(Uint8Array.from([0x3e]));

    s.appendChunk({ direction: "rx", tsMs: 8, bytes: [0x41, 0x0a] });
    await flush();
    expect(s.lines.filter((line) => line.text === ">A")).toHaveLength(1);
    expect(
      s.activeDisplayLines().filter((line) => line.text === ">A"),
    ).toHaveLength(1);
    expect(s.lines[0].rawBytes).toEqual(Uint8Array.from([0x3e, 0x41, 0x0a]));
  });

  it("follows new lines while the visible buffer is still growing", async () => {
    const s = useSerialDebugStore();
    mountComponent();
    await flush();
    const { writes } = stubGeometry(pane());

    for (let i = 0; i < 30; i++) appendLine(s, i);
    await flush();

    expect(writes.length).toBeGreaterThan(0);
    expect(pane().scrollTop).toBe(pane().scrollHeight - VIEWPORT_HEIGHT);
  });

  it("keeps following once the visible buffer is saturated and the line count stops changing", async () => {
    const s = useSerialDebugStore();
    // Saturated window: the store drops one line off the head for every line it
    // appends (logWindowLines cap in stores/serial-debug.ts), so the
    // array length no longer changes even though the content does.
    s.logWindowLines = 30;
    for (let i = 0; i < 30; i++) appendLine(s, i);
    mountComponent();
    await flush();
    const { writes } = stubGeometry(pane());
    writes.length = 0;

    for (let i = 30; i < 40; i++) appendLine(s, i);
    await flush();

    expect(s.lines.length).toBe(30);
    expect(writes.length).toBeGreaterThan(0);
    expect(host!.textContent).toContain("L39");
  });

  it("does not scroll while the user has scrolled up (auto-scroll locked)", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 30;
    for (let i = 0; i < 30; i++) appendLine(s, i);
    mountComponent();
    await flush();
    const el = pane();
    const { writes } = stubGeometry(el);

    // User scrolls up: the scroll handler locks auto-scroll.
    el.scrollTop = 0;
    el.dispatchEvent(new Event("scroll"));
    await flush();
    writes.length = 0;

    for (let i = 30; i < 40; i++) appendLine(s, i);
    await flush();

    expect(s.lines.length).toBe(30);
    expect(writes).toEqual([]);
  });

  it("offers auto-save as a toggle, disabled without a filesystem to write to", async () => {
    mountComponent();
    await flush();

    const toggle = host!.querySelector<HTMLButtonElement>(".autosave-toggle");
    expect(toggle).not.toBeNull();
    expect(toggle!.disabled).toBe(true);
  });

  it("mounts a bounded slice no matter how large the buffer gets", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 20000;
    for (let i = 0; i < 500; i++) appendLine(s, i);
    mountComponent();
    await flush();
    const el = pane();
    stubGeometry(el);
    await scrollTo(el, Number.MAX_SAFE_INTEGER);

    const rowsAt500 = renderedRows().length;
    expect(rowsAt500).toBeGreaterThan(0);
    expect(rowsAt500).toBeLessThan(80);

    for (let i = 500; i < 5000; i++) appendLine(s, i);
    await flush();

    expect(s.lines.length).toBe(5000);
    // 10x the buffer, same amount of DOM.
    expect(renderedRows().length).toBe(rowsAt500);
    expect(host!.textContent).toContain("L4999");
  });

  it("mounts the rows around the current scroll offset", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 2000;
    for (let i = 0; i < 600; i++) appendLine(s, i);
    mountComponent();
    await flush();
    const el = pane();
    stubGeometry(el);
    await scrollTo(el, Number.MAX_SAFE_INTEGER);

    const rowHeight = spacerHeight() / 600;
    expect(rowHeight).toBeGreaterThan(0);
    await scrollTo(el, 300 * rowHeight);

    const ids = renderedIds();
    expect(ids).toContain(s.lines[300].id);
    expect(ids).not.toContain(s.lines[0].id);
    expect(ids).not.toContain(s.lines[599].id);
  });

  it("scrolls a search hit outside the mounted window into view", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 2000;
    for (let i = 0; i < 600; i++) appendLine(s, i);
    mountComponent();
    await flush();
    const el = pane();
    stubGeometry(el);
    await scrollTo(el, Number.MAX_SAFE_INTEGER);
    const rowHeight = spacerHeight() / 600;

    // "L123" is far above the mounted window: finding it at all proves the
    // match scan covers the whole buffer, not just the rendered rows.
    await searchFor("L123");

    expect(el.scrollTop).toBe(123 * rowHeight);
    const current = host!.querySelectorAll(".line-search-current");
    expect(current).toHaveLength(1);
    expect((current[0] as HTMLElement).dataset.lineId).toBe(
      String(s.lines[123].id),
    );
  });

  // The whole-buffer match scan fills the renderer's per-line cache, and it
  // runs in both views (the search bar sits above the pane). The hex view never
  // mounts a single `.line`, so cache eviction must not hang off the ASCII
  // branch's render path — otherwise this combination leaks every line that
  // scrolls out of the buffer.
  it("keeps the line cache bounded in hex view while a search is active", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 50;
    const scan = vi.spyOn(
      SerialDebugLogLineRenderer.prototype,
      "matchingLineIds",
    );
    for (let i = 0; i < 50; i++) appendLine(s, i);
    mountComponent(true);
    await flush();
    await searchFor("L");

    const renderer = scan.mock.contexts[0] as SerialDebugLogLineRenderer;
    expect(renderer).toBeInstanceOf(SerialDebugLogLineRenderer);
    expect(host!.querySelectorAll(".line")).toHaveLength(0);
    expect(renderer.cacheSize()).toBe(50);

    // Roll the buffer over five times: the window still holds 50 lines.
    for (let batch = 1; batch <= 5; batch++) {
      for (let i = batch * 50; i < batch * 50 + 50; i++) appendLine(s, i);
      await flush();
    }

    expect(s.lines.length).toBe(50);
    expect(renderer.cacheSize()).toBe(50);
  });

  // The scroll restore in `onActivated` replays the offset captured on leave.
  // It used to hand that offset straight to the model while the DOM clamped it
  // to the (now shorter) content, so the two disagreed. The clamp inside
  // `visibleRange` hides the disagreement for as long as the buffer stays
  // short — but once live data grows the content back past the stale offset,
  // the mounted window jumps there while the scrollbar stays put.
  it("keeps the mounted window on the real scroll position when the buffer shrank while the page was away", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 2000;
    for (let i = 0; i < 600; i++) appendLine(s, i);
    mountKeptAlive();
    await flush();
    const el = pane();
    stubGeometry(el);
    await scrollTo(el, Number.MAX_SAFE_INTEGER);

    const rowHeight = spacerHeight() / 600;
    expect(rowHeight).toBeGreaterThan(0);
    // Park well above the tail: auto-scroll locks, so the return path below
    // takes the "restore the saved offset" branch, not the follow-tail one.
    await scrollTo(el, 300 * rowHeight);
    expect(host!.querySelector(".paused-badge")).not.toBeNull();

    // Leave the page. onDeactivated captures scrollTop.
    keptAliveShown.value = false;
    await flush();

    // While away, the user lowers the visible-window cap. The store trims the
    // buffer to a tenth of its length, so the saved offset now sits far past
    // the end of the content it will be restored into.
    s.logWindowLines = 60;
    await flush();

    // Come back: the DOM takes the offset it can, not the one it was given.
    keptAliveShown.value = true;
    await flush();
    expect(pane()).toBe(el);
    expect(el.scrollTop).toBe(60 * rowHeight - VIEWPORT_HEIGHT);

    // Data keeps arriving and the content grows back past the stale offset,
    // so `visibleRange` no longer clamps it away.
    s.logWindowLines = 2000;
    for (let i = 600; i < 1200; i++) appendLine(s, i);
    await flush();

    // Still locked, so the scrollbar has not moved …
    expect(s.lines.length).toBe(660);
    expect(el.scrollTop).toBe(60 * rowHeight - VIEWPORT_HEIGHT);
    // … and the rows mounted are the rows that scrollbar is on.
    const topRow = Math.floor(el.scrollTop / rowHeight);
    const ids = renderedIds();
    expect(ids).toContain(s.lines[topRow].id);
    expect(s.lines.findIndex((line) => line.id === ids[0])).toBe(
      topRow - OVERSCAN_ROWS,
    );
  });

  // ── hex view virtualization ───────────────────────────────────────────
  // The hex view is one continuous dump of the buffer's byte stream, so its rows
  // are byte ranges, not log lines. What is asserted below is that the mounted
  // window stays a verbatim, correctly positioned slice of that dump (visual
  // output unchanged) while its size stays bounded.

  it("mounts a bounded hex window no matter how large the buffer gets", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 20000;
    for (let i = 0; i < 500; i++) appendLine(s, i);
    mountComponent(true);
    await flush();
    const el = pane();
    stubGeometry(el);
    await scrollTo(el, Number.MAX_SAFE_INTEGER);

    const dumpAt500 = mountedDump();
    const rowsAt500 = dumpAt500.split("\n").length;
    expect(rowsAt500).toBeGreaterThan(0);
    expect(rowsAt500).toBeLessThan(80);
    // The whole buffer is far bigger than what is mounted.
    expect(fullDumpRows(s.lines).length).toBeGreaterThan(3 * rowsAt500);

    for (let i = 500; i < 5000; i++) appendLine(s, i);
    await flush();

    expect(s.lines.length).toBe(5000);
    const rows = fullDumpRows(s.lines);
    // 10x the buffer, same amount of DOM …
    expect(mountedDump().split("\n").length).toBe(rowsAt500);
    // … still following the tail, and still a verbatim slice of the full dump.
    expect(mountedDump().endsWith(rows[rows.length - 1])).toBe(true);
    expect(mountedWindowStartRow(rows)).toBe(rows.length - rowsAt500);
  });

  it("mounts the hex rows around the current scroll offset", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 2000;
    for (let i = 0; i < 600; i++) appendLine(s, i);
    mountComponent(true);
    await flush();
    const el = pane();
    stubGeometry(el);
    await scrollTo(el, Number.MAX_SAFE_INTEGER);

    const rows = fullDumpRows(s.lines);
    const rowHeight = hexRowHeight(rows.length);
    expect(rowHeight).toBeGreaterThan(0);

    const targetRow = Math.floor(rows.length / 2);
    await scrollTo(el, targetRow * rowHeight + HEX_DUMP_INSET_Y);

    const startRow = mountedWindowStartRow(rows);
    expect(startRow).toBe(targetRow - OVERSCAN_ROWS);
    // Neither end of the buffer is mounted.
    expect(mountedDump()).not.toContain(rows[0]);
    expect(mountedDump()).not.toContain(rows[rows.length - 1]);
  });

  it("re-cuts the hex row model when bytesPerRow changes", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 2000;
    for (let i = 0; i < 400; i++) appendLine(s, i);
    mountComponent(true);
    await flush();
    const el = pane();
    stubGeometry(el);
    await scrollTo(el, Number.MAX_SAFE_INTEGER);

    const rowsAt16 = fullDumpRows(s.lines, 16).length;
    expect(hexRowHeight(rowsAt16)).toBeGreaterThan(0);

    hexBytesPerRow.value = 8;
    await flush();

    // Half as many bytes per row means twice as many rows to scroll through
    // (minus one when the final 16-byte row was already a partial one).
    const rows = fullDumpRows(s.lines, 8);
    expect(rows.length).toBeGreaterThanOrEqual(2 * rowsAt16 - 1);
    expect(rows.length).toBeLessThanOrEqual(2 * rowsAt16);
    expect(hexRowHeight(rows.length)).toBeGreaterThan(0);
    // The index survived the switch: the window is still a slice of the *new*
    // dump, and auto-scroll still sits on the last row.
    expect(mountedWindowStartRow(rows)).toBeGreaterThan(0);
    expect(mountedDump().endsWith(rows[rows.length - 1])).toBe(true);
  });

  it("keeps following the tail in hex view and stops when scrolled up", async () => {
    const s = useSerialDebugStore();
    // Saturated window: every append drops one line off the head, so the byte
    // stream re-bases under the viewport on every batch.
    s.logWindowLines = 200;
    for (let i = 0; i < 200; i++) appendLine(s, i);
    mountComponent(true);
    await flush();
    const el = pane();
    const { writes } = stubGeometry(el);
    await scrollTo(el, Number.MAX_SAFE_INTEGER);
    writes.length = 0;

    for (let i = 200; i < 210; i++) appendLine(s, i);
    await flush();

    expect(s.lines.length).toBe(200);

    expect(writes.length).toBeGreaterThan(0);
    const rows = fullDumpRows(s.lines);
    expect(mountedDump().endsWith(rows[rows.length - 1])).toBe(true);

    // User scrolls up: no more scrollTop writes, and the head of the buffer is
    // what is mounted.
    const pausedRows = fullDumpRows(s.lines);
    await scrollTo(el, 0);
    writes.length = 0;
    for (let i = 210; i < 220; i++) appendLine(s, i);
    await flush();

    expect(writes).toEqual([]);
    expect(mountedWindowStartRow(pausedRows)).toBe(0);
  });

  it("re-measures the hex row height when the font size changes", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 2000;
    for (let i = 0; i < 300; i++) appendLine(s, i);
    mountComponent(true);
    await flush();
    const el = pane();
    stubGeometry(el);
    await scrollTo(el, Number.MAX_SAFE_INTEGER);

    const rows = fullDumpRows(s.lines);
    const before = hexRowHeight(rows.length);

    s.logFontSize = 18;
    await flush();

    // Taller rows, same row count: the byte index does not depend on layout.
    expect(hexRowHeight(rows.length)).toBeGreaterThan(before);
    expect(fullDumpRows(s.lines).length).toBe(rows.length);
    expect(mountedDump().endsWith(rows[rows.length - 1])).toBe(true);
  });

  it("renders an archive-backed filter tab in hex view", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 2000;
    for (let i = 0; i < 100; i++) appendLine(s, i);
    mountComponent(true);
    await flush();
    stubGeometry(pane());
    await scrollTo(pane(), Number.MAX_SAFE_INTEGER);

    // Filter tabs are fed from the Rust session archive: text only, no
    // rawBytes, so the byte index has to re-encode. The first line stands in
    // for the localized archive-cap sentinel — non-ASCII text, several UTF-8
    // bytes per character.
    const items: DebugLogLine[] = Array.from({ length: 400 }, (_, i) => ({
      id: 100_000 + i,
      tsMs: i,
      direction: i === 0 ? "sys" : "rx",
      text: i === 0 ? "日志归档已达上限 256 MiB" : `match-${i}`,
    }));
    s.filterPagesById = {
      chipA: { filterId: "chipA", totalMatches: 400, start: 0, items },
    };
    s.activeChipId = "chipA";
    await flush();
    stubGeometry(pane());
    await scrollTo(pane(), Number.MAX_SAFE_INTEGER);

    const rows = fullDumpRows(items);
    expect(rows.length).toBeGreaterThan(100);
    expect(mountedDump().split("\n").length).toBeLessThan(80);
    expect(mountedDump().endsWith(rows[rows.length - 1])).toBe(true);

    // The head of that tab, including the non-ASCII sys line.
    await scrollTo(pane(), 0);
    expect(mountedWindowStartRow(rows)).toBe(0);
    expect(mountedDump().startsWith(rows[0])).toBe(true);
  });

  it("switches between the hex and line panes without losing the row model", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 2000;
    for (let i = 0; i < 300; i++) appendLine(s, i);
    mountComponent(true);
    await flush();
    stubGeometry(pane());
    await scrollTo(pane(), Number.MAX_SAFE_INTEGER);
    const hexSpacer = spacerHeight();
    expect(hexSpacer).toBeGreaterThan(0);

    // hexView is a prop; flip it on the wrapper. v-if/v-else swaps the pane
    // element, so the geometry stub has to be re-applied.
    hexViewProp.value = false;
    await flush();
    stubGeometry(pane());
    await scrollTo(pane(), Number.MAX_SAFE_INTEGER);

    expect(host!.querySelector(".virt-window pre")).toBeNull();
    expect(renderedRows().length).toBeGreaterThan(0);
    // The line row model is in charge now: 300 lines, bounded DOM, at the tail.
    expect(renderedRows().length).toBeLessThan(80);
    expect(renderedIds()).toContain(s.lines[299].id);

    hexViewProp.value = true;
    await flush();
    stubGeometry(pane());
    await scrollTo(pane(), Number.MAX_SAFE_INTEGER);

    const rows = fullDumpRows(s.lines);
    expect(mountedDump().endsWith(rows[rows.length - 1])).toBe(true);
    expect(mountedDump().split("\n").length).toBeLessThan(80);
  });

  // ── full-session scrollback ("All" tab) ───────────────────────────────
  // Scrolling past the top of the live ring buffer hands the pane a bounded
  // window on the Rust session archive instead. The two buffers are never
  // concatenated, so what is asserted below is (a) the switch happens and shows
  // archive lines, (b) prepending older lines keeps the viewport on the line the
  // user was reading, and (c) the switch does not wake the follow-tail watcher.

  const ENTRY_LINES = HISTORY_PAGE_SIZE * HISTORY_ENTRY_PAGES;

  /** Live buffer of `count` lines, an archive of `archived`, mounted and at the tail. */
  async function mountWithArchive(
    count: number,
    archived: number,
    hexView = false,
  ): Promise<{
    s: ReturnType<typeof useSerialDebugStore>;
    el: HTMLElement;
    writes: number[];
  }> {
    const s = useSerialDebugStore();
    // Roomy on purpose: `logWindowLines` is also the history window's budget, so
    // a tight value here would cap the window below one entry load.
    s.logWindowLines = 20000;
    for (let i = 0; i < count; i++) appendLine(s, i);
    sessionArchiveTotal = archived;
    mountComponent(hexView);
    await flush();
    const el = pane();
    const { writes } = stubGeometry(el);
    await scrollTo(el, Number.MAX_SAFE_INTEGER);
    return { s, el, writes };
  }

  it("switches the All tab to the session archive when scrolled past the top of the live buffer", async () => {
    const { s, el } = await mountWithArchive(200, 5000);

    await scrollTo(el, 0);
    await flush();

    expect(s.historyMode).toBe(true);
    expect(s.historyLines.length).toBe(ENTRY_LINES);
    expect(s.historyStartLineNo).toBe(5000 - ENTRY_LINES + 1);
    expect(s.historyEndLineNo).toBe(5000);
    // Positioned to skip the window's last `s.lines.length` lines, i.e. roughly
    // where the live buffer began.
    const rowHeight = spacerHeight() / ENTRY_LINES;
    const entryRow = ENTRY_LINES - 200;
    expect(el.scrollTop).toBe(entryRow * rowHeight);
    expect(host!.textContent).toContain(
      `arch-${s.historyStartLineNo + entryRow}`,
    );
    // The live buffer is untouched and still filling.
    expect(s.lines.length).toBe(200);
    expect(host!.textContent).not.toContain("L199");
  });

  it("keeps the viewport on the same line when older history is prepended", async () => {
    const { s, el, writes } = await mountWithArchive(200, 5000);
    await scrollTo(el, 0);
    await flush();
    writes.length = 0;

    // Back to the top of the window: loads the next page older.
    await scrollTo(el, 0);
    await flush();

    expect(s.historyLines.length).toBe(ENTRY_LINES + HISTORY_PAGE_SIZE);
    expect(s.historyStartLineNo).toBe(
      5000 - ENTRY_LINES - HISTORY_PAGE_SIZE + 1,
    );
    const rowHeight = spacerHeight() / s.historyLines.length;
    // Two writes only: the user's own scroll to 0, then the compensation that
    // puts the previously-first line back where it was. No follow-tail write.
    expect(writes).toEqual([0, HISTORY_PAGE_SIZE * rowHeight]);
    expect(el.scrollTop).toBe(HISTORY_PAGE_SIZE * rowHeight);
  });

  it("locks auto-scroll on entering history mode so live output cannot pull the viewport away", async () => {
    const { s, el, writes } = await mountWithArchive(200, 5000);
    await scrollTo(el, 0);
    await flush();

    expect(host!.querySelector(".paused-badge")).not.toBeNull();
    const parked = el.scrollTop;
    writes.length = 0;

    // Live lines keep arriving: they change the id of the last line in the live
    // buffer, but the displayed buffer is the history window, and the lock is
    // set regardless.
    for (let i = 200; i < 240; i++) appendLine(s, i);
    await flush();

    expect(s.lines.length).toBe(240);
    expect(writes).toEqual([]);
    expect(el.scrollTop).toBe(parked);
  });

  it("returns to the live tail from the scroll-to-bottom badge", async () => {
    const { s, el } = await mountWithArchive(200, 5000);
    await scrollTo(el, 0);
    await flush();
    expect(s.historyMode).toBe(true);

    host!.querySelector<HTMLElement>(".paused-badge")!.click();
    await flush();

    expect(s.historyMode).toBe(false);
    expect(s.historyLines).toEqual([]);
    expect(el.scrollTop).toBe(el.scrollHeight - VIEWPORT_HEIGHT);
    expect(renderedIds()).toContain(s.lines[199].id);
    expect(host!.textContent).toContain("L199");
  });

  it("keeps history pinned at its end until the user explicitly returns to live", async () => {
    const { s, el } = await mountWithArchive(200, 5000);
    await scrollTo(el, 0);
    await flush();
    expect(s.historyMode).toBe(true);
    expect(s.historyAtArchiveEnd).toBe(true);

    await scrollTo(el, Number.MAX_SAFE_INTEGER);
    await flush();

    expect(s.historyMode).toBe(true);
    host!.querySelector<HTMLElement>(".paused-badge")!.click();
    await flush();
    expect(s.historyMode).toBe(false);
    expect(host!.textContent).toContain("L199");
  });

  it("renders the history window as one continuous hex dump", async () => {
    const { s, el } = await mountWithArchive(200, 2000, true);

    await scrollTo(el, 0);
    await flush();

    expect(s.historyMode).toBe(true);
    // Archive lines carry no rawBytes, so the byte index re-encodes their text —
    // the same path a filter tab already uses.
    expect(s.historyLines.every((l) => l.rawBytes === undefined)).toBe(true);
    const rows = fullDumpRows(s.historyLines);
    expect(rows.length).toBeGreaterThan(200);
    expect(mountedDump().split("\n").length).toBeLessThan(80);
    // A verbatim, correctly positioned slice of the dump of the whole window.
    const startRow = mountedWindowStartRow(rows);
    expect(startRow).toBeGreaterThan(0);
    expect(mountedDump()).not.toContain(rows[0]);
    expect(mountedDump()).not.toContain(rows[rows.length - 1]);
  });

  // The badge is the only way out of history mode, so its label has to name
  // which of the two things it does.
  it("names the scroll badge after what it exits", async () => {
    const { s, el } = await mountWithArchive(200, 0);
    await scrollTo(el, 0);
    await flush();

    expect(s.historyMode).toBe(false);
    expect(host!.querySelector(".paused-badge")!.textContent).toContain(
      "serialDebug.log.pausedScroll",
    );

    sessionArchiveTotal = 5000;
    await scrollTo(el, 0);
    await flush();

    expect(s.historyMode).toBe(true);
    expect(host!.querySelector(".paused-badge")!.textContent).toContain(
      "serialDebug.log.backToLive",
    );
  });

  it("stays on the live buffer when there is nothing archived", async () => {
    const { s, el, writes } = await mountWithArchive(200, 0);
    writes.length = 0;

    await scrollTo(el, 0);
    await flush();

    expect(s.historyMode).toBe(false);
    expect(writes).toEqual([0]);
  });

  // Same scroll-anchor mechanism as history mode, on the pre-existing filter
  // pagination: before virtualization the browser's own scroll anchoring
  // absorbed the prepend, but the component owns scrollTop now.
  it("keeps the viewport in place when older filter matches are prepended", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 2000;
    filterMatchTotal = 5000;
    mountComponent();
    await flush();
    s.watchChips = [{ id: "f1", keyword: "m", useRegex: false, color: "#000" }];
    s.filterStatsById = {
      f1: {
        filterId: "f1",
        status: "complete",
        scannedUntilLineNo: 0,
        totalLinesSnapshot: 0,
        totalMatches: filterMatchTotal,
        error: null,
      },
    };
    await s.setActiveChip("f1");
    await flush();
    const el = pane();
    stubGeometry(el);
    await scrollTo(el, Number.MAX_SAFE_INTEGER);

    // Reaching the top pages backwards on its own — same as the All tab.
    await scrollTo(el, 0);
    await flush();

    expect(s.filterPagesById.f1.items.length).toBe(2 * FILTER_PAGE_SIZE);
    const rowHeight = spacerHeight() / (2 * FILTER_PAGE_SIZE);
    expect(el.scrollTop).toBe(FILTER_PAGE_SIZE * rowHeight);
    expect(renderedRows().length).toBeLessThan(80);
  });

  // The mirror of the All tab leaving history mode at the bottom edge: a filter
  // tab that paged backwards is pinned against the live refresh, and coming back
  // down is what releases it.
  it("re-anchors a paged-back filter tab on the newest matches at the bottom", async () => {
    const s = useSerialDebugStore();
    s.logWindowLines = 2000;
    filterMatchTotal = 5000;
    mountComponent();
    await flush();
    s.watchChips = [{ id: "f1", keyword: "m", useRegex: false, color: "#000" }];
    s.filterStatsById = {
      f1: {
        filterId: "f1",
        status: "complete",
        scannedUntilLineNo: 0,
        totalLinesSnapshot: 0,
        totalMatches: filterMatchTotal,
        error: null,
      },
    };
    await s.setActiveChip("f1");
    await flush();
    const el = pane();
    stubGeometry(el);
    await scrollTo(el, Number.MAX_SAFE_INTEGER);
    await scrollTo(el, 0);
    await flush();
    expect(s.activeFilterPinned).toBe(true);
    expect(s.filterPagesById.f1.items.length).toBe(2 * FILTER_PAGE_SIZE);

    await scrollTo(el, Number.MAX_SAFE_INTEGER);
    await flush();

    expect(s.activeFilterPinned).toBe(false);
    expect(s.filterPagesById.f1.items.length).toBe(FILTER_PAGE_SIZE);
    expect(s.filterPagesById.f1.start).toBe(
      filterMatchTotal - FILTER_PAGE_SIZE,
    );
    expect(el.scrollTop).toBe(el.scrollHeight - VIEWPORT_HEIGHT);
  });

  it("exports only the initially selected filter when the user switches tabs mid-export", async () => {
    const transport = fakeTransport();
    let releaseFirstPage!: () => void;
    const firstPage = new Promise<void>((resolve) => {
      releaseFirstPage = resolve;
    });
    const readMatches = vi.fn(
      async (filterId: string, start: number, limit: number) => {
        if (start === 0) await firstPage;
        return {
          filterId,
          totalMatches: 1001,
          ...archivePage(start, limit, 1001, `${filterId}-`),
        };
      },
    );
    transport.readFilterMatches = readMatches;
    __setSerialDebugTransportForTest(transport);
    const s = useSerialDebugStore();
    for (const id of ["A", "B"]) {
      s.watchChips.push({ id, keyword: id, useRegex: false, color: "#fff" });
      s.filterStatsById[id] = {
        filterId: id,
        status: "complete",
        scannedUntilLineNo: 1001,
        totalLinesSnapshot: 1001,
        totalMatches: 1001,
      };
    }
    s.activeChipId = "A";
    // Prevent a real download while exercising the actual save button and its
    // paged export, rather than calling the component's private functions.
    const createDownload = vi
      .spyOn(URL, "createObjectURL")
      .mockReturnValue("blob:serial-debug-export");
    vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
    mountComponent();
    const save = host!.querySelector<HTMLButtonElement>(
      'button[aria-label="serialDebug.log.saveLog"]',
    );
    expect(save).not.toBeNull();
    expect(save!.disabled).toBe(false);
    save!.click();
    await flush();
    expect(readMatches).toHaveBeenCalledTimes(1);

    s.activeChipId = "B";
    releaseFirstPage();
    await flush();
    await flush();

    expect(createDownload).toHaveBeenCalledTimes(1);
    expect(readMatches.mock.calls.map(([id]) => id)).toEqual(["A", "A"]);
  });

  it("keeps exporting the selected filter if the user switches to All", async () => {
    const transport = fakeTransport();
    let releaseFirstPage!: () => void;
    const firstPage = new Promise<void>((resolve) => {
      releaseFirstPage = resolve;
    });
    const readMatches = vi.fn(
      async (filterId: string, start: number, limit: number) => {
        if (start === 0) await firstPage;
        return {
          filterId,
          totalMatches: 1001,
          ...archivePage(start, limit, 1001, `${filterId}-`),
        };
      },
    );
    const readSession = vi.fn(async (start: number, limit: number) => ({
      totalLines: 0,
      ...archivePage(start, limit, 0, "all-"),
    }));
    transport.readFilterMatches = readMatches;
    transport.readSessionPage = readSession;
    __setSerialDebugTransportForTest(transport);
    const s = useSerialDebugStore();
    s.watchChips.push({
      id: "A",
      keyword: "A",
      useRegex: false,
      color: "#fff",
    });
    s.filterStatsById.A = {
      filterId: "A",
      status: "complete",
      scannedUntilLineNo: 1001,
      totalLinesSnapshot: 1001,
      totalMatches: 1001,
    };
    s.activeChipId = "A";
    vi.spyOn(URL, "createObjectURL").mockReturnValue(
      "blob:serial-debug-export",
    );
    vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
    mountComponent();

    host!
      .querySelector<HTMLButtonElement>(
        'button[aria-label="serialDebug.log.saveLog"]',
      )!
      .click();
    await flush();
    s.activeChipId = null;
    releaseFirstPage();
    await flush();
    await flush();

    expect(readMatches.mock.calls.map(([id]) => id)).toEqual(["A", "A"]);
    expect(readSession).not.toHaveBeenCalled();
  });

  it("limits All export to the first page's snapshot while the archive grows", async () => {
    const transport = fakeTransport();
    const totals = [1001, 2001, 3001];
    const readSession = vi.fn(async (start: number, limit: number) => {
      const totalLines =
        totals[Math.min(readSession.mock.calls.length - 1, totals.length - 1)];
      return {
        totalLines,
        ...archivePage(start, limit, totalLines, "all-"),
      };
    });
    transport.readSessionPage = readSession;
    __setSerialDebugTransportForTest(transport);
    const s = useSerialDebugStore();
    s.lines = [
      {
        id: 1,
        direction: "rx",
        tsMs: 1,
        text: "live",
        rawBytes: new Uint8Array([0x6c]),
      },
    ];
    vi.spyOn(URL, "createObjectURL").mockReturnValue(
      "blob:serial-debug-export",
    );
    vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
    mountComponent();

    host!
      .querySelector<HTMLButtonElement>(
        'button[aria-label="serialDebug.log.saveLog"]',
      )!
      .click();
    await flush();
    await flush();

    expect(
      readSession.mock.calls.map(([start, limit]) => [start, limit]),
    ).toEqual([
      [0, EXPORT_PAGE_SIZE],
      [EXPORT_PAGE_SIZE, 1],
    ]);
  });

  it("never exports old and new archive rows together when clear overlaps paging", async () => {
    const transport = fakeTransport();
    let cleared = false;
    let releaseSecondPage!: () => void;
    let markSecondPageStarted!: () => void;
    const secondPageStarted = new Promise<void>((resolve) => {
      markSecondPageStarted = resolve;
    });
    const secondPageGate = new Promise<void>((resolve) => {
      releaseSecondPage = resolve;
    });
    transport.clearSession = async () => {
      cleared = true;
    };
    const readSession = vi.fn(async (start: number, limit: number) => {
      if (start > 0) {
        markSecondPageStarted();
        await secondPageGate;
      }
      return {
        totalLines: EXPORT_PAGE_SIZE + 1,
        ...archivePage(
          start,
          limit,
          EXPORT_PAGE_SIZE + 1,
          cleared ? "new-session-" : "old-session-",
        ),
      };
    });
    transport.readSessionPage = readSession;
    __setSerialDebugTransportForTest(transport);
    const s = useSerialDebugStore();
    s.lines = [{ id: 1, direction: "rx", tsMs: 1, text: "live" }];
    const downloads: Blob[] = [];
    vi.spyOn(URL, "createObjectURL").mockImplementation((blob) => {
      downloads.push(blob as Blob);
      return "blob:serial-debug-export";
    });
    vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
    mountComponent();

    host!
      .querySelector<HTMLButtonElement>(
        'button[aria-label="serialDebug.log.saveLog"]',
      )!
      .click();
    await secondPageStarted;
    expect(readSession).toHaveBeenCalledTimes(2);

    await s.clear();
    expect(cleared).toBe(true);
    releaseSecondPage();
    await flush();
    await flush();

    const contents = await Promise.all(downloads.map((blob) => blob.text()));
    expect(
      contents.some(
        (content) =>
          content.includes("old-session-") && content.includes("new-session-"),
      ),
    ).toBe(false);
    expect(downloads).toHaveLength(0);
    expect(host!.querySelector('[role="alert"]')?.textContent).toContain(
      "serialDebug.log.exportCancelled",
    );
  });

  it("never mixes filter pages from before and after clear", async () => {
    const transport = fakeTransport();
    const filterId = "filter-clear-race";
    let cleared = false;
    let releaseSecondPage!: () => void;
    let markSecondPageStarted!: () => void;
    const secondPageStarted = new Promise<void>((resolve) => {
      markSecondPageStarted = resolve;
    });
    const secondPageGate = new Promise<void>((resolve) => {
      releaseSecondPage = resolve;
    });
    transport.clearSession = async () => {
      cleared = true;
    };
    const readFilter = vi.fn(
      async (id: string, start: number, limit: number) => {
        if (start > 0) {
          markSecondPageStarted();
          await secondPageGate;
        }
        const totalMatches = EXPORT_PAGE_SIZE + 1;
        return {
          filterId: id,
          totalMatches,
          ...archivePage(
            start,
            limit,
            totalMatches,
            cleared ? "new-filter-" : "old-filter-",
          ),
        };
      },
    );
    transport.readFilterMatches = readFilter;
    __setSerialDebugTransportForTest(transport);
    const s = useSerialDebugStore();
    s.watchChips = [
      { id: filterId, keyword: "LOG", useRegex: false, color: "#fff" },
    ];
    s.activeChipId = filterId;
    s.filterStatsById = {
      [filterId]: {
        filterId,
        status: "complete",
        scannedUntilLineNo: 0,
        totalLinesSnapshot: EXPORT_PAGE_SIZE + 1,
        totalMatches: EXPORT_PAGE_SIZE + 1,
        error: null,
      },
    };
    s.lines = [{ id: 1, direction: "rx", tsMs: 1, text: "live" }];
    const downloads: Blob[] = [];
    vi.spyOn(URL, "createObjectURL").mockImplementation((blob) => {
      downloads.push(blob as Blob);
      return "blob:filter-export";
    });
    vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
    mountComponent();

    host!
      .querySelector<HTMLButtonElement>(
        'button[aria-label="serialDebug.log.saveLog"]',
      )!
      .click();
    await secondPageStarted;
    expect(readFilter).toHaveBeenCalledTimes(2);
    await s.clear();
    releaseSecondPage();
    await flush();
    await flush();

    const contents = await Promise.all(downloads.map((blob) => blob.text()));
    expect(
      contents.some(
        (content) =>
          content.includes("old-filter-") && content.includes("new-filter-"),
      ),
    ).toBe(false);
    expect(downloads).toHaveLength(0);
    expect(host!.querySelector('[role="alert"]')?.textContent).toContain(
      "serialDebug.log.exportCancelled",
    );
  });

  it("stops an export if clear completes while the save dialog is open", async () => {
    const transport = fakeTransport();
    const readSession = vi.fn(async (start: number, limit: number) => ({
      totalLines: 1,
      ...archivePage(start, limit, 1, "old-session-"),
    }));
    transport.readSessionPage = readSession;
    __setSerialDebugTransportForTest(transport);
    const s = useSerialDebugStore();
    s.lines = [{ id: 1, direction: "rx", tsMs: 1, text: "live" }];
    tauriMode.value = true;
    let releaseDialog!: (path: string | null) => void;
    let markDialogStarted!: () => void;
    const dialogStarted = new Promise<void>((resolve) => {
      markDialogStarted = resolve;
    });
    saveDialog.mockImplementation(
      () =>
        new Promise<string | null>((resolve) => {
          releaseDialog = resolve;
          markDialogStarted();
        }),
    );
    mountComponent();

    host!
      .querySelector<HTMLButtonElement>(
        'button[aria-label="serialDebug.log.saveLog"]',
      )!
      .click();
    await dialogStarted;
    await s.clear();
    releaseDialog("/tmp/serial-debug.txt");
    await flush();
    await flush();

    expect(readSession).not.toHaveBeenCalled();
    expect(invokeTauri).not.toHaveBeenCalled();
    expect(host!.querySelector('[role="alert"]')?.textContent).toContain(
      "serialDebug.log.exportCancelled",
    );
  });

  it("cancels an export started during clear when its first page returns", async () => {
    const transport = fakeTransport();
    let finishClear!: () => void;
    let markClearStarted!: () => void;
    const clearStarted = new Promise<void>((resolve) => {
      markClearStarted = resolve;
    });
    const clearGate = new Promise<void>((resolve) => {
      finishClear = resolve;
    });
    let finishPage!: () => void;
    let markPageStarted!: () => void;
    const pageStarted = new Promise<void>((resolve) => {
      markPageStarted = resolve;
    });
    const pageGate = new Promise<void>((resolve) => {
      finishPage = resolve;
    });
    transport.clearSession = async () => {
      markClearStarted();
      await clearGate;
    };
    const readSession = vi.fn(async (start: number, limit: number) => {
      markPageStarted();
      await pageGate;
      return {
        totalLines: 1,
        ...archivePage(start, limit, 1, "old-session-"),
      };
    });
    transport.readSessionPage = readSession;
    __setSerialDebugTransportForTest(transport);
    const s = useSerialDebugStore();
    s.lines = [{ id: 1, direction: "rx", tsMs: 1, text: "live" }];
    const downloads: Blob[] = [];
    vi.spyOn(URL, "createObjectURL").mockImplementation((blob) => {
      downloads.push(blob as Blob);
      return "blob:clear-overlap-export";
    });
    vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
    mountComponent();

    const clearing = s.clear();
    await clearStarted;
    host!
      .querySelector<HTMLButtonElement>(
        'button[aria-label="serialDebug.log.saveLog"]',
      )!
      .click();
    await pageStarted;
    finishClear();
    await clearing;
    finishPage();
    await flush();
    await flush();

    expect(readSession).toHaveBeenCalledTimes(1);
    expect(downloads).toHaveLength(0);
    expect(host!.querySelector('[role="alert"]')?.textContent).toContain(
      "serialDebug.log.exportCancelled",
    );
  });

  it("does not append a new-session page after clear completes during a slow write", async () => {
    const transport = fakeTransport();
    let cleared = false;
    let releaseWrite!: () => void;
    let markWriteStarted!: () => void;
    const writeStarted = new Promise<void>((resolve) => {
      markWriteStarted = resolve;
    });
    const writeGate = new Promise<void>((resolve) => {
      releaseWrite = resolve;
    });
    transport.clearSession = async () => {
      cleared = true;
    };
    const readSession = vi.fn(async (start: number, limit: number) => ({
      totalLines: EXPORT_PAGE_SIZE + 1,
      ...archivePage(
        start,
        limit,
        EXPORT_PAGE_SIZE + 1,
        cleared ? "new-session-" : "old-session-",
      ),
    }));
    transport.readSessionPage = readSession;
    __setSerialDebugTransportForTest(transport);
    const s = useSerialDebugStore();
    s.lines = [{ id: 1, direction: "rx", tsMs: 1, text: "live" }];
    tauriMode.value = true;
    invokeTauri.mockImplementation(async (...args: unknown[]) => {
      const command = args[0];
      if (command === "write_serial_export") {
        markWriteStarted();
        await writeGate;
      }
    });
    mountComponent();

    host!
      .querySelector<HTMLButtonElement>(
        'button[aria-label="serialDebug.log.saveLog"]',
      )!
      .click();
    await writeStarted;
    expect(readSession).toHaveBeenCalledTimes(1);
    await s.clear();
    releaseWrite();
    await flush();
    await flush();

    expect(readSession).toHaveBeenCalledTimes(1);
    expect(invokeTauri).toHaveBeenCalledWith(
      "finish_serial_export",
      expect.objectContaining({ commit: false }),
    );
    expect(host!.querySelector('[role="alert"]')?.textContent).toContain(
      "serialDebug.log.exportCancelled",
    );
  });
  it("opens selection actions from the keyboard, reports copy failure and restores focus", async () => {
    mountComponent();
    await flush();
    const root = host!.querySelector<HTMLElement>('[tabindex="0"]')!;
    vi.spyOn(window, "getSelection").mockReturnValue({
      toString: () => "DISPLAY TEXT",
    } as Selection);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText: vi.fn().mockRejectedValue(new Error("Denied")) },
    });
    root.focus();
    root.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "ContextMenu",
        bubbles: true,
        cancelable: true,
      }),
    );
    await flush();
    const menu = document.querySelector<HTMLElement>('[role="menu"]')!;
    expect(menu).toBeTruthy();
    expect(menu.contains(document.activeElement)).toBe(true);
    menu.querySelector<HTMLButtonElement>("button")!.click();
    await flush();
    expect(document.querySelector('[role="alert"]')?.textContent).toContain(
      "common.copyFailed",
    );
    expect(document.activeElement).toBe(root);
    root.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "F10",
        shiftKey: true,
        bubbles: true,
        cancelable: true,
      }),
    );
    await flush();
    document.activeElement!.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      }),
    );
    await flush();
    expect(document.querySelector('[role="menu"]')).toBeNull();
    expect(document.activeElement).toBe(root);
  });
});
