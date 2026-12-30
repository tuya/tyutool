import type { Bindings } from "@/features/serial-devices/identity";
import {
  isProjectPath,
  relativeFirmware,
  resolveFirmware,
} from "./project-paths";
import { isTauriRuntime } from "@/runtime";
import {
  parseFlashWorkspaceJson,
  type FlashWorkspaceSerialized,
} from "./flash-workspace";
import {
  parseSerialDebugWorkspace,
  type SerialDebugWorkspaceSerialized,
} from "./serial-debug-workspace";

export interface Workspace {
  flash: FlashWorkspaceSerialized;
  serial: SerialDebugWorkspaceSerialized;
}
export interface ProjectOptions {
  root?: string;
  afterFlash?: { port: string; baud: number | null; navigate: boolean };
}

export interface Project extends ProjectOptions {
  devices?: Bindings;
  id: string;
  name: string;
  note: string;
  usedAt: number;
  flash: Omit<
    Workspace["flash"],
    "authorizeUuid" | "authorizeAuthKey" | "rememberAuth"
  >;
  serial: Omit<Workspace["serial"], "sendHistory">;
  favorites: Workspace["serial"]["sendHistory"];
}
export interface Library {
  v: 1;
  active: string | null;
  projects: Project[];
}

const key = "tyutool-projects-v1";

export function projectSettings(data: Workspace, root = "") {
  // Allowlist configuration so new credential fields cannot leak into a profile.
  const flash = {
    v: data.flash.v,
    activeTab: data.flash.activeTab,
    selectedSerialPort: data.flash.selectedSerialPort,
    selectedBaudRate: data.flash.selectedBaudRate,
    authBaudRate: data.flash.authBaudRate,
    swdSettings: data.flash.swdSettings && { ...data.flash.swdSettings },
    selectedChipId: data.flash.selectedChipId,
    flashSegments: data.flash.flashSegments.map((s) => ({
      ...s,
      firmwarePath: relativeFirmware(root, s.firmwarePath),
    })),
    activeSegmentIndex: data.flash.activeSegmentIndex,
    eraseAdvancedOpen: data.flash.eraseAdvancedOpen,
    eraseStartAddr: data.flash.eraseStartAddr,
    eraseEndAddr: data.flash.eraseEndAddr,
    readStartAddr: data.flash.readStartAddr,
    readEndAddr: data.flash.readEndAddr,
    readDir: data.flash.readDir,
    readFileName: data.flash.readFileName,
    readFileNameModified: data.flash.readFileNameModified,
  };
  const { sendHistory, ...serial } = data.serial;
  const favorites = sendHistory
    .filter((x) => x.favorite)
    .map((x) => ({ ...x, lastSentAt: null, sendCount: 0 }));
  return { flash, serial, favorites };
}

export function restoreProject(project: Project): Workspace {
  return {
    flash: {
      ...project.flash,
      flashSegments: project.flash.flashSegments.map((s) => ({
        ...s,
        firmwarePath: resolveFirmware(project.root ?? "", s.firmwarePath),
      })),
      authorizeUuid: "",
      authorizeAuthKey: "",
      rememberAuth: false,
    },
    serial: {
      ...project.serial,
      sendHistory: project.favorites.map((x) => ({ ...x })),
    },
  };
}

// Python, device packs and probe serial numbers belong to the local machine.
function portableSwd(settings: FlashWorkspaceSerialized["swdSettings"]) {
  if (!settings) return undefined;
  return {
    backend: settings.backend,
    frequency: settings.frequency,
    python: "",
    pack: "",
    probeId: "auto",
  };
}

export function exportProject(p: Project) {
  return JSON.stringify(
    {
      v: 1,
      name: p.name,
      note: p.note,
      flash: {
        ...p.flash,
        swdSettings: portableSwd(p.flash.swdSettings),
        readDir: "",
        readFileName: "",
        readFileNameModified: false,
        flashSegments: p.flash.flashSegments.map((s) => ({
          ...s,
          firmwarePath:
            p.root && isProjectPath(s.firmwarePath) ? s.firmwarePath : "",
          sha256: undefined,
        })),
      },
      serial: { ...p.serial, autoSave: false, autoSaveDir: "" },
    },
    null,
    2,
  );
}

