import { APP_VERSION } from "@/config/app";
import { useFlashStore } from "@/stores/flash";
import { useProjectsStore } from "@/stores/projects";
import { useSettingsStore } from "@/stores/settings";
import { isTauriRuntime } from "@/runtime";
import { rLog } from "@/utils/log";

/**
 * Restore workspaces and refresh devices after settings (locale) are ready.
 */
export async function bootstrapApp(): Promise<void> {
  const settings = useSettingsStore();
  await settings.ready();

  rLog.info(`[Frontend] tyutool v${APP_VERSION} initialized`);
  rLog.info(
    `[Frontend] Platform: ${navigator.platform}, Lang: ${navigator.language}, Tauri: ${isTauriRuntime()}`,
  );

  await useProjectsStore().initialize();
  void useFlashStore().refreshDevice();
}
