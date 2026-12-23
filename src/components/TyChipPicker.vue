<script setup lang="ts">
import {
  computed,
  nextTick,
  onBeforeUnmount,
  onMounted,
  ref,
  useId,
  watch,
} from "vue";
import { useI18n } from "vue-i18n";

import type { ChipProbeResult } from "@/bindings/ChipProbeResult";
import { useFloatingPanel } from "@/composables/useFloatingPanel";
import {
  buildChipPickerItems,
  filterChipItems,
  groupChipItems,
  loadRecentChips,
  probeChipTarget,
  recordRecentChip,
  type ChipPickerItem,
} from "@/features/firmware-flash/chip-picker";

export interface ChipSuggestion {
  chipId: string;
  confidence: "high" | "medium";
}

const props = withDefaults(
  defineProps<{
    modelValue: string;
    includeAuthOnly?: boolean;
    disabled?: boolean;
    id?: string;
    ariaLabel?: string;
    ariaLabelledby?: string;
    ariaDescribedby?: string;
    /** Show the explicit opt-in hardware Detect button inside the popover. */
    detectable?: boolean;
    /** Serial port passed to the explicit Detect probe (null/empty/"auto" probes JieLi SCSI). */
    probePort?: string | null;
    /** Optional firmware-inferred suggestion (high or medium confidence). */
    suggestedChip?: ChipSuggestion | null;
    /** Optional passive USB VID candidate chips (e.g. Espressif native USB 0x303A). */
    usbCandidates?: string[];
    /** Enable Ctrl/Cmd+Shift+C shortcut to open this picker. */
    shortcut?: boolean;
  }>(),
  {
    includeAuthOnly: false,
    disabled: false,
    detectable: false,
    probePort: null,
    suggestedChip: null,
    usbCandidates: () => [],
    shortcut: false,
  },
);

const emit = defineEmits<{
  (e: "update:modelValue", value: string): void;
  (e: "open"): void;
}>();

const { t } = useI18n();
const open = ref(false);
const query = ref("");
const activeIndex = ref(0);
const recentChips = ref<string[]>(loadRecentChips());

const probing = ref(false);
const probeResult = ref<ChipProbeResult | null>(null);
const probeError = ref("");

const triggerRef = ref<HTMLButtonElement | null>(null);
const panelRef = ref<HTMLDivElement | null>(null);
const searchInputRef = ref<HTMLInputElement | null>(null);
const listRef = ref<HTMLUListElement | null>(null);
const listId = `ty-chip-picker-${useId()}`;

const { style: panelStyle } = useFloatingPanel(
  panelRef,
  () => open.value,
  () => triggerRef.value?.getBoundingClientRect() ?? null,
);

const allItems = computed(() =>
  buildChipPickerItems(props.includeAuthOnly, (key) => t(key)),
);

const itemById = computed(() => {
  const map = new Map<string, ChipPickerItem>();
  for (const item of allItems.value) {
    map.set(item.value, item);
  }
  return map;
});

const selectedLabel = computed(
  () => itemById.value.get(props.modelValue)?.label ?? props.modelValue ?? "—",
);

const isFiltering = computed(() => query.value.trim().length > 0);

const filteredItems = computed(() =>
  filterChipItems(allItems.value, query.value),
);

const visibleGroups = computed(() => {
  if (isFiltering.value) {
    if (filteredItems.value.length === 0) return [];
    return [
      {
        key: "matches",
        label: null,
        authOnly: false,
        items: filteredItems.value,
      },
    ];
  }
  return groupChipItems(filteredItems.value, (key) => t(key));
});

/** Flat ordered list of currently visible options for keyboard navigation. */
const flatVisibleItems = computed<ChipPickerItem[]>(() =>
  visibleGroups.value.flatMap((g) => g.items),
);

const flatIndexByValue = computed(() => {
  const map = new Map<string, number>();
  flatVisibleItems.value.forEach((item, idx) => map.set(item.value, idx));
  return map;
});

