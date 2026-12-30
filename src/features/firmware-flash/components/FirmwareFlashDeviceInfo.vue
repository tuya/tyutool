<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { useI18n } from "vue-i18n";
import type { JieliDeviceInfo } from "@/bindings/JieliDeviceInfo";
import { useModalFocus } from "@/composables/useModalFocus";
import { queryJieliDeviceInfo } from "../chip-picker";

const props = defineProps<{ port: string; baud: number; disabled: boolean }>();
const { t } = useI18n();
const dialog = ref<HTMLElement | null>(null);
const visible = ref(false);
const pending = ref(false);
const result = ref<JieliDeviceInfo | null>(null);
const error = ref("");

function close() {
  visible.value = false;
  result.value = null;
  error.value = "";
}

useModalFocus(dialog, () => visible.value, close);
watch(() => props.disabled, close);

const connection = computed(() => {
  switch (result.value?.mode) {
    case "uart":
      return t("flash.deviceInfo.uart", {
        port: props.port,
        baud: String(props.baud),
      });
    case "usbApplication":
      return t("flash.deviceInfo.usbApplication");
    case "usbBootloader":
      return t("flash.deviceInfo.usbBootloader");
    case "usbRamLoader":
      return t("flash.deviceInfo.usbRamLoader");
    default:
      return "USB";
  }
});

function queryError(cause: unknown) {
  switch (cause instanceof Error ? cause.message : cause) {
    case "portUnavailable":
      return t("flash.err.portUnavailable");
    case "usbUnsupported":
      return t("flash.deviceInfo.usbUnsupported");
    case "usbFailed":
      return t("flash.deviceInfo.usbFailed");
    case "uartFailed":
      return t("flash.deviceInfo.uartFailed");
    case "serveOutdated":
      return t("flash.deviceInfo.serveOutdated");
    default:
      return t("flash.deviceInfo.failed");
  }
}

async function query() {
  if (props.disabled || pending.value) return;
  visible.value = true;
  pending.value = true;
  try {
    const info = await queryJieliDeviceInfo(props.port, props.baud);
    if (visible.value) result.value = info;
  } catch (cause) {
    if (visible.value) error.value = queryError(cause);
  } finally {
    pending.value = false;
  }
}
</script>

<template>
  <button
    type="button"
    class="ty-btn-secondary h-10 shrink-0 flex-col gap-0.5 whitespace-nowrap rounded-lg px-2 text-xs leading-4 aria-disabled:cursor-wait aria-disabled:opacity-60"
    aria-haspopup="dialog"
    :aria-label="t('flash.deviceInfo.title')"
    :disabled="disabled"
    :aria-disabled="pending"
    @click="query"
  >
    <FontAwesomeIcon :icon="['fas', 'circle-info']" aria-hidden="true" />
    {{ pending ? t("common.loading") : t("flash.deviceInfo.title") }}
  </button>
  <Teleport to="body">
    <div
      v-if="visible"
      class="fixed inset-0 z-[9999] grid place-items-center bg-[var(--ty-scrim)] p-5"
      @click.self="close"
    >
      <section
        ref="dialog"
        role="dialog"
        aria-modal="true"
        aria-labelledby="device-info-title"
        tabindex="-1"
        class="max-h-full w-full min-w-0 max-w-md overflow-auto rounded-xl border border-[var(--ty-border)] bg-[var(--ty-surface)] p-5 text-sm text-[var(--ty-text)] shadow-[var(--ty-overlay-shadow)]"
      >
        <header class="mb-4 flex items-center justify-between gap-3">
          <h2 id="device-info-title" class="text-base font-semibold">
            {{ t("flash.deviceInfo.title") }}
          </h2>
          <button
            type="button"
            class="ty-btn-secondary size-8 rounded-lg p-0"
            :aria-label="t('common.closeDialog')"
            @click="close"
          >
            <FontAwesomeIcon :icon="['fas', 'xmark']" aria-hidden="true" />
          </button>
        </header>
        <div aria-live="polite" aria-atomic="true">
          <p v-if="pending">{{ t("flash.deviceInfo.loading") }}</p>
          <p v-else-if="error">{{ error }}</p>
          <template v-else-if="result">
            <dl
              class="device-fields grid grid-cols-[auto_minmax(0,1fr)] gap-x-5 gap-y-3"
            >
              <template v-if="result.chipModel">
                <dt>{{ t("flash.deviceInfo.label") }}</dt>
                <dd>{{ result.chipModel }}</dd>
              </template>
              <dt>{{ t("flash.deviceInfo.mode") }}</dt>
              <dd>{{ connection }}</dd>
              <template v-if="result.usbNode">
                <dt>{{ t("flash.deviceInfo.node") }}</dt>
                <dd class="font-mono">{{ result.usbNode }}</dd>
              </template>
              <template v-if="result.flashUuid">
                <dt>{{ t("flash.deviceInfo.uuid") }}</dt>
                <dd class="flash-uuid font-mono text-xs">
                  {{ result.flashUuid }}
                </dd>
              </template>
            </dl>
            <p
              v-if="!result.flashUuid"
              class="mt-4 text-xs text-[var(--ty-text-muted)]"
            >
              {{ t("flash.deviceInfo.noUuid") }}
            </p>
          </template>
        </div>
      </section>
    </div>
  </Teleport>
</template>

<style scoped>
.device-fields dt {
  color: var(--ty-text-muted);
}
.device-fields dd {
  overflow-wrap: anywhere;
  user-select: text;
}
.device-fields .flash-uuid {
  user-select: all;
}
</style>
