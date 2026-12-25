import { afterEach, describe, expect, it, vi } from "vitest";
import {
  clearGroupViewRequest,
  groupViewRequest,
  readGroupViewPreference,
  requestGroupView,
  writeGroupViewPreference,
} from "./groupView";

afterEach(() => {
  clearGroupViewRequest();
  localStorage.clear();
});

describe("Group view request", () => {
  it("carries only an explicit Canvas or Threads request in memory", async () => {
    requestGroupView("g1", "canvas");
    await new Promise((resolve) => setTimeout(resolve, 0));

    expect(groupViewRequest()).toEqual({ group: "g1", view: "canvas" });

    requestGroupView("g1", "threads");
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(groupViewRequest()).toEqual({ group: "g1", view: "threads" });

    clearGroupViewRequest();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(groupViewRequest()).toBeNull();
  });

  it("never writes a view preference to storage", () => {
    const write = vi.spyOn(Storage.prototype, "setItem");
    requestGroupView("g1", "canvas");
    expect(write).not.toHaveBeenCalled();
    write.mockRestore();
  });
});

describe("Group view preference", () => {
  it("persists board view per account and group, and clears storage on stream", () => {
    expect(readGroupViewPreference("u1", "g1")).toBe("stream");

    writeGroupViewPreference("u1", "g1", "board");
    expect(readGroupViewPreference("u1", "g1")).toBe("board");
    expect(readGroupViewPreference("u1", "g2")).toBe("stream");
    expect(readGroupViewPreference("u2", "g1")).toBe("stream");

    writeGroupViewPreference("u1", "g1", "stream");
    expect(readGroupViewPreference("u1", "g1")).toBe("stream");
    expect(localStorage.getItem("neha.group.view.u1:g1")).toBeNull();
  });
});