const recentItems = computed(() =>
  recentChips.value
    .map((id) => itemById.value.get(id))
    .filter((item): item is ChipPickerItem => Boolean(item)),
);

const activeSuggestion = computed(() => {
  const s = props.suggestedChip;
  if (!s || s.chipId === props.modelValue) return null;
  const item = itemById.value.get(s.chipId);
  if (!item) return null;
  return { ...s, label: item.label };
});

const activeUsbCandidates = computed(() => {
  if (!props.usbCandidates?.length) return [];
  if (props.usbCandidates.includes(props.modelValue)) return [];
  return props.usbCandidates
    .map((id) => itemById.value.get(id))
    .filter((item): item is ChipPickerItem => Boolean(item));
});

const probeCandidateItems = computed(() =>
  (probeResult.value?.candidates ?? [])
    .map((id) => itemById.value.get(id))
    .filter((item): item is ChipPickerItem => Boolean(item)),
);

function openPicker() {
  if (props.disabled) return;
  if (!open.value) {
    emit("open");
    recentChips.value = loadRecentChips();
    query.value = "";
    probeResult.value = null;
    probeError.value = "";
    open.value = true;
  }
}

let probeGeneration = 0;
function invalidateProbe() {
  probeGeneration++;
  probing.value = false;
  probeResult.value = null;
  probeError.value = "";
}

watch([() => props.probePort, () => props.modelValue], invalidateProbe, {
  flush: "sync",
});

function closePicker(restoreFocus = false) {
  if (!open.value) return;
  invalidateProbe();
  open.value = false;
  query.value = "";
  if (restoreFocus) {
    triggerRef.value?.focus();
  }
}

function toggle() {
  if (props.disabled) return;
  if (open.value) closePicker(true);
  else openPicker();
}

function selectChip(chipId: string) {
  if (props.disabled) return;
  recentChips.value = recordRecentChip(chipId);
  emit("update:modelValue", chipId);
  closePicker(true);
}

function clearQuery() {
  query.value = "";
  nextTick(() => searchInputRef.value?.focus());
}

async function runDetect() {
  if (probing.value || props.disabled) return;
  const generation = ++probeGeneration;
  probing.value = true;
  probeResult.value = null;
  probeError.value = "";
  try {
    const res = await probeChipTarget(props.probePort);
    if (generation !== probeGeneration) return;
    probeResult.value = res;
    if (res.status === "detected" && res.chipId) {
      const detectedItem = itemById.value.get(res.chipId);
      if (detectedItem) {
        if (res.chipId !== props.modelValue) {
          selectChip(res.chipId);
        } else {
          recentChips.value = recordRecentChip(res.chipId);
        }
      }
    }
  } catch (err) {
    if (generation !== probeGeneration) return;
    probeError.value = err instanceof Error ? err.message : String(err);
  } finally {
    if (generation === probeGeneration) probing.value = false;
    if (generation === probeGeneration && open.value) {
      await nextTick();
      searchInputRef.value?.focus();
    }
  }
}

function onTriggerKeydown(e: KeyboardEvent) {
  if (props.disabled || e.isComposing) return;
  if (
    e.key === "Enter" ||
    e.key === " " ||
    e.key === "ArrowDown" ||
    e.key === "ArrowUp"
  ) {
    e.preventDefault();
    openPicker();
  }
}

