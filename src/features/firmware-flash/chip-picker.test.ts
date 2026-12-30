// @vitest-environment happy-dom
import { createPinia, setActivePinia } from "pinia";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const { isTauriMock, probeChipMock, deviceInfoMock, tauriInvokeMock } =
  vi.hoisted(() => ({
    isTauriMock: vi.fn(() => false),
    probeChipMock: vi.fn(),
    deviceInfoMock: vi.fn(),
    tauriInvokeMock: vi.fn(),
  }));

vi.mock("@/runtime", () => ({
  isTauriRuntime: () => isTauriMock(),
}));

vi.mock("@/transport/ws-transport", () => ({
  wsTransport: {
    probeChip: probeChipMock,
    jieliDeviceInfo: deviceInfoMock,
  },
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: tauriInvokeMock,
}));

import { CHIP_CATALOG } from "@/bindings/chipCatalog";
import { usePortManagerStore } from "@/stores/port-manager";
import {
  buildChipPickerItems,
  filterChipItems,
  formatChipSpec,
  groupChipItems,
  loadRecentChips,
  normalizeSearchToken,
  probeChipTarget,
  queryJieliDeviceInfo,
  RECENT_CHIPS_STORAGE_KEY,
  recordRecentChip,
  usbChipCandidates,
} from "./chip-picker";

const fakeT = (key: string) => {
  const labels: Record<string, string> = {
    "flash.chips.t5ai": "T5AI",
    "flash.chips.t3": "T3",
    "flash.chips.t2": "T2",
    "flash.chips.t1": "T1",
    "flash.chips.t9": "T9",
    "flash.chips.bk7231n": "BK7231N",
    "flash.chips.esp32": "ESP32",
    "flash.chips.esp32c3": "ESP32-C3",
    "flash.chips.esp32c6": "ESP32-C6",
    "flash.chips.esp32p4": "ESP32-P4",
    "flash.chips.esp32s3": "ESP32-S3",
    "flash.chips.gd32vw553": "GD32VW553",
    "flash.chips.jieli-wl82": "JieLi WL82 (USB)",
    "flash.chips.jieli-wl83": "JieLi WL83 (USB)",
    "flash.chips.ln882h": "LN882H",
    "flash.chips.rtl8711daf": "RTL8711DAF",
    "flash.chips.other": "Other (Auth Only)",
    "chipPicker.groups.tuya": "Tuya T-Series",
    "chipPicker.groups.espressif": "Espressif ESP32",
    "chipPicker.groups.jieli": "JieLi (USB)",
    "chipPicker.groups.other": "Other Platforms",
  };
  return labels[key] ?? key;
};

