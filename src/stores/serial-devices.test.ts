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
const mark = { name: "Bench", role: "log" } as const;
beforeEach(() => localStorage.clear());

it.each(["", "000000", "UNKNOWN", undefined])(
  "keeps %s serial labels only until disconnect",
  (usbSerial) => {
    const devices = useSerialDevicesStore(createPinia());
    const row = { ...port, usbSerial };
    devices.scan([row]);
    devices.save(row, mark);
    expect(devices.keys.size).toBe(0);
    expect(devices.marks.get(devices.markId(row))).toEqual(mark);
    expect(JSON.stringify(localStorage)).not.toContain(mark.name);
    devices.scan([]);
    devices.scan([row]);
    expect(devices.marks.size).toBe(0);
  },
);
it("keeps a known collision blocked after reload even if only one adapter remains", () => {
  const devices = useSerialDevicesStore(createPinia());
  devices.scan([port]);
  devices.choose("flash", port.path);
  devices.save(port, mark);
  const other = { ...port, path: "COM2" };
  devices.scan([other, port]);
  expect(devices.resolve("flash", port.path)).toBe("");
  const restored = useSerialDevicesStore(createPinia());
  restored.bindings = { ...devices.bindings };
  restored.scan([other]);
  expect(restored.ambiguous(other)).toBe(true);
  expect(restored.resolve("flash", port.path)).toBe("");
  expect(restored.marks.has(restored.markId(other))).toBe(false);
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
