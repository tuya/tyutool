// @vitest-environment happy-dom
// Exercise the browser workspace adapter with the actual Pinia stores.
import { beforeEach, afterEach, it, expect, vi } from "vitest";
import { createPinia, setActivePinia, disposePinia } from "pinia";
import { nextTick } from "vue";
import { useProjectsStore } from "./projects";
import { useSerialDevicesStore } from "./serial-devices";
import { useFlashStore } from "./flash";
import { useSerialDebugStore } from "./serial-debug";
import { usePortManagerStore } from "./port-manager";
import { exportProject, importProject, loadLibrary } from "./project-workspace";
import { WORKSPACE_JSON_KEY } from "./flash-workspace";
import { parseSendHistory } from "@/features/serial-debug/send-history";

vi.mock("@/features/serial-port-indicators/discovery", () => ({
  serialPortDiscovery: { subscribe: () => () => {}, listPorts: async () => [] },
}));
vi.mock("@/features/serial-debug/transport", () => ({
  serialDebugTransport: () => ({
    onFilterUpdated: () => () => {},
    setArchiveLimit: async () => {},
  }),
}));

let pinia: ReturnType<typeof createPinia>;
beforeEach(() => {
  localStorage.clear();
  vi.useFakeTimers();
  pinia = createPinia();
  setActivePinia(pinia);
});
afterEach(() => {
  disposePinia(pinia);
  vi.clearAllTimers();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("leaves the original free workspace independent across a rapid switch and delayed saves", async () => {
  const store = useProjectsStore(),
    f = useFlashStore(),
    s = useSerialDebugStore();
  await store.initialize();
  f.selectedBaudRate = 115200;
  f.rememberAuth = true;
  f.authorizeAuthKey = "free-key";
  f.authorizeUuid = "free-id";
  s.port = "COM4";
  s.sendHistory = parseSendHistory([
    { text: "recent" },
    { text: "version", favorite: true },
  ]);
  await nextTick();
  expect(await store.create("Demo", "notes")).toBe(true);
  expect(f.authorizeUuid).toBe("");
  expect(f.rememberAuth).toBe(false);
  expect(s.sendHistory.map((x) => x.text)).toEqual(["version"]);
  f.selectedBaudRate = 460800;
  s.port = "COM8";
  s.sendInput = "draft";
  await nextTick();
  await vi.advanceTimersByTimeAsync(500);
  const saved = await loadLibrary();
  expect(saved.projects[0].flash.selectedBaudRate).toBe(460800);
  expect(saved.projects[0].serial.port).toBe("COM8");
  expect(JSON.stringify(saved)).not.toMatch(
    /free-key|free-id|recent|draft|authorizeAuthKey|sendHistory/,
  );
  expect(
    JSON.parse(localStorage.getItem(WORKSPACE_JSON_KEY)!).selectedBaudRate,
  ).toBe(115200);
  s.port = "COM9";
  expect(await store.select(null)).toBe(true);
  await nextTick();
  await vi.advanceTimersByTimeAsync(500);
  expect(f.authorizeAuthKey).toBe("free-key");
  expect(s.port).toBe("COM4");
  expect(s.sendHistory).toHaveLength(2);
  expect(s.sendInput).toBe("");
  expect((await loadLibrary()).projects[0].serial.port).toBe("COM9");
});
it("restores project SWD options without exporting host-specific settings", async () => {
  const store = useProjectsStore(),
    f = useFlashStore();
  await store.initialize();
  f.flashBackend = "swd";
  f.swdFrequency = 5_000_000;
  f.swdPython = "/private/python";
  f.swdPack = "/private/pack";
  f.swdProbeId = "probe-A";
  await store.create("A", "");
  const a = store.current!.id;
  await store.create("B", "");
  f.flashBackend = "dfu";
  f.swdProbeId = "probe-B";
  f.swdFrequency = 1_000_000;
  await store.select(a);
  expect(f.flashBackend).toBe("swd");
  expect(f.swdProbeId).toBe("probe-A");
  expect(f.swdFrequency).toBe(5_000_000);
  expect(f.swdPython).toBe("/private/python");
  const raw = exportProject(store.current!);
  expect(raw).not.toMatch(/private|probe-A/);
  const portable = JSON.parse(raw);
  portable.flash.swdSettings.python = "/other/python";
  portable.flash.swdSettings.probeId = "probe-B";
  expect(importProject(JSON.stringify(portable)).flash.swdSettings).toEqual({
    backend: "swd",
    frequency: 5_000_000,
    python: "",
    pack: "",
    probeId: "auto",
  });
});

it("blocks busy devices and refuses to switch on persistence errors", async () => {
  const store = useProjectsStore(),
    f = useFlashStore(),
    pm = usePortManagerStore();
  await store.initialize();
  f.flashPhase = "running";
  expect(await store.create("A", "")).toBe(false);
  f.flashPhase = "idle";
  await pm.acquire({
    id: "serial-debug",
    port: "COM3",
    onReleaseRequest: async () => false,
    onReleased: () => {},
  });
  expect(await store.create("A", "")).toBe(false);
  pm.release("COM3", "serial-debug");
  vi.stubGlobal("localStorage", {
    setItem() {
      throw Error("quota");
    },
  });
  expect(await store.create("A", "")).toBe(false);
  expect(store.current).toBeUndefined();
  expect(store.failed).toBe(true);
});
it("does not overwrite an unreadable library with an empty list", async () => {
  localStorage.setItem("tyutool-projects-v1", "broken");
  const store = useProjectsStore();
  await store.initialize();
  expect(await store.create("Demo", "")).toBe(false);
  expect(localStorage.getItem("tyutool-projects-v1")).toBe("broken");
});
it("treats imported profiles as untrusted and removes paths and secrets in both directions", async () => {
  const store = useProjectsStore(),
    f = useFlashStore(),
    s = useSerialDebugStore();
  await store.initialize();
  f.readDir = "/private";
  f.flashSegments[0].firmwarePath = "/private/a.bin";
  s.autoSaveDir = "/private";
  s.sendHistory = parseSendHistory([{ text: "sensitive", favorite: true }]);
  expect(await store.create("A", "")).toBe(true);
  const raw = exportProject(store.current!);
  expect(raw).not.toMatch(/private|sensitive/);
  const data = JSON.parse(raw);
  data.flash.authorizeUuid = "secret";
  data.flash.flashSegments[0].firmwarePath = "/private/b.bin";
  data.serial.autoSaveDir = "/private";
  data.serial.autoSave = true;
  data.favorites = [{ text: "sensitive", favorite: true }];
  const imported = importProject(JSON.stringify(data));
  expect(JSON.stringify(imported)).not.toMatch(/private|sensitive|secret/);
  expect(imported.serial.autoSave).toBe(false);
  expect(imported.id).not.toBe(store.current?.id);
  expect(() => importProject("{}")).toThrow();
});
it("preserves a missing project port and checks a changed image against the saved digest", async () => {
  const store = useProjectsStore(),
    f = useFlashStore();
  await store.initialize();
  f.selectedSerialPort = "COM19";
  const row = f.flashSegments[0];
  row.firmwarePath = "image.bin";
  row.endAddr = "0x1000";
  row.inspection = { size: 4096, sha256: "a".repeat(64), espId: null };
  await store.create("Device", "");
  expect(store.current?.flash.flashSegments[0].sha256).toBe("a".repeat(64));
  f.flashSegments[0].inspection = {
    size: 4096,
    sha256: "b".repeat(64),
    espId: null,
  };
  expect(f.flashPlan.errors).toHaveLength(1);
  f.flashSegments[0].inspection = {
    size: 4096,
    sha256: "a".repeat(64),
    espId: null,
  };
  expect(f.flashPlan.errors).toEqual([]);
  await f.refreshDevice();
  expect(f.selectedSerialPort).toBe("COM19");
  expect(f.canFlash).toBe(false);
});

it("moves every relative image, keeps external paths and checksums, and can unlink a folder", async () => {
  const store = useProjectsStore(),
    flash = useFlashStore();
  await store.initialize();
  const base = flash.flashSegments[0];
  flash.flashSegments = [
    "/work/demo/out/a.bin",
    "/work/demo/b.bin",
    "/work/demo-external/c.bin",
  ].map((firmwarePath, i) => ({
    ...base,
    id: String(i),
    firmwarePath,
    inspection: { size: 32, espId: null, sha256: "a".repeat(64) },
  }));
  const afterFlash = { port: "COM9", baud: 460800, navigate: false };
  await store.create("Demo", "", { root: "/work/demo", afterFlash });
  const project = (await loadLibrary()).projects[0];
  expect(project.afterFlash).toEqual(afterFlash);
  expect(project.flash.flashSegments.map((s) => s.firmwarePath)).toEqual([
    "./out/a.bin",
    "./b.bin",
    "/work/demo-external/c.bin",
  ]);
  const portable = exportProject(project);
  expect(portable).not.toMatch(/work|afterFlash/);
  const restored = importProject(portable);
  expect(restored.flash.flashSegments.map((s) => s.firmwarePath)).toEqual([
    "./out/a.bin",
    "./b.bin",
    "",
  ]);
  expect(restored.root).toBeUndefined();
  await store.rename(project.id, "Demo", "", { root: "/new", afterFlash });
  const paths = ["/new/out/a.bin", "/new/b.bin", "/work/demo-external/c.bin"];
  expect(flash.flashSegments.map((s) => s.firmwarePath)).toEqual(paths);
  expect(flash.flashSegments[0].expectedSha256).toBe("a".repeat(64));
  await store.rename(project.id, "Demo", "", {
    root: undefined,
    afterFlash: undefined,
  });
  expect(
    (await loadLibrary()).projects[0].flash.flashSegments.map(
      (s) => s.firmwarePath,
    ),
  ).toEqual(paths);
  expect(store.current?.afterFlash).toBeUndefined();
});

it("tracks local USB interfaces without exporting them or silently adopting a replacement", async () => {
  const projects = useProjectsStore(),
    devices = useSerialDevicesStore(),
    flash = useFlashStore();
  await projects.initialize();
  const usb = { usbVid: 0x1a86, usbPid: 0x55d2, usbSerial: "BENCH-001" };
  const scan = (serial: string, port: string) =>
    devices.scan([
      { ...usb, path: "COM1", usbInterface: 0, usbSerial: serial },
      { ...usb, path: port, usbInterface: 2 },
    ]);
  scan(usb.usbSerial, "COM2");
  flash.selectedSerialPort = "COM1";
  await projects.create("Bench", "", {
    afterFlash: { port: "COM2", baud: null, navigate: true },
  });
  expect(exportProject(projects.current!)).not.toContain(usb.usbSerial);
  scan("replacement", "COM5");
  await nextTick();
  expect(projects.current?.afterFlash?.port).toBe("COM5");
  expect(devices.mismatch("flash", "COM1")).toBe(true);
  await projects.create("Copy", "");
  expect(devices.mismatch("flash", "COM1")).toBe(true);
  projects.selectPort("flash", "COM1");
  expect(devices.mismatch("flash", "COM1")).toBe(false);
  scan(usb.usbSerial, "COM2");
  expect(devices.mismatch("flash", "COM1")).toBe(true);
});
