import { useSerialDevicesStore } from "./serial-devices";
import { defineStore } from "pinia";
import { computed, ref, shallowRef, watch } from "vue";
import { useBatchFlashAuthStore } from "./batch-flash-auth";
import { folderPath, isProjectPath } from "./project-paths";
import { useFlashStore } from "./flash";
import { useSerialDebugStore } from "./serial-debug";
import { usePortManagerStore } from "./port-manager";
import {
  loadFlashWorkspaceFromStorage,
  saveFlashWorkspaceToStorage,
} from "./flash-workspace";
import {
  loadSerialDebugWorkspace,
  saveSerialDebugWorkspace,
} from "./serial-debug-workspace";
import {
  loadLibrary,
  saveLibrary,
  projectSettings,
  restoreProject,
  type Library,
  type Project,
  type ProjectOptions,
  type Workspace,
} from "./project-workspace";

export const useProjectsStore = defineStore("projects", () => {
  const devices = useSerialDevicesStore();
  const library = shallowRef<Library>({ v: 1, active: null, projects: [] });
  const current = computed(() =>
    library.value.projects.find((p) => p.id === library.value.active),
  );
  const ready = ref(false),
    switching = ref(false),
    failed = ref(false);
  const blocked = computed(() => {
    const f = useFlashStore(),
      s = useSerialDebugStore();
    return (
      useBatchFlashAuthStore().isBusy ||
      f.busy ||
      f.connected ||
      s.open ||
      s.opening ||
      s.sending ||
      s.pendingResume ||
      !!s.retryPort ||
      usePortManagerStore().hasClaims() ||
      f.flashSegments.some((seg) => seg.inspecting)
    );
  });
  // Resolve only while idle. Scans also run while a job owns the port.
  watch(
    () => [
      devices.rows,
      ready.value,
      switching.value,
      current.value?.id,
      useFlashStore().busy,
      useFlashStore().connected,
      useSerialDebugStore().open,
      useSerialDebugStore().opening,
    ],
    () => {
      if (!current.value || switching.value || !ready.value) return;
      const flash = useFlashStore(),
        serial = useSerialDebugStore();
      const target = devices.resolve("flash", flash.selectedSerialPort);
      if (
        target &&
        !flash.busy &&
        !flash.connected &&
        flash.selectedSerialPort !== "auto"
      )
        flash.selectedSerialPort = target;
      const debug = devices.resolve("debug", serial.port);
      if (
        debug &&
        !serial.open &&
        !serial.opening &&
        !serial.retryPort &&
        !serial.pendingResume
      )
        serial.port = debug;
      const rule = current.value.afterFlash;
      if (rule?.port && !flash.busy) {
        const mapped = devices.resolve("afterFlash", rule.port);
        if (mapped && mapped !== rule.port) void autosave("flash");
      }
    },
  );
  function selectPort(slot: "flash" | "debug", path: string) {
    if (slot === "flash") useFlashStore().selectedSerialPort = path;
    else useSerialDebugStore().port = path;
    if (current.value) {
      devices.choose(slot, path);
      void autosave(slot === "flash" ? "flash" : "serial");
    }
  }
  const unreadable = ref(false);
  let free: Workspace;
  // Browser File objects are scoped to this session. Never serialize their contents.
  const files = new Map<string | null, (File | null)[]>();
  let writes = Promise.resolve();
  function snapshot(): Workspace {
    return {
      flash: useFlashStore().buildWorkspaceSnapshot(),
      serial: useSerialDebugStore().buildWorkspaceSnapshot(),
    };
  }
  function capture() {
    const data = snapshot();
    files.set(
      library.value.active,
      useFlashStore().flashSegments.map((s) => s.firmwareFile),
    );
    if (!current.value) free = data;
    return data;
  }
  function updated(data: Workspace) {
    const book = library.value;
    return {
      ...book,
      projects: book.projects.map((p) =>
        p.id === book.active
          ? {
              ...p,
              ...projectSettings(data, p.root),
              devices: { ...devices.bindings },
              afterFlash: p.afterFlash && {
                ...p.afterFlash,
                port:
                  devices.resolve("afterFlash", p.afterFlash.port) ||
                  p.afterFlash.port,
              },
            }
          : p,
      ),
    };
  }
  // Serialize Tauri writes. A pending debounce reads the current pair of stores,
  // never a captured payload from a different project.
  function autosave(part: "flash" | "serial") {
    if (switching.value || !ready.value) return Promise.resolve();
    const data = snapshot();
    const named = !!current.value;
    if (named) library.value = updated(data);
    const book = library.value;
    writes = writes
      .then(async () => {
        if (named) await saveLibrary(book);
        else if (part === "flash")
          await saveFlashWorkspaceToStorage(data.flash, true);
        else await saveSerialDebugWorkspace(data.serial, true);
        if (!unreadable.value) failed.value = false;
      })
      .catch(() => {
        failed.value = true;
      });
    return writes;
  }
  async function apply(p?: Project) {
    const f = useFlashStore(),
      s = useSerialDebugStore();
    const data = p ? restoreProject(p) : free;
    f.projectMode = !!p;
    f.projectRoot = p?.root ?? "";
    s.autoReconnect = false;
    s.sendInput = "";
    s.sendError = null;
    s.clearRebootTarget();
    s.closeHexPopup();
    await f.loadWorkspace(data.flash, files.get(p?.id ?? null));
    await s.loadWorkspace(data.serial);
  }
  async function initialize() {
    const f = useFlashStore(),
      s = useSerialDebugStore();
    try {
      library.value = await loadLibrary();
      devices.bindings = { ...current.value?.devices };
    } catch {
      unreadable.value = true;
      failed.value = true;
    }
    if (current.value) {
      free = {
        flash:
          (await loadFlashWorkspaceFromStorage()) ?? f.buildWorkspaceSnapshot(),
        serial:
          (await loadSerialDebugWorkspace()) ?? s.buildWorkspaceSnapshot(),
      };
      await apply(current.value);
    } else {
      await f.loadWorkspace();
      await s.loadWorkspace();
      free = snapshot();
    }
    ready.value = true;
    f.startWorkspacePersistence(() => autosave("flash"));
    s.startWorkspacePersistence(() => autosave("serial"));
  }
  async function change(
    edit: (book: Library, data: Workspace) => Library,
    picked?: { id: string; matches: (File | null)[] },
  ) {
    if (unreadable.value || !ready.value || switching.value || blocked.value)
      return false;
    switching.value = true;
    try {
      await writes;
      if (blocked.value) return false;
      const data = capture();
      const before = updated(data);
      const next = edit(before, data);
      const linked = picked && next.projects.find((p) => p.id === picked.id);
      const attachments = linked?.flash.flashSegments.map((seg, i) => {
        const file = picked?.matches[i];
        if (file) {
          seg.firmwarePath = folderPath(file);
          return file;
        }
        // Never reuse the previous folder's File for a missing relative name.
        return isProjectPath(seg.firmwarePath)
          ? null
          : (files.get(linked.id)?.[i] ?? null);
      });
      if (next.active !== before.active && !before.active) {
        await saveFlashWorkspaceToStorage(data.flash, true);
        await saveSerialDebugWorkspace(data.serial, true);
      }
      if (blocked.value) return false;
      await saveLibrary(next);
      if (linked && attachments) files.set(linked.id, attachments);
      library.value = next;
      devices.bindings = { ...current.value?.devices };
      if (next.active !== before.active) {
        useFlashStore().resetFlash(false);
        await apply(current.value);
      } else if (
        current.value &&
        (picked?.id === next.active ||
          current.value.root !==
            before.projects.find((p) => p.id === before.active)?.root)
      ) {
        const f = useFlashStore();
        f.resetFlash(false);
        f.projectRoot = current.value.root ?? "";
        await f.loadWorkspace(
          restoreProject(current.value).flash,
          files.get(current.value.id),
        );
      }
      failed.value = false;
      return true;
    } catch {
      failed.value = true;
      return false;
    } finally {
      switching.value = false;
    }
  }
  function select(id: string | null) {
    if (id === library.value.active) return Promise.resolve(true);
    if (id !== null && !library.value.projects.some((p) => p.id === id))
      return Promise.resolve(false);
    return change((book) => ({
      ...book,
      active: id,
      projects: book.projects.map((p) =>
        p.id === id ? { ...p, usedAt: Date.now() } : p,
      ),
    }));
  }
  function create(
    name: string,
    note: string,
    options: ProjectOptions = {},
    matches?: (File | null)[],
  ) {
    const id = crypto.randomUUID();
    return change(
      (book, data) => {
        files.set(id, files.get(book.active) ?? []);
        return {
          ...book,
          active: id,
          projects: [
            {
              id,
              name,
              note,
              usedAt: Date.now(),
              ...options,
              devices: {
                flash:
                  devices.bindings.flash ??
                  devices.keys.get(data.flash.selectedSerialPort),
                debug:
                  devices.bindings.debug ?? devices.keys.get(data.serial.port),
                afterFlash:
                  options.afterFlash?.port &&
                  options.afterFlash.port === current.value?.afterFlash?.port
                    ? (devices.bindings.afterFlash ??
                      devices.keys.get(options.afterFlash.port))
                    : devices.keys.get(options.afterFlash?.port ?? ""),
              },
              ...projectSettings(
                {
                  ...data,
                  flash: useFlashStore().buildWorkspaceSnapshot(true),
                },
                options.root,
              ),
            },
            ...book.projects,
          ],
        };
      },
      matches ? { id, matches } : undefined,
    );
  }
  function rename(
    id: string,
    name: string,
    note: string,
    options?: ProjectOptions,
    matches?: (File | null)[],
  ) {
    return change(
      (book) => ({
        ...book,
        projects: book.projects.map((p) => {
          if (p.id !== id) return p;
          if (!options) return { ...p, name, note };
          // Preserve existing relative names when relocating. Clearing the
          // folder pins them to the last resolved absolute paths.
          const data = restoreProject(
            options.root && p.root ? { ...p, root: options.root } : p,
          );
          return {
            ...p,
            name,
            note,
            ...options,
            devices: {
              ...p.devices,
              afterFlash:
                options.afterFlash?.port === p.afterFlash?.port
                  ? p.devices?.afterFlash
                  : devices.keys.get(options.afterFlash?.port ?? ""),
            },
            ...projectSettings(data, options.root),
          };
        }),
      }),
      matches ? { id, matches } : undefined,
    );
  }
  function addImported(p: Project, matches?: (File | null)[]) {
    return change(
      (book) => ({ ...book, projects: [p, ...book.projects] }),
      matches ? { id: p.id, matches } : undefined,
    );
  }
  async function remove(id: string) {
    const ok = await change((book) => ({
      ...book,
      active: book.active === id ? null : book.active,
      projects: book.projects.filter((p) => p.id !== id),
    }));
    if (ok) files.delete(id);
    return ok;
  }
  function preview(id: string | null) {
    if (id === library.value.active) return snapshot();
    const p = library.value.projects.find((p) => p.id === id);
    return p ? restoreProject(p) : free;
  }
  return {
    library,
    current,
    ready,
    unreadable,
    failed,
    switching,
    blocked,
    initialize,
    selectPort,
    preview,
    select,
    create,
    rename,
    remove,
    addImported,
  };
});