function onPanelKeydown(e: KeyboardEvent) {
  if (e.isComposing) return;
  const total = flatVisibleItems.value.length;

  if (e.key === "Escape") {
    e.preventDefault();
    e.stopPropagation();
    closePicker(true);
  } else if (e.key === "ArrowDown") {
    e.preventDefault();
    if (total > 0) {
      activeIndex.value = (activeIndex.value + 1) % total;
    }
  } else if (e.key === "ArrowUp") {
    e.preventDefault();
    if (total > 0) {
      activeIndex.value = (activeIndex.value - 1 + total) % total;
    }
  } else if (
    e.key === "Home" &&
    document.activeElement !== searchInputRef.value
  ) {
    e.preventDefault();
    if (total > 0) activeIndex.value = 0;
  } else if (
    e.key === "End" &&
    document.activeElement !== searchInputRef.value
  ) {
    e.preventDefault();
    if (total > 0) activeIndex.value = total - 1;
  } else if (e.key === "Enter") {
    const active = flatVisibleItems.value[activeIndex.value];
    if (active) {
      e.preventDefault();
      selectChip(active.value);
    }
  } else if (e.key === "Tab") {
    closePicker(false);
  }
}

function onClickOutside(e: MouseEvent) {
  if (!open.value) return;
  const target = e.target as Node | null;
  if (!target) return;
  const root = triggerRef.value?.closest(".ty-chip-picker-root");
  if (
    root &&
    !root.contains(target) &&
    panelRef.value &&
    !panelRef.value.contains(target)
  ) {
    closePicker(false);
  }
}

function onGlobalKeydown(e: KeyboardEvent) {
  if (!props.shortcut || props.disabled || e.isComposing) return;
  if ((e.ctrlKey || e.metaKey) && e.shiftKey && e.key.toLowerCase() === "c") {
    // Only capture when no modal dialog is currently open above the workspace.
    if (document.querySelector('[role="dialog"]')) return;
    e.preventDefault();
    if (open.value) closePicker(true);
    else openPicker();
  }
}

watch(
  () => props.disabled,
  (disabled) => {
    if (disabled) closePicker(false);
  },
);

watch(query, () => {
  activeIndex.value = flatVisibleItems.value.length > 0 ? 0 : -1;
});

watch(open, async (visible) => {
  if (!visible) return;
  const selectedIdx = flatVisibleItems.value.findIndex(
    (item) => item.value === props.modelValue,
  );
  activeIndex.value =
    selectedIdx >= 0 ? selectedIdx : flatVisibleItems.value.length > 0 ? 0 : -1;
  await nextTick();
  searchInputRef.value?.focus();
  const selectedEl = listRef.value?.querySelector<HTMLElement>(
    '[aria-selected="true"]',
  );
  selectedEl?.scrollIntoView({ block: "nearest" });
});

watch([activeIndex, open], async () => {
  if (!open.value || activeIndex.value < 0) return;
  await nextTick();
  const el =
    listRef.value?.querySelectorAll<HTMLElement>('[role="option"]')[
      activeIndex.value
    ];
  el?.scrollIntoView({ block: "nearest" });
});

onMounted(() => {
  document.addEventListener("mousedown", onClickOutside);
  document.addEventListener("keydown", onGlobalKeydown);
});

onBeforeUnmount(() => {
  invalidateProbe();
  document.removeEventListener("mousedown", onClickOutside);
  document.removeEventListener("keydown", onGlobalKeydown);
});
</script>

