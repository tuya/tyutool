/**
 * Format a Uint8Array as a classic `hex | ascii` dump:
 *   41 42 43 44  | ABCD
 * Each row shows `bytesPerRow` bytes; non-printable (<0x20 or >=0x7f) become '.'.
 */
export function formatHexDump(
  bytes: Uint8Array,
  bytesPerRow: 8 | 16 | 32,
): string {
  return formatHexDumpFromChunks([bytes], bytesPerRow);
}

function formatRow(
  row: Uint8Array,
  rowLength: number,
  bytesPerRow: 8 | 16 | 32,
): string {
  const hexCells: string[] = [];
  for (let j = 0; j < bytesPerRow; j++) {
    if (j < rowLength) {
      hexCells.push(row[j].toString(16).padStart(2, "0"));
    } else {
      hexCells.push("  ");
    }
  }
  const hexPart = hexCells.join(" ");
  let ascii = "";
  for (let j = 0; j < rowLength; j++) {
    const b = row[j];
    ascii += b >= 0x20 && b < 0x7f ? String.fromCharCode(b) : ".";
  }
  return `${hexPart} | ${ascii}`;
}

export function formatHexDumpFromChunks(
  chunks: readonly Uint8Array[],
  bytesPerRow: 8 | 16 | 32,
): string {
  let totalLength = 0;
  for (const chunk of chunks) totalLength += chunk.length;
  if (totalLength === 0) return "";

  const lines: string[] = [];
  const row = new Uint8Array(bytesPerRow);
  let rowLength = 0;

  for (const chunk of chunks) {
    for (let i = 0; i < chunk.length; i += 1) {
      row[rowLength] = chunk[i];
      rowLength += 1;
      if (rowLength === bytesPerRow) {
        lines.push(formatRow(row, rowLength, bytesPerRow));
        rowLength = 0;
      }
    }
  }

  if (rowLength > 0) {
    lines.push(formatRow(row, rowLength, bytesPerRow));
  }
  return lines.join("\n");
}

/** Reject the whole frame if even one token is incomplete or malformed. */
export function parseHexInput(input: string) {
  const values: number[] = [];
  for (const token of input.split(/[\s,;]+/)) {
    if (!token) continue;
    if (!/^(?:0x[0-9a-f]{2}|(?:[0-9a-f]{2})+)$/i.test(token))
      return { bytes: new Uint8Array(), invalid: true };
    const digits = token.replace(/^0x/i, "");
    for (let i = 0; i < digits.length; i += 2)
      values.push(parseInt(digits.slice(i, i + 2), 16));
  }
  return { bytes: Uint8Array.from(values), invalid: !values.length };
}

export function crc16Modbus(bytes: Uint8Array): number {
  let crc = 0xffff;
  for (const byte of bytes) {
    crc ^= byte;
    for (let i = 0; i < 8; i++) crc = (crc >>> 1) ^ (crc & 1 ? 0xa001 : 0);
  }
  return crc;
}

export function hexString(bytes: Uint8Array): string {
  return Array.from(bytes, (b) => b.toString(16).padStart(2, "0"))
    .join(" ")
    .toUpperCase();
}
