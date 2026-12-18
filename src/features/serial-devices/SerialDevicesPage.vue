<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from "vue";
import { useRouter } from "vue-router";
import { useI18n } from "vue-i18n";
import ToolboxBreadcrumb from "@/features/toolbox/components/ToolboxBreadcrumb.vue";
import TySerialPortIcon from "@/components/icons/TySerialPortIcon.vue";
import { serialPortDiscovery } from "@/features/serial-port-indicators/discovery";
import { useSerialDevicesStore } from "@/stores/serial-devices";
import { usePortManagerStore } from "@/stores/port-manager";
import { useProjectsStore } from "@/stores/projects";
import { useFlashStore } from "@/stores/flash";
import { useSerialDebugStore } from "@/stores/serial-debug";
import type { TauriSerialPortRow as Row } from "@/utils/serial-port-label";
import { adapter, type Mark } from "./identity";

const { t } = useI18n();
const devices = useSerialDevicesStore(),
  projects = useProjectsStore(),
  ports = usePortManagerStore();
const flash = useFlashStore(),
  serial = useSerialDebugStore(),
  router = useRouter();
const loading = ref(false),
  error = ref(false);
let stop: (() => void) | undefined;
let generation = 0;
async function refresh() {
  const scan = ++generation;
  loading.value = true;
  try {
    await serialPortDiscovery.listPorts();
    if (scan === generation) error.value = false;
  } catch {
    if (scan === generation) error.value = true;
  } finally {
    if (scan === generation) loading.value = false;
  }
}
onMounted(() => {
  stop = serialPortDiscovery.subscribe(refresh);
  void refresh();
});
onUnmounted(() => stop?.());
const groups = computed(() => {
  const map = new Map<string, Row[]>();
  for (const row of devices.rows) {
    const key = devices.keys.has(row.path)
      ? adapter(row)!
      : devices.markId(row);
    const group = map.get(key) ?? [];
    group.push(row);
    map.set(key, group);
  }
  return [...map].map(([id, rows]) => ({ id, rows, first: rows[0] }));
});
const editing = ref("");
const draft = ref<Mark>({ name: "", role: "" });
function mark(row: Row) {
  return devices.marks.get(devices.markId(row));
}
function edit(row: Row) {
  editing.value = devices.markId(row);
  draft.value = { ...(mark(row) ?? { name: "", role: "" }) };
}
function save(row: Row, clear = false) {
  devices.save(
    row,
    clear
      ? { name: "", role: "" }
      : { name: draft.value.name.trim(), role: draft.value.role },
  );
  editing.value = "";
}
function hex(n: number) {
  return n.toString(16).padStart(4, "0").toUpperCase();
}
function blocked(row: Row, slot: "flash" | "debug") {
  return (
    loading.value ||
    projects.switching ||
    !projects.ready ||
    !!ports.currentOwner(row.path) ||
    (slot === "flash"
      ? flash.busy || flash.connected
      : serial.open ||
        serial.opening ||
        serial.pendingResume ||
        !!serial.retryPort)
  );
}
async function select(row: Row, slot: "flash" | "debug") {
  if (blocked(row, slot)) return;
  projects.selectPort(slot, row.path);
  await router.push({ name: slot === "flash" ? "flash" : "serial-debug" });
}
</script>

