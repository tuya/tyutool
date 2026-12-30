<script setup lang="ts">
import {
  computed,
  nextTick,
  onMounted,
  onDeactivated,
  onUnmounted,
  reactive,
  ref,
  shallowRef,
  watch,
  watchEffect,
} from "vue";
import { useFloatingPanel } from "@/composables/useFloatingPanel";
import { useCopyFeedback } from "@/composables/useCopyFeedback";
import { useI18n } from "vue-i18n";
import {
  faArrowUp,
  faPause,
  faTurnDown,
  faChevronDown,
  faCircleNotch,
  faFloppyDisk,
} from "@fortawesome/free-solid-svg-icons";
import { useSerialDebugStore } from "@/stores/serial-debug";
import { useSerialDebugExport } from "../useSerialDebugExport";
import { isTauriRuntime } from "@/runtime";
import type { AnsiStyle } from "@/features/serial-debug/ansi-parse";
import {
  SerialDebugLogLineRenderer,
  type RenderedLogLine,
} from "@/features/serial-debug/log-line-renderer";
import { useLogViewport, type ReadingPosition } from "../useLogViewport";
import { formatTs } from "@/features/serial-debug/utils";
import type {
  DebugLogLine,
  HexBytesPerRow,
} from "@/features/serial-debug/types";
import SerialDebugChipBar from "./SerialDebugChipBar.vue";

const props = withDefaults(
  defineProps<{
    hexView: boolean;
    hexBytesPerRow: HexBytesPerRow;
    ansiEnabled: boolean;
    exportTitle?: string;
  }>(),
  {
    exportTitle: "serial-debug",
  },
);

const emit = defineEmits<{
  clear: [];
}>();

const s = useSerialDebugStore();
const { t } = useI18n();
const lineRenderer = new SerialDebugLogLineRenderer();
const {
  exportNotice,
  exporting,
  exportFailed,
  activeChip,
  canSaveLog,
  saveLog,
} = useSerialDebugExport(() => props.exportTitle);

// A getter, not a computed: the store's live line buffer is a shallowRef whose
// array identity stays the same across appends, and a computed that returns an
// identity-stable value never notifies its subscribers. Calling through makes
// every computed/watcher below depend on the store refs directly.
// Freeze only the bounded live window while reading it. Incoming data keeps
// filling the store's ring, so trimming that ring cannot replace a visible row.
const pausedLiveLines = shallowRef<DebugLogLine[] | null>(null);
const displayLines = (): DebugLogLine[] =>
  !s.activeChipId && !s.historyMode && pausedLiveLines.value
    ? pausedLiveLines.value
    : s.activeDisplayLines();
watch(
  () => s.logWindowLines,
  (limit) => {
    if (pausedLiveLines.value && pausedLiveLines.value.length > limit)
      pausedLiveLines.value = pausedLiveLines.value.slice(-limit);
  },
);

// Per-tab scroll lock. Key: activeChipId (null = "All" tab).
// Each tab maintains its own pause state independently.
const lockByTab = reactive(new Map<string | null, boolean>());
const positions = new Map<string | null, ReadingPosition>();
let followMatch = false;

const lockAutoScroll = computed({
  get: (): boolean => lockByTab.get(s.activeChipId ?? null) ?? false,
  set: (val: boolean) => {
    lockByTab.set(s.activeChipId ?? null, val);
  },
});

const {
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
} = useLogViewport(props, displayLines, lockAutoScroll);

// Switching tabs shares one DOM scroller. A locked tab retains its own logical
// position, even if the other tab has a different number of results.
watch(scrollTop, () => {
  if (lockAutoScroll.value) positions.set(s.activeChipId, position());
});
watch(
  () => s.activeChipId,
  async (id) => {
    // A find result in the previous tab must not pin the new results page.
    followMatch = false;
    const anchor = positions.get(id);
    if (!lockAutoScroll.value || !anchor) return;
    await nextTick();
    if (s.activeChipId === id && scrollRef.value)
      applyScrollTop(scrollRef.value, lineTop(anchor.index, anchor.fraction));
  },
);
watch(
  () => s.watchChips.map((c) => c.id),
  (ids) => {
    for (const id of lockByTab.keys())
      if (id && !ids.includes(id)) {
        lockByTab.delete(id);
        positions.delete(id);
      }
  },
);
async function selectTab(id: string | null) {
  if (id === s.activeChipId) return;
  const pinned = !!id && !!lockByTab.get(id);
  await s.setActiveChip(id, pinned);
}

const manualPause = ref(false);
const pauseAt = ref(0);
const pendingCount = computed(() =>
  Math.max(0, s.receivedLineCount - pauseAt.value),
);
function holdPosition() {
  lockAutoScroll.value = true;
  positions.set(s.activeChipId, position());
  if (s.activeChipId) {
    s.activeFilterPinned = true;
  } else if (!s.historyMode && !pausedLiveLines.value) {
    pauseAt.value = s.receivedLineCount;
    pausedLiveLines.value = [...s.activeDisplayLines()];
  }
}
function pauseDisplay() {
  manualPause.value = true;
  holdPosition();
}

function onScroll(): void {
  const el = scrollRef.value;
  if (!el || !viewActive.value) return;
  const previous = scrollTop.value;
  const direction = readScroll(el);
  if (!direction) return;
  followMatch = false;
  if (direction === "horizontal") return;
  const up = scrollTop.value <= previous;
  const bottom = maxScrollTop.value - scrollTop.value <= 1;
  if (!s.activeChipId && (manualPause.value || s.historyMode)) {
    lockAutoScroll.value = true;
  } else if (!bottom) {
    holdPosition();
  } else if (lockAutoScroll.value && !up) {
    void resumeScroll();
    return;
  }
  if (maxScrollTop.value > 0 && !(bottom && up)) void onScrollEdge(up);
}

async function resumeScroll(): Promise<void> {
  followMatch = false;
  if (!s.activeChipId) manualPause.value = false;
  // Without these the badge would scroll to the bottom of the *paged-back*
  // window instead of to the live tail — the buffer under the pane is a
  // different one, and on a filter tab it is pinned against the live refresh.
  const id = s.activeChipId;
  if (!id) {
    if (s.historyMode || s.historyLoading || s.historyError)
      s.exitHistoryMode();
    pausedLiveLines.value = null;
  } else if (s.activeFilterPinned) {
    await s.loadActiveFilterTail();
    if (id !== s.activeChipId || s.filterReadError) return;
  }
  if (!id) {
    historyNotice.value = "";
    contextReturn.value = null;
  }
  lockAutoScroll.value = false;
  positions.delete(id);
  await scrollToBottom();
}

