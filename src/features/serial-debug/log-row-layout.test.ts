import { expect, it } from "vitest";
import { LogRowLayout } from "./log-row-layout";

it("indexes fractional heights, empty lines and measured wide characters", () => {
  const lines = ["", "01234567890", "汉字汉字"].map((text, id) => ({
    id,
    text,
    tsMs: 0,
    direction: "rx" as const,
  }));
  const heights = new WeakMap([[lines[2], 51]]);
  const layout = new LogRowLayout(3, 19.5, 0, {
    lines,
    heights,
    columns: 5,
    lineHeight: 13.5,
  });
  expect([0, 1, 2, 3].map((i) => layout.top(i))).toEqual([0, 19.5, 66, 117]);
  expect(
    [-1, 19, 19.5, 65, 66, 116, 117, 150].map((y) => layout.rowAt(y)),
  ).toEqual([0, 0, 1, 1, 2, 2, 3, 3]);
  expect(layout.height).toBe(117);
});
it("keeps the hex insets outside the byte rows", () => {
  expect(new LogRowLayout(0, 16, 12).height).toBe(0);
  const layout = new LogRowLayout(40, 16, 12);
  expect(layout.top(1)).toBe(28);
  expect(layout.rowAt(28)).toBe(1);
  expect(layout.height).toBe(664);
});
