import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  clearGroupViewRequest,
  groupViewRequest,
  readGroupView,
  requestGroupView,
  writeGroupView,
} from "./groupView";

beforeEach(() => {
  localStorage.clear();
});

describe("Group view preference", () => {
  it("defaults to Stream and round-trips Threads and Canvas per Group", () => {
    expect(readGroupView("g1")).toBe("stream");
    writeGroupView("g1", "threads");
    writeGroupView("g2", "canvas");
    expect(readGroupView("g1")).toBe("threads");
    expect(readGroupView("g2")).toBe("canvas");
    expect(readGroupView("g4")).toBe("stream");
  });

  it("ignores an unrecognized stored view", () => {
    localStorage.setItem("neha.group_view.g1", "unknown");
    expect(readGroupView("g1")).toBe("stream");
    // A Group's removed Board view falls back to Stream rather than reopening
    // a surface this build no longer has.
    localStorage.setItem("neha.group_view.g2", "board");
    expect(readGroupView("g2")).toBe("stream");
  });
});

describe("Group view request", () => {
  afterEach(() => {
    clearGroupViewRequest();
    vi.restoreAllMocks();
  });

  it("carries the Group and view in memory even when storage refuses the write", async () => {
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("storage is full");
    });

    requestGroupView("g1", "canvas");
    await new Promise((resolve) => setTimeout(resolve, 0));

    expect(groupViewRequest()).toEqual({ group: "g1", view: "canvas" });
    expect(localStorage.getItem("neha.group_view.g1")).toBeNull();

    clearGroupViewRequest();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(groupViewRequest()).toBeNull();
  });
});
