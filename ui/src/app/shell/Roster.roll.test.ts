import { afterEach, describe, expect, it, vi } from "vitest";

import { rollD20 } from "@/shared/lib/d20";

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
});
