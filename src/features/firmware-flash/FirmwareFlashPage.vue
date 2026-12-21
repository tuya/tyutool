<script setup lang="ts">
import TyPageHeader from "@/components/TyPageHeader.vue";
import { useI18n } from "vue-i18n";
import { provideFirmwareFlash } from "./context";
import { isTauriRuntime } from "@/runtime";
import FirmwareFlashAside from "./components/FirmwareFlashAside.vue";
import FirmwareFlashConnection from "./components/FirmwareFlashConnection.vue";
import FirmwareFlashOperations from "./components/FirmwareFlashOperations.vue";
import { nextTick, ref } from "vue";
import type { OpKind } from "./types";

const { t } = useI18n();
const ctx = provideFirmwareFlash();
const workspace = ref<HTMLElement>();
const expanded = ref(false);
const percent = ref(25);
const resizing = ref(false);
function resize(value: number) {
  percent.value = Math.min(55, Math.max(25, value));
}
function move(event: PointerEvent) {
  if (!resizing.value || !workspace.value) return;
  const rect = workspace.value.getBoundingClientRect();
  resize(((rect.right - event.clientX) * 100) / rect.width);
}

const operationsRef = ref<InstanceType<typeof FirmwareFlashOperations> | null>(
  null,
);
async function showConfiguration(op: OpKind): Promise<void> {
  expanded.value = false;
  ctx.activeTab = op;
  await nextTick();
  operationsRef.value?.focusConfiguration();
}

async function resetWindowSize(): Promise<void> {
  if (!isTauriRuntime()) return;
  try {
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("reset_main_window_layout");
  } catch (_e) {
    /* silently ignore — window API may not be permitted */
  }
}
</script>

<template>
  <div class="flex min-h-0 min-w-0 w-full flex-1 flex-col gap-1.5">
    <TyPageHeader :title="t('flash.pageTitle')">
      {{ t("flash.introLead") }}{{ t("flash.introRest") }}
      <template v-if="isTauriRuntime()" #actions>
        <button
          type="button"
          class="page-header-btn rounded-md px-2.5 py-1.5 text-xs"
          :aria-label="t('app.resetWindowSize')"
          @click="resetWindowSize"
        >
          {{ t("app.resetWindowSize") }}
        </button>
      </template>
    </TyPageHeader>

    <FirmwareFlashConnection />

    <div
      ref="workspace"
      class="flash-workspace grid min-h-0 flex-1 grid-cols-1"
      :class="{ expanded }"
      :style="{ '--log-width': percent + '%' }"
    >
      <FirmwareFlashOperations v-show="!expanded" ref="operationsRef" />
      <div
        v-if="!expanded"
        tabindex="0"
        role="separator"
        aria-orientation="vertical"
        :aria-label="t('flash.resizeLog')"
        :aria-valuenow="Math.round(percent)"
        :aria-valuemin="25"
        :aria-valuemax="55"
        class="splitter hidden touch-none cursor-col-resize lg:block"
        @keydown.left.prevent="resize(percent + 2)"
        @keydown.right.prevent="resize(percent - 2)"
        @keydown.home.prevent="resize(25)"
        @keydown.end.prevent="resize(55)"
        @pointerdown="
          ($event.currentTarget as HTMLElement).setPointerCapture(
            $event.pointerId,
          );
          resizing = true;
        "
        @pointermove="move"
        @lostpointercapture="resizing = false"
        @dblclick="percent = 25"
      />

      <FirmwareFlashAside
        :expanded="expanded"
        @expand="expanded = !expanded"
        @configure="showConfiguration"
      />
    </div>
  </div>
</template>

<style scoped>
@media (min-width: 1024px) {
  .flash-workspace:not(.expanded) {
    grid-template-columns: minmax(0, 1fr) 6px clamp(
        15rem,
        var(--log-width),
        calc(100% - 25rem)
      );
  }
}
.splitter {
  display: none;
}
@media (min-width: 1024px) {
  .splitter {
    position: relative;
    margin-inline: -2px;
    display: grid;
    place-items: center;
  }
}
.splitter::after {
  content: "";
  width: 3px;
  height: 44px;
  border-radius: 4px;
  background: var(--ty-border-strong);
}
.splitter:hover::after,
.splitter:focus-visible::after {
  background: var(--ty-primary);
}
</style>
