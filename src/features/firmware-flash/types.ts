/**
 * Domain types for the firmware flash feature (chip IDs, operations, UI phase).
 */

export type OpKind = "flash" | "erase" | "read" | "authorize";

export type FlashPhase = "idle" | "running" | "success" | "error";

/** Public operation metadata only: never include authorization credentials. */
export interface FlashOperationSnapshot {
  op: OpKind;
  chipId: string;
  port: string;
  baud: number;
  outputPath: string | null;
  authRead: boolean;
}

export interface FlashFailure {
  raw: string;
  phase?: string;
  segment?: { current: number; total: number };
}

export interface FlashOperationResult extends FlashOperationSnapshot {
  status: "success" | "error" | "cancelled";
  elapsedSecs: number | null;
  message: string;
  failure?: FlashFailure;
}

export type ErasePresetKind = "authInfo" | "fullChipNoRf" | "fullChip";

// Mirrors tyutool_core::FirmwareInspection (see src/bindings/FirmwareInspection.ts).
export interface FirmwareInspection {
  size: number;
  sha256: string;
  espId: number | null;
  detectedChip?: string | null;
  detectedConfidence?: "high" | "medium" | null;
}

export interface FlashSegment {
  inspection?: FirmwareInspection;
  inspecting?: boolean;
  expectedSha256?: string;
  id: string;
  firmwarePath: string;
  firmwareFile: File | null;
  startAddr: string;
  endAddr: string;
}
