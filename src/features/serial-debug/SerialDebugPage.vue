<script setup lang="ts">
defineOptions({ name: "SerialDebugPage" });
import { useProjectsStore } from "@/stores/projects";
import { useSerialDebugStore } from "@/stores/serial-debug";
import { useSerialAutoSave } from "./useSerialAutoSave";
import SerialDebugConnectionBar from "./components/SerialDebugConnectionBar.vue";
import SerialDebugLogView from "./components/SerialDebugLogView.vue";
import SerialDebugSendBar from "./components/SerialDebugSendBar.vue";
import SerialDebugRxSelectionHexPopup from "./components/SerialDebugRxSelectionHexPopup.vue";

import { ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import SerialDebugAux from "./components/SerialDebugAux.vue";
import SerialDebugQuickCommands from "./components/SerialDebugQuickCommands.vue";
import { useSendSchedule } from "./useSendSchedule";
const schedule = useSendSchedule();
const sendBar = ref<InstanceType<typeof SerialDebugSendBar>>();
const { t } = useI18n();
const s = useSerialDebugStore();
const projects = useProjectsStore();
const quick = ref(false);
const secondary = ref<InstanceType<typeof SerialDebugAux>>();
const aux = ref(false);
const auxPort = ref("");
const auxMounted = ref(false);
const rx = ref(0),
  tx = ref(0);
watch(
  () => s.open,
  (open, _, cleanup) => {
    rx.value = tx.value = 0;
    if (!open) return;
    let lastRx = s.rxBytes,
      lastTx = s.txBytes,
      lastTime = performance.now();
    const timer = setInterval(() => {
      const now = performance.now();
      const elapsed = Math.max(now - lastTime, 1);
      rx.value = Math.max(
        0,
        Math.round(((s.rxBytes - lastRx) * 1000) / elapsed),
      );
      tx.value = Math.max(
        0,
        Math.round(((s.txBytes - lastTx) * 1000) / elapsed),
      );
      lastRx = s.rxBytes;
      lastTx = s.txBytes;
      lastTime = now;
    }, 1000);
    cleanup(() => clearInterval(timer));
  },
  { immediate: true },
);

useSerialAutoSave(s);
</script>

<template>
  <div class="flex min-h-0 min-w-0 w-full flex-1 flex-col gap-1.5">
    <SerialDebugConnectionBar />
    <SerialDebugLogView
      :hexView="s.hexView"
      :hexBytesPerRow="s.hexBytesPerRow"
      :ansiEnabled="s.ansiEnabled"
      exportTitle="serial-debug-main"
      @clear="s.clear()"
    />
    <!-- Keep the log viewer alive, but discard local drafts and history snapshots
         when the active profile changes, including while this page is cached. -->
    <SerialDebugAux
      :key="`aux:${projects.library.active ?? ''}`"
      ref="secondary"
      v-if="auxMounted"
      v-show="aux"
      @status="auxPort = $event"
    />
    <div
      :key="`send:${projects.library.active ?? ''}`"
      class="min-w-0 rounded-xl border border-[var(--ty-border)] bg-[var(--ty-surface)]"
    >
      <SerialDebugQuickCommands
        v-show="quick"
        :schedule="schedule"
        @fill="sendBar?.selectHistory($event)"
        :aux="secondary"
        @collapse="quick = false"
      />
      <SerialDebugSendBar ref="sendBar" :schedule="schedule">
        <div
          class="flex w-full flex-wrap items-center gap-x-3 gap-y-1 border-t border-[var(--ty-border)] pt-1 text-xs text-[var(--ty-text-muted)]"
        >
          <span class="font-mono tabular-nums"
            >RX {{ s.rxBytes }} B · {{ rx }} B/s</span
          >
          <span class="font-mono tabular-nums"
            >TX {{ s.txBytes }} B · {{ tx }} B/s</span
          >
          <button
            v-if="!quick"
            class="ml-auto px-1 py-1 hover:underline"
            :aria-expanded="quick"
            @click="quick = !quick"
          >
            {{ t("serialDebug.quick.title") }}
          </button>
          <button
            class="hover:underline"
            :class="{ 'ml-auto': quick }"
            :aria-pressed="s.hexView"
            @click="s.hexView = !s.hexView"
          >
            RX/TX · {{ s.hexView ? "Hex" : "ASCII" }}
          </button>
          <label class="flex items-center gap-1"
            ><input type="checkbox" v-model="s.autoReconnect" />{{
              t(
                s.retryPort
                  ? "serialDebug.tools.retrying"
                  : "serialDebug.tools.reconnect",
              )
            }}</label
          >
          <button
            class="px-1 py-1 hover:underline"
            :aria-expanded="aux"
            @click="
              auxMounted = true;
              aux = !aux;
            "
          >
            {{ t("serialDebug.tools.aux") }} {{ auxPort }}
          </button>
        </div>
      </SerialDebugSendBar>
    </div>
    <SerialDebugRxSelectionHexPopup />
  </div>
</template>
