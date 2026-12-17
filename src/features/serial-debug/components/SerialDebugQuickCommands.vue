<script setup lang="ts">
import { computed, ref, watch, onDeactivated, nextTick } from "vue";
import { useI18n } from "vue-i18n";
import { useSerialDebugStore } from "@/stores/serial-debug";
import type { SendSchedule, Timing } from "../useSendSchedule";
import SerialDebugTimerControls from "./SerialDebugTimerControls.vue";
import type SerialDebugAux from "./SerialDebugAux.vue";
import type { SendHistoryEntry } from "../types";
import {
  favorites,
  orderCommands,
  saveCommand,
  commandBytes,
} from "../quick-commands";
import { recordSendHistory, sendHistoryKey } from "../send-history";
import { MAX_FAVORITE_COMMANDS } from "../constants";

const props = defineProps<{
  schedule: SendSchedule;
  aux?: InstanceType<typeof SerialDebugAux>;
}>();
defineEmits<{ collapse: []; fill: [entry: SendHistoryEntry] }>();
const s = useSerialDebugStore();
const { t } = useI18n();
const list = computed(() => favorites(s.sendHistory));
const group = ref("");
const groups = computed(() =>
  Array.from(
    new Set(list.value.map((e) => e.group).filter((g): g is string => !!g)),
  ),
);
const visible = computed(() =>
  list.value.filter((e) => !group.value || e.group === group.value),
);
watch(groups, (items) => {
  if (!items.includes(group.value)) group.value = "";
});
const secondary = ref(false);
const port = computed(() => (secondary.value ? props.aux?.port : s.port));
const ready = computed(() =>
  secondary.value
    ? props.aux?.opened && !props.aux.busy && !props.aux.writing
    : s.open && !s.opening && !s.sending,
);
const notice = ref("");
const dialog = ref<HTMLDialogElement>();
const confirming = ref(false);
const original = ref<SendHistoryEntry>();
const draft = ref<SendHistoryEntry>();
const ending = ref("CRLF");
const problem = ref("");
function preview(e: SendHistoryEntry) {
  const format =
    e.mode === "hex"
      ? "HEX"
      : e.mode
        ? "ASCII · " +
          (e.appendCrlf
            ? "CRLF"
            : (e.singleEnding ?? t("serialDebug.history.noNewline")))
        : t("serialDebug.history.unknownSettings");
  return format + "\n" + e.text;
}

function edit(e?: SendHistoryEntry, confirm = false) {
  original.value = e;
  confirming.value = confirm;
  draft.value = e
    ? { ...e, mode: e.mode ?? "ascii" }
    : {
        name: "",
        text: "",
        group: group.value,
        mode: "ascii",
        appendCrlf: true,
        favorite: true,
        sendCount: 0,
        lastSentAt: null,
      };
  ending.value = !e || e.appendCrlf ? "CRLF" : (e.singleEnding ?? "none");
  problem.value = "";
  void nextTick(() => dialog.value?.showModal());
}
function save() {
  const d = draft.value!;
  const ascii = d.mode === "ascii";
  const command: SendHistoryEntry = {
    ...d,
    name: d.name.trim(),
    group: d.group?.trim(),
    appendCrlf: ascii && ending.value === "CRLF",
    singleEnding:
      ascii && (ending.value === "LF" || ending.value === "CR")
        ? ending.value
        : undefined,
  };
  if (!commandBytes(command).length) {
    problem.value = t("serialDebug.send.invalidHex");
    return;
  }
  const result = saveCommand(s.sendHistory, command, original.value);
  if (typeof result === "string") {
    problem.value =
      result === "limit"
        ? t("serialDebug.history.favoriteLimit", {
            count: MAX_FAVORITE_COMMANDS,
          })
        : t("serialDebug.quick.duplicate");
    return;
  }
  s.sendHistory = result;
  if (group.value) group.value = command.group ?? "";
  dialog.value?.close();
}

function move(e: SendHistoryEntry, to: number) {
  const items = [...list.value];
  const index = items.indexOf(e);
  if (index < 0 || to < 0 || to >= items.length) return;
  items.splice(index, 1);
  items.splice(to, 0, e);
  s.sendHistory = orderCommands(s.sendHistory, items);
}
function shift(delta: number) {
  const e = original.value!;
  const other = visible.value[visible.value.indexOf(e) + delta];
  if (other) move(e, list.value.indexOf(other));
  dialog.value?.close();
}
const dragging = ref<SendHistoryEntry>();
const over = ref<SendHistoryEntry>();
function drag(event: PointerEvent) {
  if (!dragging.value) return;
  const chip = document
    .elementFromPoint(event.clientX, event.clientY)
    ?.closest<HTMLElement>("[data-command]");
  over.value = chip ? visible.value[Number(chip.dataset.command)] : undefined;
}
function drop() {
  if (dragging.value && over.value)
    move(dragging.value, list.value.indexOf(over.value));
  dragging.value = over.value = undefined;
}

