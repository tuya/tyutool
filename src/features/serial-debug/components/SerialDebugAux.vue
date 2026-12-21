<script setup lang="ts">
import { watch } from "vue";
import { useSerialAux } from "../useSerialAux";
const {
  t,
  pm,
  main,
  ports,
  port,
  baud,
  draft,
  hex,
  output,
  error,
  busy,
  opened,
  writing,
  open,
  close,
  send,
  write,
} = useSerialAux();
defineExpose({ write, writing, busy, opened, port });
const emit = defineEmits<{ status: [port: string] }>();
watch(opened, (on) => emit("status", on ? port.value : ""));
</script>
<template>
  <section
    class="aux rounded-lg border border-[var(--ty-border)] bg-[var(--ty-surface)] p-2 text-xs"
  >
    <div class="flex flex-wrap items-center gap-2">
      <strong>{{ t("serialDebug.tools.aux") }}</strong>
      <select
        v-model="port"
        :disabled="busy || opened"
        :aria-label="t('serialDebug.conn.port')"
      >
        <option
          v-for="p in ports"
          :key="p"
          :disabled="!!pm.currentOwner(p) && p !== port"
        >
          {{ p }}
        </option>
      </select>
      <input
        type="number"
        v-model.number="baud"
        class="w-24"
        :aria-label="t('serialDebug.conn.baud')"
        min="1"
        :disabled="busy || opened"
      />
      <button
        :disabled="
          busy || (!opened && (!port || !Number.isInteger(baud) || baud <= 0))
        "
        @click="opened ? close() : open()"
      >
        {{ t(opened ? "serialDebug.conn.close" : "serialDebug.conn.open") }}
      </button>
      <label
        ><input v-model="hex" type="checkbox" :disabled="opened || busy" />
        Hex</label
      >
      <input
        class="min-w-20 flex-1"
        v-model="draft"
        :disabled="writing"
        :placeholder="hex ? '55 AA' : 'ASCII · ' + main.ending"
        :aria-label="t('serialDebug.send.inputLabel')"
        @keydown.enter="!$event.isComposing && send()"
      />
      <button :disabled="!opened || writing || !draft" @click="send">
        {{ t("serialDebug.send.sendBtn") }}
      </button>
    </div>
    <p v-if="error" class="text-[var(--ty-danger)]" role="alert">{{ error }}</p>
    <pre
      v-if="opened || output"
      ref="pane"
      tabindex="0"
      class="mt-1 h-20 select-text overflow-auto whitespace-pre-wrap break-all bg-[var(--ty-log-bg)]"
      >{{ output }}</pre>
  </section>
</template>
<style scoped>
.aux :is(input:not([type="checkbox"]), select, button) {
  background: var(--ty-field);
  border: 1px solid var(--ty-border-strong);
  border-radius: 6px;
  padding: 5px;
}
.aux button:disabled {
  opacity: 0.5;
}
</style>
