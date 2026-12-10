import { describe, expect, it } from "vitest";
import {
  computeAwakeSeconds,
  computeDrainingReason,
  formatComputeDuration,
  formatHourlyRate,
} from "./usage";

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

  it("says less than a minute below a minute", () => {
    expect(formatComputeDuration(0)).toBe("<1m");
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
