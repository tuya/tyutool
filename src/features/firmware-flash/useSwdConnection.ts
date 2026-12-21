import { ref } from "vue";
import { isTauriRuntime } from "@/runtime";
import { wsTransport } from "@/transport/ws-transport";

// Mirrors tyutool_core::SwdProbe.
export interface SwdProbe {
  id: string;
  label: string;
}

export function useSwdConnection() {
  const flashBackend = ref("dfu");
  const swdPython = ref("");
  const swdPack = ref("");
  const swdFrequency = ref(1_000_000);
  const swdProbeId = ref("auto");
  const swdProbes = ref<SwdProbe[]>([]);
  const swdRefreshing = ref(false);
  const swdError = ref("");

  async function refreshSwdProbes(): Promise<void> {
    if (swdRefreshing.value) return;
    swdRefreshing.value = true;
    swdError.value = "";
    try {
      let probes: SwdProbe[];
      if (isTauriRuntime()) {
        const { invoke } = await import("@tauri-apps/api/core");
        probes = await invoke<SwdProbe[]>("list_swd_probes_cmd", {
          python: swdPython.value,
        });
      } else {
        probes = await wsTransport.listSwdProbes(swdPython.value);
      }
      swdProbes.value = probes;
      if (!probes.some((p) => p.id === swdProbeId.value)) {
        swdProbeId.value = probes.length === 1 ? probes[0].id : "auto";
      }
    } catch (error) {
      swdProbes.value = [];
      swdError.value = error instanceof Error ? error.message : String(error);
    } finally {
      swdRefreshing.value = false;
    }
  }

  return {
    flashBackend,
    swdPython,
    swdPack,
    swdFrequency,
    swdProbeId,
    swdProbes,
    swdRefreshing,
    swdError,
    refreshSwdProbes,
  };
}
