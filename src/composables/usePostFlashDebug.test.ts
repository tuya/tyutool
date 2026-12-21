// @vitest-environment happy-dom
import { afterEach, beforeEach, it, vi, expect } from "vitest";
import { createPinia, disposePinia, setActivePinia } from "pinia";
import { effectScope, nextTick } from "vue";
import { usePostFlashDebug } from "./usePostFlashDebug";
import { useFlashStore } from "@/stores/flash";
import { useProjectsStore } from "@/stores/projects";
import { useSerialDebugStore } from "@/stores/serial-debug";
import { usePortManagerStore } from "@/stores/port-manager";
import type { FlashOperationResult } from "@/features/firmware-flash/types";

const push = vi.hoisted(() => vi.fn());
vi.mock("vue-router", () => ({ useRouter: () => ({ push }) }));
vi.mock("vue-i18n", async (original) => ({
  ...(await original<typeof import("vue-i18n")>()),
  useI18n: () => ({ t: (key: string) => key }),
}));
vi.mock("@/features/serial-port-indicators/discovery", () => ({
  serialPortDiscovery: { subscribe: () => () => {}, listPorts: async () => [] },
}));
vi.mock("@/features/serial-debug/transport", () => ({
  serialDebugTransport: () => ({
    onFilterUpdated: () => () => {},
    setArchiveLimit: async () => {},
  }),
}));
const success: FlashOperationResult = {
  op: "flash",
  status: "success",
  chipId: "t5ai",
  port: "COM7",
  baud: 921600,
  outputPath: null,
  authRead: false,
  elapsedSecs: 1,
  message: "",
};
let pinia: ReturnType<typeof createPinia>;
let scope: ReturnType<typeof effectScope>;
beforeEach(() => {
  localStorage.clear();
  push.mockClear();
  pinia = createPinia();
  setActivePinia(pinia);
  scope = effectScope();
});
afterEach(() => {
  scope.stop();
  disposePinia(pinia);
  vi.restoreAllMocks();
});
async function setup() {
  const projects = useProjectsStore(),
    flash = useFlashStore(),
    serial = useSerialDebugStore(),
    pm = usePortManagerStore();
  await projects.initialize();
  const notice = scope.run(usePostFlashDebug)!;
  const open = vi.spyOn(serial, "openPort").mockImplementation(async () => {
    serial.open = true;
  });
  const enable = () =>
    projects.create("Demo", "", {
      afterFlash: { port: "", baud: null, navigate: false },
    });
  return { projects, flash, serial, pm, open, enable, notice };
}
it("opens only on successful writes in an opted-in project", async () => {
  const { projects, flash, open, enable } = await setup();
  flash.operationResult = { ...success };
  await nextTick();
  await projects.create("Off", "");
  flash.operationResult = { ...success };
  await nextTick();
  await enable();
  for (const op of ["read", "erase", "authorize"] as const) {
    flash.operationResult = { ...success, op };
    await nextTick();
  }
  for (const status of ["error", "cancelled"] as const) {
    flash.operationResult = { ...success, status };
    await nextTick();
  }
  expect(open).not.toHaveBeenCalled();
  expect(push).not.toHaveBeenCalled();
});
it("resumes once after release, following the actual flash port and debug baud without navigating", async () => {
  const { flash, serial, pm, open, enable, notice } = await setup();
  await enable();
  serial.port = "COM7";
  serial.customBaudRate = 123456;
  await pm.acquire({
    port: "COM7",
    id: "flash",
    onReleaseRequest: async () => false,
    onReleased: () => {},
  });
  await nextTick();
  serial.pendingResume = true;
  flash.selectedSerialPort = "COM8";
  flash.operationResult = { ...success };
  pm.release("COM7", "flash");
  await nextTick();
  await nextTick();
  expect(open).toHaveBeenCalledTimes(1);
  expect(serial.pendingResume).toBe(false);
  expect(serial.port).toBe("COM7");
  expect(serial.customBaudRate).toBe(123456);
  expect(push).not.toHaveBeenCalled();
  expect(notice.value).toBe("projects.debugOpened");
});
it("never preempts another owner or changes an unrelated live connection", async () => {
  const { flash, serial, pm, open, enable, notice } = await setup();
  await enable();
  const approve = vi.fn(async () => true);
  await pm.acquire({
    port: "COM7",
    id: "batch",
    onReleaseRequest: approve,
    onReleased: () => {},
  });
  flash.operationResult = { ...success };
  await nextTick();
  expect(notice.value).toBe("projects.debugBusy");
  expect(approve).not.toHaveBeenCalled();
  pm.release("COM7", "batch");
  serial.port = "COM9";
  serial.open = true;
  flash.operationResult = { ...success };
  await nextTick();
  expect(serial.port).toBe("COM9");
  expect(open).not.toHaveBeenCalled();
});
it("reports a failed open separately and leaves the flash result successful", async () => {
  const { flash, open, enable, notice } = await setup();
  await enable();
  open.mockResolvedValue(undefined);
  flash.operationResult = { ...success };
  await nextTick();
  await nextTick();
  expect(notice.value).toBe("projects.debugFailed");
  expect(flash.operationResult.status).toBe("success");
  expect(push).not.toHaveBeenCalled();
});
