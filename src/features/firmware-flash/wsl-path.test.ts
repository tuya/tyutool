import { it, expect } from "vitest";
import { wslDistribution } from "./wsl-path";

it.each([
  "\\\\wsl$\\Debian\\home\\Test.bin",
  "\\\\wsl.localhost\\Debian\\opt\\a.bin",
  "\\\\?\\UNC\\wsl.localhost\\Debian\\a.bin",
])("round trips %s", (path) => {
  expect(wslDistribution(path)).toBe("Debian");
});
it.each([
  "/home/a.bin",
  "C:\\build\\app.bin",
  "\\\\server\\share\\test.bin",
  "\\\\wsl.localhost.fake\\Ubuntu\\bin",
])("ignores non-WSL paths %s", (path) => {
  expect(wslDistribution(path)).toBe("");
});
