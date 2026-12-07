import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { RUN_DETAILS_STORAGE_KEY, runDetailsEnabled, setRunDetailsEnabled } from "./runDetails";

afterEach(() => {
  vi.restoreAllMocks();
  vi.resetModules();
  localStorage.clear();
});

describe("the Run details preference", () => {
  it("starts off unless this browser stored the exact enabled value", async () => {
    expect(runDetailsEnabled()).toBe(false);
    for (const value of ["", "false", "1", "blue"]) {
      localStorage.setItem(RUN_DETAILS_STORAGE_KEY, value);
      vi.resetModules();
      const fresh = await import("./runDetails");
      expect(fresh.runDetailsEnabled()).toBe(false);
    }
    localStorage.setItem(RUN_DETAILS_STORAGE_KEY, "true");
    vi.resetModules();
    const fresh = await import("./runDetails");
    expect(fresh.runDetailsEnabled()).toBe(true);
  });

  it("applies a choice at once and stores it under the browser-local key", () => {
    flush(() => setRunDetailsEnabled(true));
    expect(runDetailsEnabled()).toBe(true);
    expect(localStorage.getItem(RUN_DETAILS_STORAGE_KEY)).toBe("true");
    flush(() => setRunDetailsEnabled(false));
    expect(runDetailsEnabled()).toBe(false);
    expect(localStorage.getItem(RUN_DETAILS_STORAGE_KEY)).toBe("false");
  });

  it("keeps the session choice when only a write is refused", () => {
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("storage is blocked");
    });
    expect(() => flush(() => setRunDetailsEnabled(true))).not.toThrow();
    expect(runDetailsEnabled()).toBe(true);
    expect(() => flush(() => setRunDetailsEnabled(false))).not.toThrow();
    expect(runDetailsEnabled()).toBe(false);
  });

  it("keeps the session choice when storage refuses a read or write", async () => {
    vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("storage is blocked");
    });
    vi.resetModules();
    const fresh = await import("./runDetails");
    expect(fresh.runDetailsEnabled()).toBe(false);
    expect(() => flush(() => fresh.setRunDetailsEnabled(true))).not.toThrow();
    expect(fresh.runDetailsEnabled()).toBe(true);
  });
});
