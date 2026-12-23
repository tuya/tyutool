<script setup lang="ts">
import { computed, ref, nextTick, watch } from "vue";
import { useI18n } from "vue-i18n";
import TyProjectOptions from "./TyProjectOptions.vue";
import { useProjectsStore } from "@/stores/projects";
import {
  importProject,
  downloadProject,
  projectSettings,
  type Project,
  type ProjectOptions,
  restoreProject,
} from "@/stores/project-workspace";
import { chipManifest } from "@/features/firmware-flash/chip-manifests";
import { wslDistribution } from "@/features/firmware-flash/wsl-path";
import { parseHexAddr } from "@/features/firmware-flash/hex";
import { formatBytes } from "@/features/firmware-flash/flash-plan";
const { t, locale } = useI18n();
const store = useProjectsStore();
const options = ref<ProjectOptions>({});
const matches = ref<(File | null)[]>();
const dialog = ref<HTMLDialogElement>();
const picker = ref<HTMLInputElement>();
const query = ref(""),
  name = ref(""),
  note = ref(""),
  error = ref("");
const selected = ref<string | null>(null);
const mode = ref<"list" | "create" | "edit" | "delete" | "import">("list");
const imported = ref<Project>();
const shown = ref(false);
const projects = computed(() =>
  store.library.projects
    .filter((p) =>
      [
        p.name,
        p.note,
        p.flash.selectedChipId,
        t(`flash.chips.${p.flash.selectedChipId}`),
      ]
        .join(" ")
        .toLowerCase()
        .includes(query.value.trim().toLowerCase()),
    )
    .sort((a, b) => b.usedAt - a.usedAt),
);
watch(query, () => {
  if (query.value.trim()) choose(projects.value[0]?.id ?? null);
});
const target = computed(() =>
  store.library.projects.find((p) => p.id === selected.value),
);
const data = computed(() =>
  shown.value && store.ready ? store.preview(selected.value) : undefined,
);
const source = computed(() => {
  if (mode.value === "import" && imported.value) {
    const workspace = restoreProject(imported.value);
    workspace.flash.flashSegments = imported.value.flash.flashSegments;
    return workspace;
  }
  return mode.value === "create"
    ? store.preview(store.library.active)
    : data.value;
});
const capacity = computed(() =>
  Number(chipManifest(data.value!.flash.selectedChipId).flashSize),
);
const title = computed(() =>
  mode.value === "create"
    ? t("projects.create")
    : mode.value === "edit"
      ? t("projects.edit")
      : mode.value === "delete"
        ? t("projects.delete")
        : mode.value === "import"
          ? t("projects.import")
          : t("projects.title"),
);
function range(start: string, end: string) {
  const raw = Number(parseHexAddr(start));
  const mapped = ["gd32vw553", "rtl8711daf"].includes(
    data.value!.flash.selectedChipId,
  );
  const base = mapped && raw >= 0x08000000 ? 0x08000000 : 0;
  const a = raw - base,
    b = Number(parseHexAddr(end)) - base;
  return {
    left: (a / capacity.value) * 100 + "%",
    width: (Math.max(0, b - a) / capacity.value) * 100 + "%",
  };
}
function choose(id: string | null) {
  selected.value = id;
  error.value = "";
}
async function open() {
  mode.value = "list";
  query.value = "";
  choose(store.library.active);
  shown.value = true;
  await nextTick();
  dialog.value?.showModal();
}
async function form(action: typeof mode.value) {
  mode.value = action;
  error.value = "";
  const p =
    action === "import"
      ? imported.value
      : action === "create"
        ? undefined
        : target.value;
  matches.value = undefined;
  options.value = {
    root: p?.root,
    afterFlash: p?.afterFlash && { ...p.afterFlash },
  };
  name.value = p?.name ?? "";
  note.value = p?.note ?? "";
  await nextTick();
  dialog.value?.querySelector<HTMLInputElement>("#project-name")?.focus();
}
const submitDisabled = computed(
  () =>
    store.unreadable ||
    store.blocked ||
    store.switching ||
    (mode.value === "list" && selected.value === store.library.active),
);
async function submit() {
  if (submitDisabled.value) return;
  const id = selected.value;
  const n = name.value.trim();
  if (
    ["create", "edit", "import"].includes(mode.value) &&
    (!n ||
      store.library.projects.some(
        (p) =>
          p.name.toLowerCase() === n.toLowerCase() &&
          !(mode.value === "edit" && p.id === id),
      ))
  ) {
    error.value = t("projects.invalid");
    return;
  }
  let ok;
  switch (mode.value) {
    case "create":
      ok = await store.create(
        n,
        note.value.trim(),
        options.value,
        matches.value,
      );
      break;
    case "edit":
      ok = await store.rename(
        id!,
        n,
        note.value.trim(),
        options.value,
        matches.value,
      );
      break;
    case "delete":
      ok = await store.remove(id!);
      break;
    case "import":
      ok = await store.addImported(
        {
          ...imported.value!,
          root: options.value.root,
          name: n,
          note: note.value.trim(),
        },
        matches.value,
      );
      break;
    default:
      ok = await store.select(id);
  }
  if (!ok) return;
  if (
    mode.value === "edit" ||
    mode.value === "delete" ||
    mode.value === "import"
  ) {
    query.value = "";
    choose(
      mode.value === "import"
        ? imported.value!.id
        : mode.value === "edit"
          ? id
          : store.library.active,
    );
    mode.value = "list";
  } else dialog.value?.close();
}
async function readFile() {
  const file = picker.value?.files?.[0];
  if (!file) return;
  picker.value!.value = "";
  try {
    if (file.size > 1024 * 1024) throw Error();
    imported.value = importProject(await file.text());
    await form("import");
  } catch {
    error.value = t("projects.invalidFile");
  }
}
async function download() {
  if (!target.value || !data.value) return;
  try {
    await downloadProject({
      ...target.value,
      ...projectSettings(data.value, target.value.root),
    });
  } catch {
    error.value = t("projects.failed");
  }
}
</script>
<template>
  <button
    class="project-switch flex min-w-0 items-center gap-2 rounded-lg border border-[var(--ty-border)] px-2.5 py-2 text-xs font-medium hover:bg-[var(--ty-surface-muted)]"
    type="button"
    aria-haspopup="dialog"
    :title="store.failed ? t('projects.failed') : t('projects.title')"
    :disabled="!store.ready"
    @click="open"
  >
    <FontAwesomeIcon
      :icon="['fas', 'folder-open']"
      :class="
        store.failed ? 'text-[var(--ty-danger)]' : 'text-[var(--ty-text-muted)]'
      "
    />
    <span class="flex-1 truncate text-left">{{
      store.current?.name ?? t("projects.free")
    }}</span>
    <FontAwesomeIcon :icon="['fas', 'chevron-down']" class="size-2.5" />
  </button>
  <Teleport to="body">
    <dialog
      v-if="shown"
      ref="dialog"
      class="projects"
      aria-labelledby="project-title"
      @cancel.prevent="!store.switching && dialog?.close()"
      @close="shown = false"
    >
      <form @submit.prevent="submit">
        <header class="flex items-center justify-between">
          <h2 id="project-title" class="text-base font-semibold">
            {{ title }}
          </h2>
          <button
            type="button"
            class="ty-btn-secondary"
            :disabled="store.switching"
            :aria-label="t('projects.close')"
            @click="dialog?.close()"
          >
            ×
          </button>
        </header>
        <fieldset :disabled="store.switching">
          <div v-if="mode === 'list' && data" class="layout">
            <section class="list">
              <input
                type="search"
                v-model="query"
                @keydown.enter.prevent
                :placeholder="t('projects.search')"
                :aria-label="t('projects.search')"
              />
              <button
                type="button"
                :aria-pressed="selected === null"
                :title="t('projects.switchHint')"
                @click="choose(null)"
                @dblclick="submit"
              >
                <b>{{ t("projects.free") }}</b><span v-if="!store.current">{{
                  t("projects.current")
                }}</span
                ><small>{{ t("projects.freeHint") }}</small>
              </button>
              <button
                v-for="p in projects"
                :key="p.id"
                type="button"
                :aria-pressed="p.id === selected"
                :title="t('projects.switchHint')"
                @click="choose(p.id)"
                @dblclick="submit"
              >
                <b>{{ p.name }}</b><span v-if="store.library.active === p.id">{{
                  t("projects.current")
                }}</span
                ><small
                  >{{ t(`flash.chips.${p.flash.selectedChipId}`) }} ·
                  {{ p.flash.selectedSerialPort || t("projects.none") }} ·
                  {{
                    t("projects.segments", { n: p.flash.flashSegments.length })
                  }}</small
                >
              </button>
              <p v-if="query && !projects.length" class="p-2">
                {{ t("projects.empty") }}
              </p>
            </section>
            <section class="detail">
              <div class="flex flex-wrap items-center gap-2">
                <h3 class="flex-1 text-base font-semibold">
                  {{ target?.name ?? t("projects.free") }}
                </h3>
                <template v-if="target">
                  <button
                    class="ty-btn-secondary"
                    type="button"
                    @click="form('edit')"
                  >
                    {{ t("projects.edit") }}
                  </button>
                  <button
                    class="ty-btn-secondary"
                    type="button"
                    @click="download"
                  >
                    {{ t("projects.export") }}
                  </button>
                  <button
                    class="ty-btn-secondary"
                    type="button"
                    @click="form('delete')"
                  >
                    {{ t("projects.delete") }}
                  </button>
                </template>
              </div>
              <p v-if="target?.note">{{ target.note }}</p>
              <small v-if="target?.usedAt"
                >{{ t("projects.last") }} ·
                {{ new Date(target.usedAt).toLocaleString(locale) }}</small
              >
              <div class="line">
                <b>{{ t("projects.flash") }}</b><span
                  >{{ t(`flash.chips.${data.flash.selectedChipId}`) }} ·
                  {{ data.flash.selectedSerialPort || t("projects.none") }} ·
                  {{ data.flash.selectedBaudRate }}</span
                >
              </div>
              <div class="line">
                <b>{{ t("flash.plan.title") }}</b><span>{{
                  formatBytes(capacity)
                }}</span>
              </div>
              <div class="track">
                <i
                  v-for="s in data.flash.flashSegments"
                  :key="s.id"
                  :style="range(s.startAddr, s.endAddr)"
                />
              </div>
              <div
                v-for="(s, index) in data.flash.flashSegments"
                :key="s.id"
                class="segment"
              >
                <span>{{ index + 1 }}</span><code
                  >{{ s.startAddr }} – {{ s.endAddr }}</code
                >
                <span
                  v-if="wslDistribution(s.firmwarePath)"
                  class="text-[var(--ty-text-muted)]"
                >
                  {{ t("projects.wsl") }} ·
                  {{ wslDistribution(s.firmwarePath) }}
                </span>
                <span class="truncate" :title="s.firmwarePath">{{
                  s.firmwarePath.split(/[\\/]/).pop() || t("projects.none")
                }}</span>
              </div>
              <div class="line">
                <b>{{ t("projects.serial") }}</b><span
                  >{{ data.serial.port || t("projects.none") }} ·
                  {{
                    data.serial.customBaudRate ??
                    data.serial.baudRate ??
                    t("projects.follow")
                  }}
                  · {{ data.serial.sendMode.toUpperCase() }}</span
                >
              </div>
              <div class="line">
                <b>{{ t("projects.favorite") }}</b>{{
                  data.serial.sendHistory.filter((x) => x.favorite).length
                }}
              </div>
              <div v-if="target?.afterFlash" class="line">
                <b>{{ t("projects.afterFlash") }}</b>
                <span
                  >{{ target.afterFlash.port || t("projects.samePort") }} ·
                  {{
                    target.afterFlash.baud ??
                    data.serial.customBaudRate ??
                    data.serial.baudRate ??
                    t("projects.follow")
                  }}</span
                >
              </div>
              <div v-if="target?.root" class="line">
                <b>{{ t("projects.root") }}</b><span>{{ target.root }}</span>
              </div>
              <p class="mt-4 rounded-lg bg-[var(--ty-surface-muted)] p-3">
                {{ t("projects.auto") }}<br />{{ t("projects.private") }}
              </p>
              <small>{{ t("projects.transfer") }}</small>
            </section>
          </div>
          <div v-else-if="mode === 'delete'" class="detail">
            {{ t("projects.remove", { name: target?.name }) }}
          </div>
          <div v-else class="detail">
            <label
              >{{ t("projects.name")
              }}<input id="project-name" required maxlength="48" v-model="name"
            /></label>
            <label
              >{{ t("projects.note") }}<input maxlength="180" v-model="note"
            /></label>
            <TyProjectOptions
              v-if="source"
              v-model="options"
              v-model:matches="matches"
              :source="source"
              :importing="mode === 'import'"
              :previous-root="mode === 'edit' ? target?.root : undefined"
            />
            <p v-if="mode === 'import'">{{ t("projects.transfer") }}</p>
          </div>
          <p
            v-if="store.switching || store.blocked || error || store.failed"
            role="alert"
            class="px-5 py-2 text-[var(--ty-danger)]"
          >
            {{
              store.switching
                ? t("projects.loading")
                : store.blocked
                  ? t("projects.busy")
                  : error || t("projects.failed")
            }}
          </p>
          <footer class="flex flex-wrap items-center gap-2">
            <template v-if="mode === 'list'">
              <button
                class="ty-btn-secondary"
                type="button"
                @click="form('create')"
              >
                ＋ {{ t("projects.create") }}
              </button>
              <input
                ref="picker"
                hidden
                type="file"
                accept=".json,application/json"
                @change="readFile"
              />
              <button
                class="ty-btn-secondary"
                type="button"
                @click="picker?.click()"
              >
                {{ t("projects.import") }}
              </button>
            </template>
            <button
              class="ty-btn-secondary ml-auto"
              type="button"
              @click="mode === 'list' ? dialog?.close() : form('list')"
            >
              {{ t("common.cancel") }}
            </button>
            <button
              type="submit"
              :class="
                mode === 'delete'
                  ? 'ty-btn-danger-solid'
                  : 'ty-btn-primary-solid'
              "
              :disabled="submitDisabled"
            >
              {{
                mode === "create"
                  ? t("projects.use")
                  : mode === "delete"
                    ? t("projects.delete")
                    : mode === "list"
                      ? selected
                        ? t("projects.apply")
                        : t("projects.back")
                      : t("projects.save")
              }}
            </button>
          </footer>
        </fieldset>
      </form>
    </dialog>
  </Teleport>
