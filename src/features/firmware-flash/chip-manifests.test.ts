import { describe, expect, it } from "vitest";
import {
  CHIP_MANIFEST,
  chipManifest,
  rustPluginIdForChip,
} from "./chip-manifests";
import { CHIP_IDS } from "./constants";

describe("CHIP_MANIFEST", () => {
  it("has an entry for every CHIP_ID", () => {
    for (const id of CHIP_IDS) {
      expect(CHIP_MANIFEST).toHaveProperty(id);
    }
  });

  it("every manifest has required fields", () => {
    for (const id of CHIP_IDS) {
      const m = CHIP_MANIFEST[id];
      expect(m.rustPluginId).toEqual(expect.any(String));
      expect(m.defaultBaudRate).toEqual(expect.any(Number));
      expect(m.defaultBaudRate).toBeGreaterThan(0);
      expect(m.flashSize).toMatch(/^0x[0-9a-fA-F]+$/);
      expect(m.eraseRequires4KAlignment).toBe(true);
      // GD32H77X uses complete packages and exposes no standalone erase presets.
      if (id !== "gd32h77x")
        expect(Object.keys(m.erasePresets).length).toBeGreaterThan(0);
    }
  });

  it("ESP chips have fullChip preset", () => {
    for (const id of CHIP_IDS) {
      if (!id.startsWith("esp")) continue;
      const m = CHIP_MANIFEST[id];
      expect(m.erasePresets.fullChip).toBeDefined();
      expect(m.erasePresets.authInfo).toBeUndefined();
      expect(m.erasePresets.fullChipNoRf).toBeUndefined();
    }
  });

  it("Beken chips have authInfo and fullChipNoRf presets", () => {
    const bekenIds = (["bk7231n", "t2", "t3", "t5ai", "t9"] as const).filter(
      (id) => CHIP_IDS.includes(id),
    );
    for (const id of bekenIds) {
      const m = CHIP_MANIFEST[id];
      expect(m.erasePresets.authInfo).toBeDefined();
      expect(m.erasePresets.fullChipNoRf).toBeDefined();
    }
  });

  it("uses the 2 MiB T1 map and stops firmware erase before KVS and RF data", () => {
    const t1 = chipManifest("t1");
    expect(t1.flashSize).toBe("0x00200000");
    expect(t1.erasePresets.fullChipNoRf).toMatchObject({
      start: "0x00000000",
      end: "0x001D8000",
    });
    expect(t1.erasePresets.authInfo).toBeUndefined();
  });

  it("erase presets stay inside the chip's own flash map", () => {
    for (const id of CHIP_IDS) {
      const m = CHIP_MANIFEST[id];
      const size = Number(m.flashSize);
      for (const preset of Object.values(m.erasePresets)) {
        if (!preset) continue;
        expect(Number(preset.start)).toBeLessThan(size);
        expect(Number(preset.end)).toBeLessThanOrEqual(size);
      }
      const auth = m.erasePresets.authInfo;
      if (!auth) continue;
      // The KV / authorization partition always sits at the very top of flash
      // (last 8 KiB reserved for RF + net params). A preset copied from a
      // smaller chip's map would land mid-application and erase nothing useful.
      expect(Number(auth.end)).toBeGreaterThanOrEqual(size - 0x2000 - 1);
    }
  });

  it("erase presets have valid hex addresses", () => {
    for (const id of CHIP_IDS) {
      const m = CHIP_MANIFEST[id];
      for (const preset of Object.values(m.erasePresets)) {
        if (!preset) continue;
        expect(preset.start).toMatch(/^0x[0-9a-fA-F]+$/);
        expect(preset.end).toMatch(/^0x[0-9a-fA-F]+$/);
      }
    }
  });
});