const timerDialog = ref<HTMLDialogElement>();
const selectedKey = ref("");
const selected = computed(() =>
  list.value.find((e) => sendHistoryKey(e) === selectedKey.value),
);
const approved = ref(false);
const { active, stop, start } = props.schedule;
function openTimer() {
  selectedKey.value = "";
  approved.value = false;
  timerDialog.value?.showModal();
}
function scheduleCommand(timing: Timing) {
  const entry = selected.value;
  if (
    !entry?.mode ||
    !ready.value ||
    !port.value ||
    (entry.confirmSend && !approved.value)
  )
    return;
  timerDialog.value?.close();
  start(
    "quick",
    port.value,
    timing,
    async () => {
      const current = selected.value;
      if (!current || (current.confirmSend && !approved.value)) return false;
      return !!(await transmit(current));
    },
    entry.name,
  );
}
watch(
  [() => selected.value?.confirmSend, () => selected.value?.name, selectedKey],
  () => {
    approved.value = false;
    if (active.value?.source === "quick") stop();
  },
  { flush: "sync" },
);
function activate(e: SendHistoryEntry) {
  if (!ready.value || !e.mode) return;
  if (e.confirmSend) edit(e, true);
  else void transmit(e);
}
async function transmit(e: SendHistoryEntry) {
  if (!ready.value || !e.mode || !list.value.includes(e)) return;
  const target = port.value;
  const aux = secondary.value;
  notice.value = "";
  const ok = aux
    ? await props.aux?.write(commandBytes(e), e.text)
    : await s.send(true, e);
  if (target !== port.value || aux !== secondary.value) return;
  if (ok && aux && list.value.includes(e)) {
    s.sendHistory = recordSendHistory(
      s.sendHistory,
      e.text,
      e.mode,
      !!e.appendCrlf,
      Date.now(),
      e.singleEnding,
    );
  }
  notice.value = ok
    ? t("serialDebug.quick.sent", { port: target })
    : t("serialDebug.quick.failed");
  return ok;
}
watch(
  [
    port,
    secondary,
    () => (secondary.value ? props.aux?.opened : s.open),
    () => !secondary.value && s.opening,
  ],
  () => {
    notice.value = "";
    if (active.value?.source === "quick") stop();
    timerDialog.value?.close();
    if (confirming.value) dialog.value?.close();
  },
  { flush: "sync" },
);
watch(list, (items) => {
  if (original.value && !items.includes(original.value)) dialog.value?.close();
});
onDeactivated(() => {
  dialog.value?.close();
  timerDialog.value?.close();
});
</script>

