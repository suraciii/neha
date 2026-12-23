// Following one Local Computer's update after its owner starts it. The Space
// answers the apply command at once and the Computer reports stages while it
// works, so the client reads the Computer again on a short interval until a
// terminal stage, an update that is no longer in flight, or a time budget ends.
// The follow belongs to one Computer, never touches another, and stops when
// its owner leaves the page or shows another machine.
import { createSignal, onCleanup } from "solid-js";
import type { Computer, ComputerUpdatePolicy, ComputerUpdateProgress } from "@/shared/api";
import {
  type ComputerUpdateOutcome,
  computerUpdateIdentityOf,
  computerUpdateOutcomeOf,
} from "./updateState";

// A refusal's own words, whatever shape the transport delivered it in.
function describe(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export interface ComputerUpdateFollowDeps {
  /**
   * Starts the update and answers the Computer as the Space now reads it. A
   * null answer is a refusal the surface reports elsewhere; a thrown one is
   * reported here beside the control.
   */
  apply: (computer: string) => Promise<Computer | null>;
  /** Reads the Computer as the Space now reads it, or null once it is gone. */
  read: (computer: string) => Promise<Computer | null>;
  /** Records the owner's policy and answers the Computer, or null on refusal. */
  setPolicy: (computer: string, policy: ComputerUpdatePolicy) => Promise<Computer | null>;
  /** How often the Computer is read while its update is in flight. */
  intervalMs?: number;
  /** How long the update is followed before it is reported as running on its own. */
  budgetMs?: number;
}

// The Space reports a stage within seconds of each step; a Computer that
// replaces itself reconnects well inside the budget, and a longer one that
// waits for an active Run is reported honestly as still running.
export const COMPUTER_UPDATE_POLL_MS = 1_000;
export const COMPUTER_UPDATE_FOLLOW_BUDGET_MS = 60_000;

export interface ComputerUpdateResult {
  computer: string;
  outcome: ComputerUpdateOutcome;
  // The stage detail a reported failure or rollback carried.
  progress: ComputerUpdateProgress | null;
  // The target this follow watched. A success clears the Computer's own target
  // fields, so the surface keeps them here to distinguish the update it followed
  // from a newer update the Space offers later.
  targetVersion: string | null;
  targetBuildId: string | null;
}

export interface ComputerUpdateFollow {
  /** The Computer whose update is being read, while one is. */
  following: () => string | null;
  /** The newest view read for one Computer, so a page shows its live stages. */
  liveOf: (computer: string) => Computer | undefined;
  /** How the last followed update ended, until it is dismissed or replaced. */
  result: () => ComputerUpdateResult | null;
  /** The Computer whose apply command is on its way, while one is. */
  starting: () => string | null;
  /** Why the Space refused to start an update, when it did. */
  startFailed: () => { computer: string; message: string } | null;
  /** Starts the update of one of the viewer's Local Computers and follows it. */
  apply: (computer: string) => void;
  /** Forgets every Computer this follow read; a page calls it when it moves. */
  reset: () => void;
  dismissResult: () => void;
  // The owner's policy choice while it is written and after a refusal.
  policyDraft: () => { computer: string; policy: ComputerUpdatePolicy } | null;
  policySaving: () => string | null;
  policyFailed: () => string | null;
  choosePolicy: (computer: string, policy: ComputerUpdatePolicy) => Promise<void>;
}

export function createComputerUpdateFollow(deps: ComputerUpdateFollowDeps): ComputerUpdateFollow {
  const interval = deps.intervalMs ?? COMPUTER_UPDATE_POLL_MS;
  const budget = deps.budgetMs ?? COMPUTER_UPDATE_FOLLOW_BUDGET_MS;
  const [following, setFollowing] = createSignal<string | null>(null);
  const [live, setLive] = createSignal<ReadonlyMap<string, Computer>>(new Map());
  const [result, setResult] = createSignal<ComputerUpdateResult | null>(null);
  const [starting, setStarting] = createSignal<string | null>(null);
  const [startFailed, setStartFailed] = createSignal<{ computer: string; message: string } | null>(
    null,
  );
  const [policyDraft, setPolicyDraft] = createSignal<{
    computer: string;
    policy: ComputerUpdatePolicy;
  } | null>(null);
  const [policySaving, setPolicySaving] = createSignal<string | null>(null);
  const [policyFailed, setPolicyFailed] = createSignal<string | null>(null);
  // One timer serves the follow, and one token names the follow it belongs to:
  // an answer or a timer from a follow that was reset never writes state again.
  let timer: ReturnType<typeof setTimeout> | undefined;
  let run = 0;
  let policyRun = 0;
  let targetVersion: string | null = null;
  let targetBuildId: string | null = null;

  function clearTimer() {
    if (timer === undefined) return;
    clearTimeout(timer);
    timer = undefined;
  }

  function remember(view: Computer) {
    if (view.update_target_version !== null && view.update_target_version !== undefined) {
      targetVersion = view.update_target_version;
    }
    if (view.update_target_build_id !== null && view.update_target_build_id !== undefined) {
      targetBuildId = view.update_target_build_id;
    }
    setLive((known) => new Map(known).set(view.id, view));
  }

  function finish(
    computer: string,
    outcome: ComputerUpdateOutcome,
    progress: ComputerUpdateProgress | null,
  ) {
    clearTimer();
    if (following() !== computer) return;
    setFollowing(null);
    setResult({ computer, outcome, progress, targetVersion, targetBuildId });
  }

  function schedule(computer: string, token: number, deadline: number) {
    clearTimer();
    timer = setTimeout(() => void tick(computer, token, deadline), interval);
  }

  async function tick(computer: string, token: number, deadline: number) {
    if (token !== run || following() !== computer) return;
    // undefined: the read failed and says nothing about the update, so the
    // next read may answer. null: the Space no longer holds the Computer.
    let view: Computer | null | undefined;
    try {
      view = await deps.read(computer);
    } catch {
      view = undefined;
    }
    if (token !== run || following() !== computer) return;
    if (view === null) {
      // The Computer left the Space while it updated.
      finish(computer, "unfinished", null);
      return;
    }
    if (view !== undefined) {
      remember(view);
      const outcome = computerUpdateOutcomeOf(view);
      if (outcome !== null) {
        finish(computer, outcome, view.update_progress ?? null);
        return;
      }
    }
    if (Date.now() >= deadline) {
      finish(computer, "timeout", null);
      return;
    }
    schedule(computer, token, deadline);
  }

  async function apply(computer: string) {
    if (starting() !== null) return;
    setStarting(computer);
    setStartFailed(null);
    setResult(null);
    targetVersion = null;
    targetBuildId = null;
    const token = ++run;
    try {
      const view = await deps.apply(computer);
      if (token !== run) return;
      if (view === null) return;
      remember(view);
      setFollowing(computer);
      const outcome = computerUpdateOutcomeOf(view);
      if (outcome !== null) {
        finish(computer, outcome, view.update_progress ?? null);
        return;
      }
      schedule(computer, token, Date.now() + budget);
    } catch (error) {
      if (token !== run) return;
      setStartFailed({ computer, message: describe(error) });
    } finally {
      if (token === run) setStarting(null);
    }
  }

  function reset() {
    run += 1;
    policyRun += 1;
    clearTimer();
    setFollowing(null);
    setLive(new Map());
    setResult(null);
    setStarting(null);
    setStartFailed(null);
    setPolicyDraft(null);
    setPolicySaving(null);
    setPolicyFailed(null);
    targetVersion = null;
    targetBuildId = null;
  }

  async function choosePolicy(computer: string, policy: ComputerUpdatePolicy) {
    if (policySaving() !== null) return;
    const token = ++policyRun;
    setPolicyDraft({ computer, policy });
    setPolicyFailed(null);
    setPolicySaving(computer);
    try {
      const view = await deps.setPolicy(computer, policy);
      if (token !== policyRun) return;
      if (view !== null) remember(view);
      else setPolicyFailed(computer);
    } catch {
      if (token !== policyRun) return;
      setPolicyFailed(computer);
    } finally {
      if (token === policyRun) {
        setPolicySaving(null);
        setPolicyDraft(null);
      }
    }
  }

  onCleanup(() => {
    run += 1;
    policyRun += 1;
    clearTimer();
  });

  return {
    following,
    liveOf: (computer) => live().get(computer),
    result,
    starting,
    startFailed,
    apply,
    reset,
    dismissResult: () => setResult(null),
    policyDraft,
    policySaving,
    policyFailed,
    choosePolicy,
  };
}

// The page's list and the follow's reads can arrive in either order. Prefer the
// followed view while it describes the same update, but never let an older
// followed view hide a newer target or a terminal state the page already read.
export function followedComputerUpdateView(
  computer: Computer,
  followed: Computer | undefined,
  result: ComputerUpdateResult | null,
): Computer {
  if (followed === undefined || followed.id !== computer.id) return computer;
  if (result?.computer === computer.id && result.outcome === "succeeded") {
    const current = computerUpdateIdentityOf(computer);
    if (
      current.targetVersion === result.targetVersion &&
      current.targetBuildId === result.targetBuildId
    ) {
      return followed;
    }
  }
  if (computer.update_status === "up_to_date" || computer.update_status === "space_outdated") {
    return computer;
  }
  if (computer.update_status === "updating" && followed.update_status !== "updating") {
    return computer;
  }
  if (
    computer.update_status === "update_available" ||
    computer.update_status === "update_required"
  ) {
    const current = computerUpdateIdentityOf(computer);
    const known = computerUpdateIdentityOf(followed);
    if (
      (known.targetVersion !== null && known.targetVersion !== current.targetVersion) ||
      (known.targetBuildId !== null && known.targetBuildId !== current.targetBuildId)
    ) {
      return computer;
    }
  }
  return followed;
}
