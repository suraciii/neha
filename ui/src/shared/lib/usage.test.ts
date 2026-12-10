import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import { setLocale } from "@/shared/i18n";
import { formatCostCoverage, formatRunCost } from "./usage";

afterEach(() => setLocale("en-US"));

describe("cost coverage", () => {
  it("never presents an entirely unpriced total as $0.00", () => {
    expect(formatCostCoverage(0, 3, 3)).toBe("Unknown");
    expect(formatCostCoverage(0, 3, 3)).not.toContain("$0.00");
    expect(formatRunCost(0, 2)).toBe("Unknown");
  });

  it("marks a partly unpriced total with a plus suffix", () => {
    expect(formatCostCoverage(2_500_000, 1, 3)).toBe("$2.50+");
    expect(formatRunCost(2_500_000, 1)).toBe("$2.50+");
  });

  it("keeps a fully priced total exact", () => {
    expect(formatCostCoverage(2_500_000, 0, 3)).toBe("$2.50");
    expect(formatRunCost(2_500_000, 0)).toBe("$2.50");
  });

  it("translates the unknown label", () => {
    flush(() => setLocale("zh-CN"));
    expect(formatCostCoverage(0, 1, 1)).toBe("未知");
  });
});