<template>
  <section class="quick border-b border-[var(--ty-border)] px-3 py-2 text-xs">
    <div class="quick-header flex flex-wrap items-center gap-2">
      <strong
        >{{ t("serialDebug.quick.title") }}
        <span class="ml-1 font-normal text-[var(--ty-text-muted)]">{{
          list.length
        }}</span></strong
      >
      <select
        v-if="groups.length"
        v-model="group"
        :aria-label="t('serialDebug.quick.group')"
      >
        <option value="">{{ t("serialDebug.quick.all") }}</option>
        <option v-for="g in groups" :key="g">{{ g }}</option>
      </select>
      <span
        class="min-w-0 flex-1 truncate text-right text-[var(--ty-text-muted)]"
        role="status"
        >{{ notice }}</span
      >
      <label class="flex items-center gap-1 text-[var(--ty-text-muted)]"
        >{{ t("serialDebug.quick.target") }}
        <select v-model="secondary">
          <option :value="false">
            {{ t("serialDebug.quick.main") }} · {{ s.port || "—" }}
          </option>
          <option :value="true" :disabled="!aux?.opened">
            {{ t("serialDebug.tools.aux") }} · {{ aux?.port || "—" }}
          </option>
        </select>
      </label>
      <button :disabled="!!active || !ready || !list.length" @click="openTimer">
        <FontAwesomeIcon :icon="['fas', 'clock']" class="mr-1" />
        {{ t("serialDebug.tools.schedule") }}
      </button>
      <button @click="edit()">＋ {{ t("serialDebug.quick.add") }}</button>
      <button
        :aria-label="t('serialDebug.quick.collapse')"
        @click="$emit('collapse')"
      >
        <FontAwesomeIcon :icon="['fas', 'chevron-down']" />
      </button>
    </div>
    <div class="mt-1.5 flex max-h-20 flex-wrap gap-2 overflow-auto">
      <span v-if="!list.length" class="py-1 text-[var(--ty-text-muted)]">{{
        t("serialDebug.quick.empty")
      }}</span>
      <div
        v-for="(e, i) in visible"
        :key="sendHistoryKey(e)"
        :data-command="i"
        class="chip flex items-stretch"
        :class="{ over: over === e }"
        :title="preview(e)"
        @contextmenu.prevent="edit(e)"
      >
        <span
          class="grip"
          aria-hidden="true"
          @pointerdown.left="
            ($event.currentTarget as HTMLElement).setPointerCapture(
              $event.pointerId,
            );
            dragging = e;
          "
          @pointermove="drag"
          @pointerup="drop"
          @lostpointercapture="dragging = over = undefined"
          >⠿</span
        >
        <button
          class="trigger truncate"
          :disabled="!!active || !ready || !e.mode"
          @click="activate(e)"
        >
          {{ e.name || e.text }}
        </button>
        <button
          :aria-label="t('serialDebug.quick.edit') + ' ' + (e.name || e.text)"
          @click="edit(e)"
        >
          ⋯
        </button>
      </div>
    </div>
    <dialog
      ref="timerDialog"
      class="timer-dialog"
      :aria-label="t('serialDebug.tools.schedule')"
    >
      <div v-show="!active" class="grid gap-3">
        <h3 class="text-base font-semibold">
          {{ t("serialDebug.tools.schedule") }} · {{ port }}
        </h3>
        <select
          v-model="selectedKey"
          :aria-label="t('serialDebug.quick.title')"
        >
          <option disabled value="">{{ t("serialDebug.tools.choose") }}</option>
          <option
            v-for="e in visible"
            :key="sendHistoryKey(e)"
            :value="sendHistoryKey(e)"
            :disabled="!e.mode"
          >
            {{ e.name || e.text }}
          </option>
        </select>
        <pre
          v-if="selected"
          class="max-h-36 overflow-auto whitespace-pre-wrap break-all"
          >{{ preview(selected) }}</pre>
        <label v-if="selected?.confirmSend"
          ><input type="checkbox" v-model="approved" />
          {{ t("serialDebug.tools.approve") }}</label
        >
        <SerialDebugTimerControls
          :disabled="
            !selected?.mode || !ready || (!!selected.confirmSend && !approved)
          "
          @start="scheduleCommand"
        />
        <button class="justify-self-end" @click="timerDialog?.close()">
          {{ t("common.cancel") }}
        </button>
      </div>
    </dialog>
    <dialog
      ref="dialog"
      :aria-label="t('serialDebug.quick.title')"
      @close="
        original = undefined;
        confirming = false;
        draft = undefined;
      "
    >
      <form
        v-if="draft"
        class="grid gap-3"
        @submit.prevent="
          confirming ? (dialog?.close(), transmit(original!)) : save()
        "
      >
        <h3 class="text-base font-semibold">
          {{
            confirming
              ? t("serialDebug.quick.confirm")
              : original
                ? t("serialDebug.quick.edit")
                : t("serialDebug.quick.add")
          }}
        </h3>
        <template v-if="confirming">
          <strong>{{ port }} · {{ draft.name }}</strong>
          <pre class="max-h-48 overflow-auto whitespace-pre-wrap break-all">{{
            preview(draft)
          }}</pre>
        </template>
        <template v-else>
          <div class="grid grid-cols-2 gap-2">
            <label
              >{{ t("serialDebug.history.name")
              }}<input v-model="draft.name" autofocus maxlength="80"
            /></label>
            <label
              >{{ t("serialDebug.quick.group")
              }}<input v-model="draft.group" list="quick-groups" maxlength="40"
            /></label>
            <datalist id="quick-groups">
              <option v-for="g in groups" :key="g">{{ g }}</option>
            </datalist>
          </div>
          <label
            >{{ t("serialDebug.quick.payload")
            }}<textarea
              v-model="draft.text"
              class="font-mono"
              required
              rows="3"
            />
          </label>
          <div class="flex items-center gap-2">
            <select v-model="draft.mode" aria-label="ASCII / HEX">
              <option value="ascii">ASCII</option>
              <option value="hex">HEX</option>
            </select>
            <select
              v-if="draft.mode === 'ascii'"
              v-model="ending"
              :aria-label="t('serialDebug.tools.ending')"
            >
              <option value="none">
                {{ t("serialDebug.history.noNewline") }}
              </option>
              <option>CR</option>
              <option>LF</option>
              <option>CRLF</option>
            </select>
            <label
              ><input type="checkbox" v-model="draft.confirmSend" />
              {{ t("serialDebug.quick.confirm") }}</label
            >
          </div>
          <div v-if="original" class="flex flex-wrap gap-2">
            <button
              v-if="!secondary"
              type="button"
              @click="
                dialog?.close();
                $emit('fill', original);
              "
            >
              {{ t("serialDebug.history.fill") }}
            </button>
            <button
              type="button"
              :disabled="visible.indexOf(original) <= 0"
              @click="shift(-1)"
            >
              {{ t("serialDebug.quick.before") }}
            </button>
            <button
              type="button"
              :disabled="visible.indexOf(original) >= visible.length - 1"
              @click="shift(1)"
            >
              {{ t("serialDebug.quick.after") }}
            </button>
            <button type="button" @click="original = undefined">
              {{ t("serialDebug.quick.copy") }}
            </button>
            <button
              type="button"
              @click="
                s.toggleFavoriteCommand(sendHistoryKey(original));
                dialog?.close();
              "
            >
              {{ t("serialDebug.history.unfavorite") }}
            </button>
          </div>
          <p v-if="problem" class="text-[var(--ty-danger)]" role="alert">
            {{ problem }}
          </p>
        </template>
        <div class="flex justify-end gap-2">
          <button type="button" @click="dialog?.close()">
            {{ t("common.cancel") }}
          </button>
          <button class="primary" type="submit">
            {{
              confirming
                ? t("serialDebug.send.sendBtn")
                : t("serialDebug.quick.save")
            }}
          </button>
        </div>
      </form>
    </dialog>
  </section>