const historyNotice = ref("");
const searchNotice = ref("");
const contextReturn = ref<{ id: string; position: ReadingPosition } | null>(
  null,
);
const contextSourceId = ref<string | null>(null);
const historyReceivedAt = ref(0);
let retryHistory: "entry" | "start" | "older" | "newer" | "context" = "entry";
watch(
  () => s.historyMode,
  (active) => {
    if (active) historyReceivedAt.value = s.receivedLineCount;
  },
);
watch(
  () => s.archiveSessionRevision,
  () => {
    historyNotice.value = "";
    contextReturn.value = null;
    contextSourceId.value = null;
    manualPause.value = false;
    lockByTab.clear();
    positions.clear();
    pausedLiveLines.value = null;
  },
);
const historyNewLines = computed(() =>
  Math.max(0, s.receivedLineCount - historyReceivedAt.value),
);
const readError = computed(() =>
  s.activeChipId
    ? (s.filterReadError ??
      (contextSourceId.value === s.activeChipId ? s.historyError : null))
    : s.historyError,
);

async function startHistory(): Promise<void> {
  retryHistory = "start";
  historyNotice.value = "";
  const wasLocked = lockAutoScroll.value;
  lockAutoScroll.value = true;
  if (!(await s.jumpToSessionStart())) {
    lockAutoScroll.value = wasLocked;
    if (!s.historyError)
      historyNotice.value = t("serialDebug.log.historyEmpty");
    return;
  }
  await nextTick();
  if (scrollRef.value) applyScrollTop(scrollRef.value, 0);
}
async function showContext(): Promise<void> {
  const id = s.activeChipId;
  const items = displayLines();
  const match = currentMatchLineId.value;
  const line =
    items.find((item) => item.id === match) ?? items[position().index];
  if (!id || !line?.archiveLineNo) return;
  const contextLineNo = line.archiveLineNo;
  contextSourceId.value = id;
  retryHistory = "context";
  const revision = s.archiveSessionRevision;
  const anchor = position();
  s.activeFilterPinned = true;
  if (
    !(await s.jumpToLine(
      contextLineNo,
      () =>
        revision === s.archiveSessionRevision &&
        s.activeChipId === id &&
        viewActive.value,
    ))
  )
    return;
  contextReturn.value = { id, position: anchor };
  lockByTab.set(null, true);
  await s.setActiveChip(null);
  await nextTick();
  if (scrollRef.value)
    applyScrollTop(scrollRef.value, lineTop(s.historyEntryOffsetLines));
}
async function backToResults(): Promise<void> {
  const previous = contextReturn.value;
  if (!previous || !s.watchChips.some((chip) => chip.id === previous.id))
    return;
  contextReturn.value = null;
  lockByTab.set(previous.id, true);
  await s.setActiveChip(previous.id, true);
  await nextTick();
  if (scrollRef.value)
    applyScrollTop(
      scrollRef.value,
      lineTop(previous.position.index, previous.position.fraction),
    );
}
async function retryRead(): Promise<void> {
  if (s.filterReadError) {
    if (s.filterRetryKind === "older") await loadOlderFilterMatchesAtTop();
    else if (lockAutoScroll.value) await resumeScroll();
    else await s.loadActiveFilterTail();
  } else if (retryHistory === "start") await startHistory();
  else if (retryHistory === "older") await loadOlderHistoryAtTop();
  else if (retryHistory === "newer") await loadNewerHistoryAtBottom();
  else if (retryHistory === "context") await showContext();
  else await enterHistory();
}

// ── full-session scrollback ("All" tab) ─────────────────────────────────
// Scrolling past the top of the live ring buffer switches the pane over to a
// bounded sliding window on the Rust session archive. Back to live explicitly
// returns to the live buffer. The two buffers are never concatenated — see
// `useSerialDebugHistory` for why that is not merely a simplification.

async function enterHistory(automatic = false): Promise<void> {
  retryHistory = "entry";
  const el = scrollRef.value;
  if (!el || s.historyLoading) return;
  const wasLocked = lockAutoScroll.value;
  const anchor = position();
  const distance =
    displayLines().length -
    anchor.index +
    (pausedLiveLines.value ? pendingCount.value : 0);
  const revision = s.archiveSessionRevision;
  historyNotice.value = "";
  lockAutoScroll.value = true;
  const entered = await s.enterHistoryMode(
    distance,
    automatic ? distance + anchor.index : 0,
  );
  if (
    revision !== s.archiveSessionRevision ||
    s.activeChipId ||
    !lockAutoScroll.value
  )
    return;
  if (!entered) {
    if (!automatic && !s.historyError)
      historyNotice.value = t("serialDebug.log.historyEmpty");
    lockAutoScroll.value = wasLocked;
    return;
  }
  pausedLiveLines.value = null;
  manualPause.value = false;
  await nextTick();
  applyScrollTop(el, lineTop(s.historyEntryOffsetLines, anchor.fraction));
}

async function loadOlderHistoryAtTop(): Promise<void> {
  retryHistory = "older";
  const el = scrollRef.value;
  if (!el) return;
  const { prepended, reanchored } = await s.loadOlderHistory();
  if ((!prepended && !reanchored) || s.activeChipId) return;
  await nextTick();
  applyScrollTop(
    el,
    reanchored ? 0 : scrollTop.value + lineTop(prepended) - lineTop(0),
  );
}

async function loadNewerHistoryAtBottom(): Promise<void> {
  retryHistory = "newer";
  const el = scrollRef.value;
  if (!el) return;
  const anchor = position();
  const dropped = await s.loadNewerHistory();
  if (!dropped || s.activeChipId) return;
  await nextTick();
  applyScrollTop(
    el,
    lineTop(Math.max(0, anchor.index - dropped), anchor.fraction),
  );
}

async function loadOlderFilterMatchesAtTop(): Promise<void> {
  const el = scrollRef.value;
  const prepended = await s.loadOlderActiveFilterMatches();
  if (prepended <= 0 || !el) return;
  await nextTick();
  applyScrollTop(el, scrollTop.value + lineTop(prepended) - lineTop(0));
}

/**
 * Infinite scroll. Re-entry is blocked three ways: by the in-flight read flag
 * (`historyLoading` / `activeFilterLoading`), by the compensation having moved
 * `scrollTop` away from the edge once it lands, and by the end stops
 * (`historyAtSessionStart` / `historyAtArchiveEnd` / `activeFilterFullyLoaded`).
 */
async function onScrollEdge(up: boolean): Promise<void> {
  if (s.historyLoading || (s.activeChipId ? s.filterReadError : s.historyError))
    return;
  const threshold = rowHeight.value * 6;
  if (up && scrollTop.value <= threshold) {
    if (s.activeChipId) {
      if (!s.activeFilterLoading && !s.activeFilterFullyLoaded)
        await loadOlderFilterMatchesAtTop();
    } else if (s.historyMode) {
      if (!s.historyAtSessionStart) await loadOlderHistoryAtTop();
    } else if (!manualPause.value) {
      await enterHistory(true);
    }
  } else if (
    !up &&
    !s.activeChipId &&
    s.historyMode &&
    !s.historyAtArchiveEnd &&
    maxScrollTop.value - scrollTop.value <= threshold
  ) {
    await loadNewerHistoryAtBottom();
  }
}

