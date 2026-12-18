import type { TauriSerialPortRow as Row } from "@/utils/serial-port-label";

export type Slot = "flash" | "debug" | "afterFlash";
export type Bindings = Partial<Record<Slot, string>>;
export type Mark = { name: string; role: "" | "log" | "flash_auth" };

function valid(value: unknown, max: number): value is number {
  return (
    typeof value === "number" &&
    Number.isInteger(value) &&
    value >= 0 &&
    value <= max
  );
}

// These fields describe the USB adapter, never the target MCU. Preserve serial
// case and interface zero. A plain COM number is not a persistent identifier.
export function adapter(row: Row) {
  const serial = row.usbSerial?.trim();
  if (
    !serial ||
    /^(0+|f+|unknown|none|n\/a|123456(78(90)?)?)$/i.test(serial) ||
    !valid(row.usbVid, 65535) ||
    !row.usbVid ||
    !valid(row.usbPid, 65535)
  )
    return;
  return JSON.stringify([row.usbVid, row.usbPid, serial]);
}

export function indexDevices(rows: Row[], conflicts: Set<string>) {
  const groups = new Map<string, Row[]>();
  for (const row of rows) {
    const key = adapter(row);
    if (!key) continue;
    const group = groups.get(key) ?? [];
    group.push(row);
    groups.set(key, group);
  }
  const keys = new Map<string, string>();
  for (const [key, group] of groups) {
    const interfaces = group.map((p) => p.usbInterface);
    if (
      group.length > 1 &&
      (interfaces.some((n) => !valid(n, 255)) ||
        new Set(interfaces).size !== group.length)
    )
      conflicts.add(key);
    if (conflicts.has(key)) continue;
    for (const row of group) {
      if (row.usbInterface != null && !valid(row.usbInterface, 255)) continue;
      // The known dual-interface probe is ambiguous if the driver hides MI.
      if (
        row.usbInterface == null &&
        row.usbVid === 0x1a86 &&
        row.usbPid === 0x55d2
      )
        continue;
      keys.set(row.path, JSON.stringify([key, row.usbInterface ?? null]));
    }
  }
  return keys;
}
