<script setup lang="ts">
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useFirmwareFlashContext } from "../context";
import { recordRecentChip } from "../chip-picker";
import { formatBytes, type PlannedSegment } from "../flash-plan";
import { formatBigIntAddrHex, parseHexAddr } from "../hex";

const { t } = useI18n();
const ctx = useFirmwareFlashContext();
const plan = computed(() => ctx.flashPlan);
const expanded = ref(true);
const hover = ref<number | null>(null);
const colors = [
  "#406dd3",
  "#118579",
  "#8250ba",
  "#be661e",
  "#b04572",
  "#337da6",
  "#5c8235",
  "#6156bc",
  "#a15337",
  "#3d6977",
];
const percent = (n: number) => (100 * n) / plan.value.capacity + "%";
const bounds = (start: number, end: number) => ({
  left: percent(start),
  width: percent(Math.min(end, plan.value.capacity) - start),
});
const hex = (n: number) => formatBigIntAddrHex(BigInt(n));
const label = (r: PlannedSegment) =>
  `#${r.index + 1}  ${r.name}   ·   ${hex(r.start)} – ${hex(r.end)}   ·   ${formatBytes(r.end - r.start)}`;
const status = computed(() =>
  plan.value.errors.length
    ? "error"
    : plan.value.warnings.length
      ? "warning"
      : plan.value.complete
        ? "valid"
        : "pending",
);
function locate(r: PlannedSegment) {
  const id = ctx.flashSegments[r.index].id;
  for (const prefix of ["flash-", "flash-m-"]) {
    const el = document.getElementById(
      prefix + id + "-start",
    ) as HTMLInputElement | null;
    if (el?.getClientRects().length) {
      el.focus();
      el.select();
      break;
    }
  }
}
const suggestedChip = computed(() => {
  const detected = plan.value?.detectedChip;
  if (!detected || detected.chipId === ctx.selectedChipId) return null;
  return {
    chipId: detected.chipId,
    confidence: detected.confidence,
    label: t(`flash.chips.${detected.chipId}`),
  };
});
function switchToSuggestedChip() {
  if (!suggestedChip.value || ctx.busy) return;
  recordRecentChip(suggestedChip.value.chipId);
  ctx.selectChip(suggestedChip.value.chipId);
}
function fit(r: PlannedSegment) {
  const seg = ctx.flashSegments[r.index];
  seg.endAddr = formatBigIntAddrHex(
    parseHexAddr(seg.startAddr)! + BigInt(r.end - r.start),
  );
}
</script>

