import { describe, expect, it } from "vitest";
import { formatFileSize } from "./fileSize";

const MiB = 1024 ** 2;
const GiB = 1024 ** 3;

describe("formatFileSize", () => {
  it.each([
    [0, "0 B"],
    [-0, "0 B"],
    [1023, "1,023 B"],
    [1024, "1 KiB"],
    [1536, "1.5 KiB"],
    [MiB - 52, "1,023.9 KiB"],
    [MiB - 51, "1 MiB"],
    [MiB - 1, "1 MiB"],
    [MiB, "1 MiB"],
    [MiB + 52_428, "1 MiB"],
    [MiB + 52_429, "1.1 MiB"],
    [GiB - 52_429, "1,023.9 MiB"],
    [GiB - 52_428, "1 GiB"],
    [GiB - 1, "1 GiB"],
    [GiB, "1 GiB"],
    [GiB * 1024, "1,024 GiB"],
  ] as const)("formats %s bytes using the displayed rounding boundary", (bytes, expected) => {
    expect(formatFileSize(bytes, "zh-CN")).toBe(expected);
    expect(formatFileSize(bytes, "en-US")).toBe(expected);
  });

  it.each([-1, NaN, Infinity, -Infinity])("hides invalid size %s", bytes => {
    expect(formatFileSize(bytes, "en-US")).toBe("—");
  });
});