describe("chipManifest", () => {
  it("returns manifest for known chip IDs", () => {
    const m = chipManifest("t5ai");
    expect(m.rustPluginId).toBe("T5AI");
    expect(m.defaultBaudRate).toBe(921600);
  });

  it("returns manifest for bk7231n", () => {
    const m = chipManifest("bk7231n");
    expect(m.rustPluginId).toBe("BK7231N");
  });

  it("returns manifest for gd32vw553", () => {
    const m = chipManifest("gd32vw553");
    expect(m.rustPluginId).toBe("GD32VW553");
    // Must stay in step with `default_baud` in crates/tyutool-cli/src/main.rs:
    // the RAM loader is told this rate and the host follows it.
    expect(m.defaultBaudRate).toBe(2000000);
    expect(m.flashSize).toBe("0x00400000");
  });

  it("returns manifest for rtl8711daf", () => {
    const m = chipManifest("rtl8711daf");
    expect(m.rustPluginId).toBe("RTL8711DAF");
    // Must stay in step with `default_baud` / `monitor_default_baud` in
    // crates/tyutool-cli/src/main.rs: flashing and the log both use the 1.5 Mbaud log UART.
    expect(m.defaultBaudRate).toBe(1500000);
    expect(m.defaultLogBaudRate).toBe(1500000);
    expect(m.flashSize).toBe("0x00400000");
  });

  it("returns manifest for ESP32 chips", () => {
    expect(chipManifest("esp32").rustPluginId).toBe("ESP32");
    expect(chipManifest("esp32c3").rustPluginId).toBe("ESP32C3");
    expect(chipManifest("esp32c6").rustPluginId).toBe("ESP32C6");
    expect(chipManifest("esp32p4").rustPluginId).toBe("ESP32P4");
    expect(chipManifest("esp32s3").rustPluginId).toBe("ESP32S3");
  });

  it("ESP chips have 460800 default baud", () => {
    for (const id of [
      "esp32",
      "esp32c3",
      "esp32c6",
      "esp32p4",
      "esp32s3",
    ] as const) {
      expect(chipManifest(id).defaultBaudRate).toBe(460800);
    }
  });

  it("throws for unknown chip ID", () => {
    expect(() => chipManifest("unknown_chip")).toThrow(
      "Unknown chip: unknown_chip",
    );
  });

  it("returns auth-only manifest for other", () => {
    const m = chipManifest("other");
    expect(m.rustPluginId).toBe("OTHER");
    expect(m.defaultAuthBaudRate).toBe(115200);
    expect(Object.keys(m.erasePresets)).toHaveLength(0);
  });
});

describe("rustPluginIdForChip", () => {
  it("maps known UI IDs to Rust plugin IDs", () => {
    expect(rustPluginIdForChip("t5ai")).toBe("T5AI");
    expect(rustPluginIdForChip("t9")).toBe("T9");
    expect(rustPluginIdForChip("t1")).toBe("T1");
    expect(rustPluginIdForChip("t2")).toBe("T2");
    expect(rustPluginIdForChip("bk7231n")).toBe("BK7231N");
    expect(rustPluginIdForChip("esp32")).toBe("ESP32");
    expect(rustPluginIdForChip("esp32c3")).toBe("ESP32C3");
    expect(rustPluginIdForChip("esp32p4")).toBe("ESP32P4");
    expect(rustPluginIdForChip("esp32s3")).toBe("ESP32S3");
    expect(rustPluginIdForChip("rtl8711daf")).toBe("RTL8711DAF");
  });

  it("maps auth-only other via manifest", () => {
    expect(rustPluginIdForChip("other")).toBe("OTHER");
  });

  it("falls back to uppercase for unknown IDs", () => {
    expect(rustPluginIdForChip("new-chip")).toBe("NEWCHIP");
    expect(rustPluginIdForChip("abc")).toBe("ABC");
  });

  it("accepts the legacy t5 / T5 id and routes it to T5AI", () => {
    expect(rustPluginIdForChip("t5")).toBe("T5AI");
    expect(rustPluginIdForChip("T5")).toBe("T5AI");
  });
});

describe("chipManifest legacy alias", () => {
  it("returns the t5ai manifest when called with the legacy t5 id", () => {
    expect(chipManifest("t5")).toBe(chipManifest("t5ai"));
    expect(chipManifest("T5")).toBe(chipManifest("t5ai"));
  });
});