<template>
  <section
    v-if="plan?.capacity && ctx.flashSegments.some((s) => s.firmwarePath)"
    class="flash-map"
    :aria-label="t('flash.plan.title')"
  >
    <div class="map-heading">
      <button
        type="button"
        class="map-toggle"
        :aria-expanded="expanded"
        @click="expanded = !expanded"
        :title="t(expanded ? 'flash.plan.collapse' : 'flash.plan.expand')"
      >
        <FontAwesomeIcon
          :icon="['fas', 'chevron-down']"
          class="size-3"
          :class="{ '-rotate-90': !expanded }"
        />
        {{ t("flash.plan.title") }}
      </button>
      <span :class="['verdict', status]" role="status">
        <span aria-hidden="true">{{
          status === "valid" ? "✓" : status === "pending" ? "…" : "!"
        }}</span>
        {{ t(`flash.plan.${status}`) }}
      </span>
      <span class="usage"
        >{{
          t("flash.plan.used", {
            used: formatBytes(plan.used),
            total: formatBytes(plan.capacity),
          })
        }}
        <b>{{ ((plan.used / plan.capacity) * 100).toFixed(1) }}%</b></span
      >
    </div>
    <div v-if="expanded" class="map-body">
      <div class="track" :title="t('flash.plan.gap')">
        <div
          v-if="plan.reserved < plan.capacity"
          class="reserve"
          :style="bounds(plan.reserved, plan.capacity)"
          :title="t('flash.plan.protected')"
        />
        <button
          v-for="r in plan.ranges"
          :key="r.index"
          type="button"
          class="region"
          :class="{ highlight: hover === r.index }"
          :style="{
            ...bounds(r.start, r.end),
            backgroundColor: colors[r.index],
          }"
          :aria-label="label(r)"
          :title="label(r)"
          @click="locate(r)"
          @mouseenter="hover = r.index"
          @mouseleave="hover = null"
          @focus="hover = r.index"
          @blur="hover = null"
        >
          <span v-if="(r.end - r.start) / plan.capacity > 0.055">{{
            r.index + 1
          }}</span>
        </button>
        <div
          v-for="(r, i) in plan.conflicts"
          :key="'c' + i"
          class="conflict"
          :style="bounds(r.start, r.end)"
        />
      </div>
      <div class="scale" aria-hidden="true">
        <span v-for="i in [0, 1, 2, 3, 4]" :key="i">{{
          hex((plan.capacity * i) / 4)
        }}</span>
      </div>
      <div class="legend">
        <button
          v-for="r in plan.ranges"
          :key="r.index"
          type="button"
          :title="label(r)"
          :aria-label="
            t('flash.plan.focus', { n: r.index + 1 }) + ' ' + label(r)
          "
          @click="locate(r)"
          @mouseenter="hover = r.index"
          @mouseleave="hover = null"
          @focus="hover = r.index"
          @blur="hover = null"
        >
          <i :style="{ backgroundColor: colors[r.index] }" /><strong>{{
            r.index + 1
          }}</strong
          ><span class="truncate">{{ r.name }}</span
          ><span class="muted">{{ formatBytes(r.end - r.start) }}</span>
        </button>
        <span v-if="plan.reserved < plan.capacity" class="muted"
          ><i class="reserve" />{{ t("flash.plan.protected") }}</span
        >
      </div>
      <details v-if="plan.ranges.length">
        <summary>{{ t("flash.plan.detail") }}</summary>
        <div v-for="r in plan.ranges" :key="r.index" class="detail">
          <strong>{{ label(r) }}</strong>
          <button
            type="button"
            v-if="
              parseHexAddr(ctx.flashSegments[r.index].endAddr) !==
              parseHexAddr(ctx.flashSegments[r.index].startAddr)! +
                BigInt(r.end - r.start)
            "
            :disabled="ctx.busy"
            @click="fit(r)"
          >
            {{ t("flash.plan.fit") }}
          </button>
          <code>SHA-256 &nbsp;{{ r.sha256 }}</code>
        </div>
      </details>
      <p v-if="plan.packaged" class="muted">{{ t("flash.plan.packaged") }}</p>
    </div>
    <p
      v-for="(msg, i) in plan.errors"
      :key="'err' + i"
      class="issue error"
      role="alert"
    >
      {{ msg }}
    </p>
    <p
      v-for="(msg, i) in plan.warnings"
      :key="'warn' + i"
      class="issue warning"
    >
      {{ msg }}
    </p>
    <div
      v-if="suggestedChip"
      class="issue chip-suggestion"
      :class="suggestedChip.confidence === 'high' ? 'warning' : 'hint'"
    >
      <span>
        {{
          suggestedChip.confidence === "high"
            ? t("chipPicker.firmwareDetected", { chip: suggestedChip.label })
            : t("flash.plan.filenameHint", { chip: suggestedChip.label })
        }}
      </span>
      <button
        type="button"
        class="chip-switch-btn"
        :disabled="ctx.busy"
        @click="switchToSuggestedChip"
      >
        {{ t("flash.plan.switchChip", { chip: suggestedChip.label }) }}
      </button>
    </div>
  </section>
