<script setup lang="ts">
import { useSerialDevicesStore } from "@/stores/serial-devices";
import { useProjectsStore } from "@/stores/projects";

import { computed, watch } from "vue";
import { useI18n } from "vue-i18n";
import { useFirmwareFlashContext } from "../context";
import { chipDescriptor } from "../chip-manifests";
import { usbChipCandidates } from "../chip-picker";
import FirmwareFlashDeviceInfo from "./FirmwareFlashDeviceInfo.vue";
import TyChipPicker from "@/components/TyChipPicker.vue";
import TySelect, { type TySelectOption } from "@/components/TySelect.vue";
import TyConnectionBar from "@/components/TyConnectionBar.vue";
import TyBaudRateInput from "@/components/TyBaudRateInput.vue";
import SwdConnectionFields from "./SwdConnectionFields.vue";

const { t } = useI18n();
const ctx = useFirmwareFlashContext();
const projects = useProjectsStore();
const devices = useSerialDevicesStore();
const mismatch = computed(
  () =>
    ctx.selectedSerialPort !== "auto" &&
    devices.mismatch("flash", ctx.selectedSerialPort),
);

/** True when the authorize tab is active — baud rate then controls auth baud. */
const isAuthTab = computed(() => ctx.activeTab === "authorize");
const isGd32 = computed(
  () => ctx.selectedChipId === "gd32h77x" && !isAuthTab.value,
);
const isDfu = computed(() => isGd32.value && ctx.flashBackend === "dfu");
const isSwd = computed(() => isGd32.value && ctx.flashBackend === "swd");
const backendOptions = computed(() => [
  { value: "dfu", label: t("flash.backendDfu") },
  { value: "swd", label: t("flash.backendSwd") },
]);
watch(
  isSwd,
  (enabled) => {
    if (enabled) void ctx.refreshSwdProbes();
  },
  { immediate: true },
);
watch(
  isDfu,
  (enabled) => {
    if (enabled) ctx.selectedSerialPort = "auto";
  },
  { immediate: true },
);

const authBaudSelectVal = computed({
  get: () => String(ctx.selectedAuthBaudRate),
  set(val: string) {
    ctx.selectedAuthBaudRate = Number(val);
  },
});

const serialPortOptions = computed<TySelectOption[]>(() => {
  if (isDfu.value) return [{ value: "auto", label: t("flash.dfuAuto") }];
  const realPorts: TySelectOption[] = ctx.SERIAL_PORT_OPTIONS.map((p) => ({
    value: p.value,
    label: p.label,
    ...(p.optionTooltip ? { optionTooltip: p.optionTooltip } : {}),
  }));
  if (ctx.isPortFreeChipId(ctx.selectedChipId) && !isAuthTab.value) {
    return [{ value: "auto", label: "USB Mass Storage (Auto)" }, ...realPorts];
  }
  if (
    ctx.projectMode &&
    ctx.selectedSerialPort &&
    !realPorts.some((p) => p.value === ctx.selectedSerialPort)
  ) {
    realPorts.unshift({
      value: ctx.selectedSerialPort,
      label:
        ctx.selectedSerialPort + " — " + t("serialDebug.conn.portUnavailable"),
      disabled: true,
    });
  }
  if (realPorts.length === 0) {
    return [
      { value: "", label: t("flash.noPortsPlaceholder"), disabled: true },
    ];
  }
  return realPorts;
});

const standardBaudOptions = computed<TySelectOption[]>(() =>
  (ctx.BAUD_RATE_OPTIONS as readonly number[]).map((b) => ({
    value: String(b),
    label: String(b),
  })),
);

const suggestedChip = computed(() => {
  const detected = ctx.flashPlan?.detectedChip;
  if (!detected || detected.chipId === ctx.selectedChipId) return null;
  return { chipId: detected.chipId, confidence: detected.confidence };
});

const serialPortValue = computed({
  get: () => {
    if (ctx.isPortFreeChipId(ctx.selectedChipId)) {
      if (isAuthTab.value) {
        return ctx.selectedSerialPort === "auto" ? "" : ctx.selectedSerialPort;
      }
      return ctx.selectedSerialPort || "auto";
    }
    return ctx.selectedSerialPort;
  },
  set: (val: string) => {
    projects.selectPort("flash", val);
  },
});

const usbCandidates = computed(() =>
  usbChipCandidates(devices.rows, serialPortValue.value),
);

const canQueryJieli = computed(
  () =>
    !isAuthTab.value && chipDescriptor(ctx.selectedChipId)?.family === "jieli",
);
const queryUnavailable = computed(
  () =>
    ctx.busy ||
    projects.switching ||
    mismatch.value ||
    (serialPortValue.value !== "auto" &&
      !ctx.SERIAL_PORT_OPTIONS.some((p) => p.value === serialPortValue.value)),
);

const chipValue = computed({
  get: () => ctx.selectedChipId,
  set: (val: string) => {
    ctx.selectChip(val);
  },
});
</script>