/**
 * Ctrl+F keeps its "within the buffer currently on screen" meaning in history
 * mode. Whole-session search already exists as a filter chip (it is archive
 * backed, with an authoritative count and its own tab), so offer that instead of
 * building a second scan pipeline.
 */
const searchingSession = ref(false);
async function searchWholeSession(): Promise<void> {
  const keyword = searchText.value.trim();
  if (!keyword || searchingSession.value) return;
  searchingSession.value = true;
  searchNotice.value = "";
  try {
    const existing = s.watchChips.find(
      (c) => c.keyword === keyword && !c.useRegex,
    );
    if (existing) await selectTab(existing.id);
    else if ((await s.addChip(keyword, false)) !== "ok") {
      searchNotice.value = t("serialDebug.chip.dupWarning");
      return;
    }
    closeSearch();
  } catch (e) {
    searchNotice.value = t("serialDebug.search.failed", {
      msg: e instanceof Error ? e.message : String(e),
    });
  } finally {
    searchingSession.value = false;
  }
}

function spanStyle(style: AnsiStyle): Record<string, string | undefined> {
  return {
    color: style.fg,
    backgroundColor: style.bg,
    fontWeight: style.bold ? "bold" : undefined,
    fontStyle: style.italic ? "italic" : undefined,
    textDecoration: style.underline ? "underline" : undefined,
  };
}

const ctxMenu = ref<{ x: number; y: number; selected: string } | null>(null);
const ctxMenuRef = ref<HTMLElement | null>(null);
const {
  state: copyState,
  message: copyMessage,
  copy: copyText,
} = useCopyFeedback();
const { style: ctxMenuStyle } = useFloatingPanel(
  ctxMenuRef,
  () => ctxMenu.value !== null,
  () =>
    ctxMenu.value
      ? {
          left: ctxMenu.value.x,
          right: ctxMenu.value.x,
          top: ctxMenu.value.y,
          bottom: ctxMenu.value.y,
        }
      : null,
);
watch(ctxMenu, async (menu) => {
  if (menu) {
    await nextTick();
    if (ctxMenu.value)
      ctxMenuRef.value?.querySelector<HTMLButtonElement>("button")?.focus();
  }
});
function onMenuKey(event: KeyboardEvent): void {
  if (event.key === "Escape") {
    event.preventDefault();
    event.stopPropagation();
    dismissCtx(true);
    return;
  }
  const buttons = [
    ...(ctxMenuRef.value?.querySelectorAll<HTMLButtonElement>("button") ?? []),
  ];
  const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
  if (["ArrowDown", "ArrowUp", "Home", "End"].includes(event.key)) {
    event.preventDefault();
    const next =
      event.key === "Home"
        ? 0
        : event.key === "End"
          ? buttons.length - 1
          : (index + (event.key === "ArrowDown" ? 1 : -1) + buttons.length) %
            buttons.length;
    buttons[next]?.focus();
  }
}

// Known limitation of the virtualized pane: the native selection can only cover
// mounted rows, so a selection dragged past the viewport stops at the rows that
// happen to be in the DOM. Selecting inside the viewport (the copy / to-hex /
// to-ascii actions below) works as before. A selection model spanning unmounted
// rows would need its own text layer and is deliberately out of scope.
function onContextMenu(ev: MouseEvent): void {
  const sel = window.getSelection()?.toString() ?? "";
  if (!sel) {
    ctxMenu.value = null;
    return;
  }
  ev.preventDefault();
  ctxMenu.value = { x: ev.clientX, y: ev.clientY, selected: sel };
}

function copy(): void {
  if (!ctxMenu.value) return;
  void copyText(ctxMenu.value.selected);
  dismissCtx(true);
}

function showCtxPopup(mode: "hex" | "ascii"): void {
  if (!ctxMenu.value) return;
  const bytes = new TextEncoder().encode(ctxMenu.value.selected);
  dismissCtx(true);
  s.showHexPopup(bytes, mode);
}

function dismissCtx(restore = false): void {
  ctxMenu.value = null;
  if (restore) containerRef.value?.focus();
}

onDeactivated(() => {
  ctxMenu.value = null;
  closeOptions();
});

const containerRef = ref<HTMLDivElement | null>(null);
const searchOpen = ref(false);
const exportOptions = ref<HTMLDetailsElement>();
function closeOptions(restore = false) {
  if (!exportOptions.value?.open) return;
  exportOptions.value.open = false;
  if (restore) exportOptions.value.querySelector("summary")?.focus();
}
function outsideOptions(event: Event) {
  if (!exportOptions.value?.contains(event.target as Node)) closeOptions();
}
function onFindShortcut(event: KeyboardEvent) {
  if (
    !viewActive.value ||
    event.defaultPrevented ||
    event.isComposing ||
    !(event.ctrlKey || event.metaKey) ||
    event.key.toLowerCase() !== "f" ||
    document.querySelector("dialog[open], [aria-modal=true]")
  )
    return;
  event.preventDefault();
  void openSearch();
}
onMounted(() => {
  document.addEventListener("keydown", onFindShortcut);
  document.addEventListener("pointerdown", outsideOptions);
  document.addEventListener("focusin", outsideOptions);
});
onUnmounted(() => {
  document.removeEventListener("keydown", onFindShortcut);
  document.removeEventListener("pointerdown", outsideOptions);
  document.removeEventListener("focusin", outsideOptions);
});

const searchText = ref("");
const searchIndex = ref(0);
const searchInputRef = ref<HTMLInputElement | null>(null);

const searchQuery = computed(() => searchText.value.trim().toLowerCase());

// Whole-buffer search needs text cached for every line; with search closed,
// only the mounted ASCII slice benefits from rendered-line caches. A small
// fixed slack keeps a few scroll windows warm without letting a 20k-line
// buffer accumulate ANSI spans for lines the user has never viewed.
const CACHE_SLACK_LINES = 128;
watchEffect(() => {
  const all = displayLines();
  if (searchQuery.value) {
    lineRenderer.retain(all, Math.ceil(all.length * 1.2));
    return;
  }
  const visible = props.hexView
    ? []
    : all.slice(visibleRange.value.start, visibleRange.value.end);
  lineRenderer.retain(visible, visible.length + CACHE_SLACK_LINES);
});

// Spans are built for the mounted slice only. `visibleRange` counts hex rows
// when the hex view is up, which would address the wrong lines — that branch
// mounts no `.line` at all, so bail out rather than build spans nothing reads.
const visibleLineViews = computed<RenderedLogLine[]>(() => {
  if (props.hexView) return [];
  const all = displayLines();
  const { start, end } = visibleRange.value;
  return lineRenderer.render(
    all.slice(start, end),
    props.ansiEnabled,
    searchQuery.value,
  );
});

