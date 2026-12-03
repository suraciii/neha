import { describe, expect, it } from "vitest";
import { usageOf } from "@/test/fakeSpace";
import { UsageLedger } from "./usage";

describe("UsageLedger", () => {
  it("restores the accepted total when the same cancelled snapshot is read twice", () => {
    const ledger = new UsageLedger();
    const total = usageOf({ output: 30 });
    expect(ledger.adopt("r1", "42", total).accepted).toBe(true);

    const duplicate = ledger.adopt("r1", "42", total);
    expect(duplicate.accepted).toBe(false);
    expect(ledger.restore(duplicate, null)).toEqual(total);
  });

  it("keeps the current total when usage_seq is missing", () => {
    const ledger = new UsageLedger();
    const total = usageOf({ output: 30 });
    ledger.adopt("r1", "42", total);

    const missing = ledger.adopt("r1", undefined, usageOf({ output: 10 }));
    expect(missing.accepted).toBe(false);
    expect(ledger.restore(missing, null)).toEqual(total);
  });

  it("uses numeric sequence order and accepts a newer null total", () => {
    const ledger = new UsageLedger();
    ledger.adopt("r1", "9", usageOf({ output: 9 }));
    const newer = ledger.adopt("r1", "10", null);

    expect(newer.accepted).toBe(true);
    expect(ledger.restore(newer, usageOf({ output: 9 }))).toBeNull();
  });
});
