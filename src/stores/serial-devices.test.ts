// @vitest-environment happy-dom
import { beforeEach, it, expect } from "vitest";
import { createPinia } from "pinia";
import { useSerialDevicesStore } from "./serial-devices";

const port = {
  path: "COM1",
  usbVid: 0x1a86,
  usbPid: 0x7523,
  usbSerial: "BOARD-01",
};
beforeEach(() => localStorage.clear());

it.each(["", "000000", "UNKNOWN", undefined])(
  "ignores missing or placeholder %s serial numbers for project bindings",
  (usbSerial) => {
    const devices = useSerialDevicesStore(createPinia());
    const row = { ...port, usbSerial };
    devices.scan([row]);
    devices.choose("flash", row.path);
    expect(devices.keys.size).toBe(0);
    expect(devices.bindings.flash).toBeUndefined();
    expect(devices.resolve("flash", row.path)).toBe(row.path);
    expect(devices.mismatch("flash", row.path)).toBe(false);
  },
);
it("keeps a known collision blocked after reload even if only one adapter remains", () => {
  const devices = useSerialDevicesStore(createPinia());
  devices.scan([port]);
  devices.choose("flash", port.path);
  const other = { ...port, path: "COM2" };
  devices.scan([other, port]);
  expect(devices.resolve("flash", port.path)).toBe("");
  expect(devices.mismatch("flash", port.path)).toBe(true);
  const restored = useSerialDevicesStore(createPinia());
  restored.bindings = { ...devices.bindings };
  restored.scan([other]);
  expect(restored.keys.size).toBe(0);
  expect(restored.resolve("flash", port.path)).toBe("");
  expect(restored.mismatch("flash", port.path)).toBe(true);
});
it("requires the interface for dual adapters and preserves interface zero", () => {
  const devices = useSerialDevicesStore(createPinia());
  const dual = { ...port, usbPid: 0x55d2 };
  devices.scan([dual]);
  expect(devices.keys.size).toBe(0);
  const row = { ...dual, usbInterface: 0 };
  devices.scan([row]);
  devices.choose("debug", row.path);
  devices.scan([{ ...row, usbInterface: 2 }]);
  expect(devices.resolve("debug", row.path)).toBe("");
  devices.scan([{ ...row, path: "COM12" }]);
  expect(devices.resolve("debug", row.path)).toBe("COM12");
});