<template>
  <div
    class="ty-chip-picker-root"
    :class="{
      'ty-chip-picker-open': open,
      'ty-chip-picker-disabled': disabled,
    }"
  >
    <button
      :id="id"
      ref="triggerRef"
      type="button"
      role="combobox"
      class="ty-chip-trigger"
      :disabled="disabled"
      aria-haspopup="listbox"
      :aria-expanded="open"
      :aria-controls="open ? listId : undefined"
      :aria-activedescendant="
        open && activeIndex >= 0 ? `${listId}-${activeIndex}` : undefined
      "
      :aria-label="ariaLabel"
      :aria-labelledby="ariaLabelledby"
      :aria-describedby="ariaDescribedby"
      @click="toggle"
      @keydown="onTriggerKeydown"
    >
      <span class="ty-chip-value">{{ selectedLabel }}</span>
      <span class="ty-chip-arrow" aria-hidden="true">
        <svg width="10" height="6" viewBox="0 0 10 6" fill="none">
          <path
            d="M1 1l4 4 4-4"
            stroke="currentColor"
            stroke-width="1.5"
            stroke-linecap="round"
            stroke-linejoin="round"
          />
        </svg>
      </span>
    </button>

    <Teleport to="body">
      <Transition name="ty-chip-drop">
        <div
          v-if="open"
          ref="panelRef"
          class="ty-chip-panel"
          :style="panelStyle"
          @keydown="onPanelKeydown"
        >
          <!-- Sticky Search + Opt-in Detect Bar -->
          <div class="ty-chip-search-bar">
            <div class="ty-chip-search-input-wrap">
              <FontAwesomeIcon
                :icon="['fas', 'magnifying-glass']"
                class="ty-chip-search-icon"
                aria-hidden="true"
              />
              <input
                ref="searchInputRef"
                v-model="query"
                type="text"
                class="ty-chip-search-input"
                :placeholder="t('chipPicker.searchPlaceholder')"
                :aria-label="t('chipPicker.searchAria')"
                autocomplete="off"
                spellcheck="false"
              />
              <button
                v-if="query"
                type="button"
                class="ty-chip-clear-btn"
                :aria-label="t('chipPicker.clearSearch')"
                @click="clearQuery"
              >
                <FontAwesomeIcon :icon="['fas', 'xmark']" class="size-3" />
              </button>
            </div>

            <button
              v-if="detectable"
              type="button"
              class="ty-chip-detect-btn"
              :disabled="probing"
              :title="t('chipPicker.detectTooltip')"
              @click="runDetect"
            >
              <FontAwesomeIcon
                :icon="['fas', probing ? 'arrows-rotate' : 'microchip']"
                class="size-3"
                :class="{ 'animate-spin': probing }"
                aria-hidden="true"
              />
              <span>{{
                probing ? t("chipPicker.detecting") : t("chipPicker.detect")
              }}</span>
            </button>
          </div>

          <!-- Contextual Banner: Probe Feedback (only shown after explicit Detect) -->
          <div
            v-if="probeError || probeResult"
            class="ty-chip-context-banner"
            :class="{
              'ty-chip-context-banner--ok': probeResult?.status === 'detected',
              'ty-chip-context-banner--warn':
                probeError ||
                probeResult?.status === 'portBusy' ||
                probeResult?.status === 'notFound',
            }"
            role="status"
          >
            <template v-if="probeError">
              <span>{{
                t("chipPicker.probeError", { error: probeError })
              }}</span>
            </template>
            <template v-else-if="probeResult?.status === 'detected'">
              <span>
                {{
                  t("chipPicker.probeConfirmed", {
                    chip:
                      itemById.get(probeResult.chipId ?? "")?.label ??
                      probeResult.chipId,
                  })
                }}
              </span>
            </template>
            <template v-else-if="probeResult?.status === 'portBusy'">
              <span>
                {{
                  probeResult.detail
                    ? t("chipPicker.probePortBusyDetail", {
                        holder: probeResult.detail,
                      })
                    : t("chipPicker.probePortBusy")
                }}
              </span>
            </template>
            <template
              v-else-if="
                probeResult?.status === 'narrowed' &&
                probeCandidateItems.length > 0
              "
            >
              <span class="ty-chip-banner-label">{{
                probeResult.flashHintMib &&
                probeCandidateItems[0]?.value === probeResult.candidates[0]
                  ? t("chipPicker.probeFlashHint", {
                      size: probeResult.flashHintMib,
                      chip: probeCandidateItems[0].label,
                    })
                  : t("chipPicker.probeNarrowed")
              }}</span>
              <div class="ty-chip-pill-row">
                <button
                  v-for="cand in probeCandidateItems"
                  :key="cand.value"
                  type="button"
                  class="ty-chip-pill ty-chip-pill--accent"
                  @click="selectChip(cand.value)"
                >
                  {{ cand.label }}
                </button>
              </div>
            </template>
            <template v-else>
              <span>{{ t("chipPicker.probeNotFound") }}</span>
            </template>
          </div>

          <!-- Contextual Banner: Firmware Inference Suggestion -->
          <div
            v-if="!isFiltering && activeSuggestion"
            class="ty-chip-context-banner"
            :class="
              activeSuggestion.confidence === 'high'
                ? 'ty-chip-context-banner--accent'
                : 'ty-chip-context-banner--subtle'
            "
          >
            <span class="ty-chip-banner-text">
              {{
                activeSuggestion.confidence === "high"
                  ? t("chipPicker.firmwareDetected", {
                      chip: activeSuggestion.label,
                    })
                  : t("chipPicker.filenameHint", {
                      chip: activeSuggestion.label,
                    })
              }}
            </span>
            <button
              type="button"
              class="ty-chip-banner-action"
              @click="selectChip(activeSuggestion.chipId)"
            >
              {{ t("chipPicker.switchAction") }}
            </button>
          </div>

          <!-- Contextual Banner: Passive USB VID Narrowing (only when no probe result) -->
          <div
            v-else-if="
              !isFiltering && !probeResult && activeUsbCandidates.length > 0
            "
            class="ty-chip-context-banner ty-chip-context-banner--subtle"
          >
            <span class="ty-chip-banner-label">{{
              t("chipPicker.usbNarrowed")
            }}</span>
            <div class="ty-chip-pill-row">
              <button
                v-for="cand in activeUsbCandidates"
                :key="cand.value"
                type="button"
                class="ty-chip-pill"
                @click="selectChip(cand.value)"
              >
                {{ cand.label }}
              </button>
            </div>
          </div>

          <!-- Recent-3 Quick-Switch Pills (outside listbox to keep role="option" unique) -->
          <div
            v-if="!isFiltering && recentItems.length > 0"
            class="ty-chip-recent-bar"
          >
            <span class="ty-chip-recent-label">{{
              t("chipPicker.recent")
            }}</span>
            <div class="ty-chip-pill-row">
              <button
                v-for="item in recentItems"
                :key="item.value"
                type="button"
                class="ty-chip-pill"
                :class="{
                  'ty-chip-pill--selected': item.value === modelValue,
                }"
                @click="selectChip(item.value)"
              >
                {{ item.label }}
              </button>
            </div>
          </div>

          <!-- Grouped Scrollable Listbox -->
          <ul
            v-if="flatVisibleItems.length > 0"
            :id="listId"
            ref="listRef"
            role="listbox"
            class="ty-chip-list"
            :aria-label="ariaLabel"
            :aria-labelledby="ariaLabelledby || id"
          >
            <template v-for="group in visibleGroups" :key="group.key">
              <li
                v-if="group.label"
                role="presentation"
                class="ty-chip-group-label"
              >
                {{ group.label }}
              </li>
              <li
                v-else-if="group.authOnly"
                role="presentation"
                class="ty-chip-group-divider"
              />
              <li
                v-for="opt in group.items"
                :key="opt.value"
                :id="`${listId}-${flatIndexByValue.get(opt.value)}`"
                role="option"
                class="ty-chip-option"
                :class="{
                  'ty-chip-option--selected': opt.value === modelValue,
                  'ty-chip-option--active':
                    flatIndexByValue.get(opt.value) === activeIndex,
                }"
                :aria-selected="opt.value === modelValue"
                @mouseenter="activeIndex = flatIndexByValue.get(opt.value) ?? 0"
                @mousedown.prevent="selectChip(opt.value)"
              >
                <span class="ty-chip-row-main">
                  <span class="ty-chip-row-name">{{ opt.label }}</span>
                  <span
                    v-if="opt.matchedHint"
                    class="ty-chip-row-match"
                    aria-hidden="true"
                  >
                    {{ opt.matchedHint }}
                  </span>
                  <span
                    v-else-if="opt.subtitle"
                    class="ty-chip-row-sub"
                    aria-hidden="true"
                  >
                    {{ opt.subtitle }}
                  </span>
                </span>
                <span class="ty-chip-row-spec" aria-hidden="true">{{
                  opt.spec
                }}</span>
              </li>
            </template>
          </ul>

          <!-- Zero-Match Fallback -->
          <div v-else class="ty-chip-empty">
            <p class="ty-chip-empty-text">
              {{ t("chipPicker.noMatches", { query: query.trim() }) }}
            </p>
            <button type="button" class="ty-chip-empty-btn" @click="clearQuery">
              {{ t("chipPicker.browseAll") }}
            </button>
          </div>
        </div>
      </Transition>
    </Teleport>
  </div>
