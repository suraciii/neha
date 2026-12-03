import { beforeEach, describe, expect, it } from "vitest";
import { readGroupView, writeGroupView } from "./groupView";

beforeEach(() => {
  localStorage.clear();
});

describe("Group view preference", () => {
  it("defaults to Stream and round-trips Threads and Board per Group", () => {
    expect(readGroupView("g1")).toBe("stream");
    writeGroupView("g1", "threads");
    writeGroupView("g2", "board");
    expect(readGroupView("g1")).toBe("threads");
    expect(readGroupView("g2")).toBe("board");
    expect(readGroupView("g3")).toBe("stream");
  });

  it("ignores an unrecognized stored view", () => {
    localStorage.setItem("neha.group_view.g1", "unknown");
    expect(readGroupView("g1")).toBe("stream");
  });
});