describe("chip-picker helpers", () => {
  beforeEach(() => {
    setActivePinia(createPinia());
    localStorage.clear();
    isTauriMock.mockReturnValue(false);
    probeChipMock.mockReset();
    deviceInfoMock.mockReset();
    tauriInvokeMock.mockReset();
  });

  afterEach(() => {
    localStorage.clear();
  });

  it("normalizes search tokens and formats compact picker rows", () => {
    expect(normalizeSearchToken(" ESP32-S3_WROOM ")).toBe("esp32s3wroom");
    const t5 = CHIP_CATALOG.find((c) => c.id === "t5ai")!;
    expect(formatChipSpec(t5)).toBe("8 MiB");

    const wl82 = CHIP_CATALOG.find((c) => c.id === "jieli-wl82")!;
    expect(formatChipSpec(wl82)).toBe("8 MiB");
  });

  it("limits T-series labels and searches to public product and module names", () => {
    const items = buildChipPickerItems(false, fakeT).filter(
      (i) => i.family === "tuya",
    );
    for (const item of items) {
      for (const mod of item.descriptor!.modules) {
        expect(filterChipItems(items, mod).map((i) => i.value)).toContain(
          item.value,
        );
      }
    }
    for (const term of [
      "bk",
      "BK7238",
      "BK7231N",
      "7236",
      "BK7258",
      "beken",
      "博通",
    ]) {
      expect(filterChipItems(items, term)).toEqual([]);
    }
    expect(filterChipItems(items, "T5")[0].value).toBe("t5ai");
    expect(filterChipItems(items, "涂鸦")).toHaveLength(items.length);
  });

  it("builds items with and without auth-only other and groups them in family order", () => {
    const flashItems = buildChipPickerItems(false, fakeT);
    expect(flashItems).toHaveLength(CHIP_CATALOG.length);
    expect(flashItems.some((i) => i.value === "other")).toBe(false);

    const authItems = buildChipPickerItems(true, fakeT);
    expect(authItems).toHaveLength(CHIP_CATALOG.length + 1);
    expect(authItems[authItems.length - 1]).toMatchObject({
      value: "other",
      authOnly: true,
    });

    const groups = groupChipItems(authItems, fakeT);
    expect(groups.map((g) => g.key)).toEqual([
      "tuya",
      "espressif",
      "jieli",
      "other",
      "auth-only",
    ]);
    expect(groups[0].items.map((i) => i.value)).toEqual([
      "t1",
      "t2",
      "t3",
      "t5ai",
      "t9",
    ]);
  });

  it("supports 5-dimension search: name, module silkscreen, silicon, vendor, and spec", () => {
    const items = buildChipPickerItems(true, fakeT);

    // Module silkscreen match
    const cb3s = filterChipItems(items, "CB3S");
    expect(cb3s[0].value).toBe("bk7231n");
    expect(cb3s[0].matchedHint).toBe("CB3S");

    const t3u = filterChipItems(items, "t3-u");
    expect(t3u[0].value).toBe("t3");
    expect(t3u[0].matchedHint).toBe("T3-U");

    // Standalone chips retain silicon and vendor search.
    expect(filterChipItems(items, "BK7231N").map((i) => i.value)).toEqual([
      "bk7231n",
    ]);
    expect(filterChipItems(items, "beken").map((i) => i.value)).toEqual([
      "bk7231n",
    ]);

    const ac791 = filterChipItems(items, "ac791");
    expect(ac791[0].value).toBe("jieli-wl82");
    expect(ac791[0].matchedHint).toBe("AC7911B");
    expect(filterChipItems(items, "AC791N")[0].matchedHint).toBe("AC791N");

    // Chinese vendor keyword
    const espressif = filterChipItems(items, "乐鑫");
    expect(espressif.map((i) => i.value)).toEqual([
      "esp32",
      "esp32c3",
      "esp32c6",
      "esp32p4",
      "esp32s3",
    ]);

    // Multi-token: vendor + flash size
    const esp16m = filterChipItems(items, "esp 16m");
    expect(esp16m.map((i) => i.value)).toEqual(["esp32p4", "esp32s3"]);

    // Transport keyword
    const usb = filterChipItems(items, "usb");
    expect(usb.map((i) => i.value).sort()).toEqual([
      "gd32h77x",
      "jieli-wl82",
      "jieli-wl83",
    ]);
    expect(filterChipItems(items, "swd dfu")).toMatchObject([
      { value: "gd32h77x", spec: "9.5 MiB · DFU / SWD" },
    ]);

    // Auth-only other matches Chinese/English
    expect(
      filterChipItems(items, "其他").some((i) => i.value === "other"),
    ).toBe(true);

    // Empty query returns all without matchedHint
    expect(filterChipItems(items, "   ")).toHaveLength(items.length);
  });

  it("persists up to 3 recent valid flash chips and ignores invalid entries", () => {
    expect(loadRecentChips()).toEqual([]);

    recordRecentChip("t5");
    recordRecentChip("esp32s3");
    recordRecentChip("t3");
    recordRecentChip("jieli-wl82");
    expect(loadRecentChips()).toEqual(["jieli-wl82", "t3", "esp32s3"]);

    // Re-selecting moves to front without duplicating
    recordRecentChip("esp32s3");
    expect(loadRecentChips()).toEqual(["esp32s3", "jieli-wl82", "t3"]);

    // Auth-only "other" is ignored
    expect(recordRecentChip("other")).toEqual(["esp32s3", "jieli-wl82", "t3"]);

    // Corrupt storage falls back safely
    localStorage.setItem(RECENT_CHIPS_STORAGE_KEY, "{not-json");
    expect(loadRecentChips()).toEqual([]);
  });

  it("narrows Espressif native USB ports passively without touching hardware", () => {
    const rows = [
      { path: "COM3", usbVid: 0x1a86, usbPid: 0x55d2 },
      { path: "COM9", usbVid: 0x303a, usbPid: 0x1001 },
    ];
    expect(usbChipCandidates(rows, "COM3")).toEqual([]);
    expect(usbChipCandidates(rows, "auto")).toEqual([]);
    expect(usbChipCandidates(rows, "COM9")).toEqual([
      "esp32c3",
      "esp32c6",
      "esp32s3",
      "esp32p4",
    ]);
  });

  it("blocks explicit Detect probe when port-manager holds the selected port", async () => {
    const pm = usePortManagerStore();
    await pm.acquire({
      id: "serial-debug",
      port: "COM7",
      onReleaseRequest: async () => false,
      onReleased: () => {},
    });

    const result = await probeChipTarget("COM7");
    expect(result).toEqual({
      status: "portBusy",
      chipId: null,
      candidates: [],
      method: null,
      detail: "serial-debug",
    });
    expect(probeChipMock).not.toHaveBeenCalled();
  });

  it("holds the claim until completion and releases it on failure", async () => {
    const pm = usePortManagerStore();
    let fail!: (err: Error) => void;
    probeChipMock.mockReturnValueOnce(
      new Promise((_, reject) => {
        fail = reject;
      }),
    );
    const pending = probeChipTarget("COM4");
    expect((await probeChipTarget("COM4")).status).toBe("portBusy");
    expect(
      await pm.acquire({
        id: "flash",
        port: "COM4",
        onReleaseRequest: async () => true,
        onReleased: () => {},
      }),
    ).toBe("denied");
    fail(new Error("offline"));
    await expect(pending).rejects.toThrow("offline");
    expect(pm.currentOwner("COM4")).toBeNull();
  });

  it("discards unplugged results without releasing a replacement claim", async () => {
    const pm = usePortManagerStore();
    let finish!: (result: unknown) => void;
    probeChipMock.mockReturnValueOnce(
      new Promise((resolve) => {
        finish = resolve;
      }),
    );
    const pending = probeChipTarget("COM4");
    await vi.waitFor(() => expect(probeChipMock).toHaveBeenCalled());
    pm.notifyUnplugged("COM4");
    await pm.acquire({
      id: "serial-debug",
      port: "COM4",
      onReleaseRequest: async () => false,
      onReleased: () => {},
    });
    finish({ status: "detected", chipId: "t3", candidates: [] });
    expect((await pending).status).toBe("notFound");
    expect(pm.currentOwner("COM4")).toBe("serial-debug");
  });

  it("uses the selected UART and never guesses USB for a missing target", async () => {
    const pm = usePortManagerStore();
    await expect(queryJieliDeviceInfo(" ", 921600)).rejects.toThrow(
      "portUnavailable",
    );
    expect(deviceInfoMock).not.toHaveBeenCalled();
    isTauriMock.mockReturnValue(true);
    const info = { mode: "uart", chipModel: "WL83" };
    tauriInvokeMock.mockResolvedValue(info);
    await expect(queryJieliDeviceInfo("COM9", 460800)).resolves.toEqual(info);
    expect(tauriInvokeMock).toHaveBeenCalledWith("jieli_device_info_cmd", {
      port: "COM9",
      baud: 460800,
    });
    expect(pm.currentOwner("COM9")).toBeNull();
  });

  it("keeps USB exclusive through errors and does not preempt another owner", async () => {
    const pm = usePortManagerStore();
    let fail!: (error: Error) => void;
    deviceInfoMock.mockReturnValueOnce(
      new Promise((_, reject) => {
        fail = reject;
      }),
    );
    const pending = queryJieliDeviceInfo("auto", 921600);
    expect((await probeChipTarget("auto")).status).toBe("portBusy");
    await expect(queryJieliDeviceInfo("auto", 921600)).rejects.toThrow(
      "portUnavailable",
    );
    expect(deviceInfoMock).toHaveBeenCalledTimes(1);
    expect(probeChipMock).not.toHaveBeenCalled();
    fail(new Error("usbFailed"));
    await expect(pending).rejects.toThrow("usbFailed");
    expect(pm.currentOwner("auto")).toBeNull();
    const onReleaseRequest = vi.fn(async () => true);
    await pm.acquire({
      id: "serial-debug",
      port: "COM9",
      onReleaseRequest,
      onReleased: () => {},
    });
    await expect(queryJieliDeviceInfo("COM9", 460800)).rejects.toThrow(
      "portUnavailable",
    );
    expect(onReleaseRequest).not.toHaveBeenCalled();
    expect(pm.currentOwner("COM9")).toBe("serial-debug");
  });

  it("discards a late device id after UART unplug", async () => {
    const pm = usePortManagerStore();
    let finish!: (info: unknown) => void;
    deviceInfoMock.mockReturnValueOnce(
      new Promise((resolve) => {
        finish = resolve;
      }),
    );
    const pending = queryJieliDeviceInfo("COM9", 460800);
    await vi.waitFor(() =>
      expect(deviceInfoMock).toHaveBeenCalledWith("COM9", 460800),
    );
    pm.notifyUnplugged("COM9");
    finish({ mode: "uart", chipModel: "WL82", flashUuid: "old" });
    await expect(pending).rejects.toThrow("portUnavailable");
  });

  it("dispatches explicit Detect probe to wsTransport on web and invoke on Tauri", async () => {
    probeChipMock.mockResolvedValue({
      status: "detected",
      chipId: "esp32s3",
      candidates: [],
      method: "esp-rom",
      detail: "ESP32-S3",
    });
    const webRes = await probeChipTarget("COM5");
    expect(probeChipMock).toHaveBeenCalledWith("COM5");
    expect(webRes.chipId).toBe("esp32s3");

    // "auto" translates to null target (JieLi SCSI probe)
    await probeChipTarget("auto");
    expect(probeChipMock).toHaveBeenCalledWith(null);

    isTauriMock.mockReturnValue(true);
    tauriInvokeMock.mockResolvedValue({
      status: "notFound",
      chipId: null,
      candidates: [],
      method: null,
      detail: null,
    });
    const tauriRes = await probeChipTarget("COM6");
    expect(tauriInvokeMock).toHaveBeenCalledWith("probe_chip_cmd", {
      port: "COM6",
    });
    expect(tauriRes.status).toBe("notFound");
  });
});