// Search stays whole-buffer: matching is a plain substring scan over every
// line, decoupled from the span building above, so the count and the
// prev/next order do not degrade to "whatever happens to be on screen".
const matchingLineIdList = computed<number[]>(() =>
  lineRenderer.matchingLineIds(displayLines(), searchQuery.value),
);

const matchingLineIds = computed<Set<number>>(
  () => new Set(matchingLineIdList.value),
);
const matchCount = computed(() => matchingLineIdList.value.length);

const currentMatchLineId = computed<number | null>(() => {
  const list = matchingLineIdList.value;
  if (!list.length) return null;
  return list[searchIndex.value % list.length];
});

watch(searchText, () => {
  followMatch = false;
  searchIndex.value = 0;
  void scrollToMatch();
});
watch(matchCount, (count) => {
  if (searchIndex.value >= count && count > 0) searchIndex.value = count - 1;
});

async function openSearch(): Promise<void> {
  searchOpen.value = true;
  await nextTick();
  searchInputRef.value?.focus();
}

function closeSearch(): void {
  searchOpen.value = false;
  searchNotice.value = "";
  searchText.value = "";
  searchIndex.value = 0;
  containerRef.value?.focus();
}

async function navigateSearch(delta: number): Promise<void> {
  const count = matchCount.value;
  if (!count) return;
  searchIndex.value = (((searchIndex.value + delta) % count) + count) % count;
  await scrollToMatch();
}

// Scroll by index, not by element lookup: a match outside the mounted window
// has no DOM node to scroll into view.
async function scrollToMatch(): Promise<void> {
  const id = currentMatchLineId.value;
  if (id === null) return;
  await nextTick();
  const el = scrollRef.value;
  if (!el) return;
  const lines = displayLines();
  const index = lines.findIndex((line) => line.id === id);
  if (index < 0 || id !== currentMatchLineId.value || !viewActive.value) return;
  followMatch = true;
  const rowTop = lineTop(index);
  const current = scrollTop.value;
  const height = rowHeight.value;
  if (rowTop < current || rowTop + height > current + viewportHeight.value) {
    holdPosition();
    applyScrollTop(
      el,
      rowTop < current ? rowTop : rowTop + height - viewportHeight.value,
    );
  }
  await nextTick();
  revealMatch();
}

// A match can be several screens into one logical line. First mount the line,
// then expose the actual highlighted text, including behind a sticky prefix.
function revealMatch() {
  if (!followMatch) return;
  const el = scrollRef.value;
  const mark = el?.querySelector<HTMLElement>(".line-search-current mark");
  if (!el || !mark) return;
  const box = el.getBoundingClientRect();
  const hit = mark.getClientRects()[0];
  if (!hit || !box.height) return;
  if (hit.top < box.top || hit.bottom > box.top + el.clientHeight) {
    holdPosition();
    applyScrollTop(el, el.scrollTop + hit.top - box.top - el.clientHeight / 2);
  }
  if (!s.wrapLines) {
    const prefix = mark.closest(".line")?.querySelector(".prefix");
    const left = (prefix?.getBoundingClientRect().right ?? box.left) + 10;
    if (hit.left < left || hit.right > box.left + el.clientWidth)
      applyScrollLeft(el, el.scrollLeft + hit.left - left - 12);
  }
}
watch(
  [
    () => s.wrapLines,
    () => s.logFontSize,
    () => s.showTimestamp,
    () => s.showDirBadge,
    contentHeight,
    viewportHeight,
  ],
  () => {
    if (followMatch && searchQuery.value && viewActive.value)
      void nextTick(revealMatch);
  },
);

function onContainerKeydown(ev: KeyboardEvent): void {
  if (ev.key === "ContextMenu" || (ev.key === "F10" && ev.shiftKey)) {
    const selected = window.getSelection()?.toString() ?? "";
    if (selected) {
      ev.preventDefault();
      const rect = containerRef.value!.getBoundingClientRect();
      ctxMenu.value = {
        x: rect.left + 12,
        y: Math.min(rect.bottom - 12, window.innerHeight - 16),
        selected,
      };
    }
  } else {
    onFindShortcut(ev);
  }
}

function onSearchKeydown(ev: KeyboardEvent): void {
  if (ev.isComposing || ev.keyCode === 229) return;
  if (ev.key === "Escape") {
    ev.preventDefault();
    closeSearch();
  } else if (ev.key === "Enter") {
    ev.preventDefault();
    void navigateSearch(ev.shiftKey ? -1 : 1);
  }
}
</script>

