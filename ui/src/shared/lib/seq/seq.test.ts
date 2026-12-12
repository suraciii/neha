import { describe, expect, it } from "vitest";
import { compareSeq, isOlderSeq } from "./seq";

describe("compareSeq", () => {
  it("orders decimal cursors by value across a digit boundary", () => {
    expect(compareSeq("9", "10")).toBeLessThan(0);
    expect(compareSeq("10", "9")).toBeGreaterThan(0);
    expect(compareSeq("99", "100")).toBeLessThan(0);
    expect(compareSeq("100", "99")).toBeGreaterThan(0);
  });

  it("keeps equality and falls back to a stable comparison for non-cursors", () => {
    expect(compareSeq("48", "48")).toBe(0);
    expect(compareSeq("01", "1")).toBe(0);
    expect(compareSeq("optimistic", "48")).not.toBe(0);
    expect(compareSeq("optimistic", "optimistic")).toBe(0);
  });

  it("rejects only a genuinely older event across a digit boundary", () => {
    expect(isOlderSeq("9", "10")).toBe(true);
    expect(isOlderSeq("10", "9")).toBe(false);
    expect(isOlderSeq("10", undefined)).toBe(false);
  });
});
