import { beforeEach, describe, expect, it, vi } from "vitest";
const { invoke, listSwdProbes } = vi.hoisted(() => ({
  invoke: vi.fn(),
  listSwdProbes: vi.fn(),
}));
vi.mock("@/runtime", () => ({ isTauriRuntime: vi.fn(() => true) }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@/transport/ws-transport", () => ({ wsTransport: { listSwdProbes } }));
import { isTauriRuntime } from "@/runtime";
import { useSwdConnection } from "./useSwdConnection";

describe("SWD probe discovery", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(isTauriRuntime).mockReturnValue(true);
  });
  it("uses the selected Python and selects a unique probe in Tauri", async () => {
    invoke.mockResolvedValue([{ id: "dap1", label: "DAP 1" }]);
    const state = useSwdConnection();
    state.swdPython.value = "C:/SDK/python.exe";
    await state.refreshSwdProbes();
    expect(invoke).toHaveBeenCalledWith("list_swd_probes_cmd", {
      python: "C:/SDK/python.exe",
    });
    expect(state.swdProbeId.value).toBe("dap1");
  });
  it("uses the same probe data in web mode and preserves a selected full ID", async () => {
    vi.mocked(isTauriRuntime).mockReturnValue(false);
    listSwdProbes.mockResolvedValue([
      { id: "dap1", label: "DAP 1" },
      { id: "dap2", label: "DAP 2" },
    ]);
    const state = useSwdConnection();
    state.swdProbeId.value = "dap2";
    await state.refreshSwdProbes();
    expect(state.swdProbeId.value).toBe("dap2");
    state.swdProbeId.value = "removed";
    await state.refreshSwdProbes();
    expect(state.swdProbeId.value).toBe("auto");
  });
  it("reports tool errors and clears stale probe options", async () => {
    invoke.mockRejectedValue(new Error("missing pyocd"));
    const state = useSwdConnection();
    state.swdProbes.value = [{ id: "old", label: "Old" }];
    await state.refreshSwdProbes();
    expect(state.swdProbes.value).toEqual([]);
    expect(state.swdError.value).toBe("missing pyocd");
    expect(state.swdRefreshing.value).toBe(false);
  });
});
