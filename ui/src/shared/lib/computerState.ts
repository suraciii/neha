import type { Computer } from "@/shared/api";
import { t } from "@/shared/i18n";

export type HostedWorkerState = "starting" | "failed" | "asleep" | "awake";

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
    computer.asleep === true ||
    computer.start_failed === true ||
    computer.awake_since != null ||
    computer.draining_reason != null;
  if (!hasPhase) return null;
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
  start_failed?: boolean;
}): HostedWorkerState {
  return hostedWorkerState({ ...computer, kind: "hosted" }, true) ?? "awake";
}

// Localized label for a worker-backed Hosted Computer's phase.
export function hostedWorkerStateLabel(state: HostedWorkerState): string {
  if (state === "starting") return t("computer.state.starting");
  if (state === "failed") return t("computer.state.startFailed");
  if (state === "asleep") return t("computer.state.asleep");
  return t("computer.state.awake");
}