<template>
  <div
    ref="containerRef"
    tabindex="0"
    class="ty-card relative flex min-h-0 flex-1 flex-col overflow-hidden rounded-xl border border-[var(--ty-border)] bg-[var(--ty-log-bg)] outline-none"
    @keydown="onContainerKeydown"
  >
    <div
      v-if="exportNotice"
      class="border-b border-[var(--ty-border)] px-3 py-1 text-xs break-words"
      :class="
        exportFailed ? 'text-[var(--ty-warning)]' : 'text-[var(--ty-success)]'
      "
      :role="exportFailed ? 'alert' : 'status'"
    >
      {{ exportNotice }}
    </div>
    <p
      v-if="copyMessage"
      :role="copyState === 'failed' ? 'alert' : 'status'"
      class="px-3 py-1 text-xs"
      :class="
        copyState === 'failed'
          ? 'text-[var(--ty-danger)]'
          : 'text-[var(--ty-success)]'
      "
    >
      {{ copyMessage }}
    </p>
    <!-- toolbar -->
    <div
      class="log-toolbar flex items-center gap-1.5 border-b border-[var(--ty-border)] px-2 py-1.5"
    >
      <button
        v-if="!hexView"
        type="button"
        class="btn-tool"
        :class="{ 'btn-tool-active': s.wrapLines }"
        :aria-label="t('serialDebug.log.wrap')"
        :aria-pressed="s.wrapLines"
        :title="t('serialDebug.log.wrap')"
        @click="s.wrapLines = !s.wrapLines"
      >
        <FontAwesomeIcon :icon="faTurnDown" class="size-3 shrink-0 rotate-90" />
        {{ t("serialDebug.log.wrap") }}
      </button>

      <button
        type="button"
        class="btn-tool"
        v-if="!hexView"
        :class="{ 'btn-tool-active': s.showTimestamp }"
        :title="t('serialDebug.log.toggleTimestamp')"
        :aria-label="t('serialDebug.log.toggleTimestamp')"
        :aria-pressed="s.showTimestamp"
        @click="s.showTimestamp = !s.showTimestamp"
      >
        <FontAwesomeIcon :icon="['fas', 'clock']" class="size-3 shrink-0" />
        <span class="prefix-label">{{
          t("serialDebug.log.toggleTimestamp")
        }}</span>
      </button>
      <button
        type="button"
        class="btn-tool"
        v-if="!hexView"
        :class="{ 'btn-tool-active': s.showDirBadge }"
        :title="t('serialDebug.log.toggleDirBadge')"
        :aria-label="t('serialDebug.log.toggleDirBadge')"
        :aria-pressed="s.showDirBadge"
        @click="s.showDirBadge = !s.showDirBadge"
      >
        <FontAwesomeIcon :icon="['fas', 'tag']" class="size-3 shrink-0" />
        <span class="prefix-label">{{
          t("serialDebug.log.toggleDirBadge")
        }}</span>
      </button>

      <button
        v-if="!activeChip && !s.historyMode"
        type="button"
        class="btn-tool"
        :disabled="s.historyLoading"
        :aria-label="t('serialDebug.log.history')"
        @click="enterHistory()"
      >
        <FontAwesomeIcon
          :icon="['fas', 'clock-rotate-left']"
          class="size-3 shrink-0"
        />
        {{ t("serialDebug.log.history") }}
      </button>
      <button
        v-if="!activeChip || lockAutoScroll"
        type="button"
        :class="lockAutoScroll ? 'paused-badge' : 'btn-tool'"
        :aria-label="
          t(
            lockAutoScroll
              ? 'serialDebug.log.backToLive'
              : 'serialDebug.tools.pause',
          )
        "
        :title="
          t(
            lockAutoScroll
              ? 'serialDebug.log.backToLive'
              : 'serialDebug.tools.pause',
          )
        "
        @click="lockAutoScroll ? resumeScroll() : pauseDisplay()"
      >
        <template v-if="lockAutoScroll">
          <FontAwesomeIcon
            :icon="['fas', 'arrow-down']"
            class="size-3 shrink-0"
          />
          {{ t("serialDebug.log.backToLive") }}
          <span v-if="!activeChip && !s.historyMode && pendingCount"
            >+{{ pendingCount }}</span
          >
        </template>
        <FontAwesomeIcon v-else :icon="faPause" class="size-3" />
      </button>

      <div
        class="log-actions ml-auto flex min-w-0 flex-wrap items-center gap-1"
      >
        <!-- font size stepper -->
        <div class="font-size-stepper">
          <button
            type="button"
            class="stepper-btn"
            :disabled="s.logFontSize <= 10"
            :aria-label="t('serialDebug.log.fontDecrease')"
            @click="s.decreaseFontSize"
          >
            <FontAwesomeIcon
              :icon="['fas', 'magnifying-glass-minus']"
              class="size-3 shrink-0"
            />
          </button>
          <span class="font-size-label"
            >{{ t("serialDebug.log.fontSize") }} {{ s.logFontSize }}</span
          >
          <button
            type="button"
            class="stepper-btn"
            :disabled="s.logFontSize >= 18"
            :aria-label="t('serialDebug.log.fontIncrease')"
            @click="s.increaseFontSize"
          >
            <FontAwesomeIcon
              :icon="['fas', 'magnifying-glass-plus']"
              class="size-3 shrink-0"
            />
          </button>
        </div>

        <span class="toolbar-divider" />

        <!-- search -->
        <button
          type="button"
          class="btn-tool"
          :class="{ 'btn-tool-active': searchOpen }"
          :aria-label="t('serialDebug.log.filterToggle')"
          :aria-expanded="searchOpen"
          @click="searchOpen ? closeSearch() : openSearch()"
        >
          <FontAwesomeIcon
            :icon="['fas', 'magnifying-glass']"
            class="size-3 shrink-0"
          />
          {{ t("serialDebug.log.filterToggle") }}
        </button>

        <span class="toolbar-divider" />

        <!-- action group: save & clear -->
        <button
          type="button"
          class="btn-tool"
          :aria-label="t('serialDebug.log.saveLog')"
          :disabled="!canSaveLog || exporting"
          :aria-busy="exporting"
          @click="saveLog()"
        >
          <FontAwesomeIcon
            :icon="['fas', 'download']"
            class="size-3 shrink-0"
          />
          {{
            exporting
              ? t("serialDebug.log.exporting")
              : t("serialDebug.log.saveLog")
          }}
        </button>
        <details
          ref="exportOptions"
          class="export-options"
          @keydown.esc.stop.prevent="closeOptions(true)"
        >
          <summary
            :aria-label="t('serialDebug.log.saveOptions')"
            :class="{ saving: s.sessionAutoSavePath }"
            :title="
              t(
                s.sessionAutoSavePath
                  ? 'serialDebug.autoSave.active'
                  : 'serialDebug.log.saveOptions',
              )
            "
          >
            <FontAwesomeIcon
              v-if="s.sessionAutoSavePath"
              :icon="faFloppyDisk"
              class="size-3"
            />
            <FontAwesomeIcon :icon="faChevronDown" class="size-3" />
          </summary>
          <div class="export-menu">
            <button
              type="button"
              class="autosave-toggle"
              :class="{ 'autosave-toggle--on': s.autoSave }"
              :disabled="!isTauriRuntime()"
              :aria-pressed="s.autoSave"
              :aria-label="t('serialDebug.autoSave.label')"
              @click="s.setAutoSaveEnabled(!s.autoSave)"
            >
              <FontAwesomeIcon
                :icon="s.sessionAutoSavePath ? faCircleNotch : faFloppyDisk"
                class="size-3 shrink-0"
                :class="{ 'fa-spin': s.sessionAutoSavePath }"
              />
              {{
                s.sessionAutoSavePath
                  ? t("serialDebug.autoSave.active")
                  : t("serialDebug.autoSave.off")
              }}
            </button>

            <button
              v-if="!activeChip"
              type="button"
              class="btn-tool"
              :disabled="exporting || !s.rxBytes"
              :title="t('serialDebug.tools.raw')"
              :aria-label="t('serialDebug.tools.raw')"
              @click="
                closeOptions(true);
                saveLog(true);
              "
            >
              {{ t("serialDebug.tools.raw") }}
            </button>
          </div>
        </details>
        <button
          type="button"
          class="btn-tool"
          :aria-label="t('serialDebug.conn.clear')"
          @click="emit('clear')"
        >
          <FontAwesomeIcon
            :icon="['fas', 'trash-can']"
            class="size-3 shrink-0"
          />
          {{ t("serialDebug.conn.clear") }}
        </button>
      </div>
    </div>

    <div v-if="s.historyMode && !activeChip" class="history-status">
      <div class="history-position">
        <strong role="status">{{
          t(
            s.historyLoading
              ? "serialDebug.log.historyLoading"
              : "serialDebug.log.historyReading",
          )
        }}</strong>
        <span>{{
          t("serialDebug.log.historyRange", {
            start: s.historyStartLineNo,
            end: s.historyEndLineNo,
            total: s.historyTotalLines,
          })
        }}</span>
        <span>{{
          t(
            s.open
              ? "serialDebug.log.receiving"
              : "serialDebug.log.sessionClosed",
          )
        }}</span>
        <span v-if="historyNewLines > 0">{{
          t("serialDebug.log.newLines", { count: historyNewLines })
        }}</span>
      </div>
      <div class="history-controls">
        <button
          type="button"
          class="btn-tool"
          :disabled="s.historyLoading || s.historyAtSessionStart"
          @click="startHistory"
        >
          {{ t("serialDebug.log.sessionStart") }}
        </button>
        <button
          v-if="contextReturn"
          type="button"
          class="btn-tool"
          @click="backToResults"
        >
          {{ t("serialDebug.search.backToResults") }}
        </button>
      </div>
    </div>
    <p v-if="s.archiveLimitReached" class="history-notice" role="status">
      {{ t("serialDebug.log.archiveStopped") }}
    </p>
    <div v-if="readError" class="history-notice" role="alert">
      <span>{{
        s.activeChipId && s.filterReadError
          ? t("serialDebug.log.filterReadFailed", { msg: s.filterReadError })
          : t("serialDebug.log.historyLoadFailed", { msg: readError })
      }}</span>
      <button
        type="button"
        class="btn-tool"
        :disabled="s.historyLoading || s.activeFilterLoading"
        @click="retryRead"
      >
        {{ t("serialDebug.log.retry") }}
      </button>
    </div>
    <p
      v-if="historyNotice || searchNotice"
      class="history-notice"
      role="status"
    >
      {{ historyNotice || searchNotice }}
    </p>
    <!-- chip bar -->
    <div class="log-tabs">
      <SerialDebugChipBar
        :search-text="searchText"
        @select="selectTab"
        @added="closeSearch"
      />

      <div v-if="activeChip" class="history-controls filter-context">
        <button
          type="button"
          class="btn-tool"
          :disabled="!displayLines().length || s.historyLoading"
          @click="showContext"
        >
          {{ t("serialDebug.search.context") }}
        </button>
      </div>
      <div
        v-if="activeChip && !s.activeFilterFullyLoaded"
        class="load-hint flex items-center gap-1 px-2"
      >
        <FontAwesomeIcon
          :icon="s.activeFilterLoading ? faCircleNotch : faArrowUp"
          class="size-3 shrink-0"
          :class="{ 'fa-spin': s.activeFilterLoading }"
        />
        {{
          s.activeFilterLoading
            ? t("serialDebug.log.loadingOlderMatches")
            : t("serialDebug.log.scrollForOlderMatches")
        }}
      </div>
    </div>

    <!-- Ctrl+F search bar -->
    <div
      v-if="searchOpen"
      class="search-bar flex items-center gap-2 border-b border-[var(--ty-border)] bg-[var(--ty-surface)] px-3 py-0.5"
    >
      <input
        ref="searchInputRef"
        type="text"
        class="search-input"
        :placeholder="t('serialDebug.search.placeholder')"
        :aria-label="t('serialDebug.search.placeholder')"
        v-model="searchText"
        @keydown="onSearchKeydown"
      />
      <span class="match-count">
        <template v-if="matchCount > 0">
          {{
            t("serialDebug.search.count", {
              current: (searchIndex % matchCount) + 1,
              total: matchCount,
            })
          }}
        </template>
        <template v-else-if="searchText.trim()">
          {{ t("serialDebug.search.noMatch") }}
        </template>
      </span>
      <!-- In history mode the pane holds a window on the archive, not the live
           buffer, so say so rather than let the count read as session-wide. -->
      <span class="search-scope-hint">
        {{
          t(
            activeChip
              ? "serialDebug.search.scopeFilter"
              : s.historyMode
                ? "serialDebug.search.scopeHistory"
                : "serialDebug.search.scopeWindow",
          )
        }}
      </span>
      <button
        v-if="searchText.trim()"
        type="button"
        class="btn-tool"
        :aria-label="t('serialDebug.search.wholeSession')"
        :disabled="searchingSession"
        @click="searchWholeSession"
      >
        <FontAwesomeIcon :icon="['fas', 'filter']" class="size-3 shrink-0" />
        {{ t("serialDebug.search.wholeSession") }}
      </button>
      <button
        type="button"
        class="btn-tool"
        :aria-label="t('serialDebug.search.prev')"
        :disabled="matchCount === 0"
        @click="navigateSearch(-1)"
      >
        <FontAwesomeIcon
          :icon="['fas', 'chevron-up']"
          class="size-3 shrink-0"
        />
        {{ t("serialDebug.search.prev") }}
      </button>
      <button
        type="button"
        class="btn-tool"
        :aria-label="t('serialDebug.search.next')"
        :disabled="matchCount === 0"
        @click="navigateSearch(1)"
      >
        <FontAwesomeIcon
          :icon="['fas', 'chevron-down']"
          class="size-3 shrink-0"
        />
        {{ t("serialDebug.search.next") }}
      </button>
      <button
        type="button"
        class="btn-tool"
        :aria-label="t('serialDebug.search.close')"
        @click="closeSearch"
      >
        <FontAwesomeIcon :icon="['fas', 'xmark']" class="size-3 shrink-0" />
        {{ t("serialDebug.search.close") }}
      </button>
    </div>

    <!-- hex view -->
    <div
      v-if="hexView"
      ref="scrollRef"
      class="pane flex-1 overflow-auto px-3 font-mono text-xs"
      :style="{ fontSize: s.logFontSize + 'px' }"
      @scroll="onScroll"
    >
      <!-- Row-height probe: one real dump row, measured so the virtual scroller
           tracks the current font size instead of a hard-coded value. -->
      <pre ref="rowProbeRef" class="hex-probe" aria-hidden="true">00</pre>
      <div class="virt-spacer" :style="{ height: contentHeight + 'px' }">
        <div
          class="virt-window"
          :style="{ transform: `translateY(${windowOffsetY}px)` }"
        >
          <pre class="whitespace-pre">{{ hexRendered }}</pre>
        </div>
      </div>
    </div>

    <!-- ASCII line view -->
    <div
      v-else
      ref="scrollRef"
      class="pane flex-1 overflow-auto font-mono text-xs"
      :class="{ wrapped: s.wrapLines }"
      :style="{ fontSize: s.logFontSize + 'px' }"
      @scroll="onScroll"
      @contextmenu="onContextMenu"
    >
      <!-- Row-height probe: an invisible real row, measured so the virtual
           scroller tracks the current font size instead of a hard-coded value. -->
      <div ref="rowProbeRef" class="line line-probe" aria-hidden="true">
        <span v-if="s.showTimestamp || s.showDirBadge" class="prefix">
          <span v-if="s.showTimestamp" class="ts">00:00:00.000</span>
          <span v-if="s.showDirBadge" class="dir-badge">RX</span>
        </span>
        <span class="text">0</span>
      </div>
      <div class="virt-spacer" :style="{ height: contentHeight + 'px' }">
        <div
          class="virt-window"
          :style="{ transform: `translateY(${windowOffsetY}px)` }"
        >
          <div
            v-for="lineView in visibleLineViews"
            :key="lineView.line.id"
            :data-line-id="lineView.line.id"
            class="line"
            :data-dir="lineView.line.direction"
            :class="{
              'line-search-match':
                matchingLineIds.has(lineView.line.id) &&
                lineView.line.id !== currentMatchLineId,
              'line-search-current': lineView.line.id === currentMatchLineId,
            }"
          >
            <span v-if="s.showTimestamp || s.showDirBadge" class="prefix">
              <span v-if="s.showTimestamp" class="ts">{{
                formatTs(lineView.line.tsMs)
              }}</span>
              <span v-if="s.showDirBadge" class="dir-badge">{{
                lineView.line.direction === "tx"
                  ? "TX"
                  : lineView.line.direction === "rx"
                    ? "RX"
                    : "SYS"
              }}</span>
            </span>
            <span class="text">
              <span
                v-for="(span, si) in lineView.spans"
                :key="si"
                :style="spanStyle(span.style)"
              >
                <template
                  v-if="searchQuery && matchingLineIds.has(lineView.line.id)"
                >
                  <template v-for="(seg, sj) in span.segments" :key="sj">
                    <mark v-if="seg.isMatch" class="search-keyword-mark">{{
                      seg.text
                    }}</mark><template v-else>{{ seg.text }}</template>
                  </template>
                </template>
                <template v-else>{{ span.text }}</template>
              </span>
            </span>
          </div>
        </div>
      </div>
      <div
        v-if="contentHeight === 0"
        class="px-3 py-2 text-[var(--ty-text-muted)]"
      >
        {{ t("serialDebug.log.waitingData") }}
      </div>
    </div>

    <!-- right-click context menu -->
    <Teleport to="body">
      <div
        v-if="ctxMenu"
        ref="ctxMenuRef"
        role="menu"
        :aria-label="t('serialDebug.log.selectionActions')"
        @keydown="onMenuKey"
        @focusout="
          (e) => {
            if (
              e.relatedTarget &&
              !ctxMenuRef?.contains(e.relatedTarget as Node)
            )
              dismissCtx();
          }
        "
        class="ctx-menu fixed z-50 rounded-lg border border-[var(--ty-border)] bg-[var(--ty-surface)] py-1 shadow-lg"
        :style="ctxMenuStyle"
        @click.stop
      >
        <button type="button" role="menuitem" class="menu-item" @click="copy">
          {{ t("serialDebug.hexPopup.copy") }}
        </button>
        <button
          type="button"
          role="menuitem"
          class="menu-item"
          @click="showCtxPopup('hex')"
        >
          {{ t("serialDebug.hexPopup.toHex") }}
        </button>
        <button
          type="button"
          role="menuitem"
          class="menu-item"
          @click="showCtxPopup('ascii')"
        >
          {{ t("serialDebug.hexPopup.toAscii") }}
        </button>
      </div>
      <div
        v-if="ctxMenu"
        class="fixed inset-0 z-40"
        @click="dismissCtx()"
        @contextmenu.prevent="dismissCtx()"
      />
    </Teleport>
  </div>
