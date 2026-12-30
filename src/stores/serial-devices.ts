import { defineStore } from "pinia";
import { ref, shallowRef } from "vue";
import {
  indexDevices,
  type Slot,
  type Bindings,
} from "@/features/serial-devices/identity";
import type { TauriSerialPortRow as Row } from "@/utils/serial-port-label";

const storage = "tyutool-serial-devices.v1";

export const useSerialDevicesStore = defineStore("serial-devices", () => {
  const rows = shallowRef<Row[]>([]);
  const keys = shallowRef(new Map<string, string>());
  const conflicts = new Set<string>();
  const bindings = ref<Bindings>({});
  try {
    const saved = JSON.parse(localStorage.getItem(storage) ?? "{}");
    for (const id of saved.conflicts ?? [])
      if (typeof id === "string") conflicts.add(id);
  } catch {
    // Ignore unreadable storage; conflicts will be re-detected on scan.
  }
  function persist() {
    try {
      localStorage.setItem(
        storage,
        JSON.stringify({ conflicts: [...conflicts] }),
      );
    } catch {
      // Ignore storage write failures (private mode / quota).
    }
  }
  function scan(ports: Row[]) {
    const count = conflicts.size;
    const next = indexDevices(ports, conflicts);
    if (conflicts.size !== count) persist();
    keys.value = next;
    rows.value = ports;
  }
  function resolve(slot: Slot, path: string) {
    const id = bindings.value[slot];
    if (!id) return path;
    return (
      rows.value.find((row) => keys.value.get(row.path) === id)?.path ?? ""
    );
  }
  function mismatch(slot: Slot, path: string) {
    return !!bindings.value[slot] && (!path || resolve(slot, path) !== path);
  }
  function choose(slot: Slot, path: string) {
    bindings.value[slot] = keys.value.get(path);
  }
  // Compare two observations of the same port. USB metadata can disprove a
  // match without a stable serial number, but must never be used to select
  // or persist a device.
  function adapterIdentity(path: string) {
    const key = keys.value.get(path);
    if (key) return key;
    const row = rows.value.find((device) => device.path === path);
    return (
      row &&
      JSON.stringify([row.usbVid, row.usbPid, row.usbSerial, row.usbInterface])
    );
  }
  return {
    rows,
    keys,
    bindings,
    scan,
    adapterIdentity,
    resolve,
    mismatch,
    choose,
  };
});
