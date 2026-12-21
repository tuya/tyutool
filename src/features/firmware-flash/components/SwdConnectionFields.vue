<script setup lang="ts">
import { computed } from "vue";
import { useI18n } from "vue-i18n";
import { useFirmwareFlashContext } from "../context";
import TySelect from "@/components/TySelect.vue";
import { SWD_FREQUENCIES } from "../constants";
const ctx = useFirmwareFlashContext();
const { t } = useI18n();
const probes = computed(() => [
  { value: "auto", label: t("flash.swdAuto") },
  ...ctx.swdProbes.map((p) => ({ value: p.id, label: p.label })),
]);
const frequency = computed({
  get: () => String(ctx.swdFrequency),
  set: (value: string) => {
    ctx.swdFrequency = Number(value);
  },
});
const frequencies = SWD_FREQUENCIES.map((value) => ({
  value: String(value),
  label: value < 1_000_000 ? `${value / 1000} kHz` : `${value / 1_000_000} MHz`,
}));
</script>

<template>
  <div class="flex w-full flex-wrap items-center gap-3">
    <label for="swd-probe" class="conn-field-label text-xs font-semibold">{{
      t("flash.swdProbe")
    }}</label>
    <TySelect
      id="swd-probe"
      v-model="ctx.swdProbeId"
      :options="probes"
      :disabled="ctx.busy || ctx.swdRefreshing"
      class="min-w-0 w-[20rem] max-w-full"
    />
    <button
      type="button"
      class="btn btn-sm btn-ghost"
      :disabled="ctx.busy || ctx.swdRefreshing"
      @click="ctx.refreshSwdProbes"
    >
      {{ ctx.swdRefreshing ? t("common.loading") : t("flash.swdRefresh") }}
    </button>
    <label for="swd-frequency" class="conn-field-label text-xs font-semibold">{{
      t("flash.swdFrequency")
    }}</label>
    <TySelect
      id="swd-frequency"
      v-model="frequency"
      :options="frequencies"
      :disabled="ctx.busy"
      class="w-28"
    />
    <details class="w-full text-xs">
      <summary class="cursor-pointer font-semibold">
        {{ t("flash.swdTools") }}
      </summary>
      <div class="mt-2 grid gap-2">
        <label for="swd-python">{{ t("flash.swdPython") }}</label>
        <input
          id="swd-python"
          v-model.trim="ctx.swdPython"
          :disabled="ctx.busy || ctx.swdRefreshing"
          :placeholder="t('flash.swdPythonHint')"
          class="input input-sm w-full"
        />
        <label for="swd-pack">{{ t("flash.swdPack") }}</label>
        <input
          id="swd-pack"
          v-model.trim="ctx.swdPack"
          :disabled="ctx.busy"
          :placeholder="t('flash.swdPackHint')"
          class="input input-sm w-full"
        />
      </div>
    </details>
    <p class="w-full text-xs text-[var(--ty-text-muted)]">
      {{ t("flash.swdHint") }}
    </p>
    <p v-if="ctx.swdRefreshing" role="status" class="w-full text-xs">
      {{ t("common.loading") }}
    </p>
    <p v-if="ctx.swdError" role="alert" class="w-full text-xs text-error">
      {{ ctx.swdError }}
    </p>
    <p
      v-else-if="!ctx.swdRefreshing && ctx.swdProbes.length === 0"
      role="status"
      class="w-full text-xs text-[var(--ty-text-muted)]"
    >
      {{ t("flash.swdNoProbes") }}
    </p>
  </div>
</template>