<template>
  <div class="devices mx-auto flex w-full max-w-5xl flex-col gap-3">
    <ToolboxBreadcrumb :tool-name="t('toolbox.devices.name')" />
    <header class="flex flex-wrap items-center justify-between gap-2">
      <h1 class="text-xl font-semibold">
        {{ t("toolbox.devices.name") }}
        <span class="text-sm font-normal text-[var(--ty-text-muted)]">{{
          t("devices.count", { n: devices.rows.length })
        }}</span>
      </h1>
      <button
        type="button"
        class="ty-btn-secondary"
        @click="refresh"
        :disabled="loading"
      >
        {{ loading ? t("common.loading") : t("devices.refresh") }}
      </button>
    </header>
    <p class="hint">{{ t("devices.hint") }}</p>
    <p v-if="devices.failed" role="alert">{{ t("devices.saveError") }}</p>
    <p v-if="error" role="alert">{{ t("devices.scanError") }}</p>
    <p
      v-else-if="!devices.rows.length && !loading"
      class="ty-card p-10 text-center"
    >
      {{ t("devices.empty") }}
    </p>
    <section
      v-for="{ id, rows, first } in groups"
      :key="id"
      class="ty-card min-w-0 overflow-hidden"
    >
      <header
        class="flex flex-wrap items-center gap-3 bg-[var(--ty-surface-muted)] px-4 py-3"
      >
        <TySerialPortIcon class="size-5 text-[var(--ty-primary)]" />
        <h2 class="font-semibold">{{ first.name || t("devices.generic") }}</h2>
        <code v-if="first.usbVid != null && first.usbPid != null" class="hint"
          >VID:PID {{ hex(first.usbVid) }}:{{ hex(first.usbPid) }}</code
        >
        <span v-if="first.usbSerial" class="hint"
          >{{ t("devices.sn") }} {{ first.usbSerial }}</span
        >
        <span class="hint ml-auto">{{
          devices.ambiguous(first)
            ? t("devices.ambiguous")
            : devices.keys.has(first.path)
              ? t("devices.stable")
              : t("devices.session")
        }}</span>
      </header>
      <div
        v-for="row in rows"
        :key="devices.markId(row)"
        class="entry px-4 py-3"
      >
        <div class="flex flex-wrap items-center gap-3">
          <div class="flex min-w-0 flex-1 flex-wrap items-center gap-2">
            <b class="font-mono text-sm">{{ row.path }}</b>
            <span v-if="row.usbInterface != null" class="hint"
              >{{ t("devices.iface") }} {{ row.usbInterface }}</span
            >
            <span v-if="ports.currentOwner(row.path)" class="hint">{{
              t("devices.busy")
            }}</span>
            <span v-if="mark(row)?.name">{{ mark(row)?.name }}</span>
            <span class="role">{{
              mark(row)?.role === "log"
                ? t("flash.portRoles.log")
                : mark(row)?.role === "flash_auth"
                  ? t("flash.portRoles.flash_auth")
                  : t("devices.unknown")
            }}</span>
          </div>
          <div class="flex flex-wrap items-center gap-2">
            <button type="button" class="ty-btn-secondary" @click="edit(row)">
              {{ t("devices.edit") }}
            </button>
            <button
              type="button"
              class="ty-btn-secondary"
              :disabled="blocked(row, 'flash')"
              @click="select(row, 'flash')"
            >
              {{ t("devices.flash") }}
            </button>
            <button
              type="button"
              class="ty-btn-secondary"
              :disabled="blocked(row, 'debug')"
              @click="select(row, 'debug')"
            >
              {{ t("devices.debug") }}
            </button>
          </div>
        </div>
        <form
          v-if="editing === devices.markId(row)"
          class="mt-3 flex flex-wrap items-end gap-3"
          @submit.prevent="save(row)"
          @keydown.esc="editing = ''"
        >
          <label class="flex-1"
            >{{ t("devices.alias")
            }}<input
              class="ty-input"
              v-model="draft.name"
              maxlength="40"
              :placeholder="t('devices.example')"
          /></label>
          <label
            >{{ t("devices.role")
            }}<select class="ty-input" v-model="draft.role">
              <option value="">{{ t("devices.unknown") }}</option>
              <option value="flash_auth">
                {{ t("flash.portRoles.flash_auth") }}
              </option>
              <option value="log">{{ t("flash.portRoles.log") }}</option>
            </select></label
          >
          <div class="flex flex-wrap gap-2">
            <button
              v-if="mark(row)"
              type="button"
              class="ty-btn-secondary"
              @click="save(row, true)"
            >
              {{ t("devices.clear") }}
            </button>
            <button
              type="button"
              class="ty-btn-secondary"
              @click="editing = ''"
            >
              {{ t("common.cancel") }}
            </button>
            <button class="ty-btn-primary-solid">
              {{ t("projects.save") }}
            </button>
          </div>
        </form>
      </div>
    </section>
  </div>
</template>
<style scoped>
.devices {
  font-size: 13px;
  overflow-wrap: anywhere;
}
.hint,
label {
  font-size: 12px;
  color: var(--ty-text-muted);
}
label {
  min-width: min(100%, 150px);
}
.ty-input {
  display: block;
  width: 100%;
  margin-top: 5px;
}
button {
  font-size: 12px;
  padding: 7px 11px;
}
.entry + .entry {
  border-top: 1px solid var(--ty-border);
}
.role {
  padding: 3px 7px;
  background: var(--ty-surface-muted);
  border-radius: 5px;
  font-size: 12px;
}
[role="alert"] {
  color: var(--ty-danger);
}
@media (max-width: 700px) {
  .entry > div > div:first-child {
    flex-basis: 100%;
  }
}
</style>
