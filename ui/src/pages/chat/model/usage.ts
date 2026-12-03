import type { Usage } from "@/shared/api";

export interface UsageAdoption {
  accepted: boolean;
  usage: Usage | null;
}

// The Space is the only Usage authority. This ledger keeps the newest accepted
// whole-Run total and its sequence so duplicate or older snapshots are
// idempotent, including when a cancelled card is restored without a current row.
export class UsageLedger {
  private readonly seen = new Map<string, string>();
  private readonly accepted = new Map<string, Usage | null>();

  adopt(run: string, seq: string | undefined, usage: Usage | null): UsageAdoption {
    const current = this.accepted.get(run) ?? null;
    if (typeof seq !== "string" || !/^\d+$/.test(seq)) {
      return { accepted: false, usage: current };
    }
    const seen = this.seen.get(run);
    if (seen !== undefined && BigInt(seq) <= BigInt(seen)) {
      return { accepted: false, usage: current };
    }
    this.seen.set(run, seq);
    this.accepted.set(run, usage);
    return { accepted: true, usage };
  }

  restore(adopted: UsageAdoption, current: Usage | null): Usage | null {
    return adopted.accepted ? adopted.usage : (adopted.usage ?? current);
  }

  clear(): void {
    this.seen.clear();
    this.accepted.clear();
  }
}
