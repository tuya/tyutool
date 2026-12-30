import { useSerialDevicesStore } from "@/stores/serial-devices";
import { serialPortDiscovery } from "@/features/serial-port-indicators/discovery";
import { computed, nextTick, ref, watch } from "vue";
import { i18n } from "@/i18n";
import {
  AUTH_CHIP_IDS,
  AUTH_ONLY_CHIP_ID,
  BAUD_RATE_OPTIONS,
  CHIP_IDS,
  DEFAULT_CHIP_ID,
  isPortFreeChipId,
} from "@/features/firmware-flash/constants";
import {
  chipManifest,
  erasePresetLabelKey,
  rustPluginIdForChip,
} from "@/features/firmware-flash/chip-manifests";
import { wslDistribution } from "@/features/firmware-flash/wsl-path";
import { useFlashLog } from "@/features/firmware-flash/useFlashLog";
import { useFlashProgress } from "@/features/firmware-flash/useFlashProgress";
import { useFlashConnection } from "@/features/firmware-flash/useFlashConnection";
import { useSwdConnection } from "@/features/firmware-flash/useSwdConnection";
import {
  inspectFirmware,
  planFlash,
} from "@/features/firmware-flash/flash-plan";
import { validateOperation } from "@/features/firmware-flash/validate-operation";
import { triggerBrowserDownload } from "@/features/firmware-flash/browser-download";
import { usePortManagerStore } from "@/stores/port-manager";
import type {
  FlashJobPayload,
  FlashProgressPayload,
} from "@/features/firmware-flash/flash-ipc-types";
import { getRuntime, isTauriRuntime } from "@/runtime";
import { platform } from "../platform";
import {
  alignedExclusiveEraseRange4K,
  exclusiveEraseRangeNeeds4KAlignment,
  formatAddrHex,
  formatBigIntAddrHex,
  parseHexAddr,
} from "@/features/firmware-flash/hex";
import {
  addTimestampSuffix,
  formatDuration,
} from "@/features/firmware-flash/utils";
import type {
  ErasePresetKind,
  FlashSegment,
  OpKind,
} from "@/features/firmware-flash/types";
import { showConfirmDialog } from "@/composables/confirmDialog";
import { rLog } from "@/utils/log";
import { defineStore } from "pinia";
import { wsTransport } from "@/transport/ws-transport";
import type { WsProgressEvent } from "@/transport/ws-transport";
import {
  loadFlashWorkspaceFromStorage,
  saveFlashWorkspaceToStorage,
  WORKSPACE_VERSION,
  type FlashWorkspaceSerialized,
} from "@/stores/flash-workspace";

function createDebounced(fn: () => void, ms: number): () => void {
  let t: ReturnType<typeof setTimeout> | null = null;
  return () => {
    if (t !== null) {
      clearTimeout(t);
    }
    t = setTimeout(() => {
      t = null;
      fn();
    }, ms);
  };
}

