// @vitest-environment happy-dom
import { describe, it, expect } from "vitest";
import {
  validateOperation,
  type ValidateOperationInput,
} from "./validate-operation";

const base: ValidateOperationInput = {
  flashSegments: [
    { firmwarePath: "fw.bin", startAddr: "0x0", endAddr: "0x100" },
  ],
  readDir: "/tmp",
  readFileName: "dump.bin",
  authorizeUuid: "",
  authorizeAuthKey: "",
  selectedSerialPort: "/dev/ttyUSB0",
  eraseStartAddr: "0x0",
  eraseEndAddr: "0x1000",
  readStartAddr: "0x0",
  readEndAddr: "0x1000",
  isTauri: true,
};

describe("validateOperation", () => {
  it("allows GD32H77X USB flashing without a serial port", () => {
    expect(
      validateOperation("flash", {
        ...base,
        selectedChipId: "gd32h77x",
        selectedSerialPort: "auto",
      }),
    ).toBeNull();
    expect(
      validateOperation("authorize", {
        ...base,
        selectedChipId: "gd32h77x",
        selectedSerialPort: "auto",
      }),
    ).not.toBeNull();
  });
  it("uses GD32H77X package addresses and requires one file", () => {
    const input = {
      ...base,
      selectedChipId: "gd32h77x",
      selectedSerialPort: "auto",
      flashSegments: [{ firmwarePath: "QIO.bin", startAddr: "", endAddr: "" }],
    };
    expect(validateOperation("flash", input)).toBeNull();
    expect(
      validateOperation("flash", {
        ...input,
        flashSegments: [...input.flashSegments, ...input.flashSegments],
      }),
    ).not.toBeNull();
  });
  it("passes a well-formed flash op", () => {
    expect(validateOperation("flash", base)).toBeNull();
  });

  it("rejects flash with an empty firmware path", () => {
    const r = validateOperation("flash", {
      ...base,
      flashSegments: [
        { firmwarePath: "  ", startAddr: "0x0", endAddr: "0x100" },
      ],
    });
    expect(r).not.toBeNull();
  });

  it("rejects read without readDir in Tauri mode", () => {
    expect(validateOperation("read", { ...base, readDir: "" })).not.toBeNull();
  });

  it("allows empty readDir in web mode", () => {
    expect(
      validateOperation("read", { ...base, readDir: "", isTauri: false }),
    ).toBeNull();
  });

  it("rejects read without a file name", () => {
    expect(
      validateOperation("read", { ...base, readFileName: "" }),
    ).not.toBeNull();
  });

  it("rejects authorize when only uuid is filled", () => {
    expect(
      validateOperation("authorize", {
        ...base,
        authorizeUuid: "x".repeat(20),
        authorizeAuthKey: "",
      }),
    ).not.toBeNull();
  });

  it.each([15, 17, 18, 19, 21])("rejects a %i-character UUID", (length) => {
    expect(
      validateOperation("authorize", {
        ...base,
        authorizeUuid: "x".repeat(length),
        authorizeAuthKey: "y".repeat(32),
      }),
    ).not.toBeNull();
  });

  it.each([16, 20])("accepts a trimmed %i-character UUID", (length) => {
    expect(
      validateOperation("authorize", {
        ...base,
        authorizeUuid: `  ${"x".repeat(length)}  `,
        authorizeAuthKey: "y".repeat(32),
      }),
    ).toBeNull();
  });

  it("rejects any op without a serial port", () => {
    expect(
      validateOperation("erase", { ...base, selectedSerialPort: "" }),
    ).not.toBeNull();
  });

  it("allows jieli op without a serial port", () => {
    expect(
      validateOperation("flash", {
        ...base,
        selectedChipId: "jieli",
        selectedSerialPort: "",
      }),
    ).toBeNull();
  });

  it("rejects an invalid erase address range", () => {
    expect(
      validateOperation("erase", {
        ...base,
        eraseStartAddr: "0x2000",
        eraseEndAddr: "0x1000",
      }),
    ).not.toBeNull();
  });

  it.each(["read", "erase"] as const)(
    "rejects a T1 %s beyond 2 MiB and allows an exact exclusive end",
    (kind) => {
      const input = { ...base, selectedChipId: "t1" };
      expect(
        validateOperation(kind, {
          ...input,
          readEndAddr: "0x00200000",
          eraseEndAddr: "0x00200000",
        }),
      ).toBeNull();
      expect(
        validateOperation(kind, {
          ...input,
          readEndAddr: "0x00800000",
          eraseEndAddr: "0x007FDFFF",
        }),
      ).not.toBeNull();
    },
  );
});
