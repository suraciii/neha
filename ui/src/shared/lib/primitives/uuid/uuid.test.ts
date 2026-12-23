import { describe, expect, it, vi } from "vitest";
import { isEntityId, uuidv7 } from "./uuid";

const uuidv7Pattern = /^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

describe("uuidv7", () => {
  it("is a canonical lowercase UUID version 7", () => {
    expect(uuidv7()).toMatch(uuidv7Pattern);
  });

  it("sorts by creation time", () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(new Date("2026-12-23T00:00:00.000Z"));
      const first = uuidv7();
      vi.advanceTimersByTime(1);
      const second = uuidv7();
      expect(first < second).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("isEntityId", () => {
  it("accepts only canonical lowercase UUID version 7", () => {
    expect(isEntityId("0190a5b0-0000-7000-8000-000000000001")).toBe(true);
    expect(isEntityId("0190a5b0-0000-4000-8000-000000000001")).toBe(false);
    expect(isEntityId("0190A5B0-0000-7000-8000-000000000001")).toBe(false);
    expect(isEntityId("0190a5b0000070008000000000000001")).toBe(false);
    expect(isEntityId(null)).toBe(false);
  });
});