export const useFlashStore = defineStore("flash", () => {
  const t = i18n.global.t;

  /** When true, `selectedChipId` watch skips side effects (used during workspace restore). */
  const workspaceRestoreMuted = ref(false);
  let workspacePersistStarted = false;

  const activeTab = ref<OpKind>("flash");
  const connected = ref(false);
  const selectedSerialPort = ref("");
  const selectedBaudRate = ref<number>(
    chipManifest(DEFAULT_CHIP_ID).defaultBaudRate,
  );
  /** Baud rate for TuyaOpen UART authorization — independent of flash/erase/read baud. */
  const selectedAuthBaudRate = ref<number>(
    chipManifest(DEFAULT_CHIP_ID).defaultAuthBaudRate,
  );
  const selectedChipId = ref<string>(DEFAULT_CHIP_ID);
  const supportsFlashRead = computed(
    () => chipManifest(selectedChipId.value).supportsFlashRead,
  );
  const {
    flashBackend,
    swdPython,
    swdPack,
    swdFrequency,
    swdProbeId,
    swdProbes,
    swdRefreshing,
    swdError,
    refreshSwdProbes,
  } = useSwdConnection();
  /** Last flash-capable chip — restored when leaving authorize tab with "other" selected. */
  const lastFlashChipId = ref<string>(DEFAULT_CHIP_ID);

  const flashSegments = ref<FlashSegment[]>([
    {
      id: Math.random().toString(36).substring(2, 9),
      firmwarePath: "",
      firmwareFile: null,
      startAddr: "0x00000000",
      endAddr: "0x00000000",
    },
  ]);
  // Keep additional segments available when switching back to another chip.
  const operationSegments = computed(() =>
    selectedChipId.value === "gd32h77x"
      ? flashSegments.value.slice(0, 1)
      : flashSegments.value,
  );
  const fileSelection = ref(0);
  const activeSegmentIndex = ref(0);

  const fileInputRef = ref<HTMLInputElement | null>(null);
  const eraseAdvancedOpen = ref(false);

  const flashStartAddr = computed({
    get: () => flashSegments.value[0].startAddr,
    set: (val) => {
      flashSegments.value[0].startAddr = val;
    },
  });
  const flashEndAddr = computed({
    get: () => flashSegments.value[0].endAddr,
    set: (val) => {
      flashSegments.value[0].endAddr = val;
    },
  });
  const firmwarePath = computed({
    get: () => flashSegments.value[0].firmwarePath,
    set: (val) => {
      flashSegments.value[0].firmwarePath = val;
    },
  });
  const firmwareFile = computed({
    get: () => flashSegments.value[0].firmwareFile,
    set: (val) => {
      flashSegments.value[0].firmwareFile = val;
    },
  });

  const eraseStartAddr = ref("0x00000000");
  const eraseEndAddr = ref("0x00000000");
  const readStartAddr = ref("0x00000000");
  const readEndAddr = ref(chipManifest(DEFAULT_CHIP_ID).flashSize);
  const readDir = ref("");
  const readFileName = ref(
    `tyutool_read_${selectedChipId.value.toLowerCase()}.bin`,
  );
  const readFileNameModified = ref(false);
  const authorizeUuid = ref("");
  const authorizeAuthKey = ref("");
  /** Opt-in: only when true are authorizeUuid/authorizeAuthKey persisted. */
  const rememberAuth = ref(false);
  const projectMode = ref(false);
  const projectRoot = ref("");
  const autoConnected = ref(false);

  let progressTimer: ReturnType<typeof setInterval> | null = null;
  let unlistenFlash: (() => void) | undefined;
  let operationStartTime: number | null = null;

  const {
    logLines,
    logScrollRef,
    lockAutoScroll,
    appendLog,
    clearLogs,
    copyLogs,
    copyState: logCopyState,
    copyMessage: logCopyMessage,
  } = useFlashLog();

  const selectedChipLabel = computed(() => {
    const id = selectedChipId.value;
    return t(`flash.chips.${id}`);
  });

  function logOperationDuration(): void {
    if (operationStartTime !== null) {
      const elapsed = Date.now() - operationStartTime;
      appendLog(
        t("flash.log.operationDuration", { duration: formatDuration(elapsed) }),
      );
      operationStartTime = null;
    }
  }

  const {
    flashProgress,
    flashPhase,
    flashMessage,
    runningOp,
    operationResult,
    beginOperation,
    clearOperationResult,
    recordOperationResult,
    currentBackendPhase,
    phaseProgress,
    phaseIndeterminate,
    authOpIsRead,
    cancelIndeterminateCheck,
    handleFlashProgressPayload,
  } = useFlashProgress({
    appendLog,
    logOperationDuration,
    onOperationSettled: () => {
      // The flash operation closes the serial port on the Rust side when it
      // finishes (success, error, or cancel). Sync GUI state accordingly so
      // the port is visibly released and available for other features.
      connected.value = false;
      autoConnected.value = false;
      appendLog(t("flash.log.disconnected"));
      usePortManagerStore().release(selectedSerialPort.value, "flash");
    },
    getAuthorizeUuid: () => authorizeUuid.value.trim(),
    getAuthorizeAuthKey: () => authorizeAuthKey.value.trim(),
    sendAuthorizeConfirm: async (confirmed: boolean) => {
      if (isTauriRuntime()) {
        const { invoke } = await import("@tauri-apps/api/core");
        await invoke("authorize_confirm_cmd", { confirmed });
      } else {
        wsTransport.authorizeConfirm(confirmed);
      }
    },
  });

  const readOutputOpening = ref(false);
  const readOutputError = ref("");
  let readOutputGeneration = 0;
  watch(
    operationResult,
    () => {
      readOutputGeneration++;
      readOutputOpening.value = false;
      readOutputError.value = "";
    },
    { flush: "sync" },
  );

  async function openReadOutput(): Promise<void> {
    const result = operationResult.value;
    if (
      !isTauriRuntime() ||
      readOutputOpening.value ||
      result?.op !== "read" ||
      result.status !== "success" ||
      !result.outputPath
    )
      return;
    const generation = ++readOutputGeneration;
    readOutputOpening.value = true;
    readOutputError.value = "";
    try {
      const { openPath } = await import("@tauri-apps/plugin-opener");
      if (generation !== readOutputGeneration) return;
      await openPath(result.outputPath);
    } catch (error) {
      if (generation === readOutputGeneration)
        readOutputError.value = t("flash.result.openFailed", {
          msg: error instanceof Error ? error.message : String(error),
        });
    } finally {
      if (generation === readOutputGeneration) readOutputOpening.value = false;
    }
  }

  // Keep a cancelled start busy until its pending checks and port claim settle.
  const startingOperation = ref(false);
  const busy = computed(
    () => startingOperation.value || flashPhase.value === "running",
  );
  const flashPlan = computed(() =>
    planFlash(selectedChipId.value, operationSegments.value),
  );

  // Also normalize old workspaces and requests from a previous read result.
  watch([activeTab, supportsFlashRead], ([tab, supported]) => {
    if (tab === "read" && !supported) activeTab.value = "flash";
  });

  watch(activeTab, (tab) => {
    if (workspaceRestoreMuted.value) {
      return;
    }
    if (tab !== "authorize" && selectedChipId.value === AUTH_ONLY_CHIP_ID) {
      selectedChipId.value = lastFlashChipId.value;
    }
  });

  // Auto-update readFileName, readEndAddr and baudRate when chip changes
  watch(selectedChipId, (newChipId, oldChipId) => {
    if (workspaceRestoreMuted.value) {
      return;
    }
    if (newChipId === AUTH_ONLY_CHIP_ID) {
      if (oldChipId && oldChipId !== AUTH_ONLY_CHIP_ID) {
        lastFlashChipId.value = oldChipId;
      }
      selectedAuthBaudRate.value =
        chipManifest(AUTH_ONLY_CHIP_ID).defaultAuthBaudRate;
      const chipLabel = t(`flash.chips.${AUTH_ONLY_CHIP_ID}`);
      appendLog(t("flash.log.chipChanged", { chip: chipLabel }));
      rLog.info(
        `[Flash] Chip changed to ${AUTH_ONLY_CHIP_ID} (${chipLabel}), auth-only`,
      );
      return;
    }
    lastFlashChipId.value = newChipId;
    if (!readFileNameModified.value) {
      readFileName.value = `tyutool_read_${newChipId.toLowerCase()}.bin`;
    }
    const manifest = chipManifest(newChipId);
    readEndAddr.value = manifest.flashSize;
    selectedBaudRate.value = manifest.defaultBaudRate;
    selectedAuthBaudRate.value = manifest.defaultAuthBaudRate;
    const chipLabel = t(`flash.chips.${newChipId}`);
    appendLog(t("flash.log.chipChanged", { chip: chipLabel }));
    rLog.info(
      `[Flash] Chip changed to ${newChipId} (${chipLabel}), baud=${manifest.defaultBaudRate}`,
    );
  });

  function selectChip(val: string): void {
    const wasPortFree = isPortFreeChipId(selectedChipId.value);
    const willBePortFree = isPortFreeChipId(val);
    selectedChipId.value = val;
    if (!wasPortFree && willBePortFree && activeTab.value !== "authorize") {
      selectedSerialPort.value = "auto";
    } else if (
      wasPortFree &&
      !willBePortFree &&
      selectedSerialPort.value === "auto"
    ) {
      selectedSerialPort.value = serialPortOptions.value[0]?.value ?? "";
    }
  }

  function onReadFileNameInput(value: string): void {
    readFileName.value = value;
    readFileNameModified.value = true;
  }

  const readFilePath = computed(() => {
    const dir = readDir.value.trim();
    const name = readFileName.value.trim();
    if (!dir || !name) return "";
    // Normalize: ensure exactly one separator between dir and name
    const sep = dir.endsWith("/") || dir.endsWith("\\") ? "" : "/";
    return `${dir}${sep}${name}`;
  });

  const pendingInspections = new WeakMap<FlashSegment, symbol>();
  async function selectFirmware(
    seg: FlashSegment,
    path: string,
    file: File | null,
    preserveEnd = false,
  ) {
    const ticket = Symbol();
    fileSelection.value++;
    pendingInspections.set(seg, ticket);
    if (!preserveEnd) seg.expectedSha256 = undefined;
    seg.firmwarePath = path;
    seg.firmwareFile = file;
    seg.inspection = undefined;
    seg.inspecting = false;
    if (!path || (!file && !isTauriRuntime())) return;
    seg.inspecting = true;
    try {
      const info = await inspectFirmware(path, file);
      if (pendingInspections.get(seg) !== ticket) return;
      seg.inspection = info;
      const start = parseHexAddr(seg.startAddr);
      if (!preserveEnd && start !== null)
        seg.endAddr = formatBigIntAddrHex(start + BigInt(info.size));
    } catch {
      // The plan explains how to recover from a missing or unreadable file.
    } finally {
      if (pendingInspections.get(seg) === ticket) seg.inspecting = false;
    }
  }

  /** Default start/end for a new row: chain from previous segment's end (same value until a file sets the end). */
  function initialAddrsForNewSegment(): { startAddr: string; endAddr: string } {
    const prev = flashSegments.value[flashSegments.value.length - 1];
    const parsed = parseHexAddr(prev.endAddr);
    if (parsed === null) {
      return { startAddr: "0x00000000", endAddr: "0x00000000" };
    }
    const normalized = `0x${parsed.toString(16).toUpperCase().padStart(8, "0")}`;
    return { startAddr: normalized, endAddr: normalized };
  }

  async function retryWslFirmware() {
    if (!isTauriRuntime() || busy.value) return;
    await Promise.all(
      flashSegments.value
        .filter(
          (seg) =>
            wslDistribution(seg.firmwarePath) &&
            !seg.inspection &&
            !seg.inspecting,
        )
        .map((seg) => {
          // A first selection made while offline did not get an auto-filled end.
          const preserveEnd =
            !!seg.expectedSha256 ||
            parseHexAddr(seg.endAddr) !== parseHexAddr(seg.startAddr);
          return selectFirmware(seg, seg.firmwarePath, null, preserveEnd);
        }),
    );
  }

  async function onPickFile(index = 0): Promise<void> {
    activeSegmentIndex.value = index;
    const seg = flashSegments.value[index];
    if (isTauriRuntime()) {
      try {
        const { open } = await import("@tauri-apps/plugin-dialog");
        const { dirname, homeDir } = await import("@tauri-apps/api/path");
        const existingPath =
          seg.firmwarePath.trim() ||
          flashSegments.value
            .slice()
            .reverse()
            .find((other) => other.inspection && other.firmwarePath)
            ?.firmwarePath;
        const defaultPath = existingPath
          ? await dirname(existingPath)
          : projectRoot.value || (await homeDir());
        const selected = await open({
          multiple: false,
          defaultPath,
          filters: [
            {
              name: "Firmware",
              extensions:
                selectedChipId.value === "gd32h77x"
                  ? ["bin"]
                  : ["bin", "hex", "elf", "img"],
            },
          ],
        });
        if (selected !== null) await selectFirmware(seg, selected, null);
      } catch {
        /* ignore */
      }
      return;
    }
    if (getRuntime() === "vscode") {
      const result = await platform.pickFile(
        crypto.randomUUID(),
        selectedChipId.value === "gd32h77x" ? ".bin" : ".bin,.hex,.elf,.img",
      );
      if (result) await selectFirmware(seg, result.path, result.file);
      return;
    }
    fileInputRef.value?.click();
  }

  function onFileChange(e: Event): void {
    const input = e.target as HTMLInputElement;
    const file = input.files?.[0];
    const index = activeSegmentIndex.value;
    const seg = flashSegments.value[index];
    if (seg) void selectFirmware(seg, file?.name ?? "", file ?? null);
    input.value = "";
  }

  function addSegment(): void {
    if (flashSegments.value.length >= 10) return;
    const addrs = initialAddrsForNewSegment();
    flashSegments.value.push({
      id: Math.random().toString(36).substring(2, 9),
      firmwarePath: "",
      firmwareFile: null,
      startAddr: addrs.startAddr,
      endAddr: addrs.endAddr,
    });
    appendLog(t("flash.log.segmentAdded", { n: flashSegments.value.length }));
  }

  function removeSegment(index: number): void {
    if (index === 0 || flashSegments.value.length <= 1) return;
    flashSegments.value.splice(index, 1);
    appendLog(t("flash.log.segmentRemoved", { n: index + 1 }));
  }

  async function onPickReadDir(): Promise<void> {
    if (isTauriRuntime()) {
      try {
        const { open } = await import("@tauri-apps/plugin-dialog");
        const selected = await open({
          directory: true,
          multiple: false,
        });
        if (selected !== null) {
          readDir.value = selected;
        }
      } catch {
        /* ignore */
      }
      return;
    }
    // In web mode, read output is downloaded automatically via browser download trigger.
    // No directory selection is needed; inform the user.
    appendLog(t("flash.log.browserReadNoDir"));
  }

  async function cancelBackendFlash(): Promise<void> {
    if (isTauriRuntime()) {
      try {
        const { invoke } = await import("@tauri-apps/api/core");
        await invoke("flash_cancel");
      } catch {
        /* ignore */
      }
    } else {
      wsTransport.cancelJob();
    }
  }

  function stopFlash(): void {
    if (progressTimer) {
      clearInterval(progressTimer);
      progressTimer = null;
    }
    void cancelBackendFlash();
  }

  /** Trigger authorize in read-only mode regardless of form credentials.
   *  Temporarily clears uuid/authkey → startOperation sees both empty → auth-read path.
   *  This reuses the fully-tested startOperation state machine (connects, logs, Done handler). */
  async function startAuthRead(): Promise<void> {
    const savedUuid = authorizeUuid.value;
    const savedKey = authorizeAuthKey.value;
    authorizeUuid.value = "";
    authorizeAuthKey.value = "";
    authOpIsRead.value = true;
    try {
      await startOperation("authorize");
    } finally {
      authorizeUuid.value = savedUuid;
      authorizeAuthKey.value = savedKey;
      // authOpIsRead is cleared by the done handler, not here.
    }
  }

  async function ensureFlashListener(): Promise<void> {
    if (unlistenFlash || !isTauriRuntime()) {
      return;
    }
    const { listen } = await import("@tauri-apps/api/event");
    unlistenFlash = await listen<FlashProgressPayload>(
      "flash-progress",
      (ev) => {
        handleFlashProgressPayload(ev.payload);
      },
    );
  }

  const {
    serialPortOptions,
    portRevision,
    portsRefreshing,
    portsRefreshError,
    portsScanned,
    refreshDevice,
    connect,
    disconnect,
    deviceReset,
  } = useFlashConnection({
    selectedSerialPort,
    selectedChipId,
    connected,
    autoConnected,
    projectMode,
    busy,
    appendLog,
    onCancelRunningOperation: () => {
      clearOperationResult();
      stopFlash();
      runningOp.value = null;
      flashPhase.value = "idle";
      flashProgress.value = 0;
      phaseProgress.value = 0;
      currentBackendPhase.value = null;
      phaseIndeterminate.value = false;
      cancelIndeterminateCheck();
      flashMessage.value = "";
      appendLog(t("flash.log.operationCancelled"));
      rLog.info("[Flash] Operation cancelled by user");
    },
  });

  function opTitle(kind: OpKind): string {
    switch (kind) {
      case "flash":
        return t("flash.tabs.flash");
      case "erase":
        return t("flash.tabs.erase");
      case "read":
        return t("flash.tabs.read");
      case "authorize":
        return t("flash.tabs.authorize");
      default:
        return "";
    }
  }

  function buildFlashJob(kind: OpKind): FlashJobPayload {
    const chipId = rustPluginIdForChip(selectedChipId.value);
    const port =
      kind === "authorize"
        ? selectedSerialPort.value === "auto"
          ? ""
          : selectedSerialPort.value
        : selectedSerialPort.value ||
          (isPortFreeChipId(selectedChipId.value) ? "auto" : "");
    return {
      mode: kind,
      chipId,
      port:
        kind === "flash" &&
        selectedChipId.value === "gd32h77x" &&
        flashBackend.value === "swd"
          ? swdProbeId.value
          : port,
      swd:
        kind === "flash" &&
        selectedChipId.value === "gd32h77x" &&
        flashBackend.value === "swd"
          ? {
              python: swdPython.value,
              pack: swdPack.value,
              frequencyHz: swdFrequency.value,
            }
          : null,
      baudRate:
        kind === "authorize"
          ? selectedAuthBaudRate.value
          : selectedBaudRate.value,
      flashStartHex:
        kind === "flash" ? formatAddrHex(flashStartAddr.value) : null,
      flashEndHex: kind === "flash" ? formatAddrHex(flashEndAddr.value) : null,
      eraseStartHex:
        kind === "erase" ? formatAddrHex(eraseStartAddr.value) : null,
      eraseEndHex: kind === "erase" ? formatAddrHex(eraseEndAddr.value) : null,
      readStartHex: kind === "read" ? formatAddrHex(readStartAddr.value) : null,
      readEndHex: kind === "read" ? formatAddrHex(readEndAddr.value) : null,
      readFilePath:
        kind === "read" && readFilePath.value.trim()
          ? readFilePath.value.trim()
          : null,
      firmwarePath:
        kind === "flash" && firmwarePath.value.trim()
          ? firmwarePath.value.trim()
          : null,
      segments:
        kind === "flash"
          ? operationSegments.value.map((s) => ({
              firmwarePath: s.firmwarePath,
              startAddr: formatAddrHex(s.startAddr),
              endAddr: formatAddrHex(s.endAddr),
            }))
          : null,
      authorizeUuid:
        kind === "authorize" ? authorizeUuid.value.trim() || null : null,
      authorizeKey:
        kind === "authorize" ? authorizeAuthKey.value.trim() || null : null,
      // authorizeStorage is deliberately left unset (Rust defaults it to "kv"):
      // single-device authorize never writes OTP. OTP is irreversible, so it is
      // offered only on the batch-flash-auth path, behind its own warning.
    };
  }

  // Like flashPlan, the snapshot is valid only while its inputs stay unchanged.
  // A rescan replaces the device map, so track the selected adapter key separately.
  const devices = useSerialDevicesStore();
  const selectedAdapter = computed(() => {
    const port = selectedSerialPort.value;
    const key = devices.keys.get(port);
    if (key) return key;
    // USB metadata can disprove a match even when there is no stable serial
    // number. Never use this fallback to select or remember a device.
    const row = devices.rows.find((device) => device.path === port);
    return (
      row &&
      JSON.stringify([row.usbVid, row.usbPid, row.usbSerial, row.usbInterface])
    );
  });
  const eraseTarget = computed(() => ({
    job: buildFlashJob("erase"),
    revision: portRevision.value,
    adapter: selectedAdapter.value,
  }));
  type EraseTarget = typeof eraseTarget.value;

  function jobForDispatch(
    kind: OpKind,
    confirmed: EraseTarget | null,
  ): FlashJobPayload {
    if (kind !== "erase") return buildFlashJob(kind);
    if (
      !confirmed ||
      confirmed !== eraseTarget.value ||
      runningOp.value !== "erase" ||
      !connected.value ||
      projectPortMissing.value ||
      usePortManagerStore().currentOwner(confirmed.job.port) !== "flash"
    ) {
      throw new Error(t("flash.err.eraseTargetChanged"));
    }
    return confirmed.job;
  }

  async function checkDesktopFirmware(plan: ReturnType<typeof planFlash>) {
    for (const [index, seg] of operationSegments.value.entries()) {
      const current = await inspectFirmware(seg.firmwarePath, null).catch(
        () => null,
      );
      if (flashPlan.value !== plan) return t("flash.plan.settingsChanged");
      if (!current || current.sha256 !== seg.inspection?.sha256) {
        seg.inspection = undefined;
        return t(current ? "flash.plan.changed" : "flash.plan.unreadable", {
          n: index + 1,
        });
      }
    }
    return null;
  }

  async function startOperationTauri(
    kind: OpKind,
    plan: ReturnType<typeof planFlash> | null,
    port: string,
    confirmed: EraseTarget | null,
  ): Promise<void> {
    await ensureFlashListener();
    const { invoke } = await import("@tauri-apps/api/core");
    // Serial debug can take time to flush and close. Recheck after the
    // handoff, then dispatch without another await.
    if (needsDeviceScan(kind)) await verifyDevice(kind);
    if (plan) {
      const error = await checkDesktopFirmware(plan);
      if (runningOp.value !== kind) return;
      if (error) throw new Error(error);
      if (flashPlan.value !== plan)
        throw new Error(t("flash.plan.settingsChanged"));
      if (
        !connected.value ||
        projectPortMissing.value ||
        selectedSerialPort.value.trim() !== port ||
        usePortManagerStore().currentOwner(port) !== "flash"
      ) {
        throw new Error(t("flash.err.portUnavailable"));
      }
    }
    const job = jobForDispatch(kind, confirmed);
    await invoke("flash_run", { job });
  }

  function needsDeviceScan(kind: OpKind) {
    return (
      (kind === "erase" || (projectMode.value && devices.bindings.flash)) &&
      selectedSerialPort.value !== "auto"
    );
  }
  async function verifyDevice(kind: OpKind) {
    const selected = selectedSerialPort.value;
    serialPortDiscovery.invalidate();
    const ports = await serialPortDiscovery.listPorts();
    if (kind === "erase" && !ports.some((row) => row.path === selected))
      throw new Error(t("flash.err.eraseTargetChanged"));
    if (
      runningOp.value !== kind ||
      selectedSerialPort.value !== selected ||
      devices.mismatch("flash", selected)
    )
      throw Error(t("devices.mismatch"));
  }
  async function startOperationWs(
    kind: OpKind,
    confirmed: EraseTarget | null,
  ): Promise<void> {
    if (needsDeviceScan(kind)) await verifyDevice(kind);
    const job = jobForDispatch(kind, confirmed);

    // For flash mode, send all File objects; server decodes and uses temp paths
    const filesToUpload =
      kind === "flash"
        ? operationSegments.value.map((s) => s.firmwareFile)
        : [];

    // For read mode in web, the server saves to a temp path and returns file_content
    if (kind === "read") {
      job.readFilePath = null; // server uses temp path
    }

    await wsTransport.runJob(job, filesToUpload, (ev: WsProgressEvent) => {
      // Initiate the download before showing a successful read result.
      if (ev.fileContent) {
        triggerBrowserDownload(
          ev.fileContent.content,
          readFileName.value || ev.fileContent.name,
        );
      }
      handleFlashProgressPayload(ev.payload);
    });
  }

  function applyErasePreset(kind: ErasePresetKind): void {
    if (busy.value) {
      return;
    }
    const preset = chipManifest(selectedChipId.value).erasePresets[kind];
    if (!preset) {
      return;
    }
    eraseStartAddr.value = preset.start;
    eraseEndAddr.value = preset.end;
    appendLog(
      t("flash.log.erasePresetApplied", {
        chip: selectedChipLabel.value,
        label: t(erasePresetLabelKey(kind, preset)),
        start: preset.start,
        end: preset.end,
      }),
    );
  }

  /**
   * Release the serial port when an operation auto-connected (acquired the
   * port) but then bailed out before the backend emitted a terminal event —
   * e.g. the auth-overwrite confirm was cancelled, or `flash_run` threw before
   * `Done`. On those paths `onOperationSettled` never runs. Idempotent (a
   * mismatched/absent owner is a PortManager no-op); a no-op for a non-auto
   * connection. There is no manual disconnect control, so this is what frees
   * the port and re-enables the form selects on these exits.
   */
  function releaseIfAutoConnected(port: string): void {
    if (!autoConnected.value) {
      return;
    }
    connected.value = false;
    autoConnected.value = false;
    usePortManagerStore().release(port, "flash");
  }

  function rejectPlan(message: string) {
    clearOperationResult();
    flashMessage.value = message;
    flashPhase.value = "error";
    appendLog(t("flash.err.withMsg", { msg: message }));
  }

  const projectPortMissing = computed(
    () =>
      projectMode.value &&
      !!selectedSerialPort.value &&
      selectedSerialPort.value !== "auto" &&
      (devices.mismatch("flash", selectedSerialPort.value) ||
        (!isPortFreeChipId(selectedChipId.value) &&
          !serialPortOptions.value.some(
            (p) => p.value === selectedSerialPort.value,
          ))),
  );

  // Leave the opener enabled so Escape can restore keyboard focus to it.
  let confirmingErase = false;

  async function startOperation(kind: OpKind): Promise<void> {
    if (busy.value || confirmingErase) return;

    if (projectPortMissing.value)
      return rejectPlan(t("flash.err.portUnavailable"));

    // ── 1. Input validation ────────────────────────────────────────
    const vErr = validateOperation(kind, operationInput.value);
    if (vErr) {
      clearOperationResult();
      flashMessage.value = vErr.message;
      flashPhase.value = "error";
      appendLog(vErr.logLine);
      return;
    }

    const plan = kind === "flash" ? flashPlan.value : null;
    if (plan) {
      if (plan.errors.length) {
        rejectPlan(plan.errors[0]);
        return;
      }
      startingOperation.value = true;
      try {
        if (plan.warnings.length) {
          const confirmed = await showConfirmDialog({
            title: t("flash.plan.confirm"),
            message: plan.warnings.join("\n"),
            kind: "warning",
            okLabel: t("flash.plan.proceed"),
            cancelLabel: t("common.cancel"),
          });
          if (!confirmed || flashPlan.value !== plan) return;
        }
        // Recheck after confirmation, before claiming the port. A rebuild may
        // change the bytes without changing either the size or the path.
        if (isTauriRuntime()) {
          const error = await checkDesktopFirmware(plan);
          if (error) return rejectPlan(error);
        }
      } finally {
        startingOperation.value = false;
      }
    }

    // ── 2. Erase confirmation dialog ───────────────────────────────
    let confirmedErase: EraseTarget | null = null;
    if (kind === "erase") {
      const target = eraseTarget.value;
      const port =
        target.job.port === "auto"
          ? t("flash.confirm.usbAuto")
          : target.job.port;
      const start = formatAddrHex(eraseStartAddr.value);
      const end = formatAddrHex(eraseEndAddr.value);
      const chip = selectedChipLabel.value;

      let confirmMsg = t("flash.confirm.eraseBody", { chip, port, start, end });
      let okLabel = t("flash.confirm.eraseOk");
      let aligned: { alignedStart: string; alignedEnd: string } | undefined;

      if (chipManifest(selectedChipId.value).eraseRequires4KAlignment) {
        const sa = parseHexAddr(eraseStartAddr.value);
        const ea = parseHexAddr(eraseEndAddr.value);
        if (
          sa !== null &&
          ea !== null &&
          exclusiveEraseRangeNeeds4KAlignment(sa, ea)
        ) {
          const { alignedStart, alignedEndExclusive } =
            alignedExclusiveEraseRange4K(sa, ea);
          aligned = {
            alignedStart: formatBigIntAddrHex(alignedStart),
            alignedEnd: formatBigIntAddrHex(alignedEndExclusive),
          };
          confirmMsg = t("flash.confirm.eraseBodyMisaligned4k", {
            chip,
            port,
            start,
            end,
            sectorHex: "0x1000",
            ...aligned,
          });
          okLabel = t("flash.confirm.eraseOkAlign");
        }
      }

      confirmingErase = true;
      try {
        const confirmed = await showConfirmDialog({
          title: t("flash.confirm.eraseTitle"),
          message: confirmMsg,
          kind: "warning",
          okLabel,
          cancelLabel: t("flash.confirm.eraseCancel"),
        });
        if (!confirmed) {
          appendLog(t("flash.log.eraseCancelled"));
          return;
        }
        if (target !== eraseTarget.value || projectPortMissing.value) {
          return rejectPlan(t("flash.err.eraseTargetChanged"));
        }
      } finally {
        confirmingErase = false;
      }

      if (aligned) {
        eraseStartAddr.value = aligned.alignedStart;
        eraseEndAddr.value = aligned.alignedEnd;
        appendLog(
          t("flash.log.eraseRangeAligned", {
            fromStart: start,
            fromEnd: end,
            toStart: aligned.alignedStart,
            toEnd: aligned.alignedEnd,
          }),
        );
      }
      confirmedErase = aligned ? eraseTarget.value : target;
    }

    // ── 3. Read file existence check ───────────────────────────────
    if (kind === "read" && isTauriRuntime()) {
      try {
        const fullPath = readFilePath.value;
        const { invoke } = await import("@tauri-apps/api/core");
        const exists = await invoke<boolean>("check_file_exists", {
          path: fullPath,
        });
        if (exists) {
          const overwrite = await showConfirmDialog({
            title: t("flash.confirm.readFileExistsTitle"),
            message: t("flash.confirm.readFileExistsBody", { path: fullPath }),
            kind: "warning",
            okLabel: t("flash.confirm.readOverwrite"),
            cancelLabel: t("flash.confirm.readTimestamp"),
          });
          if (overwrite) {
            appendLog(t("flash.log.readOverwriting", { path: fullPath }));
          } else {
            readFileName.value = addTimestampSuffix(readFileName.value.trim());
            readFileNameModified.value = true;
            appendLog(
              t("flash.log.readTimestamped", { path: readFilePath.value }),
            );
          }
        }
      } catch {
        /* proceed with original path */
      }
    }

    // ── 4. Commit to the operation — gives immediate visual feedback ──
    beginOperation({
      op: kind,
      chipId: selectedChipId.value,
      port: selectedSerialPort.value,
      baud:
        kind === "authorize"
          ? selectedAuthBaudRate.value
          : selectedBaudRate.value,
      outputPath:
        kind === "read"
          ? isTauriRuntime()
            ? readFilePath.value
            : readFileName.value.trim()
          : null,
      authRead:
        kind === "authorize" &&
        !authorizeUuid.value.trim() &&
        !authorizeAuthKey.value.trim(),
    });
    flashPhase.value = "running";
    operationStartTime = Date.now();
    runningOp.value = kind;
    flashProgress.value = 0;
    phaseProgress.value = 0;
    currentBackendPhase.value = null;
    phaseIndeterminate.value = false;
    cancelIndeterminateCheck();
    flashMessage.value = "";

    // ── 4b. Auto-connect if not manually connected ─────────────────
    // A port refresh can change the selection while the previous owner closes.
    const operationPort =
      selectedSerialPort.value.trim() ||
      (isPortFreeChipId(selectedChipId.value) ? "auto" : "");
    if (!connected.value) {
      const connectPort =
        kind === "authorize" && operationPort === "auto" ? "" : operationPort;
      appendLog(t("flash.log.autoConnecting", { port: connectPort }));
      startingOperation.value = true;
      try {
        await connect();
      } finally {
        startingOperation.value = false;
      }
      autoConnected.value = connected.value;
      // Disconnect can cancel the operation while serial debug is still closing.
      if (runningOp.value !== kind) {
        releaseIfAutoConnected(operationPort);
        return;
      }
      if (!connected.value) {
        // connect() failed (port busy etc.) — error already logged
        flashMessage.value = t("flash.err.portUnavailable");
        flashPhase.value = "error";
        recordOperationResult(
          "error",
          (Date.now() - operationStartTime) / 1000,
          flashMessage.value,
          "port",
        );
        runningOp.value = null;
        return;
      }
    }

    // ── 5. Start operation ─────────────────────────────────────────
    rLog.info(
      `[Flash] Starting '${kind}' — chip=${selectedChipId.value}, port=${selectedSerialPort.value}, baud=${selectedBaudRate.value}`,
    );

    const chip = selectedChipLabel.value;
    appendLog(t("flash.log.targetChip", { chip }));
    appendLog(t("flash.log.operation", { op: opTitle(kind) }));

    if (kind === "flash") {
      operationSegments.value.forEach((seg, i) => {
        if (selectedChipId.value !== "gd32h77x")
          appendLog(t("flash.log.segmentLog", { n: i + 1 }));
        appendLog(t("flash.log.firmware", { path: seg.firmwarePath }));
        if (selectedChipId.value !== "gd32h77x")
          appendLog(
            t("flash.log.flashRangeLog", {
              start: formatAddrHex(seg.startAddr),
              end: formatAddrHex(seg.endAddr),
            }),
          );
      });
      if (selectedChipId.value === "gd32h77x") {
        appendLog(t("flash.log.packageLayout"));
        appendLog(
          flashBackend.value === "swd"
            ? t("flash.log.swdFrequency", {
                hz: swdFrequency.value.toLocaleString(),
              })
            : t("flash.backendDfu"),
        );
      } else
        appendLog(t("flash.log.baud", { n: String(selectedBaudRate.value) }));
    } else if (kind === "erase") {
      appendLog(
        t("flash.log.eraseRangeLog", {
          start: formatAddrHex(eraseStartAddr.value),
          end: formatAddrHex(eraseEndAddr.value),
        }),
      );
      appendLog(t("flash.log.erasePrep"));
    } else if (kind === "read") {
      appendLog(
        t("flash.log.readRangeLog", {
          start: formatAddrHex(readStartAddr.value),
          end: formatAddrHex(readEndAddr.value),
        }),
      );
      appendLog(
        isTauriRuntime()
          ? t("flash.log.readSave", { path: readFilePath.value })
          : t("flash.log.browserReadNoDir"),
      );
      appendLog(t("flash.log.readPrep"));
    } else if (kind === "authorize") {
      const hasCredentials = !!authorizeUuid.value.trim();
      appendLog(
        t(hasCredentials ? "flash.log.authPrep" : "flash.log.authReadPrep"),
      );
    }

    if (isTauriRuntime()) {
      try {
        startingOperation.value = true;
        await startOperationTauri(kind, plan, operationPort, confirmedErase);
      } catch (e) {
        // Done already reduced the outcome and released the port.
        if (operationResult.value !== null) return;
        cancelIndeterminateCheck();
        currentBackendPhase.value = null;
        phaseIndeterminate.value = false;
        runningOp.value = null;
        flashPhase.value = "error";
        const msg = e instanceof Error ? e.message : String(e);
        flashMessage.value = msg;
        recordOperationResult(
          "error",
          operationStartTime === null
            ? null
            : (Date.now() - operationStartTime) / 1000,
        );
        appendLog(t("flash.err.withMsg", { msg }));
        logOperationDuration();
        releaseIfAutoConnected(operationPort);
        rLog.error(`[flash] IPC error (kind=${kind}): ${msg}`);
      } finally {
        startingOperation.value = false;
      }
    } else {
      try {
        await startOperationWs(kind, confirmedErase);
      } catch (e) {
        // A terminal event is followed by rejection for errors and cancellation.
        if (operationResult.value !== null) return;
        cancelIndeterminateCheck();
        currentBackendPhase.value = null;
        phaseIndeterminate.value = false;
        runningOp.value = null;
        flashPhase.value = "error";
        const msg = e instanceof Error ? e.message : String(e);
        flashMessage.value = msg;
        recordOperationResult(
          "error",
          operationStartTime === null
            ? null
            : (Date.now() - operationStartTime) / 1000,
        );
        appendLog(t("flash.err.withMsg", { msg }));
        logOperationDuration();
        releaseIfAutoConnected(operationPort);
        rLog.error(`[flash] WS error (kind=${kind}): ${msg}`);
      }
    }
  }

  function resetFlash(cancelBackend = true): void {
    if (busy.value) {
      // Don't cancel a running operation — only reset idle/success/error state
      return;
    }
    if (cancelBackend) stopFlash();
    clearOperationResult();
    runningOp.value = null;
    flashPhase.value = "idle";
    flashProgress.value = 0;
    phaseProgress.value = 0;
    currentBackendPhase.value = null;
    phaseIndeterminate.value = false;
    cancelIndeterminateCheck();
    flashMessage.value = "";
  }

  /** Call from component's onUnmounted to release timers and listeners. */
  function cleanup(): void {
    stopFlash();
    cancelIndeterminateCheck();
    phaseIndeterminate.value = false;
    currentBackendPhase.value = null;
    if (unlistenFlash) {
      unlistenFlash();
      unlistenFlash = undefined;
    }
  }

  function buildWorkspaceSnapshot(
    includeHashes = projectMode.value,
  ): FlashWorkspaceSerialized {
    return {
      v: WORKSPACE_VERSION,
      swdSettings: {
        backend: flashBackend.value,
        python: swdPython.value,
        pack: swdPack.value,
        frequency: swdFrequency.value,
        probeId: swdProbeId.value,
      },
      activeTab: activeTab.value,
      selectedSerialPort: selectedSerialPort.value,
      selectedBaudRate: selectedBaudRate.value,
      selectedChipId: selectedChipId.value,
      flashSegments: flashSegments.value.map((s) => ({
        id: s.id,
        firmwarePath: s.firmwarePath,
        ...(includeHashes
          ? { sha256: s.expectedSha256 ?? s.inspection?.sha256 }
          : {}),
        startAddr: s.startAddr,
        endAddr: s.endAddr,
      })),
      activeSegmentIndex: activeSegmentIndex.value,
      eraseAdvancedOpen: eraseAdvancedOpen.value,
      eraseStartAddr: eraseStartAddr.value,
      eraseEndAddr: eraseEndAddr.value,
      readStartAddr: readStartAddr.value,
      readEndAddr: readEndAddr.value,
      readDir: readDir.value,
      readFileName: readFileName.value,
      readFileNameModified: readFileNameModified.value,
      authorizeUuid: rememberAuth.value ? authorizeUuid.value : "",
      authorizeAuthKey: rememberAuth.value ? authorizeAuthKey.value : "",
      authBaudRate: selectedAuthBaudRate.value,
      rememberAuth: rememberAuth.value,
    };
  }

  /**
   * Restore last session fields from disk (Tauri) or localStorage (web).
   * Call once after Pinia init and before `refreshDevice`, and before `startWorkspacePersistence`.
   */
  async function loadWorkspace(
    snapshot?: FlashWorkspaceSerialized,
    files?: (File | null)[],
  ): Promise<void> {
    const data = snapshot ?? (await loadFlashWorkspaceFromStorage());
    if (!data) {
      return;
    }
    workspaceRestoreMuted.value = true;
    try {
      selectedChipId.value = data.selectedChipId;
      if (data.swdSettings) {
        flashBackend.value = data.swdSettings.backend;
        swdPython.value = data.swdSettings.python;
        swdPack.value = data.swdSettings.pack;
        swdFrequency.value = data.swdSettings.frequency;
        swdProbeId.value = data.swdSettings.probeId;
      }
      if (data.selectedChipId !== AUTH_ONLY_CHIP_ID) {
        lastFlashChipId.value = data.selectedChipId;
      }
      selectedBaudRate.value = data.selectedBaudRate;
      activeTab.value = data.activeTab;
      flashSegments.value = data.flashSegments.map((s, i) => ({
        id: s.id,
        firmwarePath: s.firmwarePath,
        firmwareFile: files?.[i] ?? null,
        expectedSha256: projectMode.value ? s.sha256 : undefined,
        startAddr: s.startAddr,
        endAddr: s.endAddr,
      }));
      activeSegmentIndex.value = data.activeSegmentIndex;
      eraseAdvancedOpen.value = data.eraseAdvancedOpen;
      eraseStartAddr.value = data.eraseStartAddr;
      eraseEndAddr.value = data.eraseEndAddr;
      readStartAddr.value = data.readStartAddr;
      readEndAddr.value = data.readEndAddr;
      readDir.value = data.readDir;
      readFileName.value = data.readFileName;
      readFileNameModified.value = data.readFileNameModified;
      authorizeUuid.value = data.rememberAuth ? data.authorizeUuid : "";
      authorizeAuthKey.value = data.rememberAuth ? data.authorizeAuthKey : "";
      rememberAuth.value = data.rememberAuth;
      selectedAuthBaudRate.value = data.authBaudRate;
      selectedSerialPort.value = data.selectedSerialPort;
      // The chip and tab watchers are queued. Keep them muted through this flush.
      await nextTick();
    } finally {
      workspaceRestoreMuted.value = false;
    }
    // Do not block startup or project selection on a sleeping WSL provider.
    // The plan blocks flashing while any check is pending.
    for (const seg of flashSegments.value) {
      if (!seg.firmwarePath || (!isTauriRuntime() && !seg.firmwareFile))
        continue;
      const check = selectFirmware(
        seg,
        seg.firmwarePath,
        seg.firmwareFile,
        !!snapshot,
      );
      if (!wslDistribution(seg.firmwarePath)) await check;
    }
    rLog.info("[Flash] Workspace restored from last session");
  }

  /** Debounced auto-save of workspace; call once at app startup after `loadWorkspace`. */
  function startWorkspacePersistence(save = saveFlashWorkspaceToStorage): void {
    if (workspacePersistStarted) {
      return;
    }
    workspacePersistStarted = true;
    const debounced = createDebounced(() => {
      void save(buildWorkspaceSnapshot());
    }, 450);
    watch(
      () => ({
        activeTab: activeTab.value,
        selectedSerialPort: selectedSerialPort.value,
        selectedBaudRate: selectedBaudRate.value,
        selectedChipId: selectedChipId.value,
        swdSettings: [
          flashBackend.value,
          swdPython.value,
          swdPack.value,
          swdFrequency.value,
          swdProbeId.value,
        ],
        flashSegments: flashSegments.value.map((s) => ({
          id: s.id,
          firmwarePath: s.firmwarePath,
          sha256: s.inspection?.sha256,
          startAddr: s.startAddr,
          endAddr: s.endAddr,
        })),
        activeSegmentIndex: activeSegmentIndex.value,
        eraseAdvancedOpen: eraseAdvancedOpen.value,
        eraseStartAddr: eraseStartAddr.value,
        eraseEndAddr: eraseEndAddr.value,
        readStartAddr: readStartAddr.value,
        readEndAddr: readEndAddr.value,
        readDir: readDir.value,
        readFileName: readFileName.value,
        readFileNameModified: readFileNameModified.value,
        authorizeUuid: authorizeUuid.value,
        authorizeAuthKey: authorizeAuthKey.value,
        authBaudRate: selectedAuthBaudRate.value,
        rememberAuth: rememberAuth.value,
      }),
      debounced,
      { deep: true },
    );
  }

  const operationInput = computed(() => ({
    flashSegments: operationSegments.value,
    readDir: readDir.value,
    readFileName: readFileName.value,
    authorizeUuid: authorizeUuid.value,
    authorizeAuthKey: authorizeAuthKey.value,
    selectedSerialPort: selectedSerialPort.value,
    eraseStartAddr: eraseStartAddr.value,
    eraseEndAddr: eraseEndAddr.value,
    readStartAddr: readStartAddr.value,
    readEndAddr: readEndAddr.value,
    isTauri: isTauriRuntime(),
    selectedChipId: selectedChipId.value,
  }));

  // Button availability and its visible explanation use the same preflight rules.
  const operationDisabledReasons = computed(() => {
    const reason = (kind: OpKind): string => {
      if (busy.value) return t("flash.operationInProgress");
      if (selectedChipId.value === "gd32h77x" && kind === "erase")
        return t("flash.gd32h77xPackageOnly");
      if (projectPortMissing.value) return t("flash.err.portUnavailable");
      if (kind !== "authorize" && selectedChipId.value === AUTH_ONLY_CHIP_ID)
        return t("flash.authorizationOnlyChip");
      if (
        !selectedSerialPort.value &&
        !(isPortFreeChipId(selectedChipId.value) && kind !== "authorize")
      )
        return t("flash.selectPortFirst");
      if (
        kind === "authorize" &&
        (!authorizeUuid.value.trim() || !authorizeAuthKey.value.trim())
      )
        return t("flash.err.fillAuth");
      return (
        validateOperation(kind, operationInput.value)?.message ??
        (kind === "flash" ? flashPlan.value.errors[0] : "") ??
        ""
      );
    };
    return {
      flash: reason("flash"),
      erase: reason("erase"),
      read: reason("read"),
      authorize: reason("authorize"),
    };
  });

  const canFlash = computed(() => !operationDisabledReasons.value.flash);
  const canErase = computed(() => !operationDisabledReasons.value.erase);
  const canRead = computed(() => !operationDisabledReasons.value.read);
  const canAuthorize = computed(
    () => !operationDisabledReasons.value.authorize,
  );

  /** Read-only auth — only needs a connected port. */
  const canReadAuth = computed(
    () =>
      !busy.value && !projectPortMissing.value && !!selectedSerialPort.value,
  );

  const progressCaption = computed(() => {
    if (flashPhase.value !== "running" || !runningOp.value) {
      return t("flash.progress");
    }
    return t("flash.progressWith", { op: opTitle(runningOp.value) });
  });

  const statusText = computed(() =>
    connected.value
      ? t("flash.statusConnected")
      : t("flash.statusDisconnected"),
  );

  const tabList = computed(() =>
    [
      { id: "flash" as const, label: t("flash.tabs.flash") },
      { id: "erase" as const, label: t("flash.tabs.erase") },
      { id: "read" as const, label: t("flash.tabs.read") },
      // UART-only TuyaOpen authorization — same for all chip platforms in the UI
      { id: "authorize" as const, label: t("flash.tabs.authorize") },
    ].filter((tab) => tab.id !== "read" || supportsFlashRead.value),
  );

  return {
    supportsFlashRead,
    flashBackend,
    swdPython,
    swdPack,
    swdFrequency,
    swdProbeId,
    swdProbes,
    swdRefreshing,
    swdError,
    refreshSwdProbes,
    operationDisabledReasons,
    CHIP_IDS,
    AUTH_CHIP_IDS,
    isPortFreeChipId,
    SERIAL_PORT_OPTIONS: serialPortOptions,
    BAUD_RATE_OPTIONS,
    activeTab,
    connected,
    selectedSerialPort,
    selectedBaudRate,
    selectedAuthBaudRate,
    selectedChipId,
    firmwareFile,
    fileInputRef,
    eraseAdvancedOpen,
    flashStartAddr,
    flashEndAddr,
    eraseStartAddr,
    eraseEndAddr,
    readStartAddr,
    readEndAddr,
    readDir,
    readFileName,
    readFileNameModified,
    readFilePath,
    authorizeUuid,
    authorizeAuthKey,
    rememberAuth,
    projectMode,
    projectRoot,
    flashProgress,
    flashPhase,
    flashMessage,
    operationResult,
    readOutputOpening,
    readOutputError,
    openReadOutput,
    runningOp,
    currentBackendPhase,
    phaseProgress,
    phaseIndeterminate,
    logLines,
    logScrollRef,
    lockAutoScroll,
    selectedChipLabel,
    flashSegments,
    fileSelection,
    flashPlan,
    activeSegmentIndex,
    appendLog,
    clearLogs,
    copyLogs,
    logCopyState,
    logCopyMessage,
    retryWslFirmware,
    onPickFile,
    onFileChange,
    onPickReadDir,
    onReadFileNameInput,
    selectChip,
    addSegment,
    removeSegment,
    refreshDevice,
    portsRefreshing,
    portsRefreshError,
    portsScanned,
    ensureFlashListener,
    connect,
    disconnect,
    deviceReset,
    applyErasePreset,
    startOperation,
    resetFlash,
    cleanup,
    busy,
    canFlash,
    canErase,
    canRead,
    canAuthorize,
    canReadAuth,
    startAuthRead,
    authOpIsRead,
    autoConnected,
    progressCaption,
    statusText,
    tabList,
    buildWorkspaceSnapshot,
    loadWorkspace,
    startWorkspacePersistence,
  };
});
