<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import { isTauriRuntime } from "@/runtime";
import { chipManifest } from "@/features/firmware-flash/chip-manifests";
import { COMMON_BAUD_RATES } from "@/features/serial-debug/constants";
import { serialPortDiscovery } from "@/features/serial-port-indicators/discovery";
import type { ProjectOptions, Workspace } from "@/stores/project-workspace";
import {
  relativeFirmware,
  isProjectPath,
  matchFolder,
  folderPath,
} from "@/stores/project-paths";

const props = defineProps<{
  source: Workspace;
  previousRoot?: string;
  importing: boolean;
}>();
const model = defineModel<ProjectOptions>({ required: true });
const { t } = useI18n();
const defaultBaud = computed(
  () =>
    props.source.serial.customBaudRate ??
    props.source.serial.baudRate ??
    chipManifest(props.source.flash.selectedChipId).defaultLogBaudRate,
);
const desktop = isTauriRuntime();
const folderError = ref(false);
const paths = computed(() =>
  props.source.flash.flashSegments.map((s) => s.firmwarePath).filter(Boolean),
);
const matches = defineModel<(File | null)[]>("matches");
const picker = ref<HTMLInputElement>();
const names = computed(() =>
  props.source.flash.flashSegments.map((s) =>
    relativeFirmware(props.previousRoot ?? "", s.firmwarePath),
  ),
);
const relative = computed(() =>
  names.value
    .map((name, i) => {
      const file = matches.value?.[i];
      if (file) return folderPath(file);
      return isProjectPath(name)
        ? name
        : relativeFirmware(model.value.root ?? "", name);
    })
    .filter(isProjectPath),
);
function bindFolder() {
  const files = Array.from(picker.value?.files ?? []);
  if (!files.length || !picker.value) return;
  picker.value.value = "";
  const found = matchFolder(files, names.value);
  if (!found.some(Boolean)) {
    folderError.value = true;
    return;
  }
  matches.value = found;
  model.value.root = files[0].webkitRelativePath.split("/")[0];
}
function unlink() {
  matches.value = undefined;
  model.value.root = undefined;
  folderError.value = false;
}
async function browse() {
  folderError.value = false;
  if (!desktop) return picker.value?.click();
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const first = paths.value.find((path) => !isProjectPath(path));
    const folder = await open({
      directory: true,
      multiple: false,
      defaultPath: model.value.root || first?.replace(/[^/\\]+$/, ""),
    });
    if (typeof folder === "string") model.value.root = folder;
  } catch {
    folderError.value = true;
  }
}
const ports = ref<string[]>([]);
const choices = computed(() =>
  Array.from(
    new Set([
      ...ports.value,
      props.source.serial.port,
      model.value.afterFlash?.port ?? "",
    ]),
  ).filter((p) => p && p !== "auto"),
);
watch(
  () => !!model.value.afterFlash,
  async (enabled) => {
    if (enabled)
      ports.value = await serialPortDiscovery
        .listPorts()
        .then((rows) => rows.map((r) => r.path))
        .catch(() => []);
  },
  { immediate: true },
);
const enabled = computed({
  get: () => !!model.value.afterFlash,
  set: (value: boolean) => {
    model.value.afterFlash = value
      ? { port: "", baud: null, navigate: true }
      : undefined;
  },
});
</script>

<template>
  <div
    v-if="(desktop || paths.length) && (!importing || relative.length)"
    class="setting"
  >
    <div class="flex items-center gap-2">
      <input
        v-if="!desktop"
        ref="picker"
        hidden
        type="file"
        webkitdirectory
        @change="bindFolder"
      />
      <b class="flex-1">{{ t("projects.root") }}</b>
      <button type="button" class="ty-btn-secondary" @click="browse">
        {{ model.root ? t("projects.move") : t("projects.pick") }}
      </button>
      <button
        v-if="model.root"
        type="button"
        class="ty-btn-secondary"
        @click="unlink"
      >
        {{ t("projects.unset") }}
      </button>
    </div>
    <p v-if="folderError" role="alert">
      {{ t(desktop ? "projects.folderError" : "projects.noMatch") }}
    </p>
    <div v-if="model.root" class="folder" dir="auto">{{ model.root }}</div>
    <small
      v-if="!model.root || relative.length !== paths.length || !paths.length"
      >{{
        model.root
          ? t("projects.relativeCount", {
              n: relative.length,
              total: paths.length,
            })
          : t(
              importing
                ? "projects.pickImport"
                : desktop
                  ? "projects.rootHint"
                  : "projects.webRootHint",
            )
      }}</small
    >
    <small
      v-if="matches && matches.filter(Boolean).length < paths.length"
      role="alert"
      >{{
        t("projects.partialMatch", {
          n: matches.filter(Boolean).length,
          total: paths.length,
        })
      }}</small
    >
    <ul v-if="(model.root || importing) && relative.length">
      <li v-for="(path, i) in relative" :key="i">{{ path }}</li>
    </ul>
  </div>
  <div v-if="!importing" class="setting">
    <label class="flex items-center gap-2 font-semibold"
      ><input v-model="enabled" type="checkbox" />{{
        t("projects.afterFlash")
      }}</label
    >
    <template v-if="model.afterFlash">
      <div class="params">
        <label
          >{{ t("projects.debugPort") }}
          <select v-model="model.afterFlash.port">
            <option value="">{{ t("projects.samePort") }}</option>
            <option v-for="port in choices" :key="port" :value="port">
              {{ port }}
            </option>
          </select>
        </label>
        <label
          >{{ t("projects.debugBaud") }}
          <input
            type="number"
            min="1"
            max="4294967295"
            list="project-baud-rates"
            :value="model.afterFlash.baud"
            :placeholder="
              t('projects.followSerial', { baud: String(defaultBaud) })
            "
            @input="
              model.afterFlash.baud =
                ($event.target as HTMLInputElement).valueAsNumber || null
            "
          />
        </label>
        <datalist id="project-baud-rates">
          <option v-for="rate in COMMON_BAUD_RATES" :key="rate" :value="rate" />
        </datalist>
      </div>
      <label class="flex items-center gap-2"
        ><input type="checkbox" v-model="model.afterFlash.navigate" />{{
          t("projects.navigate")
        }}</label
      >
    </template>
  </div>
</template>
<style scoped>
.setting {
  border-top: 1px solid var(--ty-border);
  padding: 12px 0;
}
small,
ul {
  display: block;
  margin-top: 6px;
  color: var(--ty-text-muted);
  font-size: 12px;
  line-height: 1.55;
}
.folder,
li {
  overflow-wrap: anywhere;
  font-family: monospace;
}
.folder {
  margin-top: 8px;
}
[role="alert"] {
  color: var(--ty-danger);
}
.params {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(150px, 100%), 1fr));
  gap: 10px;
  margin: 12px 0;
}
.params label {
  min-width: 0;
}
select,
input[type="number"] {
  display: block;
  width: 100%;
  margin-top: 5px;
  border: 1px solid var(--ty-border);
  border-radius: 8px;
  padding: 7px 8px;
  background: var(--ty-surface);
  color: var(--ty-text);
  height: 36px;
}
input[type="checkbox"] {
  width: 15px;
  height: 15px;
  accent-color: var(--ty-primary);
}
button {
  padding: 5px 9px;
  font-size: 12px;
}
</style>
