// The Screen panel's connection-failure counter and Hosted Computer
// restart-recovery state machine: tracks consecutive retryable failures,
// preserves connection error codes across disconnect, checks running
// background processes before stopping, gates confirmation, and guards
// in-flight checks and stops with a monotonic token.
import { createSignal } from "solid-js";
import type { ChatStatus, Commands, Computer, ComputerCapability } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  computerDisplayName,
  runningProcesses as runningBackgroundProcesses,
  sessionsOf,
} from "@/shared/lib/computers";
import { canStopHostedComputer } from "../model/computer";
import type { ScreenState } from "../model/screen";
import {
  classifyScreenFailure,
  isConnectionScreenErrorCode,
  type ScreenFailure,
} from "./screenSupport";

export type ScreenRestartPhase = "idle" | "checking" | "confirm" | "restarting";

export interface ScreenRecoveryInputs {
  props: {
    computer?: Computer | null;
    commands?: Commands;
    accountId?: string;
    status?: ChatStatus;
    computerCapability?: ComputerCapability | null;
  };
  state: () => ScreenState;
  readOnly: () => boolean;
  onRestartSucceeded: () => void;
}

export function createScreenRecovery(inputs: ScreenRecoveryInputs) {
  const { props, state, readOnly, onRestartSucceeded } = inputs;

  // Consecutive retryable connection failures on this panel. A clean picture,
  // a different Bot, a fresh panel, or a successful restart clears it; local
  // errors on a live screen never touch it.
  const [consecutiveFailures, setConsecutiveFailures] = createSignal(0);
  const [failure, setFailure] = createSignal<ScreenFailure | null>(null);
  // The restart escape stays in the viewport: checking the process list,
  // waiting on the confirmation card, or stopping the Computer to reopen it.
  const [restartPhase, setRestartPhase] = createSignal<ScreenRestartPhase>("idle");
  const [confirmCount, setConfirmCount] = createSignal<number | null>(null);
  const [restartError, setRestartError] = createSignal<string | null>(null);

  let restartToken = 0;
  let restartCheckInFlight = false;
  let restartStopInFlight = false;
  // The failure reason an error frame named in this connection round, kept so
  // the generic disconnect that follows cannot replace it.
  let pendingFailure: ScreenFailure | null = null;
  let pendingCode: string | null = null;
  let countedFailure = false;
  let failureTarget = "";

  const restarting = () => restartPhase() === "restarting";

  const canRestartHosted = () =>
    !readOnly() &&
    props.commands !== undefined &&
    canStopHostedComputer(props.computer, props.accountId, props.computerCapability, {
      status: props.status ?? "idle",
      allowWaiting: true,
    });

  // The repeated-failure long copy and the restart button appear together,
  // only on a retryable failure, after two consecutive failures, and only when
  // this reader may actually restart this Hosted Computer.
  const repeatedEligible = () =>
    state() === "failed" &&
    failure()?.restartable === true &&
    consecutiveFailures() >= 2 &&
    canRestartHosted();

  const showRestart = () => repeatedEligible() || restarting();

  const primaryAction = (): "retry" | "reopen" | null => {
    if (restarting()) return "retry";
    if (state() === "closed") return "reopen";
    if (state() === "failed" && failure()?.retryable === true) return "retry";
    return null;
  };

  const actionsVisible = () => primaryAction() !== null || showRestart();

  const confirmName = () =>
    props.computer ? computerDisplayName(props.computer, []) : t("computer.panel.title");

  const confirmQuestion = (): string => {
    const count = confirmCount();
    const name = confirmName();
    if (count === null) return t("computer.panel.stop.confirm", { name });
    return t(
      count === 1
        ? "computer.panel.stop.confirmProcesses.one"
        : "computer.panel.stop.confirmProcesses.other",
      { name, count },
    );
  };

  const confirmHint = (): string => {
    const count = confirmCount();
    if (count === null) return t("computer.panel.stop.hintUnknown");
    return t(
      count === 1
        ? "computer.panel.stop.hintProcesses.one"
        : "computer.panel.stop.hintProcesses.other",
      { count },
    );
  };

  function clearRoundFailure() {
    setFailure(null);
    pendingFailure = null;
    pendingCode = null;
    countedFailure = false;
    setRestartError(null);
    setRestartPhase("idle");
    setConfirmCount(null);
  }

  function reset() {
    restartToken += 1;
    restartCheckInFlight = false;
    restartStopInFlight = false;
    setRestartPhase("idle");
    setConfirmCount(null);
    setRestartError(null);
  }

  function beginConnection(bot: string, computerId: string) {
    const target = `${bot}\u0000${computerId}`;
    if (failureTarget !== target) {
      failureTarget = target;
      setConsecutiveFailures(0);
    }
    clearRoundFailure();
  }

  function recordState(
    next: ScreenState,
    detail: string | null | undefined,
    computer: Computer | null | undefined,
    currentAttempt: number,
  ) {
    if (next === "failed") {
      const classified = pendingFailure ?? classifyScreenFailure(null, detail, computer);
      setFailure(classified);
      setRestartError(null);
      setRestartPhase("idle");
      setConfirmCount(null);
      if (classified.retryable && !countedFailure) {
        countedFailure = true;
        setConsecutiveFailures((count) => count + 1);
      }
      console.warn("[neha:screen]", {
        state: next,
        detail,
        code: pendingCode,
        computerId: computer?.id ?? null,
        attempt: currentAttempt,
      });
    } else if (next === "live") {
      setConsecutiveFailures(0);
      clearRoundFailure();
    } else if (next === "closed") {
      clearRoundFailure();
    }
  }

  function recordError(
    code: string | undefined,
    currentState: ScreenState,
    computer: Computer | null | undefined,
  ) {
    const classified = classifyScreenFailure(code, null, computer);
    if (currentState !== "live") {
      pendingFailure = classified;
      pendingCode = code ?? null;
      if (currentState === "failed") setFailure(classified);
    } else if (isConnectionScreenErrorCode(code)) {
      // A live watch can still end with a Space error frame before the
      // socket closes (moved, unauthorized, no_screen, desktop_failed).
      // Keep that reason for the disconnect that follows; a local
      // operation error (taken, not_controlling, …) never overwrites it.
      pendingFailure = classified;
      pendingCode = code ?? null;
    }
  }

  async function countRunningProcesses(computerId: string): Promise<number | null> {
    const commands = props.commands;
    if (!commands) return null;
    try {
      const answer = await commands.command("background_process_list", {
        computer: computerId,
      });
      return runningBackgroundProcesses(sessionsOf(answer)).length;
    } catch {
      return null;
    }
  }

  async function runRestart(computer: Computer, token: number) {
    const commands = props.commands;
    if (!commands || restarting() || restartStopInFlight) return;
    restartStopInFlight = true;
    setRestartError(null);
    setRestartPhase("restarting");
    try {
      await commands.command("computer_stop", { computer: computer.id });
    } catch {
      if (token !== restartToken) return;
      restartStopInFlight = false;
      if (props.computer?.id !== computer.id) return;
      setRestartPhase("idle");
      setConfirmCount(null);
      setRestartError(t("computer.panel.stopFailed"));
      return;
    }
    if (token !== restartToken) return;
    restartStopInFlight = false;
    if (props.computer?.id !== computer.id) return;
    setConsecutiveFailures(0);
    clearRoundFailure();
    onRestartSucceeded();
  }

  async function beginRestart() {
    const computer = props.computer;
    if (
      !computer ||
      restartPhase() !== "idle" ||
      restartCheckInFlight ||
      restartStopInFlight ||
      !canRestartHosted()
    ) {
      return;
    }
    const token = ++restartToken;
    restartCheckInFlight = true;
    setRestartError(null);
    setRestartPhase("checking");
    let count: number | null;
    try {
      count = await countRunningProcesses(computer.id);
    } finally {
      if (token === restartToken) restartCheckInFlight = false;
    }
    if (token !== restartToken || state() !== "failed" || props.computer?.id !== computer.id) {
      return;
    }
    if (count === 0) {
      await runRestart(computer, token);
      return;
    }
    setConfirmCount(count);
    setRestartPhase("confirm");
  }

  async function confirmRestart() {
    const computer = props.computer;
    if (!computer || restartPhase() !== "confirm" || props.computer?.id !== computer.id) return;
    await runRestart(computer, restartToken);
  }

  function cancelRestartConfirm() {
    if (restartPhase() !== "confirm") return;
    restartToken += 1;
    setConfirmCount(null);
    setRestartPhase("idle");
  }

  return {
    consecutiveFailures,
    failure,
    restartPhase,
    confirmCount,
    restartError,
    restarting,
    canRestartHosted,
    repeatedEligible,
    showRestart,
    primaryAction,
    actionsVisible,
    confirmName,
    confirmQuestion,
    confirmHint,
    reset,
    beginConnection,
    recordState,
    recordError,
    beginRestart,
    confirmRestart,
    cancelRestartConfirm,
  };
}
