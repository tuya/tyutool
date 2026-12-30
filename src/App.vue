<script setup lang="ts">
import TyConfirmDialog from "@/components/TyConfirmDialog.vue";
import TyToast from "@/components/TyToast.vue";
import AppShell from "@/components/AppShell.vue";
import { useAutoUpdate } from "@/composables/useAutoUpdate";

import { useSerialAutoSave } from "@/features/serial-debug/useSerialAutoSave";
import { useSerialDebugStore } from "@/stores/serial-debug";
import { usePostFlashDebug } from "@/composables/usePostFlashDebug";

// A post-flash port may open before the serial page has ever been visited.
useSerialAutoSave(useSerialDebugStore());
const notice = usePostFlashDebug();
useAutoUpdate();
</script>

<template>
  <AppShell />
  <TyConfirmDialog />
  <TyToast />
  <div v-if="notice" role="status" class="post-flash-notice">
    {{ notice }}
  </div>
</template>

<style scoped>
.post-flash-notice {
  position: fixed;
  bottom: 22px;
  left: 50%;
  transform: translateX(-50%);
  z-index: 100;
  width: max-content;
  max-width: 90vw;
  padding: 12px 18px;
  font-size: 13px;
  border-radius: 10px;
  background: var(--ty-surface);
  color: var(--ty-text);
  border: 1px solid var(--ty-border);
  box-shadow: 0 6px 24px #0002;
}
</style>
