import { i18n } from "@/i18n";
import { chipManifest } from "@/features/firmware-flash/chip-manifests";
import { isPortFreeChipId } from "@/features/firmware-flash/constants";
import { parseHexAddr, validateAddrRange } from "@/features/firmware-flash/hex";
import type { OpKind } from "@/features/firmware-flash/types";

const t = i18n.global.t;

export function addrRangeErrorMessage(
  start: string,
  end: string,
  chipId?: string,
): string {
  const err = validateAddrRange(start, end);
  if (err === "invalid") return t("flash.err.addrInvalid");
  if (err === "startAfterEnd") return t("flash.err.startAfterEnd");

  if (chipId === "t1") {
    const limit = chipManifest(chipId).flashSize;
    if ((parseHexAddr(end) ?? 0n) > BigInt(limit)) {
      return t("flash.err.addrExceedsFlash", { limit });
    }
  }
  return "";
}

export interface ValidateOperationInput {
  flashSegments: { firmwarePath: string; startAddr: string; endAddr: string }[];
  readDir: string;
  readFileName: string;
  authorizeUuid: string;
  authorizeAuthKey: string;
  selectedSerialPort: string;
  eraseStartAddr: string;
  eraseEndAddr: string;
  readStartAddr: string;
  readEndAddr: string;
  isTauri: boolean;
  selectedChipId?: string;
}

export interface ValidationFailure {
  /** User-facing message shown in the status area. */
  message: string;
  /** Line appended to the log (may differ from `message`). */
  logLine: string;
}

/** Empty fields are explained by prerequisites; malformed values get field errors. */
export function authorizeCredentialErrors(
  uuid: string,
  authKey: string,
): { uuid: string; authKey: string } {
  // Match Rust's chars().count() after trimming the submitted UUID.
  const uuidLength = Array.from(uuid.trim()).length;
  return {
    uuid:
      uuidLength !== 0 && uuidLength !== 16 && uuidLength !== 20
        ? t("flash.err.authUuidLen")
        : "",
    authKey:
      authKey.trim() && authKey.trim().length !== 32
        ? t("flash.err.authKeyLen")
        : "",
  };
}

/** Pre-flight validation for an operation. Returns null when valid.
 *  Order of checks must match the original startOperation flow. */
export function validateOperation(
  kind: OpKind,
  input: ValidateOperationInput,
): ValidationFailure | null {
  if (
    kind === "read" &&
    input.selectedChipId &&
    !chipManifest(input.selectedChipId).supportsFlashRead
  ) {
    const message = t("flash.readUnsupported");
    return { message, logLine: message };
  }
  if (kind === "flash") {
    if (
      input.selectedChipId === "gd32h77x" &&
      input.flashSegments.length !== 1
    ) {
      const message = t("flash.gd32h77xSinglePackage");
      return { message, logLine: message };
    }
    const anyEmpty = input.flashSegments.some((s) => !s.firmwarePath.trim());
    if (anyEmpty) {
      return {
        message: t("flash.err.selectFirmware"),
        logLine: t("flash.err.selectFirmwareLog"),
      };
    }
  }
  if (kind === "read" && !input.readDir.trim() && input.isTauri) {
    return {
      message: t("flash.err.selectReadDir"),
      logLine: t("flash.err.selectReadDirLog"),
    };
  }
  if (kind === "read" && !input.readFileName.trim()) {
    return {
      message: t("flash.err.selectReadFileName"),
      logLine: t("flash.err.selectReadFileNameLog"),
    };
  }
  if (kind === "authorize") {
    const hasUuid = !!input.authorizeUuid.trim();
    const hasKey = !!input.authorizeAuthKey.trim();
    if (hasUuid !== hasKey) {
      return {
        message: t("flash.err.fillAuthLog"),
        logLine: t("flash.err.fillAuthLog"),
      };
    }
    const errors = authorizeCredentialErrors(
      input.authorizeUuid,
      input.authorizeAuthKey,
    );
    const msg = errors.uuid || errors.authKey;
    if (msg) {
      return { message: msg, logLine: t("flash.err.withMsg", { msg }) };
    }
  }
  const isPortFreeChip = isPortFreeChipId(input.selectedChipId);
  const needsSerialPort = !isPortFreeChip || kind === "authorize";
  if (
    needsSerialPort &&
    (!input.selectedSerialPort || input.selectedSerialPort === "auto")
  ) {
    return {
      message: t("flash.err.deviceDisconnected"),
      logLine: t("flash.err.deviceDisconnectedLog"),
    };
  }
  if (kind === "flash" && input.selectedChipId !== "gd32h77x") {
    for (let i = 0; i < input.flashSegments.length; i++) {
      const seg = input.flashSegments[i];
      const err = addrRangeErrorMessage(seg.startAddr, seg.endAddr);
      if (err) {
        const msg = `${t("flash.segment")} ${i + 1}: ${err}`;
        return { message: msg, logLine: t("flash.err.withMsg", { msg }) };
      }
    }
  }
  if (kind === "read" || kind === "erase") {
    const [start, end] =
      kind === "read"
        ? [input.readStartAddr, input.readEndAddr]
        : [input.eraseStartAddr, input.eraseEndAddr];
    const msg = addrRangeErrorMessage(start, end, input.selectedChipId);
    if (msg) {
      return { message: msg, logLine: t("flash.err.withMsg", { msg }) };
    }
  }
  return null;
}
