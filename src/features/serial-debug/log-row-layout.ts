import type { DebugLogLine } from "./types";

/**
 * Scroll offsets for a bounded window of lines. Unwrapped text and hex use
 * constant-time arithmetic. Wrapped text uses measured heights where available
 * and an estimate for unseen rows, without parsing ANSI or mounting the buffer.
 */
export class LogRowLayout {
  private readonly offsets?: Float64Array;

  constructor(
    readonly count: number,
    readonly rowHeight: number,
    readonly inset = 0,
    wrap?: {
      lines: readonly DebugLogLine[];
      columns: number;
      lineHeight: number;
      heights: WeakMap<DebugLogLine, number>;
    },
  ) {
    if (!wrap || wrap.columns <= 0) return;
    const offsets = (this.offsets = new Float64Array(count + 1));
    for (let i = 0; i < count; ++i) {
      const line = wrap.lines[i];
      const measured = wrap.heights.get(line);
      const extra = Math.max(0, Math.ceil(line.text.length / wrap.columns) - 1);
      offsets[i + 1] =
        offsets[i] + (measured ?? rowHeight + extra * wrap.lineHeight);
    }
  }

  top(index: number) {
    const i = Math.max(0, Math.min(index, this.count));
    return this.inset + (this.offsets ? this.offsets[i] : i * this.rowHeight);
  }

  get height() {
    return this.count ? this.top(this.count) + this.inset : 0;
  }

  rowAt(y: number) {
    const pos = Math.max(0, y - this.inset);
    if (!this.offsets)
      return Math.min(this.count, Math.floor(pos / this.rowHeight));
    let lo = 0,
      hi = this.count;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if (this.offsets[mid + 1] <= pos) lo = mid + 1;
      else hi = mid;
    }
    return lo;
  }
}
