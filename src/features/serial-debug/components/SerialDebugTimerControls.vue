<script setup lang="ts">
import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { validTiming, type Timing } from "../useSendSchedule";
defineProps<{ disabled: boolean }>();
defineEmits<{ start: [timing: Timing] }>();
const { t } = useI18n();
const delay = ref(1000);
const count = ref(0);
const once = computed(() => validTiming({ delay: delay.value, count: null }));
const loop = computed(() =>
  validTiming({ delay: delay.value, count: count.value }),
);
</script>
<template>
  <div class="timer-controls flex flex-wrap items-center gap-2 text-xs">
    <div class="timer-group">
      <label
        >{{ t("serialDebug.tools.interval") }}
        <input
          v-model.number="delay"
          type="number"
          min="100"
          max="3600000"
          step="1"
          :aria-invalid="!once"
        />
        ms</label
      >
      <button
        type="button"
        :disabled="disabled || !once"
        @click="$emit('start', { delay, count: null })"
      >
        {{ t("serialDebug.tools.once") }}
      </button>
    </div>
    <div class="timer-group">
      <label
        >{{ t("serialDebug.tools.count") }}
        <input
          v-model.number="count"
          type="number"
          min="0"
          step="1"
          :aria-invalid="once && !loop"
      /></label>
      <button
        type="button"
        :disabled="disabled || !loop"
        @click="$emit('start', { delay, count })"
      >
        {{ t("serialDebug.tools.repeat") }}
      </button>
    </div>
    <span v-if="!loop" role="alert" class="text-[var(--ty-danger)]">{{
      t(once ? "serialDebug.tools.badCount" : "serialDebug.tools.badDelay")
    }}</span>
  </div>
</template>
<style scoped>
.timer-group {
  display: flex;
  align-items: center;
  gap: 8px;
}
.timer-group + .timer-group {
  border-left: 1px solid var(--ty-border);
  padding-left: 14px;
  margin-left: 6px;
}

.timer-controls label {
  color: var(--ty-text-muted);
  display: flex;
  align-items: center;
  gap: 6px;
}
.timer-controls input,
.timer-controls button {
  background: var(--ty-field);
  border: 1px solid var(--ty-border);
  border-radius: 6px;
  padding: 4px 8px;
  height: 29px;
}
.timer-controls input {
  color: var(--ty-text);
  width: 5.75rem;
  font-variant-numeric: tabular-nums;
}
.timer-controls input[min="0"] {
  width: 4rem;
}
.timer-controls button {
  background: var(--ty-surface-muted);
  padding-inline: 10px;
}
.timer-controls button:disabled {
  opacity: 0.5;
}
.timer-controls button:enabled:hover {
  cursor: pointer;
  border-color: var(--ty-primary);
}
</style>
