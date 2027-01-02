// The Run the Chat page follows: its epoch, the authoritative reads of that
// Run, the activity card it builds, and the queue/stop rules around it. The
// page never guesses a Run from an event; a read or the Space names it, and an
// answer that lands after the page moved on is dropped.
import type { Setter, StoreSetter } from "solid-js";
import type {
  Approval,
  Commands,
  Conversation,
  Message,
  PlanEntry,
  PlanRead,
  RunActivity,
  RunView,
  ScreenIntent,
  Usage,
  VaultList,
  WebActivityStep,
} from "@/shared/api";
import { isGroup, windowPreviewsOf } from "@/shared/api";
import { isAudienceApproval, mergeApprovals, mergeGroupApprovals } from "@/shared/lib/chat";
import { isRestartRecoveredError } from "@/shared/lib/errors";
import { webActionSources, webActivitiesOf } from "@/shared/lib/tools";
import { hasUsage } from "@/shared/lib/usage";
import { liveActionResultHint, liveActionSummary, processSessionFromOutput } from "./actionIntent";
import {
  mergeRefreshedMessages,
  previewableMessage,
  previewOf,
  unpackMessagePage,
} from "./messages";
import type { RefreshScope } from "./refreshScheduler";
import type { LiveRetention } from "./retention";
import type { RunRegistry } from "./runRegistry";
import type { RunOutcome, RunStep } from "./runs";
import {
  actionStatusOf,
  ended,
  failActivity,
  outcomeOf,
  rank,
  stopActivity,
  stoppedActivityHasWork,
} from "./runs";
import type { RuntimeEpochs } from "./runtimeEpochs";
import type { RunUsage } from "./runUsage";
import { screenIntentOf } from "./screenIntent";
import {
  historyRun,
  isUnfinished,
  newestRequestRun,
  ownGroupRun,
  projectRuns,
  queuedCancelTarget,
  stopTargetRun,
} from "./selectors";
import type { ChatState } from "./store";
import {
  adoptChatCredentials,
  compareTimestamps,
  forgetRunAttention,
  mergeFiles,
  rememberApprovalSeqs,
  setPreview,
  setWait,
} from "./store";
import type { UsageAdoption } from "./usage";

// Whether a failed stop means the Run already ended or no longer exists. The
// Space answers a stop on a finished Run as an invalid argument; an older
// Space or a missing Run answers not_found. Either way the Run is settled, so
// the page converges silently instead of offering a retry that cannot work.
export function runAlreadySettled(reason: unknown): boolean {
  const code =
    typeof reason === "object" &&
    reason !== null &&
    "code" in reason &&
    typeof (reason as { code?: unknown }).code === "string"
      ? (reason as { code: string }).code
      : null;
  if (code === "not_found") return true;
  const message =
    reason instanceof Error
      ? reason.message
      : typeof reason === "string"
        ? reason
        : typeof reason === "object" &&
            reason !== null &&
            typeof (reason as { message?: unknown }).message === "string"
          ? (reason as { message: string }).message
          : "";
  if (code === "invalid_argument" || code === null) {
    return /already finished|nothing to stop|no longer active|run not found|does not exist/i.test(
      message,
    );
  }
  return false;
}

export interface RunDeps {
  commands: Commands;
  epochs: RuntimeEpochs;
  chat: ChatState;
  setChatState: StoreSetter<ChatState>;
  updateChat(patch: Partial<ChatState>): void;
  updateShell(patch: { error?: unknown }): void;
  activeId(): string | null;
  activeConversation(): Conversation | null;
  accountId(): string | null;
  registry: Pick<
    RunRegistry,
    | "chatOf"
    | "botOf"
    | "threadOf"
    | "isSeeded"
    | "unseed"
    | "isRootRun"
    | "noteRunContext"
    | "markSubagent"
  >;
  isSubagentRun(run: string | null | undefined): boolean;
  forgetSubagentRun(run: string): void;
  planOf(run: string): PlanEntry[];
  beginPlanRead(run: string): PlanRead;
  applyPlanRead(entries: PlanEntry[], sent: PlanRead): void;
  forgetPlan(run: string): void;
  cachedActionIntent?: (run: string, action: string) => ScreenIntent | null;
  noteDesktopRefusal?: (run: string, computer: string) => void;
  recordProcessLabel?: (run: string, session: string, label: string | null) => void;
  forgetRunProcessLabels?: (run: string) => void;
  // Stamps one activity with its Run's start clock and Subagent key nodes.
  attachRunState?: (activity: RunActivity) => RunActivity;
  // Notes a live Run's start time before its activity exists.
  noteStartedAt?: (run: string, at: string, overwrite?: boolean) => void;
  // Banks the active segment of a Run that starts waiting, so the wait never
  // counts and the resumed Run keeps what it worked before.
  noteWaiting?: (run: string) => void;
  // The start time already held for one Run, when the page saw it start.
  startedAtOf?: (run: string) => string | null;
  // Applies a run_show window-preview snapshot; the captured live revision
  // keeps a frame that arrived after the request from being overwritten.
  restoreWindowPreviews?: (
    run: string,
    previews: NonNullable<RunActivity["windowPreviews"]>,
    revisionAtRequest?: number,
  ) => void;
  // The current live window-preview revision of one Run, captured when a
  // run_show request starts.
  windowPreviewRevision?: (run: string) => number;
  setActivity: Setter<RunActivity | null>;
  setStoppedActivity: Setter<RunActivity | null>;
  noteThreadStopped(run: string, activity: RunActivity): void;
  retireThreadStopped(run: string, threadId?: string | null): void;
  activity(): RunActivity | null;
  stoppedActivity(): RunActivity | null;
  plans(): Record<string, PlanEntry[]>;
  groupActivities(): Record<string, RunActivity>;
  setGroupActivities: Setter<Record<string, RunActivity>>;
  updateGroupActivity(
    run: string,
    update: (current: RunActivity | null) => RunActivity | null,
  ): void;
  holdChatRun(chat: string, run: string, step: RunStep): void;
  acceptedUsage(run: string): Usage | null;
  queueRefresh(): void;
  queueCalibrate(): void;
  retention: LiveRetention;
  readChatVault(chat: string): Promise<VaultList | null>;
  applyRequestEvents(): void;
  noteThreads(messages: Message[]): void;
  runUsage: RunUsage;
  isBackgroundRun(run: string | null | undefined): boolean;
}