</template>

<style scoped>
.ty-chip-picker-root {
  position: relative;
  display: inline-block;
}

/* ── Trigger button (matches TySelect sizing & styling) ── */
.ty-chip-trigger {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 0.5rem;
  width: 100%;
  height: 2.125rem;
  padding: 0 0.625rem;
  border-radius: var(--ty-control-radius);
  border: 1px solid var(--ty-border-strong);
  background-color: var(--ty-field);
  color: var(--ty-text);
  font-size: 0.8125rem;
  font-weight: 500;
  cursor: pointer;
  text-align: left;
  transition:
    border-color 0.15s ease,
    box-shadow 0.15s ease,
    background-color 0.15s ease;
}

.ty-chip-trigger:focus-visible,
.ty-chip-picker-open .ty-chip-trigger {
  outline: none;
  border-color: var(--ty-primary);
  box-shadow: 0 0 0 3px color-mix(in srgb, var(--ty-primary) 18%, transparent);
}

.ty-chip-picker-disabled .ty-chip-trigger {
  cursor: not-allowed;
  opacity: 0.5;
}

.ty-chip-value {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.ty-chip-arrow {
  flex-shrink: 0;
  color: var(--ty-text-muted);
  transition: transform 0.18s ease;
}

.ty-chip-picker-open .ty-chip-arrow {
  transform: rotate(180deg);
}

/* ── Anchored Popover Panel ── */
.ty-chip-panel {
  position: fixed;
  z-index: 9999;
  display: flex;
  flex-direction: column;
  width: min(23.5rem, calc(100vw - 1rem));
  max-height: 25rem;
  border-radius: 0.75rem;
  border: 1px solid var(--ty-border);
  background-color: var(--ty-surface);
  color: var(--ty-text);
  overflow: hidden;
  box-shadow:
    0 10px 28px rgba(0, 0, 0, 0.16),
    0 2px 6px rgba(0, 0, 0, 0.08);
}

:global(.dark) .ty-chip-panel {
  box-shadow:
    0 12px 32px rgba(0, 0, 0, 0.55),
    0 2px 8px rgba(0, 0, 0, 0.35);
}

/* ── Search + Detect Header ── */
.ty-chip-search-bar {
  display: flex;
  align-items: center;
  gap: 0.375rem;
  padding: 0.5rem;
  border-bottom: 1px solid var(--ty-border);
  background-color: var(--ty-surface);
  flex-shrink: 0;
}

.ty-chip-search-input-wrap {
  position: relative;
  display: flex;
  align-items: center;
  flex: 1;
  min-width: 0;
}

.ty-chip-search-icon {
  position: absolute;
  left: 0.55rem;
  width: 0.75rem;
  height: 0.75rem;
  color: var(--ty-text-muted);
  pointer-events: none;
}

.ty-chip-search-input {
  width: 100%;
  height: 1.875rem;
  padding: 0 1.6rem 0 1.75rem;
  border-radius: 0.45rem;
  border: 1px solid var(--ty-border-strong);
  background-color: var(--ty-field);
  color: var(--ty-text);
  font-size: 0.75rem;
  outline: none;
  transition: border-color 0.15s ease;
}

.ty-chip-search-input:focus {
  border-color: var(--ty-primary);
}

.ty-chip-clear-btn {
  position: absolute;
  right: 0.35rem;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  width: 1.25rem;
  height: 1.25rem;
  border-radius: 0.25rem;
  color: var(--ty-text-muted);
  cursor: pointer;
}

.ty-chip-clear-btn:hover {
  color: var(--ty-text);
  background-color: var(--ty-surface-muted);
}

.ty-chip-detect-btn {
  display: inline-flex;
  align-items: center;
  gap: 0.3rem;
  height: 1.875rem;
  padding: 0 0.55rem;
  border-radius: 0.45rem;
  border: 1px solid var(--ty-border-strong);
  background-color: var(--ty-surface-muted);
  color: var(--ty-text);
  font-size: 0.75rem;
  font-weight: 600;
  white-space: nowrap;
  flex-shrink: 0;
  cursor: pointer;
  transition:
    border-color 0.15s ease,
    color 0.15s ease,
    background-color 0.15s ease;
}

.ty-chip-detect-btn:hover:not(:disabled) {
  border-color: var(--ty-primary);
  color: var(--ty-primary);
}

.ty-chip-detect-btn:disabled {
  opacity: 0.6;
  cursor: wait;
}

/* ── Contextual Banners ── */
.ty-chip-context-banner {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 0.4rem;
  padding: 0.4rem 0.6rem;
  border-bottom: 1px solid var(--ty-border);
  font-size: 0.75rem;
  line-height: 1.35;
  flex-shrink: 0;
}

.ty-chip-context-banner--accent {
  background-color: color-mix(
    in srgb,
    var(--ty-primary) 10%,
    var(--ty-surface)
  );
  color: var(--ty-text);
}

.ty-chip-context-banner--ok {
  background-color: color-mix(
    in srgb,
    var(--ty-success) 10%,
    var(--ty-surface)
  );
  color: var(--ty-success);
}

.ty-chip-context-banner--warn {
  background-color: color-mix(
    in srgb,
    var(--ty-warning) 10%,
    var(--ty-surface)
  );
  color: var(--ty-warning);
}

.ty-chip-context-banner--subtle {
  background-color: var(--ty-surface-muted);
  color: var(--ty-text-muted);
}

.ty-chip-banner-text {
  flex: 1;
  min-width: 0;
}

.ty-chip-banner-label {
  font-weight: 600;
  color: var(--ty-text-muted);
}

.ty-chip-banner-action {
  padding: 0.18rem 0.5rem;
  border-radius: 0.375rem;
  background-color: var(--ty-primary);
  color: #ffffff;
  font-size: 0.7rem;
  font-weight: 600;
  cursor: pointer;
  white-space: nowrap;
}

.ty-chip-banner-action:hover {
  filter: brightness(1.06);
}

/* ── Recent Pills ── */
.ty-chip-recent-bar {
  display: flex;
  align-items: center;
  gap: 0.4rem;
  padding: 0.35rem 0.6rem;
  border-bottom: 1px solid var(--ty-border);
  background-color: color-mix(
    in srgb,
    var(--ty-surface-muted) 55%,
    var(--ty-surface)
  );
  flex-shrink: 0;
}

.ty-chip-recent-label {
  font-size: 0.6875rem;
  font-weight: 600;
  color: var(--ty-text-muted);
  white-space: nowrap;
}

.ty-chip-pill-row {
  display: flex;
  flex-wrap: wrap;
  gap: 0.3rem;
}

.ty-chip-pill {
  padding: 0.125rem 0.45rem;
  border-radius: 9999px;
  border: 1px solid var(--ty-border-strong);
  background-color: var(--ty-surface);
  color: var(--ty-text);
  font-size: 0.7rem;
  font-weight: 500;
  cursor: pointer;
  transition:
    border-color 0.12s ease,
    color 0.12s ease;
}

.ty-chip-pill:hover {
  border-color: var(--ty-primary);
  color: var(--ty-primary);
}

.ty-chip-pill--selected,
.ty-chip-pill--accent {
  border-color: var(--ty-primary);
  background-color: color-mix(
    in srgb,
    var(--ty-primary) 12%,
    var(--ty-surface)
  );
  color: var(--ty-primary);
  font-weight: 600;
}

/* ── Scrollable Listbox ── */
.ty-chip-list {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  margin: 0;
  padding: 0.25rem;
  list-style: none;
}

.ty-chip-group-label {
  padding: 0.4rem 0.55rem 0.2rem;
  font-size: 0.6875rem;
  font-weight: 700;
  letter-spacing: 0.02em;
  color: var(--ty-text-muted);
  user-select: none;
}

.ty-chip-group-divider {
  margin: 0.35rem 0.4rem;
  border-top: 1px solid var(--ty-border);
}

.ty-chip-option {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 0.5rem;
  padding: 0.375rem 0.55rem;
  border-radius: 0.4rem;
  font-size: 0.8125rem;
  cursor: pointer;
  user-select: none;
  transition: background-color 0.1s ease;
}

.ty-chip-option--active {
  background-color: color-mix(
    in srgb,
    var(--ty-primary) 10%,
    var(--ty-surface-muted)
  );
}

.ty-chip-option--selected .ty-chip-row-name {
  color: var(--ty-primary);
  font-weight: 650;
}

.ty-chip-row-main {
  display: flex;
  align-items: baseline;
  gap: 0.4rem;
  min-width: 0;
  overflow: hidden;
}

.ty-chip-row-name {
  font-weight: 600;
  color: var(--ty-text);
  white-space: nowrap;
}

.ty-chip-row-sub {
  font-size: 0.7rem;
  color: var(--ty-text-muted);
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}

.ty-chip-row-match {
  padding: 0.05rem 0.32rem;
  border-radius: 0.25rem;
  background-color: color-mix(in srgb, var(--ty-primary) 14%, transparent);
  color: var(--ty-primary);
  font-size: 0.6875rem;
  font-weight: 600;
  white-space: nowrap;
}

.ty-chip-row-spec {
  flex-shrink: 0;
  font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
  font-size: 0.6875rem;
  font-variant-numeric: tabular-nums;
  color: var(--ty-text-muted);
  white-space: nowrap;
}

/* ── Empty Fallback ── */
.ty-chip-empty {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 0.5rem;
  padding: 1.25rem 0.75rem;
  text-align: center;
}

.ty-chip-empty-text {
  font-size: 0.75rem;
  color: var(--ty-text-muted);
}

.ty-chip-empty-btn {
  padding: 0.3rem 0.65rem;
  border-radius: 0.4rem;
  border: 1px solid var(--ty-border-strong);
  background-color: var(--ty-surface-muted);
  color: var(--ty-text);
  font-size: 0.75rem;
  font-weight: 600;
  cursor: pointer;
}

.ty-chip-empty-btn:hover {
  border-color: var(--ty-primary);
  color: var(--ty-primary);
}

/* ── Transition & Scrollbar ── */
.ty-chip-drop-enter-active {
  transition:
    opacity 0.14s ease,
    transform 0.14s ease;
}

.ty-chip-drop-leave-active {
  transition:
    opacity 0.1s ease,
    transform 0.1s ease;
}

.ty-chip-drop-enter-from,
.ty-chip-drop-leave-to {
  opacity: 0;
  transform: translateY(-4px) scale(0.985);
}

.ty-chip-list::-webkit-scrollbar {
  width: 4px;
}

.ty-chip-list::-webkit-scrollbar-track {
  background: transparent;
}

.ty-chip-list::-webkit-scrollbar-thumb {
  background: var(--ty-border-strong, var(--ty-border));
  border-radius: 9999px;
}
</style>
