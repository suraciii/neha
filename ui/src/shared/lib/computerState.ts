import type { Computer } from "@/shared/api";
import { t } from "@/shared/i18n";

export type HostedWorkerState = "restoring" | "starting" | "failed" | "asleep" | "awake";

// Worker phase for a worker-backed Hosted Computer. Returns null for Local and
// SSH Computers, and for a process-local Hosted Computer that neither offers a
// worker capability nor carries any worker phase flags.
export function hostedWorkerState(
  computer:
    | Pick<
        Computer,
        | "kind"
        | "online"
        | "asleep"
        | "starting"
        | "restoring"
        | "start_failed"
        | "awake_since"
        | "draining_reason"
      >
    | null
    | undefined,
  workerBacked = false,
): HostedWorkerState | null {
  if (!computer || computer.kind !== "hosted") return null;
  const hasPhase =
    workerBacked ||
    computer.starting === true ||
    computer.restoring === true ||
    computer.asleep === true ||
    computer.start_failed === true ||
    computer.awake_since != null ||
    computer.draining_reason != null;
  if (!hasPhase) return null;
  // A Workspace restore is the first part of starting a Hosted Computer. The
  // record keeps its ordinary phase flags, so the restore flag wins whenever
  // an older Space or this one reports both.
  if (computer.restoring === true) return "restoring";
  if (computer.starting === true) return "starting";
  if (computer.start_failed === true && computer.online !== true) return "failed";
  if (computer.asleep === true) return "asleep";
  return "awake";
}

// Worker phase for a Space Admin inventory row (always worker-backed Hosted).
export function adminHostedWorkerState(computer: {
  online: boolean;
  asleep: boolean;
  starting: boolean;
  restoring?: boolean;
  start_failed?: boolean;
}): HostedWorkerState {
  return hostedWorkerState({ ...computer, kind: "hosted" }, true) ?? "awake";
}

// Localized label for a worker-backed Hosted Computer's phase.
export function hostedWorkerStateLabel(state: HostedWorkerState): string {
  if (state === "restoring") return t("computer.state.restoring");
  if (state === "starting") return t("computer.state.starting");
  if (state === "failed") return t("computer.state.startFailed");
  if (state === "asleep") return t("computer.state.asleep");
  return t("computer.state.awake");
}