</template>
<style scoped>
.flash-map {
  margin-top: 12px;
  border: 1px solid var(--ty-border);
  border-radius: 12px;
  padding: 10px 13px;
  font-size: 12px;
  color: var(--ty-text);
  background: var(--ty-surface);
  font-variant-numeric: tabular-nums;
  container-type: inline-size;
}
.map-heading,
.map-toggle,
.legend,
.legend button,
.legend > span,
.verdict {
  display: flex;
  align-items: center;
  gap: 7px;
}
.map-heading,
.legend {
  flex-wrap: wrap;
}
.map-toggle {
  white-space: nowrap;
  flex-shrink: 0;
  font-weight: 650;
  font-size: 13px;
  min-height: 23px;
}
button,
summary {
  cursor: pointer;
}
.verdict {
  border-radius: 6px;
  font-weight: 600;
  gap: 4px;
  background: color-mix(in srgb, currentColor 9%, transparent);
  padding: 2px 7px;
}
.valid {
  color: var(--ty-success);
}
.error {
  color: var(--ty-danger);
}
.warning {
  color: var(--ty-warning);
}
.muted,
.usage,
.scale,
summary,
.pending {
  color: var(--ty-text-muted);
}
.usage {
  margin-left: auto;
}
.usage b {
  color: var(--ty-text);
  margin-left: 6px;
}
.track {
  margin: 10px 0 4px;
  position: relative;
  height: 21px;
  border-radius: 5px;
  overflow: hidden;
  background:
    repeating-linear-gradient(
      125deg,
      transparent 0 5px,
      var(--ty-border) 5px 6px
    ),
    var(--ty-surface-muted);
  box-shadow: inset 0 0 0 1px var(--ty-border);
}
.track > * {
  position: absolute;
  top: 0;
  bottom: 0;
  min-width: 2px;
}
.region {
  color: white;
  font-size: 11px;
  font-weight: 700;
  border-right: 1px solid var(--ty-surface);
}
.region.highlight {
  box-shadow: inset 0 0 0 2px var(--ty-text);
}
.reserve {
  background: repeating-linear-gradient(125deg, #c18223 0 3px, #f4d698 3px 6px);
}
.conflict {
  background: repeating-linear-gradient(125deg, #b82e39 0 4px, #ff8e8e 4px 7px);
  pointer-events: none;
  min-width: 4px;
}
.scale {
  display: flex;
  justify-content: space-between;
  font:
    11px/1.5 ui-monospace,
    monospace;
}
.legend {
  gap: 3px 16px;
  margin-top: 6px;
}
.legend button,
.legend > span {
  gap: 5px;
  min-height: 24px;
  max-width: 100%;
}
.legend button:hover,
summary:hover,
.detail button {
  color: var(--ty-accent);
  text-decoration: underline;
}
.legend i {
  width: 10px;
  height: 10px;
  flex: none;
  border-radius: 3px;
}
.legend button .truncate {
  max-width: 170px;
}
.legend .muted {
  white-space: nowrap;
}
summary {
  margin-top: 5px;
  width: fit-content;
}
.detail {
  padding: 6px 0;
  overflow-wrap: anywhere;
}
.detail code {
  display: block;
  user-select: text;
  color: var(--ty-text-muted);
}
.detail button {
  margin-left: 8px;
}
.issue {
  margin-top: 7px;
  padding: 6px 9px;
  border-radius: 6px;
  background: color-mix(in srgb, currentColor 7%, transparent);
  line-height: 1.5;
}
.chip-suggestion {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
}
.chip-suggestion.hint {
  color: var(--ty-text-muted);
  background: var(--ty-surface-muted);
}
.chip-switch-btn {
  padding: 2px 9px;
  border-radius: 6px;
  border: 1px solid color-mix(in srgb, var(--ty-primary) 45%, transparent);
  background: color-mix(in srgb, var(--ty-primary) 12%, var(--ty-surface));
  color: var(--ty-primary);
  font-size: 11px;
  font-weight: 650;
  white-space: nowrap;
}
.chip-switch-btn:hover:not(:disabled) {
  background: var(--ty-primary);
  color: #ffffff;
}
.chip-switch-btn:disabled {
  opacity: 0.5;
  cursor: not-allowed;
}
@container (max-width:460px) {
  .scale span:nth-child(even) {
    display: none;
  }
  .usage {
    margin-left: 0;
    width: 100%;
  }
}
</style>
