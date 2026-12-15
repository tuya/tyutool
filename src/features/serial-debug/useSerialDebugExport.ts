import { computed, ref } from "vue";
import { useI18n } from "vue-i18n";
import { useSerialDebugStore } from "@/stores/serial-debug";
import { serialDebugTransport } from "./transport";
import { isTauriRuntime } from "@/runtime";
import { makeStamp } from "./utils";
import type { SerialDebugLine } from "./types";
import { formatExportLine } from "@/features/serial-debug/archive-line-text";
import { EXPORT_PAGE_SIZE } from "@/features/serial-debug/constants";

export function useSerialDebugExport(exportTitle: () => string) {
  const s = useSerialDebugStore();
  const transport = serialDebugTransport();
  const { t } = useI18n();
  const exportNotice = ref("");
  const exporting = ref(false);
  const exportFailed = ref(false);

  const activeChip = computed(() =>
    s.activeChipId
      ? (s.watchChips.find((c) => c.id === s.activeChipId) ?? null)
      : null,
  );

  const canSaveLog = computed(() => {
    if (!activeChip.value) {
      return linesAvailableForSession();
    }
    const stats = s.filterStatsById[activeChip.value.id];
    return stats?.status === "complete" && stats.totalMatches > 0;
  });

  function downloadFile(
    defaultName: string,
    chunks: BlobPart[],
    mimeType: string,
  ): void {
    const blob = new Blob(chunks, { type: mimeType });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = defaultName;
    a.click();
    URL.revokeObjectURL(url);
  }

  function linesAvailableForSession(): boolean {
    return s.lines.length > 0 || s.activeDisplayLines().length > 0;
  }

  function isExportCurrent(revision: number): boolean {
    return s.archiveSessionRevision === revision;
  }

  function showExportCancelled(): void {
    exportFailed.value = true;
    exportNotice.value = t("serialDebug.log.exportCancelled");
  }

  async function streamExportChunks(
    sourceFilterId: string | null,
    revision: number,
    onChunk: (chunk: string | Uint8Array<ArrayBuffer>) => Promise<void>,
    binary: boolean,
  ): Promise<boolean> {
    let start = 0;
    let total: number | undefined;
    let pending: SerialDebugLine[] = [];
    let wrote = false;
    async function write(items: SerialDebugLine[]) {
      if (!items.length) return;
      if (binary) {
        const rx = items.filter((line) => line.direction === "rx");
        if (rx.some((line) => !line.rawBytes))
          throw new Error(t("serialDebug.tools.noRaw"));
        const bytes = Uint8Array.from(
          rx.flatMap((line) => line.rawBytes ?? []),
        );
        if (!bytes.length) return;
        await onChunk(bytes);
      } else {
        await onChunk(
          (wrote ? "\n" : "") + items.map(formatExportLine).join("\n"),
        );
      }
      wrote = true;
    }
    do {
      if (!isExportCurrent(revision)) return false;
      const limit = Math.min(
        EXPORT_PAGE_SIZE,
        total === undefined ? EXPORT_PAGE_SIZE : total - start,
      );
      const page =
        sourceFilterId !== null
          ? await transport.readFilterMatches(sourceFilterId, start, limit)
          : await transport.readSessionPage(start, limit);
      if (!isExportCurrent(revision)) return false;
      if (total === undefined) {
        total = "totalMatches" in page ? page.totalMatches : page.totalLines;
        if ("pending" in page) pending = page.pending ?? [];
      }
      const items = page.items.slice(0, total - start);
      if (!items.length && start < total)
        throw new Error(t("serialDebug.tools.failed"));
      await write(items);
      if (!isExportCurrent(revision)) return false;
      start += items.length;
    } while (start < total);
    await write(pending);
    if (!wrote)
      throw new Error(
        t(binary ? "serialDebug.tools.noRaw" : "serialDebug.tools.failed"),
      );
    return isExportCurrent(revision);
  }

  async function saveLog(binary = false): Promise<void> {
    if (exporting.value) return;
    exporting.value = true;
    exportFailed.value = false;
    // Capture the export source before opening an async save dialog. Reactive tab
    // changes while the dialog or a page read is pending must not redirect it.
    const sourceFilterId = activeChip.value?.id ?? null;
    const revision = s.archiveSessionRevision;
    exportNotice.value = "";
    const ext = binary ? "bin" : "txt";
    const defaultName = `${exportTitle()}-${makeStamp()}.${ext}`;
    try {
      if (isTauriRuntime()) {
        const { save } = await import("@tauri-apps/plugin-dialog");
        if (!isExportCurrent(revision)) {
          showExportCancelled();
          return;
        }
        const { invoke } = await import("@tauri-apps/api/core");
        if (!isExportCurrent(revision)) {
          showExportCancelled();
          return;
        }
        const path = await save({
          defaultPath: defaultName,
          filters: [{ name: ext.toUpperCase(), extensions: [ext] }],
        });
        if (!isExportCurrent(revision)) {
          showExportCancelled();
          return;
        }
        if (!path) return;
        // Authorize this dialog-chosen save path for the chunked writes below.
        await invoke("register_dialog_path", { path });
        if (!isExportCurrent(revision)) {
          showExportCancelled();
          return;
        }
        const id = await invoke<string>("begin_serial_export", { path });
        let commit = false;
        try {
          const completed = await streamExportChunks(
            sourceFilterId,
            revision,
            async (chunk) => {
              await invoke("write_serial_export", {
                id,
                chunk: typeof chunk === "string" ? chunk : Array.from(chunk),
              });
            },
            binary,
          );
          commit = completed && isExportCurrent(revision);
        } finally {
          await invoke("finish_serial_export", { id, commit });
        }
        if (!commit) showExportCancelled();
        else exportNotice.value = t("serialDebug.log.exportSuccess");
        return;
      }

      const chunks: BlobPart[] = [];
      const completed = await streamExportChunks(
        sourceFilterId,
        revision,
        async (chunk) => {
          chunks.push(chunk);
        },
        binary,
      );
      if (!completed || !isExportCurrent(revision)) {
        showExportCancelled();
        return;
      }
      downloadFile(
        defaultName,
        chunks,
        binary ? "application/octet-stream" : "text/plain;charset=utf-8",
      );
      if (!isExportCurrent(revision)) showExportCancelled();
      else exportNotice.value = t("serialDebug.log.exportSuccess");
    } catch (error) {
      exportFailed.value = true;
      exportNotice.value = isExportCurrent(revision)
        ? t("serialDebug.log.exportFailed", {
            error: error instanceof Error ? error.message : String(error),
          })
        : t("serialDebug.log.exportCancelled");
    } finally {
      exporting.value = false;
    }
  }
  return {
    exportNotice,
    exporting,
    exportFailed,
    activeChip,
    canSaveLog,
    saveLog,
  };
}