</template>

<style scoped>
.history-status,
.history-notice,
.history-controls,
.history-position {
  display: flex;
  align-items: center;
  gap: 0.5rem;
  flex-wrap: wrap;
}
.history-status {
  justify-content: space-between;
  padding: 0.4rem 0.75rem;
  border-bottom: 1px solid var(--ty-border);
  font-size: 0.75rem;
  background: var(--ty-surface-muted);
}
.history-position {
  color: var(--ty-text-muted);
}
.history-position strong {
  color: var(--ty-text);
}
.history-notice {
  padding: 0.4rem 0.75rem;
  border-bottom: 1px solid var(--ty-border);
  color: var(--ty-text);
  font-size: 0.75rem;
}
.log-tabs {
  display: flex;
  align-items: center;
  border-bottom: 1px solid var(--ty-border);
  background: var(--ty-surface);
}
.log-tabs :deep(.tab-bar) {
  min-width: 0;
  flex: 1;
  border-bottom: none;
}
.filter-context {
  padding: 0 0.25rem;
}
.export-options summary.saving {
  width: auto;
  display: flex;
  gap: 0.25rem;
  color: var(--ty-success);
}
/* toolbar */
.log-toolbar {
  flex-wrap: wrap;
  flex-shrink: 0;
  background: var(--ty-surface);
}
.export-options summary {
  display: grid;
  place-items: center;
  width: 1.6rem;
  height: 1.6rem;
  color: var(--ty-text-muted);
  border-radius: 0.375rem;
  cursor: pointer;
  list-style: none;
}
.export-options summary::-webkit-details-marker {
  display: none;
}
.export-options[open] summary,
.export-options summary:hover {
  background: var(--ty-surface-muted);
  color: var(--ty-text);
}
.export-options {
  position: relative;
}
.export-menu {
  position: absolute;
  z-index: 10;
  right: 0;
  top: calc(100% + 0.35rem);
  display: grid;
  width: max-content;
  padding: 0.3rem;
  gap: 0.2rem;
  background: var(--ty-surface);
  border: 1px solid var(--ty-border);
  border-radius: 0.5rem;
  box-shadow: 0 6px 16px #0002;
}
.export-menu button {
  min-height: 2rem;
}
.log-toolbar :is(button, summary):focus-visible,
.search-bar button:focus-visible {
  outline: 2px solid var(--ty-primary);
  outline-offset: 1px;
}
.log-toolbar .btn-tool {
  padding-inline: 0.35rem;
}
.toolbar-divider {
  width: 1px;
  height: 1rem;
  background: var(--ty-border);
  flex-shrink: 0;
  margin: 0 0.125rem;
}
.font-size-stepper {
  display: inline-flex;
  align-items: center;
  border: 1px solid var(--ty-border);
  border-radius: 0.375rem;
  overflow: hidden;
}
.stepper-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  padding: 0.125rem 0.4rem;
  background: transparent;
  border: none;
  cursor: pointer;
  color: var(--ty-text-muted);
  transition:
    background-color 0.15s ease,
    color 0.15s ease;
}
.stepper-btn:hover {
  background: var(--ty-surface-muted);
  color: var(--ty-text);
}
.stepper-btn:disabled {
  cursor: not-allowed;
  opacity: 0.4;
}
.font-size-label {
  font-size: 0.75rem;
  color: var(--ty-text-muted);
  min-width: 4rem;
  text-align: center;
  font-variant-numeric: tabular-nums;
  border-left: 1px solid var(--ty-border);
  border-right: 1px solid var(--ty-border);
  padding: 0 0.375rem;
  white-space: nowrap;
}
.btn-tool {
  display: inline-flex;
  align-items: center;
  gap: 0.25rem;
  padding: 0.125rem 0.5rem;
  border: 1px solid transparent;
  border-radius: 0.375rem;
  background: transparent;
  cursor: pointer;
  font-size: 0.8125rem;
  color: var(--ty-text-muted);
  white-space: nowrap;
  transition:
    background-color 0.15s ease,
    color 0.15s ease,
    border-color 0.15s ease;
}
.btn-tool:hover {
  background: var(--ty-surface-muted);
  color: var(--ty-text);
}
.btn-tool:disabled {
  cursor: not-allowed;
  opacity: 0.4;
}
.btn-tool-active {
  color: var(--ty-primary);
  border-color: var(--ty-primary);
}
.paused-badge {
  display: inline-flex;
  align-items: center;
  gap: 0.25rem;
  font-size: 0.75rem;
  padding: 0.2rem 0.5rem;
  border-radius: 9999px;
  background: color-mix(in srgb, var(--ty-warning) 15%, transparent);
  color: var(--ty-warning);
  border: 1px solid var(--ty-warning);
  cursor: pointer;
  white-space: nowrap;
  transition:
    background-color 0.15s ease,
    opacity 0.15s ease;
}
.paused-badge:hover {
  background: color-mix(in srgb, var(--ty-warning) 25%, transparent);
}
.autosave-toggle {
  display: inline-flex;
  align-items: center;
  gap: 0.25rem;
  padding: 0.125rem 0.5rem;
  border: 1px solid transparent;
  border-radius: 0.375rem;
  background: transparent;
  cursor: pointer;
  font-size: 0.8125rem;
  white-space: nowrap;
  color: var(--ty-text-muted);
  opacity: 1;
  transition:
    background-color 0.15s ease,
    color 0.15s ease,
    border-color 0.15s ease,
    opacity 0.15s ease;
}
.autosave-toggle:hover:not(:disabled) {
  background: var(--ty-surface-muted);
  opacity: 1;
}
.autosave-toggle:disabled {
  cursor: not-allowed;
}
.autosave-toggle--on {
  color: var(--ty-success);
  border-color: var(--ty-success);
  opacity: 1;
}
/* search bar */
.search-bar {
  flex-wrap: wrap;
  background: var(--ty-surface);
}
.search-input {
  flex: 1;
  min-width: 0;
  border: 1px solid var(--ty-border);
  background: var(--ty-canvas);
  border-radius: 0.5rem;
  padding: 0.25rem 0.5rem;
  font-size: 0.8125rem;
  outline: none;
}
.search-input:focus {
  border-color: var(--ty-primary);
}
.match-count {
  font-size: 0.75rem;
  color: var(--ty-text-muted);
  white-space: nowrap;
  min-width: 5rem;
}
.search-scope-hint {
  font-size: 0.75rem;
  color: var(--ty-text-muted);
  white-space: nowrap;
}
/* "scroll up for more" / "loading" strip above the pane */
.load-hint {
  background: var(--ty-surface);
  font-size: 0.75rem;
  color: var(--ty-text-muted);
  white-space: nowrap;
  user-select: none;
}
/* virtualized line window: the spacer carries the full scroll height, the
   window holds the mounted slice and is offset to the slice's first row. */
