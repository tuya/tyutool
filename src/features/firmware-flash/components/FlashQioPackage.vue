<script setup lang="ts">
import { computed, watch, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useCopyFeedback } from "@/composables/useCopyFeedback";
import { isTauriRuntime } from "@/runtime";
import { wsTransport } from "@/transport/ws-transport";
import { useFirmwareFlashContext } from "../context";
import type { QioPartition } from "../flash-ipc-types";
import { formatBigIntAddrHex } from "../hex";

const ctx = useFirmwareFlashContext();
const { t } = useI18n();
const emit = defineEmits<{ ready: [ready: boolean] }>();
const { copy, message, reset } = useCopyFeedback();
const path = computed(() => ctx.flashSegments[0]?.firmwarePath ?? "");
const rows = ref<QioPartition[]>([]);
const status = ref<"empty" | "loading" | "invalid" | "ready">("empty");
watch(
  [
    path,
    () => ctx.flashSegments[0]?.firmwareFile,
    () => ctx.flashBackend,
    () => ctx.fileSelection,
  ],
  async ([filename, file, backend], _, onCleanup) => {
    let stale = false;
    onCleanup(() => {
      stale = true;
    });
    reset();
    emit("ready", false);
    rows.value = [];
    if (!filename) {
      status.value = "empty";
      return;
    }
    status.value = "loading";
    const swd = backend === "swd";
    try {
      let partitions: QioPartition[];
      if (isTauriRuntime()) {
        const { invoke } = await import("@tauri-apps/api/core");
        partitions = await invoke<QioPartition[]>("preview_qio_cmd", {
          path: filename,
          swd,
        });
      } else if (file) {
        partitions = await wsTransport.previewQio(file, swd);
      } else {
        status.value = "invalid";
        return;
      }
      if (stale) return;
      rows.value = partitions;
      status.value = "ready";
      emit("ready", true);
    } catch {
      if (!stale) status.value = "invalid";
    }
  },
  { immediate: true },
);
</script>

<template>
  <section
    class="ops-range-block min-w-0 rounded-xl p-3"
    aria-labelledby="qio-title"
  >
    <h3 id="qio-title" class="ty-block-label mb-2.5">
      {{ t("flash.qio.title") }}
    </h3>
    <p class="ops-field-label mb-1">{{ t("flash.qio.file") }}</p>
    <div class="flex items-center gap-2">
      <button
        type="button"
        class="ops-text-input min-w-0 flex-1 truncate bg-[var(--ty-surface-muted)] px-2 py-2 text-left text-xs"
        :title="path"
        :aria-label="[t('flash.qio.file'), path, t('common.copy')].join(' ')"
        :disabled="!path"
        @click="copy(path)"
      >
        {{ path.split(/[\\/]/).pop() || t("flash.noFile") }}
      </button>
      <button
        type="button"
        class="ops-browse-btn h-[2.125rem] shrink-0 rounded-lg px-3.5 text-sm font-semibold"
        :disabled="ctx.busy"
        @click="ctx.onPickFile(0)"
      >
        {{ t("flash.browse") }}
      </button>
    </div>
    <p v-if="message" role="status" class="mt-1 text-xs">{{ message }}</p>
    <p v-if="status === 'loading'" role="status" class="mt-2 text-xs">
      {{ t("flash.qio.loading") }}
    </p>
    <p
      v-else-if="status === 'invalid'"
      role="alert"
      class="mt-2 text-xs text-[var(--ty-danger)]"
    >
      {{ t("flash.qio.invalid") }}
    </p>
    <div v-else-if="status === 'ready'" class="mt-3 overflow-x-auto">
      <table class="w-full text-left text-xs">
        <thead class="text-[var(--ty-text-muted)]">
          <tr>
            <th class="pb-1 font-medium">{{ t("flash.qio.partition") }}</th>
            <th class="px-2 pb-1 font-medium">{{ t("flash.qio.address") }}</th>
            <th class="pb-1 text-right font-medium">
              {{ t("flash.qio.size") }}
            </th>
          </tr>
        </thead>
        <tbody>
          <tr
            v-for="row in rows"
            :key="row.address"
            class="border-t border-[var(--ty-border)]"
          >
            <td class="break-all py-2">
              {{ row.erase_only ? t("flash.qio.repair") : row.name }}
            </td>
            <td class="whitespace-nowrap px-2 font-mono">
              {{ formatBigIntAddrHex(BigInt(row.address)) }}
            </td>
            <td class="whitespace-nowrap text-right tabular-nums">
              {{ row.bytes / 1024 }} KiB
            </td>
          </tr>
        </tbody>
      </table>
      <p class="mt-1 text-xs text-[var(--ty-text-muted)]">
        {{ t("flash.qio.note") }}
      </p>
    </div>
  </section>
</template>
