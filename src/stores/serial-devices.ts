import { defineStore } from "pinia";
import { ref, shallowRef } from "vue";
import {
  adapter,
  indexDevices,
  type Slot,
  type Bindings,
  type Mark,
} from "@/features/serial-devices/identity";
import {
  formatSerialPortLabel,
  type TauriSerialPortRow as Row,
} from "@/utils/serial-port-label";

const storage = "tyutool-serial-devices.v1";

export const useSerialDevicesStore = defineStore("serial-devices", () => {
  const rows = shallowRef<Row[]>([]);
  const keys = shallowRef(new Map<string, string>());
  const marks = ref(new Map<string, Mark>());
  const conflicts = new Set<string>();
  const failed = ref(false);
  const bindings = ref<Bindings>({});
  try {
    const saved = JSON.parse(localStorage.getItem(storage) ?? "{}");
    for (const id of saved.conflicts ?? [])
      if (typeof id === "string") conflicts.add(id);
    for (const [id, mark] of saved.marks ?? [])
      if (
        typeof id === "string" &&
        typeof mark?.name === "string" &&
        ["", "log", "flash_auth"].includes(mark.role)
      )
        marks.value.set(id, mark);
  } catch {
    failed.value = true;
  }
  function persist() {
    try {
      localStorage.setItem(
        storage,
        JSON.stringify({
          marks: [...marks.value].filter(
            ([key]) => !key.startsWith("session:"),
          ),
          conflicts: [...conflicts],
        }),
      );
      failed.value = false;
    } catch {
      failed.value = true;
    }
  }
  function scan(ports: Row[]) {
    const count = conflicts.size;
    const next = indexDevices(ports, conflicts);
    if (conflicts.size !== count) persist();
    for (const old of rows.value) {
      if (!ports.some((p) => sessionId(p) === sessionId(old)))
        marks.value.delete(sessionId(old));
    }
    keys.value = next;
    rows.value = ports;
  }
  function sessionId(row: Row) {
    return (
      "session:" +
      JSON.stringify([
        row.path,
        row.usbVid,
        row.usbPid,
        row.usbSerial,
        row.usbInterface,
        row.name,
      ])
    );
  }
  function markId(row: Row) {
    return keys.value.get(row.path) ?? sessionId(row);
  }
  function ambiguous(row: Row) {
    return conflicts.has(adapter(row) ?? "");
  }
  function save(row: Row, mark: Mark) {
    const id = markId(row);
    if (mark.name || mark.role) marks.value.set(id, { ...mark });
    else marks.value.delete(id);
    persist();
  }
  function label(row: Row, t: (key: string) => string) {
    const m = marks.value.get(markId(row));
    return formatSerialPortLabel(
      m
        ? { ...row, name: m.name || row.name, portRole: m.role || row.portRole }
        : row,
      t,
    );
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
  return {
    rows,
    keys,
    bindings,
    failed,
    marks,
    scan,
    save,
    markId,
    ambiguous,
    label,
    resolve,
    mismatch,
    choose,
  };
});