.virt-spacer {
  position: relative;
}
.virt-window {
  position: absolute;
  top: 0;
  left: 0;
  width: max-content;
  min-width: 100%;
}
.line-probe,
.hex-probe {
  position: absolute;
  top: 0;
  visibility: hidden;
  pointer-events: none;
  user-select: none;
}
/* log lines */
.line {
  --line-background: var(--ty-log-bg);
  display: flex;
  align-items: baseline;
  gap: 0.625rem;
  padding: 0.1875rem 0.625rem;
  font-size: inherit;
  min-height: calc(1.5em + 0.375rem);
  line-height: 1.5;
}
.line[data-dir="sys"] {
  color: var(--ty-text-muted);
  font-style: italic;
}
.line-search-match {
  --line-background: color-mix(
    in srgb,
    var(--ty-primary) 12%,
    var(--ty-log-bg)
  );
  background: color-mix(in srgb, var(--ty-primary) 12%, transparent) !important;
}
.line-search-current {
  --line-background: color-mix(
    in srgb,
    var(--ty-primary) 28%,
    var(--ty-log-bg)
  );
  background: color-mix(in srgb, var(--ty-primary) 28%, transparent) !important;
  outline: 1px solid color-mix(in srgb, var(--ty-primary) 45%, transparent);
  outline-offset: -1px;
}
.prefix {
  position: sticky;
  left: 0.625rem;
  z-index: 1;
  background: var(--line-background);
  box-shadow:
    -0.625rem 0 var(--line-background),
    0.625rem 0 var(--line-background);
  display: flex;
  align-self: stretch;
  align-items: center;
  line-height: 1;
  gap: 0.25rem;
  flex-shrink: 0;
  white-space: nowrap;
}
.ts {
  color: var(--ty-text-muted);
  font-size: max(0.85em, 0.6875rem);
  font-variant-numeric: tabular-nums;
  letter-spacing: -0.01em;
}
.dir-badge {
  font-size: max(0.7em, 0.625rem);
  font-weight: 700;
  font-family: system-ui, sans-serif;
  letter-spacing: 0.05em;
  padding: 0.0625rem 0;
  border-radius: 0.1875rem;
  width: 2rem;
  text-align: center;
}
.line[data-dir="tx"] .dir-badge {
  background: color-mix(in srgb, var(--ty-primary) 8%, transparent);
  color: var(--ty-primary);
}
.line[data-dir="rx"] .dir-badge {
  background: color-mix(in srgb, var(--ty-success) 8%, transparent);
  color: var(--ty-success);
}
.line[data-dir="sys"] .dir-badge {
  background: color-mix(in srgb, var(--ty-text-muted) 8%, transparent);
  color: var(--ty-text-muted);
}
/* Keep metadata readable over the stronger current-match background. */
.line.line-search-current,
.line-search-current .ts,
.line.line-search-current .dir-badge {
  color: var(--ty-text);
}
.text {
  white-space: pre;
}
.pane {
  overflow-anchor: none;
  min-height: 0;
  position: relative;
}
.line-probe {
  width: max-content;
}
.wrapped .virt-window {
  width: 100%;
}
.wrapped .virt-window .text {
  min-width: 0;
  flex: 1;
  overflow-wrap: anywhere;
  white-space: break-spaces;
  word-break: normal;
}
.wrapped .prefix {
  align-self: flex-start;
  height: 1.5em;
  position: static;
}
mark.search-keyword-mark {
  background: #fbbf24;
  color: #1c1917;
  border-radius: 0.125rem;
  padding: 0;
}
.menu-item {
  display: block;
  width: 100%;
  text-align: left;
  padding: 0.375rem 0.75rem;
  font-size: 0.8125rem;
  cursor: pointer;
}
.menu-item:hover {
  background: var(--ty-surface-muted);
}
@media (max-width: 1199px) {
  .log-toolbar,
  .log-actions {
    gap: 3px;
  }
  .log-toolbar .btn-tool {
    justify-content: center;
    min-width: 1.75rem;
  }
  .log-toolbar .btn-tool,
  .log-toolbar .autosave-toggle {
    padding-inline: 4px;
    min-height: 26px;
  }
  .prefix-label,
  .toolbar-divider {
    display: none;
  }
}
</style>