</template>
<style scoped>
.project-switch {
  margin: 0 8px 12px;
  min-height: 36px;
}
.projects {
  margin: auto;
  width: min(860px, 96vw);
  max-height: 92vh;
  overflow: auto;
  background: var(--ty-surface);
  color: var(--ty-text);
  border: 1px solid var(--ty-border);
  border-radius: 16px;
  box-shadow: 0 16px 60px #0003;
  font-size: 13px;
}
.projects::backdrop {
  background: #141b2455;
}
.projects:not(:has(.layout)) {
  max-width: 510px;
}
.projects header,
.projects footer {
  padding: 14px 20px;
}
.projects header {
  border-bottom: 1px solid var(--ty-border);
}
.projects footer {
  border-top: 1px solid var(--ty-border);
}
.projects button {
  padding: 6px 10px;
  font-size: 12px;
  border-radius: 8px;
  cursor: pointer;
}
.projects button:disabled {
  cursor: default;
  opacity: 0.5;
}
.projects input:not([hidden]) {
  width: 100%;
  background: var(--ty-surface);
  color: var(--ty-text);
  border: 1px solid var(--ty-border);
  border-radius: 8px;
  padding: 8px 10px;
  margin: 5px 0 12px;
}
.layout {
  display: grid;
  grid-template-columns: 30% minmax(0, 1fr);
}
.list,
.detail {
  min-width: 0;
  max-height: 60vh;
  overflow: auto;
  overflow-wrap: anywhere;
}
fieldset > .detail {
  max-height: calc(92vh - 136px);
  padding: 16px 20px;
}
.list {
  padding: 12px;
  background: var(--ty-surface-muted);
}
.list button {
  display: block;
  width: 100%;
  text-align: left;
  border: 1px solid transparent;
  padding: 11px;
  margin-bottom: 4px;
  font-size: 13px;
}
.list button:hover {
  background: var(--ty-surface);
}
.list button[aria-pressed="true"] {
  border-color: var(--ty-primary);
  background: var(--ty-surface);
}
.list span {
  margin-left: 8px;
  color: var(--ty-success);
  font-size: 12px;
}
.projects small,
.detail p {
  display: block;
  color: var(--ty-text-muted);
  font-size: 12px;
  line-height: 1.7;
  margin-top: 5px;
}
.detail {
  padding: 20px;
}
.line,
.segment {
  display: flex;
  align-items: center;
  justify-content: space-between;
  flex-wrap: wrap;
  gap: 10px;
  margin-top: 16px;
}
.segment {
  margin: 0;
  padding: 8px 0;
  border-bottom: 1px solid var(--ty-border);
  font-size: 12px;
}
.segment span:last-child {
  flex: 1;
  text-align: right;
}
.track {
  position: relative;
  overflow: hidden;
  border-radius: 6px;
  height: 18px;
  background: var(--ty-surface-muted);
  margin: 8px 0;
}
.track i {
  position: absolute;
  height: 100%;
  background: #406dd3;
}
.track i:nth-child(3n + 2) {
  background: #118579;
}
.track i:nth-child(3n) {
  background: #8250ba;
}
@media (max-width: 767px) {
  .layout {
    display: block;
  }
  .list {
    max-height: 26vh;
  }
  .project-switch {
    margin: 0 8px 4px;
  }
  .detail {
    max-height: none;
  }
  .projects footer {
    padding: 10px;
  }
  .projects header {
    padding: 10px 14px;
  }
}
</style>