<template>
  <TyConnectionBar :aria-label="t('flash.connectionAria')">
    <template #icon>
      <FirmwareFlashDeviceInfo
        v-if="canQueryJieli"
        :key="
          [
            projects.current?.id,
            ctx.selectedChipId,
            serialPortValue,
            ctx.selectedBaudRate,
          ].join('|')
        "
        :port="serialPortValue"
        :baud="ctx.selectedBaudRate"
        :disabled="queryUnavailable"
      />
      <div
        v-else
        class="conn-icon-wrap flex size-10 shrink-0 items-center justify-center rounded-xl"
        aria-hidden="true"
      >
        <FontAwesomeIcon :icon="['fas', 'plug']" class="size-[1.1rem]" />
      </div>
    </template>
    <template #status>
      <p class="conn-section-label">
        {{
          isSwd
            ? t("flash.backendSwd")
            : isDfu
              ? t("flash.dfuSection")
              : t("flash.serialSection")
        }}
      </p>
      <div class="mt-0.5 flex items-center gap-2">
        <span
          class="conn-status-dot inline-block size-2 shrink-0 rounded-full"
          :class="ctx.connected ? 'conn-status-on' : 'conn-status-off'"
          aria-hidden="true"
        />
        <span class="conn-status-text text-xs font-semibold">{{
          ctx.statusText
        }}</span>
      </div>
    </template>
    <template #fields>
      <div v-if="isGd32" class="flex min-w-0 items-center gap-1.5">
        <label
          for="flash-backend"
          class="conn-field-label shrink-0 text-xs font-semibold"
          >{{ t("flash.backend") }}</label
        >
        <TySelect
          id="flash-backend"
          v-model="ctx.flashBackend"
          :options="backendOptions"
          :disabled="ctx.busy"
          class="w-40"
        />
      </div>
      <!-- 串口 -->
      <div v-if="!isSwd" class="flex min-w-0 items-center gap-1.5">
        <label
          for="serial-port"
          class="conn-field-label shrink-0 text-xs font-semibold"
        >
          {{ isDfu ? t("flash.dfuDevice") : t("flash.serial") }}
        </label>
        <TySelect
          id="serial-port"
          v-model="serialPortValue"
          :options="serialPortOptions"
          :disabled="ctx.busy"
          :aria-describedby="
            ctx.portsRefreshing || ctx.portsRefreshError || mismatch
              ? 'flash-port-feedback'
              : undefined
          "
          class="w-[13rem] min-w-0"
        />
      </div>

      <!-- 波特率（授权 Tab 时显示授权波特率，其余 Tab 显示烧录波特率） -->
      <div v-if="!isGd32" class="flex min-w-0 items-center gap-1.5">
        <label
          for="baud-rate"
          class="conn-field-label shrink-0 text-xs font-semibold"
        >
          {{ isAuthTab ? t("flash.authBaud") : t("flash.baud") }}
        </label>
        <TyBaudRateInput
          v-if="!isAuthTab"
          id="baud-rate"
          v-model="ctx.selectedBaudRate"
          :options="ctx.BAUD_RATE_OPTIONS"
          :disabled="ctx.busy"
          class="w-[8rem] min-w-0"
        />
        <TySelect
          v-else
          id="baud-rate"
          v-model="authBaudSelectVal"
          :options="standardBaudOptions"
          :disabled="ctx.busy"
          class="w-[8rem] min-w-0"
        />
      </div>

      <!-- 芯片 -->
      <div class="flex min-w-0 items-center gap-1.5">
        <label
          for="chip-select"
          class="conn-field-label shrink-0 text-xs font-semibold"
        >
          {{ t("flash.chip") }}
        </label>
        <TyChipPicker
          id="chip-select"
          v-model="chipValue"
          :include-auth-only="isAuthTab"
          :disabled="ctx.busy"
          :detectable="!isGd32"
          :probe-port="serialPortValue"
          :suggested-chip="suggestedChip"
          :usb-candidates="usbCandidates"
          :shortcut="true"
          class="min-w-0 w-[9rem] max-w-[13rem]"
        />
      </div>
      <SwdConnectionFields v-if="isSwd" />
      <div
        v-if="
          !isSwd && (ctx.portsRefreshing || ctx.portsRefreshError || mismatch)
        "
        id="flash-port-feedback"
        class="w-full flex flex-wrap items-center gap-2 text-xs text-[var(--ty-text-muted)]"
        :class="{
          'sr-only':
            ctx.portsRefreshing && ctx.portsScanned && !ctx.portsRefreshError,
        }"
      >
        <span v-if="ctx.portsRefreshing" role="status">{{
          t("common.loading")
        }}</span>
        <span v-else-if="ctx.portsRefreshError" role="alert">{{
          ctx.portsRefreshError
        }}</span>
        <span v-else-if="mismatch" role="alert">{{
          t("devices.mismatch")
        }}</span>
      </div>
    </template>
  </TyConnectionBar>
</template>
