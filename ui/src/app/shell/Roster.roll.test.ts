import { afterEach, describe, expect, it, vi } from "vitest";

import { rollD20, rollNextD20 } from "@/shared/lib/bots";

afterEach(() => {
  vi.restoreAllMocks();
});

describe("rollD20", () => {
  it("stays on the 1 through 20 faces", () => {
    const random = vi.spyOn(Math, "random");
    random.mockReturnValue(0);
    expect(rollD20()).toBe(1);
    random.mockReturnValue(0.999);
    expect(rollD20()).toBe(20);
  });

  it("picks from the other 19 faces on explicit reroll without repeating the current pose", () => {
    const random = vi.spyOn(Math, "random");
    for (let current = 1; current <= 20; current += 1) {
      const seen = new Set<number>();
      for (let bucket = 0; bucket < 19; bucket += 1) {
        random.mockReturnValue(bucket / 19);
        const next = rollNextD20(current);
        expect(next).toBeGreaterThanOrEqual(1);
        expect(next).toBeLessThanOrEqual(20);
        expect(next).not.toBe(current);
        seen.add(next);
      }
      expect(seen.size).toBe(19);
    }
  });
});