export function createRunRuntime(deps: RunDeps) {
  // The failure class is an optional field on the wire's RunView. Read it
  // narrowly so an older Space and a newer one both answer safely.
  function viewErrorCode(view: RunView): string | null {
    const code = view.error_code;
    return typeof code === "string" ? code : null;
  }

  // The Space's recorded RunStarted time for a running Run, when it carries
  // one. An older Space omits it, and a waiting Run's card shows no timer.
  function recordedStart(view: RunView): string | null {
    if (view.status !== "running" || typeof view.started_at !== "string") return null;
    const at = view.started_at.trim();
    return at === "" ? null : at;
  }

  // The Run the Chat on screen follows, and the step the page last saw it in.
  let followed: { run: string; step: RunStep } | null = null;
  // The Run the page expects to follow, from the last word it has about the
  // Chat: the Space's, or a live event's. It is set before a read is sent.
  let expectedRun: string | null = null;
  // How many times the Run the page expects to follow changed. A read that is
  // still on its way carries the version it was sent with.
  let followVersion = 0;
  // Runs the record already reported finished: a late command result or answer
  // must not revive them.
  const settledRuns = new Set<string>();
  // One authoritative read per Run at a time.
  const runReads = new Map<
    string,
    {
      promise: Promise<RunView>;
      planRead: PlanRead;
      owner: "restore" | "reconcile";
      previewRevision: number;
    }
  >();
  const runChangeListeners = new Set<() => void>();
  // Quiet Watcher checks named by RunQueued or RunView. Their later started,
  // Message, and finished events stay out of Chat state and unread marks.
  const quietRuns = new Set<string>();
  // Queued Hosted Computer Runs being quietly yielded by a foreground Chat
  // send: their record end (`cancelled`) must not flash a "Stopped" row.
  const yieldedRuns = new Set<string>();
  // Per-part refresh tickets so an older overlapping refresh cannot overwrite
  // a newer full or scoped read for the same Conversation.
  const refreshSeq = { messages: 0, approvals: 0, files: 0, vault: 0, run: 0 };

  function readRun(key: string, run: string, owner: "restore" | "reconcile") {
    const existing = runReads.get(key);
    if (existing) return owner === "restore" ? existing : null;
    const planRead = deps.beginPlanRead(run);
    const previewRevision = deps.windowPreviewRevision?.(run) ?? 0;
    const promise = deps.commands.command("run_show", { run }, 10_000);
    const entry = { promise, planRead, owner, previewRevision };
    runReads.set(key, entry);
    // Remove the settled read before its awaiters continue. A terminal
    // restoreRun may immediately refresh the Chat, whose reconciliation must
    // be free to start a fresh read rather than await its own completed one.
    void promise.then(
      () => {
        if (runReads.get(key) === entry) runReads.delete(key);
      },
      () => {
        if (runReads.get(key) === entry) runReads.delete(key);
      },
    );
    return entry;
  }

  async function settleCurrentRun(generation: number) {
    while (true) {
      const current = deps.activeConversation();
      if (!current || !isCurrentChat(current, generation)) return;
      const run = expectedRun;
      if (run === null) return;
      const version = followVersion;
      const pending = runReads.get(`${generation}:${version}:${run}`);
      if (!pending) return;
      let supersede!: () => void;
      const changed = new Promise<"superseded">((resolve) => {
        supersede = () => resolve("superseded");
      });
      const listener = () => supersede();
      runChangeListeners.add(listener);
      try {
        await Promise.race([pending.promise.catch(() => undefined), changed]);
      } finally {
        runChangeListeners.delete(listener);
      }
      if (expectedRun === run && followVersion === version) return;
    }
  }

  function isFollowing(run: string): boolean {
    return followed?.run === run;
  }

  function workingPredecessor(): string | null {
    const run = followed?.run;
    const chat = deps.activeId();
    if (!run || !chat || deps.chat.activeGroup) return null;
    if (deps.isSubagentRun(run)) return null;
    const active = deps.chat.runs[chat]?.active;
    if (!active) return null;
    if (active[run] !== "queued") return null;
    let waiting: string | null = null;
    for (const [candidate, step] of Object.entries(active)) {
      if (candidate === run) continue;
      if (deps.isSubagentRun(candidate)) continue;
      if (step === "running") return candidate;
      if (step === "waiting" && waiting === null) waiting = candidate;
    }
    return waiting;
  }

  // The live Subagent Runs of the active Conversation that a stop of one main
  // Run ends with it. A Group shows other Bots' Subagents too, so their Cards
  // clear only when the recorded Bot matches the stopped Run's.
  function liveBackgroundRuns(chat: string | null, bot: string | null): string[] {
    if (!chat) return [];
    const conversation =
      deps.chat.activeChat?.id === chat
        ? deps.chat.activeChat
        : deps.chat.activeGroup?.id === chat
          ? deps.chat.activeGroup
          : null;
    const grouped =
      deps.chat.activeGroup?.id === chat || deps.chat.groups.some((group) => group.id === chat);
    const runs: string[] = [];
    for (const item of conversation?.background ?? []) {
      if (item.status !== "queued" && item.status !== "running" && item.status !== "waiting") {
        continue;
      }
      if (grouped) {
        const itemBot = deps.registry.botOf(item.run);
        if (itemBot === undefined || bot === null || itemBot !== bot) continue;
      }
      runs.push(item.run);
    }
    return runs;
  }

  // The Subagent Runs the backend also ends when this Run stops.
  function cascadeSubagents(run: string, chat: string | null): string[] {
    if (deps.isSubagentRun(run)) return [];
    // Only a main Run that is the Conversation's one live main Run owns every
    // background Subagent here; with another main Run in flight a preclear
    // could wipe a Card the backend is not ending.
    const activeMain = Object.keys(deps.chat.runs[chat ?? ""]?.active ?? {}).filter(
      (candidate) => !deps.isSubagentRun(candidate),
    );
    if (activeMain.length > 1) return [];
    const bot =
      deps.registry.botOf(run) ??
      deps.activity()?.bot ??
      (deps.chat.activeChat?.id === chat ? deps.chat.activeChat?.bot : null);
    return liveBackgroundRuns(chat, bot ?? null);
  }

  function keepsRun(run: string): boolean {
    if (deps.isSubagentRun(run)) return false;
    if (isFollowing(run)) return true;
    if (deps.chat.activeGroup !== null && deps.registry.chatOf(run) === deps.activeId())
      return true;
    return run === workingPredecessor();
  }

  // A card's first shape. `attachRunState` adds what the maps hold for the
  // Run: its start clock, the active time banked before its current segment,
  // and its Subagent key nodes.
  function initialActivity(run: string, startedAt: string | null = null): RunActivity {
    const base: RunActivity = {
      run,
      bot: deps.registry.botOf(run) ?? null,
      step: 0,
      actions: [],
      plan: deps.planOf(run),
      files: [],
      error: null,
      usage: deps.acceptedUsage(run),
      ...(startedAt ? { startedAt } : {}),
    };
    return deps.attachRunState ? deps.attachRunState(base) : base;
  }

  function followRun(
    run: string,
    step: RunStep,
    position?: number,
    at?: string | null,
    busyElsewhere?: boolean,
  ) {
    if (deps.isSubagentRun(run)) return;
    if (settledRuns.has(run)) return;
    if (at) deps.noteStartedAt?.(run, at);
    else if (step === "running") {
      // A Run the page follows while it already works, such as a Chat reopened
      // on it, keeps the start the page recorded; one whose wait ended unseen
      // starts a new segment from here, so the wait never counts.
      deps.noteStartedAt?.(run, new Date().toISOString());
    }
    expectRun(run);
    followed = { run, step };
    deps.setChatState((draft) => {
      draft.queue =
        step === "queued"
          ? { status: "queued", position, ...(busyElsewhere ? { busyElsewhere: true } : {}) }
          : null;
    });
    // The Chat works on this Run now, whatever else it holds.
    const chat = deps.activeConversation();
    if (chat) deps.holdChatRun(chat.id, run, step);
    // A plan the page already heard about belongs to the card from its first
    // render, so reopening a Run on screen does not flash an empty plan.
    const initial = initialActivity(run, at ?? null);
    // A Run that already has a live card keeps what it did: taking over the
    // working predecessor must not blank its steps and actions.
    const known = deps.groupActivities()[run] ?? null;
    deps.setActivity((current) => (current?.run === run ? current : (known ?? initial)));
    deps.updateGroupActivity(run, (current) => current ?? initial);
    // The Chat's working Run is what the queued Run waits behind: keep its card
    // from the first render, so it shows before its next action lands.
    if (step === "queued") {
      const predecessor = workingPredecessor();
      if (predecessor) {
        deps.updateGroupActivity(predecessor, (current) => current ?? initialActivity(predecessor));
      }
    }
  }

  function advanceRun(
    run: string,
    step: RunStep,
    position?: number,
    at?: string | null,
    busyElsewhere?: boolean,
  ) {
    if (deps.isSubagentRun(run)) return;
    if (settledRuns.has(run)) return;
    const current = followed;
    if (!current) {
      followRun(run, step, position, at, busyElsewhere);
      return;
    }
    if (current.run !== run || rank(current.step) > rank(step)) return;
    if (current.step === step) {
      if (at) deps.noteStartedAt?.(run, at);
      // The same wait, a better place.
      if (step === "queued") {
        deps.updateChat({
          queue: { status: "queued", position, ...(busyElsewhere ? { busyElsewhere: true } : {}) },
        });
      }
      return;
    }
    // A working Run that starts waiting closes its active segment here: the
    // clock banks it, and the wait itself never counts as thinking time.
    if (step === "waiting" && current.step === "running") deps.noteWaiting?.(run);
    followRun(run, step, position, at, busyElsewhere);
  }

  function attachState(activity: RunActivity): RunActivity {
    return deps.attachRunState ? deps.attachRunState(activity) : activity;
  }

  function resumeRun(run: string) {
    if (deps.isSubagentRun(run)) return;
    if (settledRuns.has(run) || followed?.run !== run || followed.step !== "waiting") return;
    // The elapsed clock counts active time, not the wait for an Approval or
    // Question: the segment before the wait was banked when the Run started
    // waiting, and the clock restarts from the resume instead of showing the
    // whole wait as thinking.
    const resumedAt = new Date().toISOString();
    deps.noteStartedAt?.(run, resumedAt, true);
    const restamp = (current: RunActivity | null): RunActivity | null =>
      current && current.run === run ? attachState({ ...current, startedAt: resumedAt }) : current;
    deps.setActivity(restamp);
    deps.updateGroupActivity(run, restamp);
    followRun(run, "running", undefined, resumedAt);
  }

  function clearFollowed() {
    const previous = followed?.run;
    followed = null;
    expectRun(null);
    deps.setActivity(null);
    if (previous) deps.updateGroupActivity(previous, () => null);
    deps.updateChat({ queue: null });
  }

  function expectRun(run: string | null) {
    if (expectedRun === run) return;
    expectedRun = run;
    followVersion += 1;
    for (const listener of runChangeListeners) listener();
  }

  // After a 1:1 Chat's followed Run ends, the Chat may still hold another live
  // main Run. Follow the newest remaining queued Run first, so its working
  // predecessor keeps the live card and Stop target; otherwise take over a
  // waiting or running Run. Returns whether the page moved to another Run.
  function takeOverRemainingRun(chat: string, finished: string): boolean {
    const active = deps.chat.runs[chat]?.active ?? {};
    let queued: string | null = null;
    let waiting: string | null = null;
    let running: string | null = null;
    for (const [candidate, step] of Object.entries(active)) {
      if (candidate === finished || settledRuns.has(candidate) || deps.isSubagentRun(candidate)) {
        continue;
      }
      if (step === "queued") queued = candidate;
      else if (step === "waiting" && waiting === null) waiting = candidate;
      else if (step === "running" && running === null) running = candidate;
    }
    const next = queued ?? waiting ?? running;
    if (next === null) return false;
    const step = active[next];
    if (step === undefined) return false;
    followRun(next, step);
    if (!isFollowing(next)) return false;
    if (step === "queued") void refreshRunPlace(next);
    return true;
  }

  function followNamed(run: string | null | undefined) {
    const named = run ?? null;
    if (!named || expectedRun === named) return;
    if (deps.isSubagentRun(named)) return;
    expectRun(named);
    followed = null;
    deps.updateChat({ queue: null });
    deps.setActivity(null);
  }

  // Keeps a stopped row that holds work over a later empty queued Run's row:
  // a User Stop ends the running Run and its queued backlog in one batch, and
  // the queued Run's empty end must not erase the work the reader stopped.
  function writeStoppedActivity(run: string, row: RunActivity) {
    const existing = deps.stoppedActivity();
    if (
      existing !== null &&
      existing.run !== run &&
      !stoppedActivityHasWork(row) &&
      stoppedActivityHasWork(existing)
    ) {
      return;
    }
    deps.setStoppedActivity(row);
  }

  // Whether another live main Run still holds the same Chat (or Thread, in a
  // Group) after `run` ended.
  function otherActiveMainRunInScope(chat: string, run: string, thread: string | null): boolean {
    const active = deps.chat.runs[chat]?.active ?? {};
    for (const [candidate, step] of Object.entries(active)) {
      if (candidate === run || deps.isSubagentRun(candidate)) continue;
      if (step !== "running" && step !== "waiting" && step !== "queued") continue;
      if (thread !== null) {
        const candidateThread = deps.registry.threadOf(candidate);
        if (candidateThread !== undefined && candidateThread !== thread) continue;
      }
      return true;
    }
    return false;
  }

  function recordStoppedRow(
    chat: string,
    run: string,
    row: RunActivity,
    groupRun: boolean,
    rootRun: boolean,
    thread: string | null,
    wasQueued: boolean,
  ) {
    if (wasQueued && !stoppedActivityHasWork(row) && otherActiveMainRunInScope(chat, run, thread)) {
      return;
    }
    if (groupRun) {
      deps.noteThreadStopped(run, row);
      if (rootRun && deps.activeId() === chat) writeStoppedActivity(run, row);
    } else {
      writeStoppedActivity(run, row);
    }
  }

  function finishFollowing(
    run: string,
    outcome: RunOutcome = { failed: false, stopped: false, error: null },
    usage: Usage | null = null,
  ) {
    settledRuns.add(run);
    const chat = deps.activeConversation();
    const groupRun = chat !== null && isGroup(chat);
    // A Group root Run leaves its stopped row in the Group's main stream as
    // well as its Thread; a Group Thread Run stays on its own Thread.
    const rootRun = groupRun && deps.registry.isRootRun(run);
    // Another Run that finished on its own retires the stopped row an earlier
    // Run left behind: the reader is now at the newer end (or its reply). A
    // stopped Run's own end, and a Stop that lands while its queued successor
    // is followed, keep theirs.
    const stopped = deps.stoppedActivity();
    if ((!groupRun || rootRun) && !outcome.stopped && stopped !== null && stopped.run !== run) {
      deps.setStoppedActivity(null);
    }
    if (groupRun && !outcome.stopped) {
      const finishing =
        deps.activity()?.run === run ? deps.activity() : deps.groupActivities()[run];
      deps.retireThreadStopped(run, finishing?.threadId ?? null);
    }
    const wasFollowing = isFollowing(run);
    if (wasFollowing) {
      followed = null;
      // The Run the page expected is over, so it expects none.
      expectRun(null);
    }
    const stoppedSource = groupRun
      ? deps.activity()?.run === run
        ? deps.activity()
        : (deps.groupActivities()[run] ?? deps.activity())
      : null;
    const wasQueued = chat !== null && deps.chat.runs[chat.id]?.active[run] === "queued";
    endRun(chat?.id, run, outcome);
    forgetRunAttention(deps.setChatState, run);
    // The plan belongs to the Run and goes with it. A failed card keeps the copy
    // it already showed, so the page reads the map's last word before forgetting
    // the entry.
    const plan = deps.planOf(run);
    deps.forgetPlan(run);
    deps.forgetRunProcessLabels?.(run);
    if (!wasFollowing) return;
    if (deps.chat.activeGroup && !outcome.failed) {
      deps.setGroupActivities((current) => {
        if (!(run in current)) return current;
        const next = { ...current };
        delete next[run];
        return next;
      });
    }
    const current =
      deps.activity()?.run === run
        ? deps.activity()
        : (deps.groupActivities()[run] ?? deps.activity());
    deps.updateChat({ queue: null });
    const stoppedRow =
      outcome.stopped && outcome.userStopped
        ? attachState(stopActivity(groupRun ? stoppedSource : current, run, plan, usage))
        : null;
    // A 1:1 Chat keeps working on any remaining live main Run after the Run
    // the page followed ends. Taking it over replaces an empty finished row,
    // while a stopped Run that did work keeps its work record.
    if (chat !== null && !isGroup(chat) && takeOverRemainingRun(chat.id, run)) {
      if (outcome.stopped) {
        yieldedRuns.delete(run);
        if (stoppedRow !== null && stoppedActivityHasWork(stoppedRow)) {
          writeStoppedActivity(run, stoppedRow);
        }
      }
      return;
    }
    // A failed Run keeps one line in the stream, with its reason behind it; a
    // stopped Run keeps a quiet line that says so; a Run that answered leaves
    // its reply Message in place.
    if (outcome.failed) {
      deps.setActivity(
        attachState(
          failActivity(current, run, outcome.error, plan, usage, outcome.errorCode ?? null),
        ),
      );
      deps.updateGroupActivity(run, (known) =>
        attachState(
          failActivity(known, run, outcome.error, plan, usage, outcome.errorCode ?? null),
        ),
      );
    } else if (outcome.stopped) {
      if (!yieldedRuns.delete(run)) {
        if (groupRun) {
          if (stoppedRow !== null) {
            const chatId = chat?.id ?? deps.activeId();
            if (chatId !== null) {
              recordStoppedRow(
                chatId,
                run,
                stoppedRow,
                true,
                rootRun,
                deps.registry.threadOf(run) ?? stoppedRow.threadId ?? null,
                wasQueued,
              );
            }
          }
        } else {
          const row = stoppedRow ?? attachState(stopActivity(current, run, plan, usage));
          const chatId = chat?.id ?? deps.activeId();
          if (chatId !== null) {
            recordStoppedRow(chatId, run, row, false, false, null, wasQueued);
          } else {
            writeStoppedActivity(run, row);
          }
        }
      }
      deps.setActivity(null);
    } else {
      yieldedRuns.delete(run);
      deps.setActivity(null);
    }
  }

  function endRun(chat: string | undefined, run: string, outcome: RunOutcome) {
    if (!chat) return;
    if (deps.isSubagentRun(run)) {
      deps.forgetSubagentRun(run);
      return;
    }
    setWait(deps.setChatState, run, null);
    deps.setChatState((draft) => {
      const runs = draft.runs[chat] ?? { active: {}, last: null };
      draft.runs[chat] = runs;
      delete runs.active[run];
      runs.last = outcome.failed ? "failed" : outcome.stopped ? "stopped" : "succeeded";
      for (const question of Object.values(draft.questions)) {
        if (question.run === run && !question.decision && !question.expired) question.closed = true;
      }
    });
    deps.updateGroupActivity(run, () => null);
    // A snapshot names one Run for a Chat. Now that it ended, the Space's word
    // is read once more before the page decides the Chat has nothing left. The
    // write above is staged, not committed, so the page reads the projection
    // with this Run already taken out of it.
    const held = Object.keys(deps.chat.runs[chat]?.active ?? {}).some((id) => id !== run);
    if (deps.registry.isSeeded(chat) && !held) {
      deps.registry.unseed(chat);
      deps.queueCalibrate();
    }
  }

  function applyRunView(view: RunView, sent?: PlanRead, previewRevisionAtRequest?: number) {
    if (view.subagent) deps.registry.markSubagent?.(view.id);
    deps.registry.noteRunContext?.(view.id, view.origin);
    if (deps.isBackgroundRun(view.id) || view.subagent) {
      if (expectedRun === view.id) expectRun(null);
      deps.forgetPlan(view.id);
      return;
    }
    if (view.quiet) {
      quietRuns.add(view.id);
      if (expectedRun === view.id) expectRun(null);
      deps.forgetPlan(view.id);
      return;
    }
    if (settledRuns.has(view.id)) return;
    if (followed && followed.run !== view.id) return;
    const adopted = deps.runUsage.adopt(view.id, view.usage_seq, view.usage);
    if (view.status === "queued")
      advanceRun(view.id, "queued", view.position, undefined, view.busy_elsewhere === true);
    else if (view.status === "running") {
      // A page that did not see this Run start adopts the Space's RunStarted
      // time instead of counting from the moment it loaded; a Run the page saw
      // start keeps its local clock.
      const adoptStart =
        (deps.startedAtOf?.(view.id) ?? null) === null ? recordedStart(view) : null;
      advanceRun(view.id, "running", undefined, adoptStart);
    } else if (view.status === "waiting") advanceRun(view.id, "waiting");
    else
      finishFollowing(
        view.id,
        outcomeOf(view.status, view.error, viewErrorCode(view)),
        adopted.usage,
      );
    // A reopened Chat shows what the Run already did: its recorded steps and
    // actions, which the events of a Run the page never saw cannot tell. A Run
    // that answered leaves its reply in the stream instead.
    if (view.status !== "succeeded")
      restoreActivity(
        view,
        view.status === "failed" ? (view.error ?? null) : null,
        sent,
        previewRevisionAtRequest,
        adopted,
      );
  }

  function restoreActivity(
    view: RunView,
    error: string | null = null,
    sent?: PlanRead,
    previewRevisionAtRequest?: number,
    adopted: UsageAdoption = deps.runUsage.adopt(view.id, view.usage_seq, view.usage),
  ) {
    if (deps.isBackgroundRun(view.id) || view.subagent) return;
    for (const action of view.actions ?? []) {
      if (
        action.refused_reason === "desktop_locked" &&
        typeof action.refused_computer === "string"
      ) {
        deps.noteDesktopRefusal?.(view.id, action.refused_computer);
      }
    }
    const steps = view.steps ?? [];
    const usage = adopted.usage;
    const errorCode = view.status === "failed" ? viewErrorCode(view) : null;
    // The native web activities a restored step keeps after the Run released
    // its reply history. A step older than the field contributes nothing.
    const webActivities: WebActivityStep[] = [];
    for (const step of steps) {
      const activities = webActivitiesOf(step.web_activities);
      if (activities.length > 0) webActivities.push({ step: step.index, activities });
    }
    const restoredProcessLabels = new Map<string, string>();
    const unfinished = isUnfinished(view.status);
    if (unfinished) {
      deps.restoreWindowPreviews?.(
        view.id,
        windowPreviewsOf(view.window_previews),
        previewRevisionAtRequest,
      );
    }
    for (const action of view.actions ?? []) {
      if (
        (action.server ?? null) === null &&
        action.tool === "process_start" &&
        action.status === "succeeded" &&
        !action.truncated &&
        (action.omitted_bytes ?? 0) === 0
      ) {
        const session = processSessionFromOutput(action.output);
        if (session === null) continue;
        const label =
          action.summary?.trim() || liveActionSummary("process_start", null, action.arguments);
        if (label) restoredProcessLabels.set(session, label);
        else restoredProcessLabels.delete(session);
        if (unfinished) deps.recordProcessLabel?.(view.id, session, label || null);
      }
    }
    const actions = (view.actions ?? []).map((action) => {
      // A reopened Chat's run_show can carry each action's arguments, so the
      // same safe intent the live event derives is available before any
      // ActionStarted event replays; an older/compact answer that omits them
      // still picks the intent up from a replay through startAction.
      const buffered = deps.cachedActionIntent?.(view.id, action.id) ?? null;
      const screen = buffered ?? screenIntentOf(action.tool, action.server, action.arguments);
      const status = actionStatusOf(action.status);
      const summary =
        action.summary?.trim() ||
        liveActionSummary(action.tool, action.server, action.arguments, restoredProcessLabels);
      const resultHint =
        action.result_hint?.trim() ||
        liveActionResultHint({
          tool: action.tool,
          server: action.server,
          status: action.status,
          output: action.output,
          truncated: action.truncated,
          omittedBytes: action.omitted_bytes,
          exitCode: null,
        });
      const sources = webActionSources(action.tool, action.server ?? null, action.output);
      return {
        action: action.id,
        step: action.step,
        tool: action.tool,
        server: action.server ?? null,
        computer: action.computer ?? null,
        // run_show cannot prove an Unknown action is still running. Only a
        // buffered ActionStarted (observed before the Run was followed) does.
        status:
          isUnfinished(view.status) &&
          buffered !== null &&
          status === "unknown" &&
          !isRestartRecoveredError(action.error)
            ? "running"
            : status,
        error: action.error ?? null,
        image: action.image ?? null,
        ...(screen ? { screen } : {}),
        ...(summary ? { summary } : {}),
        ...(resultHint ? { resultHint } : {}),
        ...(sources.length > 0 ? { sources } : {}),
      };
    });
    // An unfinished Run's plan also fills the Chat list badge, so its read
    // adopts the list unless a newer word or read landed in the meantime. A
    // finished Run's card reads this answer itself.
    if (sent && isUnfinished(view.status)) deps.applyPlanRead(view.plan ?? [], sent);
    const plan = deps.plans()[view.id] ?? view.plan ?? [];
    // A Run that failed before its first step has no steps and no actions to
    // restore, but it still has its plan and its reason to show. A stopped Run
    // shows its row even when it did nothing at all.
    const stopped = view.status === "cancelled";
    if (
      steps.length === 0 &&
      actions.length === 0 &&
      webActivities.length === 0 &&
      !error &&
      !errorCode &&
      plan.length === 0 &&
      !stopped &&
      !hasUsage(usage)
    ) {
      return;
    }
    // A Run restored while active has no local start when the page did not see
    // it start (a reload, a reconnect, or another device). It adopts the
    // Space's RunStarted time instead of counting from the load; a Run the
    // page saw start keeps the local clock, and a waiting Run shows no timer.
    const knownStart = deps.startedAtOf?.(view.id) ?? null;
    const serverStart = recordedStart(view);
    const startFallback =
      isUnfinished(view.status) && !knownStart ? (serverStart ?? new Date().toISOString()) : null;
    if (startFallback) deps.noteStartedAt?.(view.id, startFallback);
    const restore = (current: RunActivity | null): RunActivity => {
      const mine = current?.run === view.id ? current : null;
      // Each action keeps its own place in the card, so a newer word about one
      // replaces it there: the card names an action once.
      const merged = mine ? mine.actions.map((entry) => ({ ...entry })) : [];
      for (const action of actions) {
        const known = merged.find((entry) => entry.action === action.action);
        // A newer word about an action wins, but only a finished one: a Run the
        // Space compacted can name an action unknown, and an answer that reads
        // older than the record must not put a finished action back to work.
        if (!known) merged.push(action);
        else if (
          ended(action.status) ||
          (action.status === "unknown" &&
            isRestartRecoveredError(action.error) &&
            !ended(known.status))
        ) {
          merged[merged.indexOf(known)] = action;
        }
      }
      const restored: RunActivity = {
        run: view.id,
        bot: view.bot,
        ...(stopped
          ? {
              acting:
                mine?.acting ??
                (typeof view.acting === "string" && view.acting !== "" ? view.acting : null),
            }
          : {}),
        step: steps.reduce((highest, step) => Math.max(highest, step.index), mine?.step ?? 0),
        actions: merged,
        ...(webActivities.length > 0
          ? { webActivities }
          : mine?.webActivities
            ? { webActivities: mine.webActivities }
            : {}),
        plan: plan.map((entry) => ({ ...entry })),
        files: mine ? mine.files : [],
        error: error ?? mine?.error ?? null,
        ...(view.status === "failed"
          ? { failed: true, errorCode: errorCode ?? mine?.errorCode ?? null }
          : {}),
        usage: deps.runUsage.restore(adopted, mine?.usage ?? null),
        stopped,
        ...(mine?.startedAt ? { startedAt: mine.startedAt } : {}),
        ...(mine?.subagents ? { subagents: mine.subagents } : {}),
        ...(mine?.completed !== undefined ? { completed: mine.completed } : {}),
      };
      const stamped = attachState(restored);
      if (!stamped.startedAt && startFallback) return { ...stamped, startedAt: startFallback };
      return stamped;
    };
    const groupRun = deps.registry.threadOf(view.id) !== undefined;
    if (stopped) {
      if (!groupRun || deps.registry.isRootRun(view.id)) {
        writeStoppedActivity(view.id, restore(null));
      }
    } else {
      deps.setActivity(restore);
      deps.updateGroupActivity(view.id, (current) => restore(current));
    }
  }

  function settleChat(
    chat: string | undefined,
    run: string,
    outcome: RunOutcome,
    usage: Usage | null = null,
  ) {
    if (deps.isSubagentRun(run)) return;
    if (!chat) {
      forgetRunAttention(deps.setChatState, run);
      return;
    }
    const groupRun = deps.registry.threadOf(run) !== undefined;
    const rootRun = groupRun && deps.registry.isRootRun(run);
    const previous = deps.groupActivities()[run] ?? null;
    const wasQueued = deps.chat.runs[chat]?.active[run] === "queued";
    endRun(chat, run, outcome);
    forgetRunAttention(deps.setChatState, run);
    if (outcome.stopped) {
      if (yieldedRuns.delete(run)) return;
      const source =
        deps.activity()?.run === run
          ? deps.activity()
          : (previous ??
            (deps.stoppedActivity()?.run === run ? deps.stoppedActivity() : deps.activity()));
      const row = attachState(stopActivity(source, run, deps.planOf(run), usage));
      if (groupRun) {
        if (outcome.userStopped) {
          recordStoppedRow(
            chat,
            run,
            row,
            true,
            rootRun,
            deps.registry.threadOf(run) ?? previous?.threadId ?? null,
            wasQueued,
          );
        }
        return;
      }
      if (deps.activeId() !== chat) return;
      recordStoppedRow(chat, run, row, false, false, null, wasQueued);
      return;
    }
    if (groupRun) deps.retireThreadStopped(run, previous?.threadId ?? null);
    // A Chat on screen keeps a stopped Run's quiet row even when the page
    // follows a newer queued Run: a stop's end may arrive after the send's
    // answer, and the end is the only trace of the work.
    if (deps.activeId() !== chat) return;
    yieldedRuns.delete(run);
    // A failure stays in the header and as one line in the stream, but only
    // once nothing else holds the Chat: a sibling Run that still works
    // outranks the one that ended.
    if (
      !followed &&
      outcome.failed &&
      projectRuns(deps.chat, chat, deps.isSubagentRun) === "failed"
    ) {
      deps.setActivity((current) =>
        attachState(
          failActivity(
            current,
            run,
            outcome.error,
            deps.planOf(run),
            usage,
            outcome.errorCode ?? null,
          ),
        ),
      );
      deps.updateGroupActivity(run, (current) =>
        attachState(
          failActivity(
            current,
            run,
            outcome.error,
            deps.planOf(run),
            usage,
            outcome.errorCode ?? null,
          ),
        ),
      );
    }
  }

  function stopTarget(): string | null {
    return stopTargetRun({
      chatId: deps.activeId(),
      activeChat: deps.chat.activeChat,
      activeGroup: deps.chat.activeGroup,
      runs: deps.chat.runs,
      followed,
      isSubagentRun: deps.isSubagentRun,
      workingPredecessor: workingPredecessor(),
    });
  }

  async function stopRun(explicitRun?: string): Promise<boolean> {
    const target = stopTarget();
    const run = explicitRun ?? target;
    if (!run || deps.chat.stopping) return false;
    if (explicitRun !== undefined && target !== explicitRun) return false;
    return stopRunId(run);
  }

  async function cancelQueuedRun() {
    const run = queuedCancelTarget({
      chatId: deps.activeId(),
      runs: deps.chat.runs,
      followed,
    });
    if (!run) return;
    await stopRunId(run);
  }

  async function stopRunId(run: string): Promise<boolean> {
    if (deps.chat.stopping) return false;
    // An explicit User Stop always shows its quiet "Stopped" row even if an
    // earlier send marked this Run as yielding.
    yieldedRuns.delete(run);
    const generation = deps.epochs.run();
    // Snapshot the Subagents the record also ends with this stop before the
    // command lands, so their waiting Cards clear with the answer instead of
    // lingering until their end events arrive.
    const cascade = cascadeSubagents(run, deps.registry.chatOf(run) ?? deps.activeId());
    deps.updateChat({ stopping: true });
    deps.updateShell({ error: null });
    try {
      await deps.commands.command("run_stop", { run });
      if (generation !== deps.epochs.run() || settledRuns.has(run)) return true;
      const usage = deps.acceptedUsage(run);
      forgetRunAttention(deps.setChatState, run, cascade);
      // The event that carries the end may land after this answer; settling the
      // Run here keeps the row visible either way. A followed Run still holds
      // the live card; a predecessor the queued Run waits behind is settled on
      // the non-followed path, while the card that holds its work is still
      // here, so the stopped row keeps what it did.
      if (isFollowing(run)) {
        finishFollowing(
          run,
          { failed: false, stopped: true, userStopped: true, error: null },
          usage,
        );
      } else {
        settledRuns.add(run);
        settleChat(
          deps.registry.chatOf(run) ?? deps.activeId() ?? undefined,
          run,
          {
            failed: false,
            stopped: true,
            userStopped: true,
            error: null,
          },
          usage,
        );
        deps.forgetPlan(run);
      }
      deps.queueRefresh();
      return true;
    } catch (reason) {
      if (generation === deps.epochs.run()) {
        if (runAlreadySettled(reason)) {
          if (settledRuns.has(run)) return true;
          const chatId = deps.registry.chatOf(run) ?? deps.activeId() ?? undefined;
          forgetRunAttention(deps.setChatState, run, cascade);
          if (isFollowing(run)) {
            finishFollowing(
              run,
              { failed: false, stopped: false, error: null },
              deps.acceptedUsage(run),
            );
          } else {
            settledRuns.add(run);
            endRun(chatId, run, { failed: false, stopped: false, error: null });
            deps.forgetPlan(run);
          }
          deps.queueRefresh();
          deps.queueCalibrate();
          return true;
        }
        deps.updateShell({ error: reason });
        deps.queueRefresh();
      }
      return false;
    } finally {
      if (generation === deps.epochs.run()) deps.updateChat({ stopping: false });
    }
  }

  async function refreshRunPlace(run: string) {
    if (!isFollowing(run) || settledRuns.has(run)) return;
    const generation = deps.epochs.run();
    const sent = deps.beginPlanRead(run);
    const previewRevision = deps.windowPreviewRevision?.(run) ?? 0;
    try {
      const view = await deps.commands.command("run_show", { run }, 10_000);
      if (generation !== deps.epochs.run() || !isFollowing(run)) return;
      applyRunView(view, sent, previewRevision);
      if (view.status !== "queued" && view.status !== "running") deps.queueRefresh();
    } catch {
      // A Run that is gone leaves the finish event to settle the Chat.
    }
  }

  async function restoreRun(chat: Conversation, messages: Message[], generation: number) {
    // The Run the Chat works on, in the Space's words. The page never guesses
    // which Run is the newest: a Chat that waits follows the Run that waits,
    // even when a later Run already works.
    const named = isGroup(chat)
      ? ownGroupRun(
          deps.chat,
          chat,
          messages,
          () => deps.accountId() ?? undefined,
          deps.isBackgroundRun,
        )
      : chat.active_run;
    // A Chat the Space names no Run for keeps the state it was given: a failed
    // Chat stays failed. The Run the page reads there is history, and it only
    // fills that Chat's card. A Space that names no Run at all, an older one,
    // leaves the page to the newest request in the record.
    const run =
      named ??
      (!isGroup(chat) && named === null
        ? historyRun(
            messages,
            chat.status === "failed",
            () => deps.accountId() ?? undefined,
            () => deps.chat.activeGroup !== null,
          )
        : !isGroup(chat)
          ? newestRequestRun(
              messages,
              () => deps.accountId() ?? undefined,
              () => deps.chat.activeGroup !== null,
            )
          : null);
    if (!run || !isCurrentChat(chat, generation)) return true;
    // Only a Run the Space named may write the Chat's state back.
    const holds = named !== null;
    // The page expects the Run it is about to read, so an answer about a Run
    // the Space no longer names is dropped: a Run the page only reads for its
    // history still fills its card, and a late answer about a Run the page
    // moved on from does not.
    expectRun(run);
    const sent = followVersion;
    const read = readRun(`${generation}:${sent}:${run}`, run, "restore");
    if (!read) return false;
    const { promise, planRead, previewRevision } = read;
    let supersede!: () => void;
    const changed = new Promise<"superseded">((resolve) => {
      supersede = () => resolve("superseded");
    });
    const listener = () => supersede();
    runChangeListeners.add(listener);
    try {
      const answer = await Promise.race([
        promise.then((view) => ({ kind: "view" as const, view })),
        changed.then(() => ({ kind: "superseded" as const })),
      ]);
      if (answer.kind === "superseded") return false;
      const view = answer.view;
      if (!isCurrentChat(chat, generation)) return false;
      // The page moved on to another Run while the answer was on its way.
      if (followVersion !== sent) return false;
      if (expectedRun !== run) return false;
      if (followed && followed.run !== run) return false;
      // A terminal Run the page still held for this Chat (for example a
      // history read while `active_run` is already null) is recycled here so
      // it cannot keep the Chat looking busy.
      if (!isUnfinished(view.status) && !holds) {
        const active = deps.chat.runs[chat.id]?.active;
        if (active && run in active) {
          const outcome = outcomeOf(view.status, view.error, viewErrorCode(view));
          if (isFollowing(run)) {
            finishFollowing(run, outcome);
          } else {
            settledRuns.add(run);
            endRun(chat.id, run, outcome);
            forgetRunAttention(deps.setChatState, run);
            deps.forgetPlan(run);
          }
        }
      }
      if (view.quiet) {
        quietRuns.add(run);
        if (expectedRun === run) expectRun(null);
        deps.forgetPlan(run);
        return true;
      }
      if (holds) applyRunView(view, planRead, previewRevision);
      else
        restoreActivity(
          view,
          view.status === "failed" ? (view.error ?? null) : null,
          planRead,
          previewRevision,
        );
      // A Run that answered is over: the Chat reads the record again for the
      // reply and the Files it produced.
      if (!isUnfinished(view.status)) await refreshActive(chat, generation);
      return true;
    } catch {
      // A Run that is already gone leaves the recorded Messages in place.
      return true;
    } finally {
      runChangeListeners.delete(listener);
    }
  }

  async function reconcileRun(chat: Conversation, messages: Message[], generation: number) {
    if (!isCurrentChat(chat, generation)) return;
    // The followed Run owns the Conversation. A Chat that follows none takes
    // the Run the Space names for it; a Group only reads the viewer's own Runs.
    const named = isGroup(chat)
      ? ownGroupRun(
          deps.chat,
          chat,
          messages,
          () => deps.accountId() ?? undefined,
          deps.isBackgroundRun,
        )
      : chat.active_run;
    const run =
      followed?.run ??
      (isGroup(chat)
        ? named
        : named === null
          ? null
          : (named ??
            newestRequestRun(
              messages,
              () => deps.accountId() ?? undefined,
              () => deps.chat.activeGroup !== null,
            )));
    if (!run || settledRuns.has(run)) return;
    // The page expects the Run it is about to read.
    expectRun(run);
    const sent = followVersion;
    const read = readRun(`${generation}:${sent}:${run}`, run, "reconcile");
    if (!read) return;
    const { promise, planRead, previewRevision } = read;
    try {
      const view = await promise;
      if (!isCurrentChat(chat, generation)) return;
      // The page moved on to another Run while the answer was on its way.
      if (followVersion !== sent) return;
      if (expectedRun !== run) return;
      if (followed && followed.run !== run) return;
      applyRunView(view, planRead, previewRevision);
    } catch {
      // A late answer for a Chat the reader left must not touch the new one.
      if (!isCurrentChat(chat, generation)) return;
      if (isFollowing(run)) clearFollowed();
    }
  }

  async function refreshActive(chat: Conversation, generation: number, scope?: RefreshScope) {
    if (!isCurrentChat(chat, generation)) return;
    const wants = (part: keyof RefreshScope) => scope === undefined || scope[part] === true;
    const messageSeq = wants("messages") ? ++refreshSeq.messages : 0;
    const approvalSeq = wants("approvals") ? ++refreshSeq.approvals : 0;
    const fileSeq = wants("files") ? ++refreshSeq.files : 0;
    const vaultSeq = wants("vault") ? ++refreshSeq.vault : 0;
    const runSeq = wants("run") ? ++refreshSeq.run : 0;
    try {
      const [raw, cards, listed, requests] = await Promise.all([
        wants("messages")
          ? isGroup(chat)
            ? deps.commands.command("conversation_read", {
                conversation: chat.id,
                roots_only: true,
                limit: 50,
              })
            : deps.commands.command("chat_read", { chat: chat.id, limit: 50 })
          : null,
        wants("approvals") ? deps.commands.command("approval_list", { chat: chat.id }) : null,
        wants("files") ? deps.commands.command("file_list", { chat: chat.id }) : null,
        wants("vault") ? deps.readChatVault(chat.id) : null,
      ]);
      if (!isCurrentChat(chat, generation)) return;
      const freshRaw = raw !== null && messageSeq === refreshSeq.messages ? raw : null;
      const freshCards = cards !== null && approvalSeq === refreshSeq.approvals ? cards : null;
      const freshListed = listed !== null && fileSeq === refreshSeq.files ? listed : null;
      const freshRequests = requests !== null && vaultSeq === refreshSeq.vault ? requests : null;
      if (freshRequests) {
        adoptChatCredentials(deps.setChatState, freshRequests.requests);
        deps.applyRequestEvents();
      }
      let shown: Message[] | null = null;
      let hasMore = false;
      let messagePatch: Partial<ChatState> = {};
      if (freshRaw !== null) {
        const page = unpackMessagePage(freshRaw);
        const messages = page.messages;
        hasMore = page.has_more;
        const olderCursor = page.older_cursor ?? null;
        shown = deps.retention.withCards(chat.id, messages);
        if (isGroup(chat)) deps.noteThreads(shown);
        const merged = mergeRefreshedMessages(deps.chat.messages, shown, hasMore);
        messagePatch = {
          messages: merged,
          ...(merged.length === shown.length ? { hasEarlierMessages: hasMore, olderCursor } : {}),
        };
      }
      let approvalPatch: Partial<ChatState> = {};
      if (freshCards !== null) {
        approvalPatch = {
          approvals: !isGroup(chat)
            ? mergeApprovals(
                freshCards.filter((card): card is Approval => !isAudienceApproval(card)),
                deps.chat.approvals,
              )
            : [],
        };
      }
      // A refresh that answers with the same record must not remount its rows:
      // the rows keep their identity, and an open app's frame keeps its state.
      if (freshRaw !== null || freshCards !== null) {
        deps.updateChat({ ...messagePatch, ...approvalPatch });
      }
      if (freshCards !== null) {
        rememberApprovalSeqs(
          deps.setChatState,
          freshCards.filter((card): card is Approval => !isAudienceApproval(card)),
        );
        if (isGroup(chat)) {
          deps.setChatState((draft) => {
            draft.groupApprovals[chat.id] = mergeGroupApprovals(
              freshCards,
              draft.groupApprovals[chat.id] ?? [],
            );
          });
        }
      }
      if (freshListed !== null) mergeFiles(deps.setChatState, freshListed);
      // A `skill_save` Card never names a Chat's preview, exactly as the
      // record's cold read skips it: the refresh names the last Message before
      // it, and a Chat that holds only such Cards has no preview.
      if (shown !== null) {
        const last = previewableMessage(shown);
        if (last) {
          // A Group refresh reads `roots_only: true`, so never let an older root
          // message overwrite a newer Thread-reply preview already on the roster.
          const existing = deps.chat.previews[chat.id];
          const staleGroupRoot =
            isGroup(chat) &&
            existing &&
            "at" in existing &&
            existing.at !== undefined &&
            compareTimestamps(existing.at, last.at) > 0;
          if (!staleGroupRoot) setPreview(deps.setChatState, chat.id, previewOf(last));
        } else if (shown.length > 0 && !isGroup(chat) && !hasMore) {
          // The whole Chat is `skill_save` Cards, which the record never
          // previews: drop any preview an earlier state left on the roster. A
          // page with older history cannot prove that, and a Group's roots-only
          // page leaves the preview to a Thread reply the record may name.
          setPreview(deps.setChatState, chat.id, null);
        }
      }
      if (runSeq !== 0 && runSeq === refreshSeq.run) {
        await reconcileRun(chat, shown ?? deps.chat.messages, generation);
      }
    } catch (reason) {
      const stillLatest =
        (messageSeq !== 0 && messageSeq === refreshSeq.messages) ||
        (approvalSeq !== 0 && approvalSeq === refreshSeq.approvals) ||
        (fileSeq !== 0 && fileSeq === refreshSeq.files) ||
        (vaultSeq !== 0 && vaultSeq === refreshSeq.vault) ||
        (runSeq !== 0 && runSeq === refreshSeq.run);
      if (isCurrentChat(chat, generation) && stillLatest) {
        deps.updateShell({ error: reason });
      }
    }
  }

  function isCurrentChat(chat: Conversation, generation: number): boolean {
    return generation === deps.epochs.run() && deps.activeId() === chat.id;
  }

  function settleRacedWait(run: string) {
    if (deps.isSubagentRun(run)) return;
    if (deps.chat.waits[run] === undefined) return;
    setWait(deps.setChatState, run, null);
    const owner = deps.registry.chatOf(run) ?? null;
    if (owner === null) return;
    if (followed?.run === run && followed.step === "waiting") {
      resumeRun(run);
      return;
    }
    deps.holdChatRun(owner, run, "running");
  }
  return {
    readRun,
    settleCurrentRun,
    isFollowing,
    workingPredecessor,
    keepsRun,
    initialActivity,
    followRun,
    advanceRun,
    resumeRun,
    clearFollowed,
    expectRun,
    followNamed,
    finishFollowing,
    endRun,
    applyRunView,
    restoreActivity,
    settleChat,
    stopTarget,
    stopRun,
    cancelQueuedRun,
    refreshRunPlace,
    restoreRun,
    reconcileRun,
    refreshActive,
    isCurrentChat,
    settleRacedWait,
    followed: () => followed,
    expected: () => expectedRun,
    version: () => followVersion,
    dropFollowed: () => {
      followed = null;
    },
    isSettled: (run: string) => settledRuns.has(run),
    settle: (run: string) => {
      settledRuns.add(run);
    },
    unsettle: (run: string) => {
      settledRuns.delete(run);
    },
    isQuiet: (run: string) => quietRuns.has(run),
    noteQuiet: (run: string) => {
      quietRuns.add(run);
    },
    unquiet: (run: string) => {
      quietRuns.delete(run);
    },
    noteYieldingRun: (run: string) => {
      yieldedRuns.add(run);
    },
    clearYieldingRun: (run: string) => {
      yieldedRuns.delete(run);
    },
    resetSession: () => {
      followed = null;
      expectedRun = null;
      followVersion = 0;
      yieldedRuns.clear();
      runReads.clear();
      runChangeListeners.clear();
    },
    dispose: () => {
      yieldedRuns.clear();
      runReads.clear();
      runChangeListeners.clear();
    },
  };
}

export type RunRuntime = ReturnType<typeof createRunRuntime>;
