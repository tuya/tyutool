import { useSerialDevicesStore } from "@/stores/serial-devices";
import { serialPortDiscovery } from "@/features/serial-port-indicators/discovery";
import { ref, watch } from "vue";
import { useRouter } from "vue-router";
import { useI18n } from "vue-i18n";
import { useFlashStore } from "@/stores/flash";
import { useProjectsStore } from "@/stores/projects";
import { useSerialDebugStore } from "@/stores/serial-debug";
import { usePortManagerStore } from "@/stores/port-manager";

export function usePostFlashDebug() {
  const devices = useSerialDevicesStore();
  const projects = useProjectsStore();
  const flash = useFlashStore();
  const serial = useSerialDebugStore();
  const ports = usePortManagerStore();
  const router = useRouter();
  const { t } = useI18n({ useScope: "global" });
  const notice = ref("");
  watch(
    () => flash.operationResult,
    async (result, _, cleanup) => {
      notice.value = "";
      const project = projects.current;
      const rule = project?.afterFlash;
      if (
        !project ||
        !rule ||
        result?.op !== "flash" ||
        result.status !== "success"
      )
        return;
      let port = rule.port || result.port.trim();
      let cancelled = false;
      let timer: ReturnType<typeof setTimeout> | undefined;
      cleanup(() => {
        cancelled = true;
        clearTimeout(timer);
      });
      const current = () =>
        !cancelled &&
        projects.current?.id === project.id &&
        !projects.switching;
      function report(message: string) {
        if (!current()) return;
        notice.value = message;
        timer = setTimeout(() => (notice.value = ""), 6500);
      }
      // Done publishes the result just before releasing the flash claim. Take
      // over a pending resume synchronously so only one opener runs.
      if (port && port !== "auto") serial.pendingResume = false;
      await Promise.resolve();
      if (!current()) return;
      if (!port || port === "auto") return report(t("projects.noDebugPort"));
      const slot = rule.port ? "afterFlash" : "flash";
      if (devices.bindings[slot]) {
        try {
          await serialPortDiscovery.listPorts();
        } catch {
          return report(t("projects.debugFailed", { port }));
        }
        if (!current()) return;
        const resolved = devices.resolve(slot, port);
        if (!resolved) return report(t("devices.mismatch"));
        port = resolved;
      }
      const baud = rule.baud ?? serial.customBaudRate ?? serial.baudRate;
      if (
        serial.opening ||
        serial.retryPort ||
        (serial.open &&
          (serial.port !== port ||
            (serial.customBaudRate ?? serial.baudRate) !== baud)) ||
        (!serial.open && ports.currentOwner(port))
      ) {
        return report(t("projects.debugBusy", { port }));
      }
      if (!serial.open) {
        projects.selectPort("debug", port);
        if (rule.baud !== null) {
          if (serial.commonBaudRates.some((rate) => rate === baud)) {
            serial.customBaudRate = null;
            serial.baudRate = baud;
          } else serial.customBaudRate = baud;
        }
        try {
          await serial.openPort();
        } catch {
          return report(t("projects.debugFailed", { port }));
        }
      }
      if (!current()) return;
      if (!serial.open || serial.port !== port)
        return report(t("projects.debugFailed", { port }));
      if (rule.navigate) await router.push({ name: "serial-debug" });
      else report(t("projects.debugOpened", { port, baud }));
    },
    { flush: "sync" },
  );
  return notice;
}
