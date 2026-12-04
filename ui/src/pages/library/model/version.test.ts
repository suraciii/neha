import { describe, expect, it } from "vitest";
import { isNewerVersion } from "./version";

describe("isNewerVersion", () => {
  it("compares core versions and rejects equal or older manifests", () => {
    expect(isNewerVersion("1.3.0", "1.2.0")).toBe(true);
    expect(isNewerVersion("1.2.0", "1.2.0")).toBe(false);
    expect(isNewerVersion("1.1.0", "1.2.0")).toBe(false);
  });

  it("uses SemVer prerelease precedence", () => {
    expect(isNewerVersion("1.2.0", "1.2.0-beta.2")).toBe(true);
    expect(isNewerVersion("1.2.0-beta.2", "1.2.0-beta.1")).toBe(true);
    expect(isNewerVersion("1.2.0-beta.1", "1.2.0-beta.2")).toBe(false);
  });

  it("ignores build metadata and rejects invalid versions", () => {
    expect(isNewerVersion("1.2.0+build.2", "1.2.0+build.1")).toBe(false);
    expect(isNewerVersion("1.3", "1.2.0")).toBe(false);
    expect(isNewerVersion(null, "1.2.0")).toBe(false);
    expect(isNewerVersion("1.3.0-01", "1.2.0")).toBe(false);
    expect(isNewerVersion("1.3.0-00", "1.2.0")).toBe(false);
  });

  it("compares numeric core and prerelease identifiers without precision loss", () => {
    expect(isNewerVersion("9007199254740993.0.0", "9007199254740992.0.0")).toBe(true);
    expect(isNewerVersion("1.0.0-9007199254740993", "1.0.0-9007199254740992")).toBe(true);
  });
});
