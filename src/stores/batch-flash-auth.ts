import { ref, shallowRef, computed, watch, onScopeDispose } from "vue";
import { defineStore } from "pinia";
import type { FlashProgressPayload } from "@/features/firmware-flash/flash-ipc-types";
import { chipManifest } from "@/features/firmware-flash/chip-manifests";
import { serialPortDiscovery } from "@/features/serial-port-indicators/discovery";
import { isTauriRuntime } from "@/runtime";
import { i18n } from "@/i18n";
import { rLog } from "@/utils/log";
import {
  BATCH_FLASH_CAPABLE_CHIPS,
  OTP_CAPABLE_CHIPS,
  EXCEL_ERROR_CODES,
  type BatchSlotState,
  type BatchSlotStatus,
  type CumulativeStats,
  type PortFilterConfig,
  type BatchAuthConfigData,
  type BatchFlashProgressEvent,
  type BatchOpMode,
  type CompletionBanner,
  type BatchAuthProgressEvent,
  type BatchAuthReadProgressEvent,
  type BatchAuthStartConfig,
  resolveCommandPrefix,
  type AuthFirmwareEntry,
  type BatchFirmwareSource,
  type ExcelStats,
} from "@/features/batch-flash-auth/types";
import {
  fetchAuthFirmwareManifest,
  filterByChip,
  downloadAuthFirmware,
} from "@/features/batch-flash-auth/auth-firmware";
import {
  applyPortFilter,
  normalizePortName,
} from "@/features/batch-flash-auth/port-filter";
import {
  buildArchiveFolderName,
  buildBatchArchiveSummary,
  buildSlotsCsv,
  type BatchArchiveInput,
} from "@/features/batch-flash-auth/archive";
import {
  loadBatchFlashAuthWorkspace,
  saveBatchFlashAuthCumulative,
  saveBatchFlashAuthFilterConfig,
  saveBatchFlashAuthFirmwareConfig,
  saveBatchFlashAuthConfig,
  saveBatchFlashAuthSharedConfig,
} from "@/stores/batch-flash-auth-workspace";
import { usePortManagerStore } from "@/stores/port-manager";
import { showConfirmDialog } from "@/composables/confirmDialog";

/** Owner id under which batch-auth claims serial ports in the port-manager. */
const PORT_OWNER = "batch-auth";
const ACTIVE_STATUSES: BatchSlotStatus[] = [
  "reading",
  "flashing",
  "reading_mac",
  "authorizing",
];

function isQuarantinedSlot(slot: BatchSlotState): boolean {
  return slot.cancelledAfterWrite === true || slot.writeUncertain === true;
}

