// The Space is the only Usage authority for a Run. This owner keeps the newest
// accepted whole-Run total and its sequence, serializes the event-driven reads
// per Run, and lets a snapshot restore a cancelled card without inventing one.
import type { Commands, Usage } from "@/shared/api";
import { ProtocolError } from "@/shared/lib/errors";
import type { RuntimeEpochs } from "./runtimeEpochs";
import { type UsageAdoption, UsageLedger } from "./usage";

export interface RunUsageDeps {
  commands: Commands;
  epochs: RuntimeEpochs;
  adoptUsage(run: string, usage: Usage | null): void;
}

export interface RunUsage {
  queueRunUsage(run: string): void;
  acceptedUsage(run: string): Usage | null;
  adopt(run: string, seq: string | undefined, usage: Usage | null): UsageAdoption;
  restore(adopted: UsageAdoption, current: Usage | null): Usage | null;
  clear(): void;
  reset(): void;
}

function isUnsupportedUsageCommand(reason: unknown): boolean {
  // An older Space cannot decode a command it does not know and answers the
  // whole frame with a protocol error before dispatch. Only that clear
  // rejection falls back to `run_show`; a normal command or connection
  // failure keeps the last authoritative total.
  return reason instanceof ProtocolError && reason.code === "protocol";
}

export function createRunUsage(deps: RunUsageDeps): RunUsage {
  const ledger = new UsageLedger();
  // Usage refreshes are serialized per Run. Same-tick events share one read;
  // an event during a read requests exactly one follow-up after it settles.
  const refreshes = new Map<string, { generation: number; again: boolean }>();
  const scheduled = new Map<string, number>();
  // A Space that rejected `run_usage` once predates the command. The session
  // keeps using `run_show` instead of closing its command connection again on
  // every usage update.
  let unsupported = false;

  function queueRunUsage(run: string): void {
    const refreshing = refreshes.get(run);
    if (refreshing) {
      refreshing.again = true;
      return;
    }
    if (scheduled.has(run)) return;
    const generation = deps.epochs.run();
    scheduled.set(run, generation);
    queueMicrotask(() => {
      if (scheduled.get(run) !== generation) return;
      scheduled.delete(run);
      if (generation === deps.epochs.run()) void refreshRunUsage(run);
    });
  }

  async function readUsage(run: string, generation: number) {
    if (!unsupported) {
      try {
        return await deps.commands.command("run_usage", { run }, 10_000, undefined, {
          certainOnFrameError: true,
        });
      } catch (reason) {
        if (generation !== deps.epochs.run() || !isUnsupportedUsageCommand(reason)) throw reason;
        unsupported = true;
      }
    }
    return deps.commands.command("run_show", { run }, 10_000);
  }

  async function refreshRunUsage(run: string): Promise<void> {
    const generation = deps.epochs.run();
    const refresh = { generation, again: false };
    refreshes.set(run, refresh);
    try {
      const view = await readUsage(run, generation);
      if (generation !== deps.epochs.run()) return;
      const adopted = ledger.adopt(run, view.usage_seq, view.usage);
      if (!adopted.accepted) return;
      deps.adoptUsage(run, adopted.usage);
    } catch {
      // A failed read leaves the last authoritative total on screen.
    } finally {
      if (refreshes.get(run) === refresh) {
        refreshes.delete(run);
        if (refresh.again && refresh.generation === deps.epochs.run()) void refreshRunUsage(run);
      }
    }
  }

  // Reads the newest accepted total without adopting another sequence.
  function acceptedUsage(run: string): Usage | null {
    return ledger.adopt(run, undefined, null).usage;
  }

  function clear(): void {
    ledger.clear();
    refreshes.clear();
    scheduled.clear();
  }

  return {
    queueRunUsage,
    acceptedUsage,
    adopt: (run, seq, usage) => ledger.adopt(run, seq, usage),
    restore: (adopted, current) => ledger.restore(adopted, current),
    clear,
    reset: () => {
      clear();
      unsupported = false;
    },
  };
}
