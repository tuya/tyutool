<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import type { FlashFailure } from "../types";
import { diagnoseFlash } from "../flash-diagnosis";

const props = defineProps<{ failure: FlashFailure }>();
const { t, te } = useI18n({ useScope: "global" });
const reason = computed(() => diagnoseFlash(props.failure));
const phaseLabel = computed(() => {
  const key = `batchFlashAuth.phase.${props.failure.phase}`;
  return te(key) ? t(key) : "";
});
</script>

<template>
  <div
    class="flash-diagnosis mt-2 border-t border-[var(--ty-border)] pt-2 leading-relaxed text-[var(--ty-text)]"
  >
    <p
      v-if="phaseLabel || failure.segment"
      class="flex flex-wrap gap-x-3 text-[var(--ty-text-muted)]"
    >
      <span v-if="phaseLabel">{{
        t("flash.diagnosis.stage", { phase: phaseLabel })
      }}</span>
      <span v-if="failure.segment">{{
        t("flash.diagnosis.segment", failure.segment)
      }}</span>
    </p>
    <h3 class="mt-1 font-semibold">
      {{ t(`flash.diagnosis.${reason}.title`) }}
    </h3>
    <p class="mt-0.5">{{ t(`flash.diagnosis.${reason}.advice`) }}</p>
    <slot />
    <details v-if="failure.raw" class="mt-1" :open="reason === 'unknown'">
      <summary class="cursor-pointer py-1 font-medium">
        {{ t("flash.diagnosis.original") }}
      </summary>
      <p
        class="result-message select-text whitespace-pre-wrap break-all font-mono"
      >
        {{ failure.raw }}
      </p>
    </details>
  </div>
</template>