function parseProject(value: unknown, portable = false): Project {
  if (!value || typeof value !== "object") throw Error("invalid project");
  const p = value as Record<string, unknown>;
  if (
    typeof p.name !== "string" ||
    !p.name.trim() ||
    p.name.trim().length > 48 ||
    (portable && p.v !== 1)
  )
    throw Error("invalid project");
  const flash = parseFlashWorkspaceJson(JSON.stringify(p.flash));
  const serial = parseSerialDebugWorkspace({
    ...(p.serial as object),
    sendHistory: portable ? [] : p.favorites,
  });
  if (!flash || !serial) throw Error("invalid workspace");
  if (portable) {
    flash.swdSettings = portableSwd(flash.swdSettings);
    flash.readDir = "";
    flash.readFileName = "tyutool_read_" + flash.selectedChipId + ".bin";
    flash.readFileNameModified = false;
    flash.flashSegments.forEach((s) => {
      s.id = crypto.randomUUID();
      if (!isProjectPath(s.firmwarePath)) s.firmwarePath = "";
      delete s.sha256;
    });
    serial.autoSave = false;
    serial.autoSaveDir = "";
  }
  const options: ProjectOptions = {};
  if (!portable) {
    if (typeof p.root === "string" && p.root) options.root = p.root;
    const rule = p.afterFlash as
      Partial<NonNullable<ProjectOptions["afterFlash"]>> | undefined;
    if (
      rule &&
      typeof rule.port === "string" &&
      typeof rule.navigate === "boolean" &&
      (rule.baud === null ||
        (typeof rule.baud === "number" &&
          Number.isInteger(rule.baud) &&
          rule.baud > 0 &&
          rule.baud <= 0xffffffff))
    ) {
      options.afterFlash = {
        port: rule.port,
        baud: rule.baud,
        navigate: rule.navigate,
      };
    }
  }
  const devices: Bindings = {};
  if (!portable && p.devices && typeof p.devices === "object") {
    for (const slot of ["flash", "debug", "afterFlash"] as const) {
      const id = (p.devices as Bindings)[slot];
      if (typeof id === "string" && id) devices[slot] = id;
    }
  }
  const id = portable ? crypto.randomUUID() : p.id;
  if (typeof id !== "string" || !id) throw Error("invalid id");
  return {
    id,
    name: p.name.trim(),
    note: typeof p.note === "string" ? p.note.slice(0, 180) : "",
    usedAt: !portable && typeof p.usedAt === "number" ? p.usedAt : 0,
    ...projectSettings({ flash, serial }),
    ...options,
    devices,
  };
}
export function importProject(raw: string) {
  return parseProject(JSON.parse(raw), true);
}
export async function loadLibrary(): Promise<Library> {
  let raw;
  if (isTauriRuntime()) {
    const { Store } = await import("@tauri-apps/plugin-store");
    raw = await (await Store.load("settings.json")).get<string>(key);
  } else raw = localStorage.getItem(key);
  if (raw == null) return { v: 1, active: null, projects: [] };
  const book = JSON.parse(raw);
  if (book?.v !== 1 || !Array.isArray(book.projects))
    throw Error("invalid library");
  const projects: Project[] = book.projects.map((p: unknown) =>
    parseProject(p),
  );
  if (new Set(projects.map((p) => p.id)).size !== projects.length)
    throw Error("duplicate id");
  return {
    v: 1,
    projects,
    active: projects.some((p) => p.id === book.active) ? book.active : null,
  };
}
export async function saveLibrary(data: Library) {
  const raw = JSON.stringify(data);
  if (isTauriRuntime()) {
    const { Store } = await import("@tauri-apps/plugin-store");
    const store = await Store.load("settings.json");
    await store.set(key, raw);
    await store.save();
  } else localStorage.setItem(key, raw);
}

export async function downloadProject(p: Project) {
  const json = exportProject(p);
  const name = p.name.replace(/[^\p{Letter}\p{Number}_-]/gu, "_") + ".json";
  if (!isTauriRuntime()) {
    const link = document.createElement("a");
    const url = URL.createObjectURL(
      new Blob([json], { type: "application/json" }),
    );
    link.href = url;
    link.download = name;
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
    return;
  }
  const { save } = await import("@tauri-apps/plugin-dialog");
  const path = await save({
    defaultPath: name,
    filters: [{ name: "JSON", extensions: ["json"] }],
  });
  if (!path) return;
  // Reuse the desktop's atomic export writer for a single text chunk.
  const { invoke } = await import("@tauri-apps/api/core");
  await invoke("register_dialog_path", { path });
  const id = await invoke<string>("begin_serial_export", { path });
  let commit = false;
  try {
    await invoke("write_serial_export", { id, chunk: json });
    commit = true;
  } finally {
    await invoke("finish_serial_export", { id, commit });
  }
}