export const useBatchFlashAuthStore = defineStore("batch-flash-auth", () => {
  const t = i18n.global.t;

  // ── Persisted config ──────────────────────────────────────────────────────
  const filterConfig = ref<PortFilterConfig>({ blockedPorts: [] });
  const cumulativeStats = ref<CumulativeStats>({
    flash: { total: 0, success: 0, fail: 0 },
    auth: { total: 0, success: 0, fail: 0 },
  });

  // ── Session state ─────────────────────────────────────────────────────────
  const claimedPorts = new Set<string>();
  const acquiring = ref(false);
  const cancelledPorts = new Set<string>();
  let firmwareGeneration = 0;
  const slots = ref<BatchSlotState[]>([]);
  const chipId = ref<string>("esp32");
  const baudRate = ref<number>(115200);
  const authBaudRate = ref<number>(115200);
  const firmwarePath = ref<string>("");
  const localFirmwarePath = ref<string>("");
  const flashFirmware = ref<boolean>(true);
  const authorizeEnabled = ref<boolean>(true);
  const firmwareSource = ref<BatchFirmwareSource>("local");
  const selectedDefaultVersion = ref<string>("");
  const defaultFirmwareEntries = ref<AuthFirmwareEntry[]>([]);
  const defaultFirmwareStatus = ref<
    "idle" | "loading" | "downloading" | "ready" | "error"
  >("idle");
  const defaultFirmwareError = ref<string>("");
  const authConfig = ref<BatchAuthConfigData>({
    excelPath: "",
    conflictPolicy: "skip",
    authStorage: "kv",
    commandPrefixMode: "none",
    customCommandPrefix: "",
  });
  const batchStartTime = ref<number | null>(null);
  const batchEndTime = ref<number | null>(null);
  const completionBanner = ref<CompletionBanner | null>(null);
  const currentBatchPorts = ref<string[]>([]);
  const firmwareDownloadProgress = ref<number | null>(null);
  const excelStats = ref<ExcelStats | null>(null);
  const excelError = ref<string | null>(null);
  const portsLoading = ref(false);
  const portsError = ref("");
  const lastScannedPorts = ref<string[] | null>(null);
  let portsGeneration = 0;
  const excelLoading = ref(false);
  let excelValidationGeneration = 0;
  const archiveStatus = ref<"idle" | "archiving" | "done" | "error">("idle");
  const archiveError = ref<string>("");
  const lastArchivePath = ref<string>("");
  const completedArchive = shallowRef<BatchArchiveInput | null>(null);
  let archiveGeneration = 0;
  let runConfig: Pick<
    BatchArchiveInput,
    | "chipId"
    | "opMode"
    | "baudRate"
    | "authBaudRate"
    | "firmwareSource"
    | "firmwareVersion"
    | "firmwarePath"
    | "excelPath"
    | "conflictPolicy"
    | "authStorage"
    | "blockedPorts"
  > | null = null;

  let unlisten: (() => void) | undefined;
  let unlistenAuth: (() => void) | undefined;
  let unlistenFwProgress: (() => void) | undefined;
  let unlistenRead: (() => void) | undefined;
  let unlistenPorts: (() => void) | undefined;
  let _saveStatsTimer: ReturnType<typeof setTimeout> | undefined;

  // ── Computed ──────────────────────────────────────────────────────────────
  const canFlash = computed(() =>
    (BATCH_FLASH_CAPABLE_CHIPS as readonly string[]).includes(chipId.value),
  );

  /** Whether the current chip's firmware supports OTP (write-once) storage. */
  const isOtpCapable = computed(() =>
    (OTP_CAPABLE_CHIPS as readonly string[]).includes(chipId.value),
  );

  const opMode = computed<BatchOpMode>(() => {
    if (!authorizeEnabled.value) return "flash-only";
    return canFlash.value && flashFirmware.value
      ? "flash-then-auth"
      : "auth-only";
  });

  const currentStats = computed(() => ({
    active: slots.value.filter((s) => ACTIVE_STATUSES.includes(s.status))
      .length,
    done: slots.value.filter((s) => s.status === "done").length,
    failed: slots.value.filter((s) => s.status === "failed").length,
    skipped: slots.value.filter((s) => s.status === "skipped").length,
  }));

  const firmwareReady = computed(
    () =>
      canFlash.value &&
      flashFirmware.value &&
      !!firmwarePath.value &&
      (firmwareSource.value === "local" ||
        defaultFirmwareStatus.value === "ready"),
  );
  const inputsValid = computed(
    () =>
      (opMode.value === "auth-only" || firmwareReady.value) &&
      (!authorizeEnabled.value || !!authConfig.value.excelPath),
  );

  const isBusy = computed(
    () => acquiring.value || currentStats.value.active > 0,
  );
  const commandPrefix = computed(() => resolveCommandPrefix(authConfig.value));
  const commandPrefixValid = computed(() => commandPrefix.value !== null);
  /** Configuration checks apply to both batch starts and individual retries. */
  const configurationDisabledReason = computed(() => {
    if (opMode.value !== "auth-only" && !firmwareReady.value)
      return "batchFlashAuth.toolbar.selectFirmwareFirst";
    // Flash-only batch: the Excel sheet is not used, so its checks don't apply.
    if (authorizeEnabled.value) {
      if (!commandPrefixValid.value)
        return "batchFlashAuth.toolbar.invalidCommandPrefix";
      if (!authConfig.value.excelPath)
        return "batchFlashAuth.toolbar.selectExcelFirst";
      if (excelError.value) return "batchFlashAuth.toolbar.excelInvalid";
      if (excelLoading.value || !excelStats.value)
        return "batchFlashAuth.toolbar.excelValidationPending";
      // Only NEW devices need an Available row ("remaining"). Devices already
      // recorded in the sheet (in-progress or used rows) are matched by MAC
      // and reuse their own row — recovery after KV loss or a retry works
      // with remaining = 0, and unrecorded devices surface per-slot as
      // no_code. Block start only when the sheet offers neither codes to
      // allocate nor history to recover.
      if (
        excelStats.value.remaining +
          excelStats.value.inProgress +
          excelStats.value.used <=
        0
      )
        return "batchFlashAuth.toolbar.excelExhausted";
    }
    return null;
  });
  /** Batch-only availability; single-port retries may run beside active ports. */
  const startDisabledReason = computed(() => {
    if (archiveStatus.value === "archiving")
      return "batchFlashAuth.toolbar.archiveInProgress";
    if (isBusy.value) return "batchFlashAuth.toolbar.batchInProgress";
    if (configurationDisabledReason.value)
      return configurationDisabledReason.value;
    if (!slots.value.some((slot) => !isQuarantinedSlot(slot)))
      return "batchFlashAuth.toolbar.noIdlePorts";
    return null;
  });
  const canStart = computed(() => startDisabledReason.value === null);
  const canCancel = computed(() => isBusy.value);
  const retryTargets = computed(() =>
    slots.value.filter(
      (slot) =>
        (slot.status === "failed" || slot.status === "no_code") &&
        !isQuarantinedSlot(slot),
    ),
  );
  const canRetry = computed(
    () => canStart.value && retryTargets.value.length > 0,
  );
  const retryPortDisabledReason = computed(() => {
    if (!isTauriRuntime()) return "settings.desktopOnly";
    if (archiveStatus.value === "archiving")
      return "batchFlashAuth.toolbar.archiveInProgress";
    // A probe ends independently and cannot settle an overlapping retry.
    if (
      acquiring.value ||
      slots.value.some((slot) => slot.status === "reading")
    )
      return "batchFlashAuth.toolbar.batchInProgress";
    return configurationDisabledReason.value;
  });
  const readDisabledReason = computed(() => {
    if (!isTauriRuntime()) return "settings.desktopOnly";
    if (archiveStatus.value === "archiving")
      return "batchFlashAuth.toolbar.archiveInProgress";
    if (
      acquiring.value ||
      (batchStartTime.value !== null && batchEndTime.value === null)
    )
      return "batchFlashAuth.toolbar.readAllBusy";
    if (!commandPrefixValid.value)
      return "batchFlashAuth.config.invalidCommandPrefix";
    return null;
  });
  const canReadAll = computed(
    () => !readDisabledReason.value && !isBusy.value && slots.value.length > 0,
  );
  /** Archiving needs a finished batch (results to record) and — when
   *  authorization ran — the Excel path (the sheet copy is the core of the
   *  archive). A flash-only batch has no sheet to copy. */
  const canArchive = computed(
    () =>
      !isBusy.value &&
      (completedArchive.value !== null ||
        (batchEndTime.value !== null &&
          slots.value.length > 0 &&
          (!authorizeEnabled.value || !!authConfig.value.excelPath))),
  );
  const filterActive = computed(
    () => filterConfig.value.blockedPorts.length > 0,
  );

  // ── Slot helpers ──────────────────────────────────────────────────────────
  function findSlot(port: string): BatchSlotState | undefined {
    return slots.value.find((s) => s.port === port);
  }

  function updateSlot(port: string, patch: Partial<BatchSlotState>) {
    const slot = findSlot(port);
    if (slot) Object.assign(slot, patch);
  }

  // ── Port-manager integration ─────────────────────────────────────────────
  /**
   * Release a port back to the port-manager, but only if batch-auth currently
   * claims it. Safe to call on every terminal-state transition; ports we never
   * acquired (or already released) are a no-op.
   */
  function releasePortIfClaimed(port: string): void {
    if (!claimedPorts.has(port)) return;
    usePortManagerStore().release(port, PORT_OWNER);
    claimedPorts.delete(port);
  }

  /**
   * Release every still-claimed port. Used on teardown (cleanup) to avoid
   * leaking claims if a terminal event never arrived.
   */
  function releaseAllClaimedPorts(): void {
    const pm = usePortManagerStore();
    for (const port of claimedPorts) pm.release(port, PORT_OWNER);
    claimedPorts.clear();
  }

  /**
   * Pre-check ownership and acquire free ports for a batch operation. Ports
   * already held by another feature are NOT preempted: they are collected and
   * surfaced to the user via a single summary dialog (the operator decides
   * whether to release them elsewhere and retry), then omitted from the
   * returned list. Each acquired port is registered in `claimedPorts`.
   *
   * Returns the subset of `ports` that batch-auth may now open.
   */
  async function acquireBatchPorts(ports: string[]): Promise<string[]> {
    const pm = usePortManagerStore();
    const busy: Array<{ port: string; owner: string }> = [];
    const free: string[] = [];
    for (const port of ports) {
      const owner = pm.currentOwner(port);
      if (owner && owner !== PORT_OWNER) {
        busy.push({ port, owner });
      } else {
        free.push(port);
      }
    }

    if (busy.length > 0) {
      const lines = busy
        .map((b) => t("batchFlashAuth.errors.port.inUseOwner", b))
        .join("\n");
      // Informative dialog only (no preemption, no cancel decision): the user
      // must release the ports from the owning feature themselves.
      void showConfirmDialog({
        title: t("batchFlashAuth.errors.port.inUse"),
        message: lines,
        kind: "warning",
        showCancel: false,
      });
    }

    const acquired: string[] = [];
    for (const port of free) {
      // Same-owner (batch-auth) acquire is an idempotent refresh; a fresh free
      // port takes the synchronous fast path. Either way the result is "ok".
      const outcome = await pm.acquire({
        id: PORT_OWNER,
        port,
        onReleaseRequest: async (requester) => {
          // Batch-auth never yields a port mid-operation: a preempted handle
          // would leave the device in an undefined state. Tell the requester
          // why, then deny.
          void showConfirmDialog({
            title: t("batchFlashAuth.errors.port.heldByBatch", { port }),
            message: t("batchFlashAuth.errors.port.busyReason", {
              owner: requester,
            }),
            kind: "warning",
            showCancel: false,
          });
          return false;
        },
        onReleased: (reason) => {
          // Reached only for involuntary reasons (e.g. hotplug) since
          // onReleaseRequest always denies. Drop our bookkeeping so a later
          // retry can re-acquire cleanly.
          claimedPorts.delete(port);
          if (reason !== "requested") {
            updateSlot(port, {
              status: "failed",
              error: t("batchFlashAuth.errors.port.lost"),
            });
            checkBatchCompletion();
          }
        },
      });
      if (outcome === "ok") {
        claimedPorts.add(port);
        acquired.push(port);
      }
    }
    return acquired;
  }

  // ── Port management ───────────────────────────────────────────────────────
  function addPorts(ports: string[]) {
    const existing = new Set(slots.value.map((s) => s.port));
    for (const port of ports) {
      if (!existing.has(port)) {
        const entry: BatchSlotState = {
          port,
          status: "idle",
          progress: 0,
          currentPhase: "",
        };
        slots.value.push(entry);
        existing.add(port);
      }
    }
  }

  function removeSlot(port: string) {
    const slot = findSlot(port);
    if (!slot) return;
    if (
      slot.status === "idle" ||
      slot.status === "done" ||
      slot.status === "skipped"
    ) {
      slots.value = slots.value.filter((s) => s.port !== port);
    }
  }

  function blockPort(port: string) {
    addBlockedPort(port);
    const slot = findSlot(port);
    if (slot && !ACTIVE_STATUSES.includes(slot.status)) {
      slots.value = slots.value.filter((s) => s.port !== port);
    }
  }

  async function refreshPorts(preserveResults: boolean) {
    const generation = ++portsGeneration;
    portsLoading.value = true;
    portsError.value = "";
    try {
      const all = await serialPortDiscovery.listPorts();
      if (generation !== portsGeneration) return;
      lastScannedPorts.value = all.map((row) => row.path);
      // Device events must not discard task results while updating available ports.
      const present = new Set(lastScannedPorts.value);
      slots.value = slots.value.filter(
        (slot) =>
          ACTIVE_STATUSES.includes(slot.status) ||
          (preserveResults &&
            (slot.status !== "idle" ||
              currentBatchPorts.value.includes(slot.port) ||
              isQuarantinedSlot(slot))) ||
          present.has(slot.port),
      );
      addPorts(
        applyPortFilter(
          lastScannedPorts.value,
          filterConfig.value.blockedPorts,
        ),
      );
    } catch (error) {
      if (generation === portsGeneration)
        portsError.value =
          error instanceof Error ? error.message : String(error);
    } finally {
      if (generation === portsGeneration) portsLoading.value = false;
    }
  }

  async function autoAssign() {
    await refreshPorts(false);
  }

  async function validateExcel(path: string) {
    const generation = ++excelValidationGeneration;
    excelStats.value = null;
    excelError.value = null;
    excelLoading.value = false;
    if (!path || !isTauriRuntime()) {
      return;
    }
    excelLoading.value = true;
    const current = () =>
      generation === excelValidationGeneration &&
      path === authConfig.value.excelPath;
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      const stats = await invoke<ExcelStats>("validate_excel_cmd", {
        path,
      });
      if (!current()) return;
      excelStats.value = stats;
      if (completedArchive.value?.excelPath === path) {
        completedArchive.value = {
          ...completedArchive.value,
          excelStats: { ...stats },
        };
      }
      excelError.value = null;
      if (excelStats.value) {
        rLog.info(
          `[batch-auth] excel selected: path=${path} total=${excelStats.value.total} used=${excelStats.value.used} remaining=${excelStats.value.remaining}`,
        );
      }
    } catch (e) {
      if (!current()) return;
      excelStats.value = null;
      const raw = String(e);
      excelError.value = EXCEL_ERROR_CODES[raw] ?? raw;
    } finally {
      if (current()) excelLoading.value = false;
    }
  }

  watch(() => authConfig.value.excelPath, validateExcel, {
    immediate: true,
    flush: "sync",
  });

  // ── Default-firmware download ─────────────────────────────────────────────
  async function saveFirmwareConfig() {
    await saveBatchFlashAuthFirmwareConfig({
      source: firmwareSource.value,
      version: selectedDefaultVersion.value,
      localPath: localFirmwarePath.value,
    });
  }

  function setLocalFirmwarePath(path: string) {
    firmwarePath.value = path;
    localFirmwarePath.value = path;
    rLog.info(`[batch-auth] firmware selected: source=local path=${path}`);
    void saveFirmwareConfig();
  }

  function invalidateFirmware() {
    firmwareGeneration++;
    firmwarePath.value = "";
    firmwareDownloadProgress.value = null;
    defaultFirmwareStatus.value = "idle";
    defaultFirmwareError.value = "";
    defaultFirmwareEntries.value = [];
  }

  function setFirmwareSource(source: BatchFirmwareSource) {
    if (firmwareSource.value === source) return;
    firmwareSource.value = source;
    invalidateFirmware();
    if (source === "local") localFirmwarePath.value = "";
    void saveFirmwareConfig();
  }

  async function downloadDefaultFirmware(version: string) {
    if (!isTauriRuntime()) return;
    const entry = defaultFirmwareEntries.value.find(
      (e) => e.version === version,
    );
    if (
      !entry ||
      entry.chip !== chipId.value ||
      firmwareSource.value !== "default"
    )
      return;
    const generation = ++firmwareGeneration;
    firmwarePath.value = "";
    selectedDefaultVersion.value = version;
    void saveFirmwareConfig();
    const current = () =>
      generation === firmwareGeneration &&
      chipId.value === entry.chip &&
      firmwareSource.value === "default" &&
      selectedDefaultVersion.value === version;
    defaultFirmwareStatus.value = "downloading";
    defaultFirmwareError.value = "";
    firmwareDownloadProgress.value = 0;
    try {
      const path = await downloadAuthFirmware(entry, generation);
      if (!current()) return;
      firmwarePath.value = path;
      rLog.info(
        `[batch-auth] firmware ready: source=default version=${version} path=${firmwarePath.value}`,
      );
      defaultFirmwareStatus.value = "ready";
    } catch (e) {
      if (!current()) return;
      firmwarePath.value = "";
      defaultFirmwareStatus.value = "error";
      defaultFirmwareError.value = e instanceof Error ? e.message : String(e);
    } finally {
      if (current()) firmwareDownloadProgress.value = null;
    }
  }

  async function loadDefaultFirmwareList() {
    if (!isTauriRuntime() || firmwareSource.value !== "default") return;
    invalidateFirmware();
    const generation = firmwareGeneration;
    defaultFirmwareStatus.value = "loading";
    defaultFirmwareError.value = "";
    try {
      const { manifest } = await fetchAuthFirmwareManifest();
      if (generation !== firmwareGeneration) return;
      defaultFirmwareEntries.value = filterByChip(
        manifest.firmwares,
        chipId.value,
      );
      defaultFirmwareStatus.value = "idle";
      // Restore the previously selected version's path if still available.
      if (
        selectedDefaultVersion.value &&
        defaultFirmwareEntries.value.some(
          (e) => e.version === selectedDefaultVersion.value,
        )
      ) {
        await downloadDefaultFirmware(selectedDefaultVersion.value);
      }
    } catch (e) {
      if (generation !== firmwareGeneration) return;
      defaultFirmwareStatus.value = "error";
      defaultFirmwareError.value = e instanceof Error ? e.message : String(e);
      defaultFirmwareEntries.value = [];
    }
  }

  // ── Flash actions ─────────────────────────────────────────────────────────

  /** batch_auth_start rejected before any slot ran (e.g. Excel file locked):
   *  fail the just-started ports so nothing hangs in reading_mac. */
  function failPortsOnStartError(ports: string[], e: unknown) {
    const raw = String(e);
    const msg = EXCEL_ERROR_CODES[raw] ? t(EXCEL_ERROR_CODES[raw]) : raw;
    rLog.error(`[batch-auth] batch_auth_start rejected: ${raw}`);
    for (const port of ports) {
      updateSlot(port, { status: "failed", error: msg, currentPhase: "" });
      releasePortIfClaimed(port);
    }
    checkBatchCompletion();
  }

  function buildStartConfig(resolvedPrefix: string): BatchAuthStartConfig {
    const fw =
      canFlash.value && flashFirmware.value
        ? firmwarePath.value || undefined
        : undefined;
    let flashStartHex: string | undefined;
    let flashEndHex: string | undefined;
    if (fw) {
      const m = chipManifest(chipId.value);
      const preset = m.erasePresets.fullChipNoRf ?? m.erasePresets.fullChip;
      flashStartHex = preset?.start ?? "0x00000000";
      flashEndHex = preset?.end ?? m.flashSize;
    }
    return {
      chipId: chipId.value,
      baudRate: baudRate.value,
      authBaudRate: authBaudRate.value,
      firmwarePath: fw,
      flashStartHex,
      flashEndHex,
      excelPath: authConfig.value.excelPath,
      conflictPolicy: authConfig.value.conflictPolicy,
      authStorage: authConfig.value.authStorage,
      commandPrefix: resolvedPrefix,
      authorizeEnabled: authorizeEnabled.value,
    };
  }

  async function submitBatch(config: BatchAuthStartConfig, ports: string[]) {
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      await invoke("batch_auth_start", { config, ports });
    } catch (e) {
      failPortsOnStartError(ports, e);
    }
  }

  async function startAuth() {
    await startTargets(slots.value.filter((slot) => !isQuarantinedSlot(slot)));
  }

  async function startTargets(targets: BatchSlotState[]) {
    if (!canStart.value || !targets.length) return;
    const resolvedPrefix = authorizeEnabled.value ? commandPrefix.value : "";
    if (resolvedPrefix === null) return;
    const config = buildStartConfig(resolvedPrefix);
    completionBanner.value = null;
    for (const slot of targets) {
      updateSlot(slot.port, {
        status: "idle",
        progress: 0,
        currentPhase: "",
        error: undefined,
        excelError: undefined,
        cancelledAfterWrite: undefined,
        writeUncertain: undefined,
      });
    }
    if (!isTauriRuntime()) return;
    cancelledPorts.clear();
    batchStartTime.value = Date.now();
    completedArchive.value = null;
    captureRunConfig(config);
    batchEndTime.value = null;
    archiveStatus.value = "idle";
    archiveError.value = "";
    lastArchivePath.value = "";
    const idlePorts = targets.map((s) => s.port);

    // Acquire ports through the port-manager before opening them in Rust.
    // Ports held by another feature are reported to the user (dialog) and
    // skipped — batch-auth never preempts an active owner.
    const acquiredPorts = await claimTargets(idlePorts);
    const blockedPorts = idlePorts.filter((p) => !acquiredPorts.includes(p));
    for (const port of blockedPorts) {
      const owner = usePortManagerStore().currentOwner(port) ?? "?";
      updateSlot(port, {
        status: "skipped",
        currentPhase: "",
        error: t("batchFlashAuth.errors.port.busyReason", { owner }),
      });
    }

    // An empty run must not fall back to counting untouched prior results.
    currentBatchPorts.value = acquiredPorts.length ? acquiredPorts : idlePorts;
    for (const port of acquiredPorts) {
      updateSlot(port, {
        // Flash-only slots never read a MAC; show them as flashing right away.
        status: authorizeEnabled.value ? "reading_mac" : "flashing",
        progress: 0,
        currentPhase: authorizeEnabled.value ? "reading_mac" : "",
        error: undefined,
        excelError: undefined,
        cancelledAfterWrite: undefined,
        writeUncertain: undefined,
      });
    }

    if (acquiredPorts.length === 0) {
      checkBatchCompletion();
      return;
    }

    await submitBatch(config, acquiredPorts);
  }

  async function claimTargets(ports: string[]) {
    acquiring.value = true;
    try {
      return await acquireBatchPorts(ports);
    } finally {
      acquiring.value = false;
    }
  }

  async function startBatch() {
    await startAuth();
  }

  async function retryFailed() {
    if (!canRetry.value) return;
    await startTargets(retryTargets.value);
  }

  async function retryPort(port: string) {
    if (retryPortDisabledReason.value) return;
    const resolvedPrefix = authorizeEnabled.value ? commandPrefix.value : "";
    if (resolvedPrefix === null) return;
    const slot = findSlot(port);
    if (!slot) return;
    if (slot.status !== "failed" && slot.status !== "no_code") return;
    if (isQuarantinedSlot(slot)) return;
    const config = buildStartConfig(resolvedPrefix);
    cancelledPorts.delete(port);
    completionBanner.value = null;
    if (!currentBatchPorts.value.includes(port))
      currentBatchPorts.value.push(port);
    updateSlot(port, {
      status: "idle",
      progress: 0,
      currentPhase: "",
      error: undefined,
      excelError: undefined,
      cancelledAfterWrite: undefined,
      writeUncertain: undefined,
    });
    batchEndTime.value = null;
    completedArchive.value = null;
    // Acquire the single retry port; if it's now held elsewhere, abort cleanly.
    const acquired = await claimTargets([port]);
    if (!acquired.includes(port)) {
      const owner = usePortManagerStore().currentOwner(port) ?? "?";
      updateSlot(port, {
        status: "failed",
        error: t("batchFlashAuth.errors.port.busyReason", { owner }),
      });
      checkBatchCompletion();
      return;
    }
    updateSlot(port, {
      status: authorizeEnabled.value ? "reading_mac" : "flashing",
      currentPhase: authorizeEnabled.value ? "reading_mac" : "",
    });
    captureRunConfig(config);
    await submitBatch(config, [port]);
  }

  async function cancelPort(port: string) {
    if (!isTauriRuntime()) return;
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("batch_auth_cancel_port", { port });
  }

  async function cancelAll() {
    if (!isTauriRuntime()) return;
    const { invoke } = await import("@tauri-apps/api/core");
    await invoke("batch_auth_cancel_all");
  }

  async function readPort(port: string) {
    const slot = findSlot(port);
    if (!slot || ACTIVE_STATUSES.includes(slot.status)) return;
    await readPorts([port]);
  }

  async function readAll() {
    if (!canReadAll.value) return;
    await readPorts(slots.value.map((s) => s.port));
  }

  async function readPorts(ports: string[]) {
    const resolvedPrefix = commandPrefix.value;
    if (readDisabledReason.value || resolvedPrefix === null) return;
    const acquired = await claimTargets(ports);
    if (!acquired.length) return;
    const previous = new Map<string, BatchSlotStatus>();
    for (const port of acquired) {
      previous.set(port, findSlot(port)?.status ?? "idle");
      updateSlot(port, { status: "reading", readError: undefined });
    }
    try {
      const { invoke } = await import("@tauri-apps/api/core");
      await invoke("batch_auth_read_ports", {
        config: {
          chipId: chipId.value,
          baudRate: authBaudRate.value,
          authStorage: authConfig.value.authStorage,
          commandPrefix: resolvedPrefix,
        },
        ports: acquired,
      });
    } catch (error) {
      const readError = error instanceof Error ? error.message : String(error);
      for (const [port, status] of previous) {
        if (findSlot(port)?.status !== "reading") continue;
        updateSlot(port, { status, readError });
        releasePortIfClaimed(port);
      }
    }
  }

  // ── Archive ───────────────────────────────────────────────────────────────

  function captureArchiveInput(): BatchArchiveInput {
    return {
      chipId: chipId.value,
      opMode: opMode.value,
      baudRate: baudRate.value,
      authBaudRate: authBaudRate.value,
      firmwareSource: firmwareSource.value,
      firmwareVersion:
        firmwareSource.value === "default" ? selectedDefaultVersion.value : "",
      firmwarePath: firmwarePath.value,
      excelPath: authConfig.value.excelPath,
      conflictPolicy: authConfig.value.conflictPolicy,
      authStorage: authConfig.value.authStorage,
      excelStats: excelStats.value ? { ...excelStats.value } : null,
      completionBanner: completionBanner.value
        ? { ...completionBanner.value }
        : null,
      batchStartTime: batchStartTime.value,
      batchEndTime: batchEndTime.value,
      currentBatchPorts: [...currentBatchPorts.value],
      slots: slots.value.map((slot) => ({
        ...slot,
        cancelled: cancelledPorts.has(slot.port),
      })),
      cumulativeStats: {
        flash: { ...cumulativeStats.value.flash },
        auth: { ...cumulativeStats.value.auth },
      },
      blockedPorts: [...filterConfig.value.blockedPorts],
    };
  }

  function captureRunConfig(config: BatchAuthStartConfig): void {
    // Capture the values actually submitted to Rust, before awaiting execution.
    runConfig = {
      chipId: config.chipId,
      opMode: !config.authorizeEnabled
        ? "flash-only"
        : config.firmwarePath
          ? "flash-then-auth"
          : "auth-only",
      baudRate: config.baudRate,
      authBaudRate: config.authBaudRate,
      firmwareSource: firmwareSource.value,
      firmwareVersion:
        firmwareSource.value === "default" ? selectedDefaultVersion.value : "",
      firmwarePath: config.firmwarePath ?? "",
      excelPath: config.excelPath,
      conflictPolicy: config.conflictPolicy,
      authStorage: config.authStorage ?? "kv",
      blockedPorts: [...filterConfig.value.blockedPorts],
    };
  }

  /** Export the finished batch into an archive folder: a copy of the auth
   *  Excel sheet, the firmware binary (when one was flashed), a logs.zip,
   *  batch-summary.json and batch-slots.csv. The user picks the parent
   *  directory; one timestamped subfolder is created per run. */
  async function archiveBatch() {
    if (!canArchive.value || !isTauriRuntime()) return;
    if (archiveStatus.value === "archiving") return;
    const input = completedArchive.value ?? captureArchiveInput();
    const previousStatus = archiveStatus.value;
    const generation = ++archiveGeneration;
    archiveStatus.value = "archiving";
    archiveError.value = "";
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      if (generation !== archiveGeneration) return;
      const dir = await open({ directory: true, multiple: false });
      if (generation !== archiveGeneration) return;
      if (typeof dir !== "string" || !dir) {
        archiveStatus.value = previousStatus === "done" ? "done" : "idle";
        return;
      }
      const now = new Date();
      const folderName = buildArchiveFolderName(input.chipId, now);
      const summary = buildBatchArchiveSummary(input, now);
      const slotsCsv = buildSlotsCsv(input.slots, input.currentBatchPorts);
      const fw = input.opMode !== "auth-only" ? input.firmwarePath : undefined;
      const { invoke } = await import("@tauri-apps/api/core");
      if (generation !== archiveGeneration) return;
      const path = await invoke<string>("archive_batch_cmd", {
        destDir: dir,
        folderName,
        // Flash-only batches never touch the sheet; don't archive a copy.
        excelPath: input.opMode === "flash-only" ? "" : input.excelPath,
        firmwarePath: fw,
        summaryJson: JSON.stringify(summary),
        slotsCsv,
      });
      if (generation !== archiveGeneration) return;
      lastArchivePath.value = path;
      archiveStatus.value = "done";
      rLog.info(`[batch-auth] batch archived to ${path}`);
    } catch (e) {
      if (generation !== archiveGeneration) return;
      archiveError.value = e instanceof Error ? e.message : String(e);
      archiveStatus.value = "error";
      rLog.error(`[batch-auth] archive failed: ${archiveError.value}`);
    }
  }

  // ── Progress event handler ────────────────────────────────────────────────

  function normalizePhase(phase: unknown): string {
    if (typeof phase === "string") return phase;
    if (phase !== null && typeof phase === "object") {
      if ("write_segment" in (phase as object)) return "write_segment";
      if ("other" in (phase as object))
        return (phase as { other: string }).other;
      const key = Object.keys(phase as object)[0];
      if (key) return key;
    }
    return "unknown";
  }

  function handleFlashProgress(ev: BatchFlashProgressEvent) {
    const { port, event: e } = ev;
    if (!findSlot(port)) return;

    if (e.kind === "percent") {
      updateSlot(port, { progress: e.value });
    } else if (e.kind === "phase") {
      updateSlot(port, { currentPhase: normalizePhase(e.phase) });
    } else if (e.kind === "done") {
      const r = e.result;
      // Flash-only runs never read the device identity, so a terminal outcome
      // must drop probe leftovers (readError, mac, credentials) — they belong
      // to whatever device was on the port when the probe ran, not to this one.
      if ("ok" in r) {
        updateSlot(port, {
          status: "done",
          progress: 100,
          currentPhase: "",
          readError: undefined,
          mac: undefined,
          authUuid: undefined,
          isAuthorized: undefined,
        });
        cumulativeStats.value.flash.total++;
        cumulativeStats.value.flash.success++;
      } else if ("err" in r) {
        updateSlot(port, {
          status: "failed",
          error: r.err.message,
          readError: undefined,
          mac: undefined,
          authUuid: undefined,
          isAuthorized: undefined,
        });
        cumulativeStats.value.flash.total++;
        cumulativeStats.value.flash.fail++;
      } else {
        // cancelled — not counted in cumulative
        cancelledPorts.add(port);
        updateSlot(port, { status: "idle", progress: 0, currentPhase: "" });
      }
      releasePortIfClaimed(port);
      scheduleSaveStats();
      checkBatchCompletion();
    }
  }

  function handleAuthProgress(ev: BatchAuthProgressEvent) {
    const { port, step } = ev;
    if (!findSlot(port)) return;

    if (step === "reading_mac") {
      updateSlot(port, { status: "reading_mac", currentPhase: "reading_mac" });
    } else if (
      step === "reading_auth" ||
      step === "writing_auth" ||
      step === "verifying"
    ) {
      updateSlot(port, { status: "authorizing", currentPhase: step });
    } else if (step === "done") {
      updateSlot(port, {
        status: "done",
        progress: 100,
        currentPhase: "",
        mac: ev.mac,
        authUuid: ev.uuid,
        // The device is authorized by definition now; overwrite any stale
        // "not authorized" flag left by a pre-batch read probe (the done
        // event carries no uuid, so the probe flag would otherwise stick).
        isAuthorized: true,
        readError: undefined,
        excelError: ev.excelError,
      });
      cumulativeStats.value.auth.total++;
      cumulativeStats.value.auth.success++;
      releasePortIfClaimed(port);
      scheduleSaveStats();
      checkBatchCompletion();
    } else if (step === "failed" || step === "write_uncertain") {
      updateSlot(port, {
        status: "failed",
        error: ev.error ?? "Unknown auth error",
        excelError: ev.excelError,
        mac: ev.mac,
        // This outcome supersedes credential info from a prior run/probe —
        // a stale uuid would otherwise leak into the archive CSV.
        authUuid: ev.uuid,
        isAuthorized: undefined,
        cancelledAfterWrite: undefined,
        writeUncertain: step === "write_uncertain",
      });
      // In a flash-only batch the only failure source is the flash step.
      const failStats = authorizeEnabled.value
        ? cumulativeStats.value.auth
        : cumulativeStats.value.flash;
      failStats.total++;
      failStats.fail++;
      releasePortIfClaimed(port);
      scheduleSaveStats();
      checkBatchCompletion();
    } else if (step === "no_code") {
      updateSlot(port, {
        status: "no_code",
        currentPhase: "",
        mac: ev.mac,
        error: undefined,
        excelError: undefined,
        readError: undefined,
        // The event carries no credential info; drop values from a prior run.
        authUuid: undefined,
        isAuthorized: undefined,
      });
      releasePortIfClaimed(port);
      checkBatchCompletion();
    } else if (step === "skipped") {
      updateSlot(port, {
        status: "skipped",
        currentPhase: "",
        mac: ev.mac,
        // Skipped means the device already carries auth; the event reports
        // it as existingUuid (there is no ev.uuid for this step).
        authUuid: ev.uuid ?? ev.existingUuid,
        isAuthorized: true,
        readError: undefined,
        excelError: ev.excelError,
      });
      releasePortIfClaimed(port);
      checkBatchCompletion();
    } else if (step === "cancelled") {
      cancelledPorts.add(port);
      // Reset to idle so the slot can be retried without remove+re-add.
      updateSlot(port, {
        status: "idle",
        progress: 0,
        currentPhase: "",
        error: undefined,
        excelError: undefined,
      });
      releasePortIfClaimed(port);
      checkBatchCompletion();
    } else if (step === "cancelled_after_write") {
      // auth_write was sent but cancel arrived before verify. The credential
      // may already be on the device (KV overwritable, OTP permanent).
      // Surface as failed with quarantine flag so operator can isolate device.
      updateSlot(port, {
        status: "failed",
        error: "Cancelled after auth write — device may carry credential",
        excelError: ev.excelError,
        mac: ev.mac,
        cancelledAfterWrite: true,
        authUuid: ev.uuid,
      });
      cumulativeStats.value.auth.total++;
      cumulativeStats.value.auth.fail++;
      releasePortIfClaimed(port);
      scheduleSaveStats();
      checkBatchCompletion();
    } else if (step === "default_mac") {
      updateSlot(port, {
        status: "failed",
        currentPhase: "",
        mac: ev.mac,
        error: t("batchFlashAuth.defaultMacError"),
        // Factory-default MAC means the device identity is unknown; drop
        // credential info from a prior run.
        authUuid: undefined,
        isAuthorized: undefined,
      });
      cumulativeStats.value.auth.total++;
      cumulativeStats.value.auth.fail++;
      releasePortIfClaimed(port);
      scheduleSaveStats();
      checkBatchCompletion();
    } else if (step === "flashing" && ev.event) {
      const e = ev.event as FlashProgressPayload;
      if (e.kind === "percent") {
        updateSlot(port, { progress: e.value });
      } else if (e.kind === "phase") {
        updateSlot(port, {
          status: "flashing",
          currentPhase: normalizePhase(e.phase),
        });
      } else if (e.kind === "done" && "ok" in e.result) {
        if (authorizeEnabled.value) {
          // Flash sub-step completed; transition to auth phase while waiting for auth events.
          updateSlot(port, {
            status: "reading_mac",
            progress: 0,
            currentPhase: "reading_mac",
          });
        } else {
          // Flash-only batch: the flash result is the terminal outcome. The
          // device identity is never read, so drop probe leftovers (mac,
          // credentials) — they belong to whatever device was on the port
          // when the probe ran, not to this one.
          updateSlot(port, {
            status: "done",
            progress: 100,
            currentPhase: "",
            readError: undefined,
            mac: undefined,
            authUuid: undefined,
            isAuthorized: undefined,
          });
          cumulativeStats.value.flash.total++;
          cumulativeStats.value.flash.success++;
          releasePortIfClaimed(port);
          scheduleSaveStats();
          checkBatchCompletion();
        }
      }
      // err/cancelled: the subsequent auth 'failed'/'skipped' step handles final state.
    }
  }

  function handleReadProgress(ev: BatchAuthReadProgressEvent) {
    const { port, step } = ev;
    if (!findSlot(port)) return;
    if (step === "done") {
      updateSlot(port, {
        status: "idle",
        mac: ev.mac,
        authUuid: ev.uuid,
        isAuthorized: typeof ev.uuid === "string",
        readError: undefined,
      });
    } else if (step === "failed") {
      updateSlot(port, {
        status: "idle",
        mac: undefined,
        authUuid: undefined,
        isAuthorized: undefined,
        readError: ev.error,
      });
    } else if (step === "cancelled") {
      updateSlot(port, { status: "idle" });
    }
    // The read probe opens the port transiently; release it now that the
    // probe is over (done/failed/cancelled are all terminal for the probe).
    releasePortIfClaimed(port);
  }

  function checkBatchCompletion() {
    const anyActive = slots.value.some((s) =>
      ACTIVE_STATUSES.includes(s.status),
    );
    if (
      anyActive ||
      batchStartTime.value === null ||
      batchEndTime.value !== null
    )
      return;

    // Count only slots from the current run to avoid prior-run done slots skewing
    // the banner. currentBatchPorts is set by startAuth; when empty
    // (e.g. direct test calls), fall back to all slots.
    const batchPortSet = new Set(currentBatchPorts.value);
    const batchSlots =
      batchPortSet.size > 0
        ? slots.value.filter((s) => batchPortSet.has(s.port))
        : slots.value;
    const done = batchSlots.filter((s) => s.status === "done").length;
    const failed = batchSlots.filter(
      (s) => s.status === "failed" || s.status === "no_code",
    ).length;
    const skipped = batchSlots.filter((s) => s.status === "skipped").length;

    batchEndTime.value = Date.now();
    const cancelled = batchSlots.filter((s) =>
      cancelledPorts.has(s.port),
    ).length;
    if (cancelled > 0) {
      completionBanner.value = {
        kind: "cancelled",
        done,
        failed,
        skipped,
        cancelled,
      };
    } else if (done === 0 && failed === 0 && skipped > 0) {
      completionBanner.value = { kind: "all-skipped", count: skipped };
    } else if (failed === 0) {
      completionBanner.value = { kind: "all-success", count: done };
    } else if (done === 0) {
      completionBanner.value = { kind: "all-failed" };
    } else {
      completionBanner.value = { kind: "partial", done, failed };
    }
    flushSaveStats();
    completedArchive.value = {
      ...captureArchiveInput(),
      ...runConfig,
      // Completion triggers a fresh sheet read. Until it settles, the pre-run
      // row counts are not a trustworthy completed-run statistic.
      excelStats: null,
    };
    void validateExcel(authConfig.value.excelPath);
  }

  function dismissBanner() {
    completionBanner.value = null;
  }

  // ── Port filter ───────────────────────────────────────────────────────────
  function addBlockedPort(port: string) {
    const normalized = normalizePortName(port);
    if (!filterConfig.value.blockedPorts.includes(normalized)) {
      filterConfig.value.blockedPorts.push(normalized);
    }
    slots.value = slots.value.filter(
      (s) =>
        s.status !== "idle" ||
        !filterConfig.value.blockedPorts.includes(normalizePortName(s.port)),
    );
    void saveFilterConfig();
  }

  function removeBlockedPort(port: string) {
    const normalized = normalizePortName(port);
    filterConfig.value.blockedPorts = filterConfig.value.blockedPorts.filter(
      (p) => p !== normalized,
    );
    void saveFilterConfig();
  }

  // ── Cumulative stats reset ────────────────────────────────────────────────
  function resetFlashStats() {
    cumulativeStats.value.flash = { total: 0, success: 0, fail: 0 };
    flushSaveStats();
  }

  function resetAuthStats() {
    cumulativeStats.value.auth = { total: 0, success: 0, fail: 0 };
    flushSaveStats();
  }

  // ── Debounced cumulative stats save ──────────────────────────────────────
  function scheduleSaveStats() {
    clearTimeout(_saveStatsTimer);
    _saveStatsTimer = setTimeout(() => {
      _saveStatsTimer = undefined;
      void saveCumulativeStats();
    }, 1000);
  }

  function flushSaveStats() {
    clearTimeout(_saveStatsTimer);
    _saveStatsTimer = undefined;
    void saveCumulativeStats();
  }

  // ── Persistence ───────────────────────────────────────────────────────────
  async function loadPersistedData() {
    const {
      cumulative,
      filter,
      firmware,
      authConfig: savedAuthConfig,
      sharedConfig,
    } = await loadBatchFlashAuthWorkspace();
    if (cumulative) cumulativeStats.value = cumulative;
    if (filter) filterConfig.value = filter;
    if (savedAuthConfig) {
      // Pick known fields explicitly: legacy sessions may have persisted a
      // now-removed `lockOtpAfterAuth` key that must not leak back in.
      authConfig.value = {
        excelPath: savedAuthConfig.excelPath ?? "",
        conflictPolicy: savedAuthConfig.conflictPolicy ?? "skip",
        authStorage: (savedAuthConfig.authStorage as "kv" | "otp") ?? "kv",
        commandPrefixMode: savedAuthConfig.commandPrefixMode ?? "none",
        customCommandPrefix: savedAuthConfig.customCommandPrefix ?? "",
      };
    }
    if (sharedConfig) {
      chipId.value = sharedConfig.chipId;
      baudRate.value = sharedConfig.baudRate;
      authBaudRate.value = sharedConfig.authBaudRate;
      flashFirmware.value = sharedConfig.flashFirmware ?? true;
      authorizeEnabled.value = sharedConfig.authorizeEnabled ?? true;
    } else {
      // First run: apply manifest defaults for the initial chip.
      const m = chipManifest(chipId.value);
      baudRate.value = m.defaultBaudRate;
      authBaudRate.value = m.defaultAuthBaudRate;
    }
    if (firmware) {
      firmwareSource.value = firmware.source;
      selectedDefaultVersion.value = firmware.version;
      if (firmware.localPath) {
        localFirmwarePath.value = firmware.localPath;
      }
      if (firmware.source === "local" && firmware.localPath) {
        firmwarePath.value = firmware.localPath;
      } else if (firmware.source === "default") {
        await loadDefaultFirmwareList();
      }
    }
  }

  async function saveCumulativeStats() {
    await saveBatchFlashAuthCumulative(cumulativeStats.value);
  }

  async function saveFilterConfig() {
    await saveBatchFlashAuthFilterConfig(filterConfig.value);
  }

  async function saveAuthConfig() {
    await saveBatchFlashAuthConfig(authConfig.value);
  }

  async function saveSharedConfig() {
    await saveBatchFlashAuthSharedConfig({
      chipId: chipId.value,
      baudRate: baudRate.value,
      authBaudRate: authBaudRate.value,
      flashFirmware: flashFirmware.value,
      authorizeEnabled: authorizeEnabled.value,
    });
  }

  // ── Event listener lifecycle ──────────────────────────────────────────────
  async function ensureListener() {
    unlistenPorts ??= serialPortDiscovery.subscribe(() => {
      void refreshPorts(true);
    });
    if (!isTauriRuntime()) return;
    const { listen } = await import("@tauri-apps/api/event");
    if (!unlisten) {
      unlisten = await listen<BatchFlashProgressEvent>(
        "batch-flash-progress",
        ({ payload }) => {
          handleFlashProgress(payload);
        },
      );
    }
    if (!unlistenAuth) {
      unlistenAuth = await listen<BatchAuthProgressEvent>(
        "batch-auth-progress",
        ({ payload }) => {
          handleAuthProgress(payload);
        },
      );
    }
    if (!unlistenFwProgress) {
      unlistenFwProgress = await listen<{
        requestId: number;
        bytesDone: number;
        bytesTotal: number;
      }>("auth-firmware-download-progress", ({ payload }) => {
        if (
          payload.requestId === firmwareGeneration &&
          defaultFirmwareStatus.value === "downloading" &&
          payload.bytesTotal > 0
        ) {
          firmwareDownloadProgress.value = Math.round(
            (payload.bytesDone / payload.bytesTotal) * 100,
          );
        }
      });
    }
    if (!unlistenRead) {
      unlistenRead = await listen<BatchAuthReadProgressEvent>(
        "batch-auth-read-progress",
        ({ payload }) => {
          handleReadProgress(payload);
        },
      );
    }
  }

  function stopPortDiscovery() {
    portsGeneration++;
    portsLoading.value = false;
    unlistenPorts?.();
    unlistenPorts = undefined;
  }

  onScopeDispose(stopPortDiscovery);

  function cleanup() {
    archiveGeneration++;
    if (archiveStatus.value === "archiving") archiveStatus.value = "idle";
    stopPortDiscovery();
    excelValidationGeneration++;
    excelLoading.value = false;
    clearTimeout(_saveStatsTimer);
    _saveStatsTimer = undefined;
    releaseAllClaimedPorts();
    unlisten?.();
    unlisten = undefined;
    unlistenAuth?.();
    unlistenAuth = undefined;
    unlistenFwProgress?.();
    unlistenFwProgress = undefined;
    unlistenRead?.();
    unlistenRead = undefined;
  }

  watch(authConfig, () => void saveAuthConfig(), { deep: true });
  watch(
    [chipId, baudRate, authBaudRate, flashFirmware, authorizeEnabled],
    () => void saveSharedConfig(),
  );

  // Authorization can only be turned off for a flash-only batch, which needs
  // firmware flashing to be possible and enabled ("at least one of flash/auth
  // must run"). Re-enable it when either precondition disappears.
  watch([canFlash, flashFirmware], () => {
    if (!authorizeEnabled.value && (!canFlash.value || !flashFirmware.value)) {
      authorizeEnabled.value = true;
    }
  });

  // OTP is write-once — a device that already holds different credentials can
  // never be overwritten, so "Overwrite" is meaningless for OTP. Force Skip.
  watch(
    () => authConfig.value.authStorage,
    (storage) => {
      if (storage === "otp" && authConfig.value.conflictPolicy !== "skip") {
        authConfig.value.conflictPolicy = "skip";
      }
    },
    { immediate: true },
  );

  // Only OTP-capable chips may keep OTP storage; switching to any other chip
  // resets storage to KV so a stale "otp" cannot leak to a non-OTP chip.
  watch(chipId, () => {
    if (!isOtpCapable.value && authConfig.value.authStorage === "otp") {
      authConfig.value.authStorage = "kv";
    }
  });

  // Invalidate immediately, including A → B → A within the same Vue tick.
  watch(
    chipId,
    () => {
      if (firmwareSource.value === "default") void loadDefaultFirmwareList();
    },
    { flush: "sync" },
  );

  return {
    // State
    slots,
    chipId,
    baudRate,
    authBaudRate,
    firmwarePath,
    flashFirmware,
    authorizeEnabled,
    authConfig,
    filterConfig,
    cumulativeStats,
    completionBanner,
    firmwareSource,
    selectedDefaultVersion,
    defaultFirmwareEntries,
    defaultFirmwareStatus,
    defaultFirmwareError,
    firmwareDownloadProgress,
    excelStats,
    excelError,
    excelLoading,
    portsLoading,
    portsError,
    lastScannedPorts,
    retryPortDisabledReason,
    archiveStatus,
    archiveError,
    lastArchivePath,
    // Computed
    canFlash,
    isOtpCapable,
    opMode,
    currentStats,
    inputsValid,
    isBusy,
    canStart,
    startDisabledReason,
    canCancel,
    canRetry,
    canReadAll,
    readDisabledReason,
    commandPrefixValid,
    canArchive,
    filterActive,
    batchStartTime,
    batchEndTime,
    // Actions
    addPorts,
    removeSlot,
    autoAssign,
    setFirmwareSource,
    setLocalFirmwarePath,
    loadDefaultFirmwareList,
    downloadDefaultFirmware,
    startAuth,
    startBatch,
    retryFailed,
    retryPort,
    cancelPort,
    cancelAll,
    readPort,
    readAll,
    archiveBatch,
    blockPort,
    addBlockedPort,
    removeBlockedPort,
    resetFlashStats,
    resetAuthStats,
    dismissBanner,
    loadPersistedData,
    ensureListener,
    cleanup,
    // Internal (exposed for testing)
    handleFlashProgress,
    handleAuthProgress,
    handleReadProgress,
    checkBatchCompletion,
    currentBatchPorts,
  };
});
