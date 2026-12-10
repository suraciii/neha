import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import { setLocale } from "@/shared/i18n";
import {
  computeAwakeSeconds,
  computeDrainingReason,
  formatComputeDuration,
  formatCostCoverage,
  formatHourlyRate,
  formatRunCost,
} from "./usage";

afterEach(() => setLocale("en-US"));

describe("formatHourlyRate", () => {
  it("renders a two-decimal hourly rate", () => {
    expect(formatHourlyRate(60_000, "en-US")).toBe("$0.06/hr");
    expect(formatHourlyRate(1_500_000, "en-US")).toBe("$1.50/hr");
  });

  it("keeps up to four decimals for a sub-cent rate", () => {
    expect(formatHourlyRate(5_000, "en-US")).toBe("$0.005/hr");
    expect(formatHourlyRate(100, "en-US")).toBe("$0.0001/hr");
  });

  it("names the unit in Chinese", () => {
    expect(formatHourlyRate(60_000, "zh-CN")).toBe("$0.06/小时");
    expect(formatHourlyRate(0, "zh-CN")).toBe("$0.00/小时");
  });

  it("does not round a chargeable rate down to free", () => {
    expect(formatHourlyRate(1, "en-US")).toBe("<$0.0001/hr");
    expect(formatHourlyRate(0, "en-US")).toBe("$0.00/hr");
  });
});

describe("formatComputeDuration", () => {
  it("uses hours and minutes for a long runtime", () => {
    expect(formatComputeDuration(45_300)).toBe("12h 35m");
    expect(formatComputeDuration(4_500)).toBe("1h 15m");
    expect(formatComputeDuration(7_200)).toBe("2h");
  });

  it("uses minutes below an hour", () => {
    expect(formatComputeDuration(60)).toBe("1m");
    expect(formatComputeDuration(3_599)).toBe("59m");
  });

  it("says no time for an empty session and less than a minute for a slice", () => {
    expect(formatComputeDuration(0)).toBe("0m");
    expect(formatComputeDuration(59)).toBe("<1m");
  });
});

describe("computeAwakeSeconds", () => {
  it("reads the awake start the runtime reports", () => {
    const now = Date.parse("2026-12-10T10:14:30Z");
    expect(computeAwakeSeconds({ awake_since: "2026-12-10T10:00:00Z" }, now)).toBe(870);
  });

  it("returns null when the field is absent or malformed", () => {
    expect(computeAwakeSeconds({}, Date.now())).toBeNull();
    expect(computeAwakeSeconds({ awake_since: "not a timestamp" }, Date.now())).toBeNull();
    expect(computeAwakeSeconds({ awake_since: 42 }, Date.now())).toBeNull();
    expect(computeAwakeSeconds(null, Date.now())).toBeNull();
  });
});

describe("computeDrainingReason", () => {
  it("reads a draining reason and ignores an empty one", () => {
    expect(computeDrainingReason({ draining_reason: "Space credit exhausted" })).toBe(
      "Space credit exhausted",
    );
    expect(computeDrainingReason({ draining_reason: "  " })).toBeNull();
    expect(computeDrainingReason({})).toBeNull();
    expect(computeDrainingReason(undefined)).toBeNull();
  });
});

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
