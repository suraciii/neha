import { afterEach, describe, expect, it, vi } from "vitest";
import { clearGroupViewRequest, groupViewRequest, requestGroupView } from "./groupView";

afterEach(() => {
  clearGroupViewRequest();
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
