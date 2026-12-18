import { it, expect } from "vitest";
import {
  matchFolder,
  relativeFirmware,
  resolveFirmware,
  isProjectPath,
} from "./project-paths";

it.each([
  ["/work/demo/", "/work/demo/build/a.bin"],
  ["D:\\Demo", "D:\\Demo\\build\\a.bin"],
  [
    "\\\\wsl.localhost\\Ubuntu\\home\\项目",
    "\\\\wsl.localhost\\Ubuntu\\home\\项目\\build\\a.bin",
  ],
])("relocates a project from %s", (root, file) => {
  const name = relativeFirmware(root, file);
  expect(name).toBe("./build/a.bin");
  expect(resolveFirmware(root, name)).toBe(file);
  expect(resolveFirmware("/moved", name)).toBe("/moved/build/a.bin");
  expect(resolveFirmware("", name)).toBe("");
});
it.each([
  "../a",
  "./../outside.bin",
  "./x/../../a",
  "./C:/a",
  "./\\\\host\\a",
  ".//a",
  "./foo/./a",
  "./file:stream",
  "./NUL.bin",
  "./aux",
  "./a\u0000.bin",
  "./.. /a",
])("rejects unsafe portable file %s", (path) => {
  expect(isProjectPath(path)).toBe(false);
});

it("matches browser files by exact relative path and rejects ambiguous bare names", () => {
  const files = [
    "device/out/a.bin",
    "device/other/a.bin",
    "device/out/b.bin",
  ].map(
    (webkitRelativePath) =>
      ({
        webkitRelativePath,
        name: webkitRelativePath.split("/").pop(),
      }) as File,
  );
  expect(
    matchFolder(files, ["a.bin", "./out/a.bin", "b.bin", "./missing/b.bin"]),
  ).toEqual([null, files[0], files[2], null]);
});
