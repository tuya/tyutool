// @vitest-environment happy-dom
// The i18n bootstrap reads the saved locale from the browser.
import { it, expect } from "vitest";
import { i18n } from "@/i18n";
import { diagnoseFlash } from "./flash-diagnosis";

it.each([
  ["", "port", "port"],
  [
    "invalid job: write end (0x400000) exceeds detected flash capacity (0x200000 bytes)",
    "write",
    "capacity",
  ],
  ["GD32VW553: the boot ROM did not answer", "handshake", "handshake"],
  ["No JieLi USB SCSI device found within timeout.", "connect", "usb"],
  ["cannot open port COM4: No such file or directory", "connect", "port"],
  ["serial I/O: 拒绝访问。", "handshake", "access"],
  ["serial: Permission denied", "connect", "access"],
  [
    "cannot read firmware 'timeout.bin': permission denied",
    "write_segment",
    "firmware",
  ],
  [
    "chip mismatch: selected esp32 but device reports esp32c6",
    "connect",
    "chip",
  ],
  ["invalid job: missing firmware_path", "", "config"],
  ["request timed out", "fetch_ram_loader", "loader"],
  [
    "LN882H: RAM code upload failed — device did not enter RAM mode",
    "load_ram",
    "ram",
  ],
  [
    "T5AI stopped responding after the switch to 921600 baud",
    "handshake",
    "baud",
  ],
  ["T5AI did not answer the download-mode handshake", "", "handshake"],
  [
    "could not connect to ESP32. Put the device into download mode",
    "connect",
    "handshake",
  ],
  ["erase verify failed at 0x1000", "erase", "erase"],
  ["GD32VW553: verification failed", "verify", "verify"],
  ["CRC mismatch", "verify", "verify"],
  ["CRC mismatch", "write", "transfer"],
  ["the device stopped responding (no reply in 400 ms)", "write", "timeout"],
  ["timeout", "handshake", "handshake"],
  ["timeout", "switch_baud", "baud"],
  ["unexpected device response", "write", "unknown"],
  ["io: Permission denied", "write", "unknown"],
])("diagnoses %s in %s", (raw, phase, expected) => {
  const result = diagnoseFlash({ raw, phase });
  expect(result).toBe(expected);
  for (const locale of ["zh-CN", "en"] as const)
    for (const field of ["title", "advice"])
      expect(i18n.global.te(`flash.diagnosis.${result}.${field}`, locale)).toBe(
        true,
      );
});
