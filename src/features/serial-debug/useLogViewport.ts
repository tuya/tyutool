import {
  computed,
  nextTick,
  onActivated,
  onDeactivated,
  onUnmounted,
  onUpdated,
  ref,
  watch,
  type Ref,
  useTemplateRef,
} from "vue";
import { useSerialDebugStore } from "@/stores/serial-debug";
import { SerialDebugHexViewRenderer } from "./hex-view-renderer";
import { LogRowLayout } from "./log-row-layout";
import type { DebugLogLine, HexBytesPerRow } from "./types";

const OVERSCAN_ROWS = 10;
const HEX_INSET = 12;

export interface ReadingPosition {
  index: number;
  fraction: number;
}

/** Share one scroll model between the text and continuous-byte views. */
export function useLogViewport(
  props: {
    hexView: boolean;
    hexBytesPerRow: HexBytesPerRow;
    ansiEnabled: boolean;
  },
  displayLines: () => DebugLogLine[],
  locked: Ref<boolean>,
) {
  const s = useSerialDebugStore();
  const hex = new SerialDebugHexViewRenderer();
  const scrollRef = ref<HTMLDivElement | null>(null);
  const rowProbeRef = useTemplateRef<HTMLElement>("rowProbeRef");
  const scrollTop = ref(0);
  const viewportHeight = ref(0);
  const viewActive = ref(true);
  const measuredHeight = ref(0);
  const columns = ref(0);
  const wrap = computed(() => !props.hexView && s.wrapLines);
  const measurementRevision = ref(0);
  const rowHeight = computed(
    () =>
      measuredHeight.value ||
      (props.hexView
        ? Math.round((s.logFontSize * 4) / 3)
        : Math.round(s.logFontSize * 1.5) + 6),
  );

  // The store keeps immutable lines, so a dropped line releases its measurement
  // with it. A new width, font or prefix starts a fresh measurement cache.
  const measurements = computed(() => ({
    columns: columns.value,
    font: s.logFontSize,
    ansi: props.ansiEnabled,
    timestamp: s.showTimestamp,
    badge: s.showDirBadge,
    heights: new WeakMap<DebugLogLine, number>(),
  }));

  function measureLayout() {
    const el = scrollRef.value;
    const probe = rowProbeRef.value;
    if (!el?.clientHeight || !probe) return;
    viewportHeight.value = el.clientHeight;
    const height = probe.getBoundingClientRect().height;
    if (height) measuredHeight.value = height;
    const glyph = probe.querySelector(".text")?.getBoundingClientRect().width;
    if (glyph && wrap.value) {
      const overhead = probe.getBoundingClientRect().width - glyph;
      columns.value = Math.max(
        1,
        Math.floor((el.clientWidth - overhead) / glyph),
      );
    }
  }
  let observer: ResizeObserver | undefined;
  watch(
    [scrollRef, rowProbeRef],
    ([el, probe]) => {
      observer?.disconnect();
      if (typeof ResizeObserver !== "undefined") {
        observer ??= new ResizeObserver(measureLayout);
        if (el) observer.observe(el);
        if (probe) observer.observe(probe);
      }
      measureLayout();
    },
    { flush: "post" },
  );
  onUnmounted(() => observer?.disconnect());
  watch([() => props.hexView, () => s.logFontSize], () => {
    measuredHeight.value = 0;
    void nextTick(measureLayout);
  });
  watch(wrap, () => void nextTick(measureLayout));

  const model = computed(() => {
    const lines = displayLines();
    const bytes = props.hexView ? props.hexBytesPerRow : null;
    const count = bytes ? hex.rowCount(lines, bytes) : lines.length;
    const metrics = wrap.value ? measurements.value : null;
    if (metrics) void measurementRevision.value;
    const rows = new LogRowLayout(
      count,
      rowHeight.value,
      bytes ? HEX_INSET : 0,
      metrics
        ? {
            lines,
            columns: metrics.columns,
            heights: metrics.heights,
            lineHeight: metrics.font * 1.5,
          }
        : undefined,
    );
    return {
      rows,
      bytes,
      lines,
      first: lines[0]?.id,
      last: lines[lines.length - 1]?.id,
    };
  });
  const contentHeight = computed(() => model.value.rows.height);
  const maxScrollTop = computed(() =>
    Math.max(0, contentHeight.value - viewportHeight.value),
  );
  const visibleRange = computed(() => {
    const rows = model.value.rows;
    const y = Math.max(0, Math.min(scrollTop.value, maxScrollTop.value));
    return {
      start: Math.max(0, rows.rowAt(y) - OVERSCAN_ROWS),
      end: Math.min(
        rows.count,
        rows.rowAt(y + viewportHeight.value) + 1 + OVERSCAN_ROWS,
      ),
    };
  });
  const windowOffsetY = computed(() =>
    model.value.rows.top(visibleRange.value.start),
  );
  const hexRendered = computed(() => {
    if (!props.hexView) return null;
    const { start, end } = visibleRange.value;
    return hex.renderRows(displayLines(), props.hexBytesPerRow, start, end);
  });

  // One batched read of the mounted slice, never the full session. Measurements
  // correct estimates for CJK, tabs, ANSI formatting and fractional font sizes.
  onUpdated(() => {
    const el = scrollRef.value;
    if (!viewActive.value || !wrap.value || !el || !columns.value) return;
    const { rows, lines } = model.value;
    const { heights } = measurements.value;
    let corrected = false;
    let index = visibleRange.value.start;
    for (const node of el.querySelectorAll<HTMLElement>("[data-line-id]")) {
      const line = lines[index];
      if (!line || line.id !== Number(node.dataset.lineId)) break;
      const height = node.getBoundingClientRect().height;
      if (height > 0 && heights.get(line) !== height) {
        heights.set(line, height);
        if (Math.abs(rows.top(index + 1) - rows.top(index) - height) > 0.01)
          corrected = true;
      }
      index++;
    }
    if (corrected) measurementRevision.value++;
  });

  function position(current = model.value): ReadingPosition {
    const { rows, bytes, lines } = current;
    const y = scrollTop.value + (bytes ? 0.5 : 0);
    const row = Math.max(0, Math.min(rows.count - 1, rows.rowAt(y)));
    if (bytes) return { index: hex.lineOfRow(lines, bytes, row), fraction: 0 };
    const height = rows.top(row + 1) - rows.top(row);
    return {
      index: row,
      fraction: height
        ? Math.max(0, Math.min(0.99, (y - rows.top(row)) / height))
        : 0,
    };
  }
  function lineTop(index: number, fraction = 0) {
    const { rows, bytes, lines } = model.value;
    if (bytes) return rows.top(hex.rowOfLine(lines, bytes, index));
    return rows.top(index) + (rows.top(index + 1) - rows.top(index)) * fraction;
  }

  // Programmatic writes dispatch a later scroll event. Remember the clamped
  // DOM value so it cannot be mistaken for user input or trigger paging.
  let writtenTop: number | undefined;
  // Several short lines can share a single hex row. Keep the exact source
  // position until the user actually navigates in the hex view.
  let textPosition: ReadingPosition | undefined;
  let savedLeft = 0;
  function applyScrollTop(el: HTMLElement, top: number) {
    el.scrollTop = top;
    writtenTop = scrollTop.value = el.scrollTop;
  }
  function applyScrollLeft(el: HTMLElement, left: number) {
    el.scrollLeft = left;
    savedLeft = el.scrollLeft;
    writtenTop = el.scrollTop;
  }
  function readScroll(el: HTMLElement) {
    const top = el.scrollTop;
    const horizontal = el.scrollLeft !== savedLeft && top === scrollTop.value;
    savedLeft = el.scrollLeft;
    const own = writtenTop === top;
    writtenTop = undefined;
    scrollTop.value = top;
    if (el.clientHeight > 0) viewportHeight.value = el.clientHeight;
    if (horizontal) return wrap.value ? null : "horizontal";
    if (own) return null;
    textPosition = undefined;
    return "vertical";
  }
  async function scrollToBottom() {
    await nextTick();
    const el = scrollRef.value;
    if (viewActive.value && el && !locked.value)
      applyScrollTop(el, maxScrollTop.value);
  }

  // Preserve a logical row when it reflows. Changes of archive page are
  // positioned by the paging code, which knows how many rows moved.
  watch(model, (current, old) => {
    if (!viewActive.value) return;
    if (
      !locked.value ||
      current.first !== old.first ||
      current.last !== old.last ||
      !current.lines.length
    ) {
      textPosition = undefined;
      if (!locked.value) void scrollToBottom();
      return;
    }
    if (!old.bytes && current.bytes) textPosition = position(old);
    const anchor = textPosition ?? position(old);
    if (!current.bytes) textPosition = undefined;
    const target = lineTop(anchor.index, anchor.fraction);
    if (old.bytes === current.bytes && Math.abs(target - scrollTop.value) < 0.5)
      return;
    // A resize can reflow more than once before the next paint (estimate,
    // probe, then visible row measurements). Keep the virtual window on the
    // same line throughout, even when the previous DOM write is superseded.
    scrollTop.value = target;
    void nextTick(() => {
      if (
        viewActive.value &&
        locked.value &&
        scrollRef.value &&
        scrollTop.value === target
      )
        applyScrollTop(scrollRef.value, target);
    });
  });
  watch(viewportHeight, () => {
    if (!locked.value) void scrollToBottom();
  });
  onDeactivated(() => {
    viewActive.value = false;
  });
  onActivated(async () => {
    await nextTick();
    const el = scrollRef.value;
    if (!el) return;
    measureLayout();
    viewActive.value = true;
    applyScrollTop(el, locked.value ? scrollTop.value : maxScrollTop.value);
    applyScrollLeft(el, savedLeft);
  });
  return {
    scrollRef,
    scrollTop,
    viewportHeight,
    viewActive,
    rowHeight,
    contentHeight,
    maxScrollTop,
    visibleRange,
    windowOffsetY,
    hexRendered,
    position,
    lineTop,
    readScroll,
    applyScrollTop,
    applyScrollLeft,
    scrollToBottom,
  };
}
