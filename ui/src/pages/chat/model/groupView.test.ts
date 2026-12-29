import { afterEach, describe, expect, it, vi } from "vitest";
import {
  clearGroupViewRequest,
  groupViewRequest,
  groupViewTabValues,
  groupViewThreadsDot,
  readGroupViewPreference,
  requestGroupView,
  showGroupViewSwitch,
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
  it("persists all three views per account and group, and clears storage on stream", () => {
    expect(readGroupViewPreference("u1", "g1")).toBe("stream");

    writeGroupViewPreference("u1", "g1", "board");
    expect(readGroupViewPreference("u1", "g1")).toBe("board");
    expect(readGroupViewPreference("u1", "g2")).toBe("stream");
    expect(readGroupViewPreference("u2", "g1")).toBe("stream");

    writeGroupViewPreference("u1", "g1", "threads");
    expect(readGroupViewPreference("u1", "g1")).toBe("threads");
    expect(readGroupViewPreference("u2", "g1")).toBe("stream");

    writeGroupViewPreference("u1", "g1", "stream");
    expect(readGroupViewPreference("u1", "g1")).toBe("stream");
    expect(localStorage.getItem("neha.group.view.u1:g1")).toBeNull();
  });

  it("keeps legacy values and falls back to stream for unknown storage", () => {
    localStorage.setItem("neha.group.view.u1:g1", "board");
    expect(readGroupViewPreference("u1", "g1")).toBe("board");
    localStorage.setItem("neha.group.view.u1:g1", "threads");
    expect(readGroupViewPreference("u1", "g1")).toBe("threads");
    localStorage.setItem("neha.group.view.u1:g1", "canvas");
    expect(readGroupViewPreference("u1", "g1")).toBe("stream");
    localStorage.setItem("neha.group.view.u1:g1", "");
    expect(readGroupViewPreference("u1", "g1")).toBe("stream");
  });
});

describe("Group view switch rules", () => {
  it("hides the switch only for a quiet Group on the stream", () => {
    expect(showGroupViewSwitch({ hasThreads: false, hasTasks: false, groupView: "stream" })).toBe(
      false,
    );
    expect(showGroupViewSwitch({ hasThreads: true, hasTasks: false, groupView: "stream" })).toBe(
      true,
    );
    expect(showGroupViewSwitch({ hasThreads: false, hasTasks: true, groupView: "stream" })).toBe(
      true,
    );
    expect(showGroupViewSwitch({ hasThreads: false, hasTasks: false, groupView: "threads" })).toBe(
      true,
    );
    expect(showGroupViewSwitch({ hasThreads: false, hasTasks: false, groupView: "board" })).toBe(
      true,
    );
  });

  it("exposes Board only when Tasks exist or Board is already open", () => {
    expect(groupViewTabValues({ hasTasks: false, groupView: "stream" })).toEqual([
      "stream",
      "threads",
    ]);
    expect(groupViewTabValues({ hasTasks: false, groupView: "threads" })).toEqual([
      "stream",
      "threads",
    ]);
    expect(groupViewTabValues({ hasTasks: true, groupView: "stream" })).toEqual([
      "stream",
      "threads",
      "board",
    ]);
    expect(groupViewTabValues({ hasTasks: false, groupView: "board" })).toEqual([
      "stream",
      "threads",
      "board",
    ]);
  });

  it("marks Threads waiting over unread and hides the mark while Threads is open", () => {
    expect(
      groupViewThreadsDot({
        groupView: "stream",
        hasWaitingThread: true,
        unreadThreadCount: 3,
      }),
    ).toBe("waiting");
    expect(
      groupViewThreadsDot({
        groupView: "board",
        hasWaitingThread: false,
        unreadThreadCount: 3,
      }),
    ).toBe("default");
    expect(
      groupViewThreadsDot({
        groupView: "stream",
        hasWaitingThread: false,
        unreadThreadCount: 0,
      }),
    ).toBeUndefined();
    expect(
      groupViewThreadsDot({
        groupView: "threads",
        hasWaitingThread: true,
        unreadThreadCount: 3,
      }),
    ).toBeUndefined();
  });
});