</template>
<style scoped>
.quick button,
.quick select,
.chip,
dialog input:not([type="checkbox"]),
dialog textarea {
  border: 1px solid var(--ty-border-strong);
  border-radius: 6px;
  padding: 4px 8px;
  background: var(--ty-field);
  min-height: 28px;
}
.quick button:enabled {
  cursor: pointer;
}
.quick button:disabled {
  opacity: 0.5;
}
.quick button:enabled:hover,
.chip.over {
  border-color: var(--ty-primary);
  background: var(--ty-surface-muted);
}
.quick select {
  max-width: 12rem;
}
.chip {
  padding: 0;
  max-width: 16rem;
  min-width: 5rem;
  border-color: transparent;
  background: var(--ty-surface-muted);
  overflow: hidden;
}
.chip button {
  border: 0;
  border-radius: 0;
  background: transparent;
}
.chip .trigger {
  padding-inline: 2px;
  flex: 1 1 auto;
}
.grip {
  cursor: grab;
  touch-action: none;
  align-self: center;
  padding-block: 5px;
  user-select: none;
}
dialog {
  margin: auto;
  width: min(460px, 90vw);
  padding: 20px;
  background: var(--ty-surface);
  color: inherit;
  border-radius: 14px;
  border: 1px solid var(--ty-border);
}
dialog::backdrop {
  background: #0006;
}
dialog input:not([type="checkbox"]),
dialog textarea {
  display: block;
  width: 100%;
  margin-top: 5px;
}
.quick button.primary,
.quick button.primary:hover {
  background: var(--ty-primary);
  color: var(--ty-on-primary);
  padding-inline: 16px;
}
.chip:focus-within {
  outline: 2px solid var(--ty-primary);
  outline-offset: -2px;
}
dialog strong {
  overflow-wrap: anywhere;
}
.timer-dialog {
  width: min(720px, 94vw);
}
.timer-dialog > div {
  min-width: 0;
}

.quick-header > button,
.quick-header select {
  border-color: transparent;
  background: transparent;
  color: var(--ty-text);
  padding: 3px 6px;
}
.quick-header select {
  background: var(--ty-surface-muted);
  max-width: 10rem;
}
.quick-header > button:last-child {
  color: var(--ty-text-muted);
}
.chip:is(:hover, :focus-within) {
  border-color: var(--ty-border-strong);
}
.chip button:last-child,
.chip .grip {
  width: 22px;
  flex-shrink: 0;
  padding-inline: 0;
  text-align: center;
  color: var(--ty-text-muted);
}
@media (hover: hover) and (pointer: fine) {
  .chip:not(:hover, :focus-within, .over) :is(.grip, button:last-child) {
    opacity: 0;
  }
}
</style>
