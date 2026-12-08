import { beforeEach, describe, expect, it } from "vitest";
import {
  appContextFor,
  boundedAppContext,
  clearAppContext,
  MAX_APP_CONTEXT_BYTES,
  MAX_APP_CONTEXT_ENTRIES,
  MAX_APP_CONTEXT_ENTRY_BYTES,
  resetAppContexts,
  setAppContext,
} from "./appContext";

describe("app context", () => {
  beforeEach(() => {
    resetAppContexts();
  });

  it("keeps each Card's latest text for one Conversation", () => {
    setAppContext("c1", "m1", " first state ");
    setAppContext("c1", "m2", "second state");
    setAppContext("c1", "m1", "updated first");
    expect(appContextFor("c1")).toEqual([
      { message: "m2", text: "second state" },
      { message: "m1", text: "updated first" },
    ]);
    clearAppContext("c1", "m1");
    expect(appContextFor("c1")).toEqual([{ message: "m2", text: "second state" }]);
    clearAppContext("c1", "m2");
    expect(appContextFor("c1")).toEqual([]);
  });

  it("bounds what one send carries", () => {
    for (let index = 0; index < MAX_APP_CONTEXT_ENTRIES + 2; index += 1) {
      setAppContext("c1", `m${index}`, `state ${index}`);
    }
    // Only the newest entries survive, in their original order.
    const entries = appContextFor("c1");
    expect(entries).toHaveLength(MAX_APP_CONTEXT_ENTRIES);
    expect(entries[0]?.message).toBe("m2");

    // One entry is cut on a character boundary at the Space's byte bound.
    const long = "图".repeat(MAX_APP_CONTEXT_ENTRY_BYTES);
    const cut = boundedAppContext(long);
    expect(new TextEncoder().encode(cut).byteLength).toBeLessThanOrEqual(
      MAX_APP_CONTEXT_ENTRY_BYTES,
    );
    expect(cut.endsWith("\uFFFD")).toBe(false);
    setAppContext("c2", "m1", long);
    const bounded = appContextFor("c2")[0]?.text ?? "";
    expect(new TextEncoder().encode(bounded).byteLength).toBeLessThanOrEqual(
      MAX_APP_CONTEXT_ENTRY_BYTES,
    );

    // The total stays inside the Space's bound even with four maximum entries.
    for (let index = 0; index < MAX_APP_CONTEXT_ENTRIES; index += 1) {
      setAppContext("c3", `m${index}`, "x".repeat(MAX_APP_CONTEXT_ENTRY_BYTES));
    }
    const total = appContextFor("c3").reduce(
      (bytes, entry) => bytes + new TextEncoder().encode(entry.text).byteLength,
      0,
    );
    expect(total).toBeLessThanOrEqual(MAX_APP_CONTEXT_BYTES);
  });
});
