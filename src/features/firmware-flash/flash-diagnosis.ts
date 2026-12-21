import type { FlashFailure } from "./types";

// Only use the terminal error and the last reported phase of this job.
// A warning or a previous log line may refer to a recovered retry.
export function diagnoseFlash({ raw, phase }: FlashFailure) {
  const message = raw.trim().toLowerCase();
  if (phase === "port") return "port";
  if (/^cannot read firmware|^firmware file .* is empty/.test(message))
    return "firmware";
  if (/^chip mismatch:|^unknown chip plugin:/.test(message)) return "chip";
  if (
    /exceeds detected flash capacity|exceeds tuyaopen partition|does not fit in flash|firmware image is too large/.test(
      message,
    )
  )
    return "capacity";
  if (message.startsWith("invalid job:")) return "config";
  if (phase === "fetch_ram_loader") return "loader";
  if (
    /serial i\/o|^serial:|cannot open port|could not open serial/.test(message)
  ) {
    if (
      /permission denied|access (?:is )?denied|拒绝访问|resource busy/.test(
        message,
      )
    )
      return "access";
    if (
      /cannot open port|could not open serial|no such file|not found|does not exist|找不到/.test(
        message,
      )
    )
      return "port";
  }
  if (message.startsWith("no jieli usb scsi device found")) return "usb";
  if (message.includes("stopped responding after the switch to")) return "baud";
  if (
    /did not answer the download-mode handshake|could not enter uart download mode|could not connect to esp|the boot rom did not answer|handshake failed/.test(
      message,
    )
  )
    return "handshake";
  if (/erase verif(?:y|ication) failed/.test(message)) return "erase";
  if (/verif(?:y|ication) failed/.test(message)) return "verify";
  if (
    /timeout|timed out|no reply|stopped responding|no response/.test(message)
  ) {
    if (phase === "handshake" || phase === "connect") return "handshake";
    if (phase === "switch_baud") return "baud";
    return "timeout";
  }
  if (/crc mismatch|bad frame magic|checksum mismatch/.test(message))
    return phase === "verify" ? "verify" : "transfer";
  if (phase === "load_ram") return "ram";
  return "unknown";
}
