// The chat page's read-only projections: Conversation state, the work and
// requests the reader sees, and the controls that state enables. The runtime
// owns the writes; this module owns how those reads become one answer.

import type { Accessor } from "solid-js";
import { createMemo } from "solid-js";
import {
  type Account,
  type AttentionEntry,
  type BoardView,
  type Chat,
  type ChatStatus,
  type Conversation,
  type Group,
  isGroup,
  type Message,
  type NotificationScope,
  type PlanEntry,
  type PlanProgress,
  type RunActivity,
  type RunView,
  type RunWait,
  type SummonAttentionItem,
  type TaskRequestAttentionItem,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { approvalConversation, isAudienceApproval, isWaitingApproval } from "@/shared/lib/chat";
import {
  type AttentionMuteFact,
  type AttentionMuteLookup,
  type AttentionMuteScope,
  type AttentionMuteState,
  attentionEntryBotId,
  attentionEntryConversationId,
  attentionMemberIdentities,
  attentionScopeMuteFact,
  attentionScopeMuteState,
  type GroupWaiting,
  reconcileLocalHandled,
  resolveAttentionScope,
  summonKindLabel,
  groupWaitingForMe as waitingForGroup,
  waitingKindActionLabel,
} from "@/shared/lib/domain";
import { actionDetail, isBuiltInTool, toolDisplayName } from "@/shared/lib/tools";
import { attentionId } from "./attention";
import { isRequestAnswered } from "./credentials";
import { planProgress, type RunStep } from "./runs";
import type { ChatState } from "./store";

// The merged projection of the Runs the page heard about in one Chat, when it
// has heard of any. A Run that waits for an approval outranks one that works,
// and a Run that works outranks the latest one that ended. A Subagent Run is
// never part of the Chat's own state machine, and a projection that ever hears
// of one leaves it out through the caller's predicate.
export function projectRuns(
  state: Pick<ChatState, "runs">,
  chatId: string,
  isSubagentRun?: (run: string) => boolean,
): ChatStatus | null {
  const runs = state.runs[chatId];
  if (!runs) return null;
  const active = Object.entries(runs.active).filter(([run]) => !isSubagentRun?.(run));
  if (active.some(([, step]) => step === "waiting")) return "waiting";
  if (active.length > 0) return "working";
  if (runs.last === "failed") return "failed";
  if (runs.last === "stopped" || runs.last === "succeeded") return "idle";
  return null;
}

// What a Chat is doing: the merged projection of its Runs, else the Space's
// snapshot, else idle.
export function statusOf(
  state: Pick<ChatState, "runs">,
  chat: Chat | Group,
  isSubagentRun?: (run: string) => boolean,
): ChatStatus {
  if (isGroup(chat)) return chat.status ?? "idle";
  return projectRuns(state, chat.id, isSubagentRun) ?? chat.status ?? "idle";
}

// The newest User request in a Chat. A Bot reply names its Run too, so only a
// User Message may start following a Run.
export function newestRequestRun(
  messages: Message[],
  accountId: Accessor<string | undefined>,
  grouped: Accessor<boolean>,
): string | null {
  const requests = [...messages]
    .reverse()
    .filter(
      (message) =>
        message.author.kind === "user" && (message.author.id === accountId() || !grouped()),
    );
  return (
    requests.find((message) => message.run)?.run ??
    requests.find((message) => (message.runs?.length ?? 0) > 0)?.runs?.[0] ??
    null
  );
}

// The Run a Chat's record points at when the Space names none. A Chat that
// failed shows the Run that failed: the last reply in the record carries its
// run, and a reply is the end of a Run — the one the User turned down, not
// the newest request that happens to sit above it. A Chat whose record holds
// no reply yet falls back to the request it shows no answer for, which is the
// one a Chat that follows no Run failed on. A Chat whose every request was
// answered has only the newest one to show.
export function historyRun(
  messages: Message[],
  failed: boolean,
  accountId: Accessor<string | undefined>,
  grouped: Accessor<boolean>,
): string | null {
  if (failed) {
    const ended = [...messages]
      .reverse()
      .find((message) => message.author.kind === "bot" && message.run);
    if (ended?.run) return ended.run;
  }
  const answered = new Set(
    messages
      .filter((message) => message.author.kind === "bot" && message.run)
      .map((message) => message.run),
  );
  for (const message of messages) {
    if (message.author.kind === "bot") for (const run of message.runs ?? []) answered.add(run);
  }
  const lastBotIndex = (() => {
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      if (messages[index]?.author.kind === "bot") return index;
    }
    return -1;
  })();
  // Only look for an unanswered User request *after* the last Bot reply: an
  // earlier cancelled or yielded Run whose work was followed by later replies
  // (such as a queued Hosted Computer Run that yielded to foreground chat and
  // later resumed) must not resurrect a trailing "Stopped" row on reload.
  const waiting = [...messages.slice(lastBotIndex + 1)]
    .reverse()
    .find(
      (message) =>
        message.author.kind === "user" &&
        (message.author.id === accountId() || !grouped()) &&
        message.run &&
        !answered.has(message.run),
    );
  return waiting?.run ?? newestRequestRun(messages, accountId, grouped);
}

// The Run a Group reader may follow: their own waiting Approval first, then
// the newest active Run started by their own Message. Other members' Run
// diagnostics are never requested.
export function ownGroupRun(
  state: Pick<ChatState, "groupApprovals">,
  group: Group,
  messages: Message[],
  accountId: Accessor<string | undefined>,
  isSubagentRun: (run: string | null | undefined) => boolean = () => false,
): string | null {
  const waiting = (state.groupApprovals[group.id] ?? []).find(
    (card) =>
      !isAudienceApproval(card) &&
      card.acting === accountId() &&
      isWaitingApproval(card) &&
      card.subagent_title == null &&
      !isSubagentRun(card.run),
  );
  if (waiting && !isAudienceApproval(waiting)) return waiting.run;
  const active = new Set(group.active_runs.map((summary) => summary.run));
  for (const message of [...messages].reverse()) {
    if (message.author.kind !== "user" || message.author.id !== accountId()) continue;
    const run = message.runs?.find((candidate) => active.has(candidate)) ?? message.run;
    if (run && active.has(run)) return run;
  }
  return null;
}

export function isUnfinished(status: RunView["status"]): status is RunStep {
  return status === "queued" || status === "running" || status === "waiting";
}

export interface FollowedRun {
  run: string;
  step: RunStep;
}

// The Run the Chat's Stop control ends.
//
// The followed Run is the target while it works or waits; a queued follow
// targets the main-lane predecessor ahead of it. When the main Run already
// ended or failed, a live Waiting main Run the Chat still holds is a stop
// target in its own right. Background work is stopped by the work row, which
// stops this reader's own snapshot of it; a Group header never picks one
// arbitrary background item from the whole Group.
export function stopTargetRun(input: {
  chatId: string | null;
  activeChat: Chat | null;
  activeGroup: Group | null;
  runs: ChatState["runs"];
  followed: FollowedRun | null;
  isSubagentRun: (run: string) => boolean;
  workingPredecessor: string | null;
}): string | null {
  const active = input.chatId ? input.runs[input.chatId]?.active : undefined;
  const followed = input.followed;
  if (followed) {
    const step = active?.[followed.run];
    if (step === "running" || step === "waiting") return followed.run;
    if (input.workingPredecessor !== null) return input.workingPredecessor;
    // A queued followed Run with no running predecessor (busy elsewhere) is
    // the Chat's stop target in its own right.
    if (step === "queued") return followed.run;
  }
  if (!input.chatId) return null;
  const grouped = input.activeGroup?.id === input.chatId;
  // A main-lane Working or Waiting Run still holds the Chat when the page
  // follows nothing for it, as after a failed main Run left a sibling behind.
  if (!grouped) {
    let waiting: string | null = null;
    let running: string | null = null;
    let queued: string | null = null;
    for (const [run, step] of Object.entries(active ?? {})) {
      if (input.isSubagentRun(run)) continue;
      if (step === "waiting") {
        waiting = run;
        break;
      }
      if (step === "running" && running === null) running = run;
      if (step === "queued") queued = run;
    }
    if (waiting !== null) return waiting;
    if (running !== null) return running;
    // The newest remaining queued main Run, as the page follows it, is the
    // stop target when no working or waiting Run remains.
    if (queued !== null) return queued;
  }
  return null;
}

// The queued Run a quiet "Cancel queued" control ends, independent of a main
// Stop target that may point at a working predecessor.
export function queuedCancelTarget(input: {
  chatId: string | null;
  runs: ChatState["runs"];
  followed: FollowedRun | null;
}): string | null {
  const followed = input.followed;
  if (!followed || input.chatId === null) return null;
  return input.runs[input.chatId]?.active[followed.run] === "queued" ? followed.run : null;
}

export interface ChatSelectorInputs {
  account: Accessor<Account | null>;
  // Offline or disconnected long enough that live work must not be claimed.
  connectionUncertain?: Accessor<boolean>;
  activeConversation: Accessor<Conversation | null>;
  activeId: Accessor<string | null>;
  activity: Accessor<RunActivity | null>;
  chatState: ChatState;
  followed: Accessor<FollowedRun | null>;
  groupActivities: Accessor<Record<string, RunActivity>>;
  // Whether one Run is a Subagent working behind the Chat.
  isSubagentRun: (run: string) => boolean;
  plans: Accessor<Record<string, PlanEntry[]>>;
  runChatOf: (run: string) => string | undefined;
  // The Bot the runtime last saw for a Run, when no projection names it yet.
  runBotOf: (run: string) => string | null;
  // The Group Thread a Run belongs to, when known.
  runThreadOf?: (run: string) => string | undefined;
  // Whether a Run was started by a Group root Message rather than a Thread reply.
  isRootRun?: (run: string) => boolean;
  // The Run a queued follow works behind, when the Chat still has one.
  workingPredecessor: Accessor<string | null>;
  // The notification mute state for one scope. "unknown" means the session
  // has no confirmed mute table yet; callers keep authoritative counts but
  // omit previews/content they cannot prove unmuted.
  muted?: AttentionMuteLookup;
  // Whether a known mute is a fact of the current generation rather than an
  // old-generation conservative carry. Omitted means every known state is
  // current, which keeps pure selector tests simple.
  muteCurrent?: (scope: NotificationScope) => boolean;
  // Confirmed mute facts with the revision each landed at. When omitted,
  // `muted` is read as the confirmed lookup with no revision information.
  muteFact?: (scope: NotificationScope) => AttentionMuteFact;
  // The confirmed mute state of a scope when the last attention projection
  // was applied. A post-projection mute only corrects the explicit count when
  // this scope was confirmed unmuted then (so the Space counted it).
  muteAtProjection?: (scope: NotificationScope) => AttentionMuteState;
  // The reader's visible Boards, so an older Space's item without raw
  // metadata can confirm a Board container instead of guessing its kind.
  boards?: () => readonly BoardView[];
}

export function createChatSelectors({
  account,
  connectionUncertain,
  activeConversation,
  activeId,
  activity,
  chatState,
  followed,
  groupActivities,
  isSubagentRun,
  plans,
  runChatOf,
  runBotOf,
  runThreadOf,
  isRootRun,
  workingPredecessor,
  muted,
  muteCurrent,
  muteFact,
  muteAtProjection,
  boards,
}: ChatSelectorInputs) {
  const uncertain = connectionUncertain ?? (() => false);
  const factOf = (scope: NotificationScope): AttentionMuteFact => {
    if (muteFact !== undefined) return muteFact(scope);
    const state = muted !== undefined ? muted(scope) : "unmuted";
    if (state === "muted" && muteCurrent !== undefined && !muteCurrent(scope)) {
      return { state: "unknown", revision: null };
    }
    return { state, revision: null };
  };
  // While the page is out of touch, a local Run it cannot confirm must not be
  // presented as live work. The stored projection stays intact so a reconnect
  // reconciles it and restores the true state.
  const effectiveStatus = (status: ChatStatus): ChatStatus =>
    uncertain() && status === "working" ? "idle" : status;

  // What each Chat is doing, for the roster row that names it.
  const chatStates = createMemo<Record<string, ChatStatus>>(() => {
    const states: Record<string, ChatStatus> = {};
    for (const chat of chatState.chats) {
      // The Chat on screen carries the Bot's own word about it, which is newer
      // than the list's, so its mark reads the same as its header.
      const shown = chatState.activeChat?.id === chat.id ? chatState.activeChat : chat;
      states[chat.id] = effectiveStatus(statusOf(chatState, shown, isSubagentRun));
    }
    return states;
  });

  // How far the plan of each Chat's working Run has come, for the list's Working
  // badge. The page keeps plans for every Run it hears about, so a Chat it is not
  // reading still names the done count; a Run with no plan the page knows leaves
  // the mark as it was.
  const chatProgress = createMemo<Record<string, PlanProgress>>(() => {
    const known = plans();
    const progress: Record<string, PlanProgress> = {};
    for (const chat of chatState.chats) {
      const runs = chatState.runs[chat.id];
      if (!runs) continue;
      const working = Object.keys(runs.active).find(
        (run) => runs.active[run] === "running" && !isSubagentRun(run),
      );
      if (working === undefined) continue;
      // The record's own words are newer than the Space's cold answer; a Chat
      // the page never opened takes the progress its list answer carries.
      const plan = known[working];
      if (plan !== undefined) {
        // The record named this Run's plan: a cleared one carries no count,
        // whatever the cold answer said before.
        if (plan.length === 0) continue;
        // The roster badge and the Chat's plan bar read one count rule.
        progress[chat.id] = planProgress(plan);
      } else if (chat.active_run === working && chat.plan) {
        // The saved count names the run the Chat follows, so it stays with that
        // run even when the saved status is older than the live one.
        progress[chat.id] = { done: chat.plan.done, total: chat.plan.total };
      }
    }
    return progress;
  });

  const groupStates = createMemo<Record<string, ChatStatus>>(() => {
    const states: Record<string, ChatStatus> = {};
    for (const group of chatState.groups) {
      const shown = chatState.activeGroup?.id === group.id ? chatState.activeGroup : group;
      states[group.id] = effectiveStatus(statusOf(chatState, shown, isSubagentRun));
    }
    return states;
  });

  const groupProgress = createMemo<Record<string, PlanProgress>>(() => {
    const progress: Record<string, PlanProgress> = {};
    for (const group of chatState.groups) {
      const summary = group.active_runs.find((run) => run.status === "running" && run.plan);
      if (summary?.plan)
        progress[group.id] = { done: summary.plan.done, total: summary.plan.total };
    }
    return progress;
  });

  // The Chat or Group one waiting request landed in. A request whose
  // Conversation list has not answered yet keeps a null Conversation but still
  // counts, because its Bot is behind it.
  const conversationOf = (id: string | undefined): Chat | Group | null =>
    id === undefined
      ? null
      : (chatState.chats.find((known) => known.id === id) ??
        chatState.groups.find((known) => known.id === id) ??
        null);
  const conversationBot = (conversation: Chat | Group | null): string | null =>
    conversation !== null && !isGroup(conversation) ? conversation.bot : null;
  const botNameOf = (bot: string | null): string =>
    bot === null ? "Bot" : (chatState.bots.find((known) => known.id === bot)?.name ?? "Bot");
  // The Bot behind one Run: the Chat it works in names it, and a Group names it
  // in the summary of the Run the Space follows.
  const runBot = (run: string): string | null => {
    const chat = chatState.chats.find((known) => known.id === runChatOf(run));
    if (chat) return chat.bot;
    for (const group of chatState.groups) {
      const summary = group.active_runs.find((known) => known.run === run);
      if (summary) return summary.bot;
    }
    // A Group list read may fail, or its active_runs may arrive after the wait:
    // the runtime remembered the Bot from the attention item.
    return runBotOf(run);
  };

  // Every Question, Approval, credential request, and takeover request that
  // waits for the User in a Chat or a Group, one entry each. Opening its
  // Conversation does not answer it, so a Conversation the User is reading
  // stays listed until its answer is sent; a takeover leaves when it is
  // answered or the claim takes the screen.
  const attentionEntries = createMemo<AttentionEntry[]>(() => {
    const mine = account()?.id;
    const entries: AttentionEntry[] = [];
    const seen = new Set<string>();
    const push = (entry: AttentionEntry) => {
      const id = attentionId(entry);
      if (seen.has(id)) return;
      seen.add(id);
      entries.push(entry);
    };
    for (const question of Object.values(chatState.questions)) {
      if (question.decision || question.expired || question.closed === true) continue;
      // Only the Space's authoritative attention table names a Question:
      // calibration replaces it, and the acting User's own request event adds
      // its id. A Conversation read's placeholder carries no such identity.
      if (!chatState.attention.questions[question.question]) continue;
      if (question.direct === false) continue;
      const conversation = conversationOf(question.chat);
      push({
        kind: "question",
        question,
        conversation,
        conversationId: question.chat,
        bot: question.bot,
        botName: botNameOf(question.bot),
        detail: t("chat.waiting.question"),
        waitingOn: question.waiting_on ?? question.acting,
      });
    }
    for (const approval of Object.values(chatState.pending)) {
      if (!isWaitingApproval(approval) || approval.expired === true) continue;
      if (!chatState.attention.approvals[approval.approval]) continue;
      push({
        kind: "approval",
        approval,
        conversation: conversationOf(approval.chat),
        conversationId: approval.chat,
        bot: approval.bot,
        botName: botNameOf(approval.bot),
        detail: actionDetail(approval.tool, approval.summary, Boolean(approval.server), {
          cwd: approval.cwd || null,
        }),
        waitingOn: approval.acting ?? mine,
      });
    }
    for (const cards of Object.values(chatState.groupApprovals)) {
      for (const card of cards) {
        if (!isWaitingApproval(card) || card.expired === true) continue;
        if (!chatState.attention.approvals[card.approval]) continue;
        // The attention table only lists direct (L1) requests. A bounded
        // projection additionally carries the Space's own direct flag; an
        // older Space without it falls back to the waiting owner.
        if (isAudienceApproval(card)) {
          const direct =
            typeof card.direct === "boolean"
              ? card.direct
              : card.can_answer === true && card.waiting_on === mine;
          if (!direct) continue;
        }
        const conversationId = approvalConversation(card);
        push({
          kind: "approval",
          approval: card,
          conversation: conversationOf(conversationId),
          conversationId,
          bot: card.bot ?? null,
          botName: botNameOf(card.bot ?? null),
          detail: actionDetail(card.tool, card.summary ?? "", Boolean(card.server), {
            cwd: card.cwd || null,
          }),
          waitingOn: isAudienceApproval(card) ? card.waiting_on : (mine ?? card.acting ?? null),
        });
      }
    }
    for (const request of Object.values(chatState.requests)) {
      if (isRequestAnswered(request)) continue;
      if (!chatState.attention.requests[request.request]) continue;
      push({
        kind: "credential",
        request,
        conversation: conversationOf(request.chat),
        conversationId: request.chat,
        bot: request.bot,
        botName: botNameOf(request.bot),
        detail: request.label,
        waitingOn: mine,
      });
    }
    // A takeover request is always the acting User's; a claim turns the wait
    // into a wait for control, which is no request to answer.
    for (const [run, wait] of Object.entries(chatState.waits)) {
      if (wait.reason !== "control_request" || wait.answer === "not_now") continue;
      // The wait alone names why the Run stands aside; only the Space's
      // authoritative attention table says whether this User may answer it.
      if (!chatState.attention.takeovers[run]) continue;
      const conversation = conversationOf(runChatOf(run));
      const bot = runBot(run) ?? conversationBot(conversation);
      push({
        kind: "control_request",
        run,
        wait,
        conversation,
        conversationId: runChatOf(run) ?? conversation?.id ?? null,
        bot,
        botName: botNameOf(bot),
        detail: t("attention.controlRequest.detail"),
        waitingOn: mine,
      });
    }
    return entries.sort((left, right) => attentionId(left).localeCompare(attentionId(right)));
  });

  // The Local Computers the Space's attention_list last named as needing an
  // update or having one available. The roster entry and waiting sheet read
  // the same answer.
  const computerUpdates = () => chatState.computerUpdates;

  // What directly waits for the signed-in User in one Group. Every surface
  // reads this one projection from the L1 attention entries, never from the
  // Group's coarse waiting status or its read-only approval cards.
  const groupWaitingForMe = (group: Group): GroupWaiting | null =>
    waitingForGroup(group.id, attentionEntries());

  // How many Bots wait on the User: one Bot with an approval and a credential
  // request is one Bot waiting, not two requests. An entry the page cannot
  // place in a Conversation still counts once, because a Bot is behind it.
  const waitingBots = createMemo(() => {
    const waiting = new Set<string>();
    for (const entry of attentionEntries()) {
      if (entry.bot !== null) waiting.add(`bot:${entry.bot}`);
      else if (entry.conversationId != null) waiting.add(`conversation:${entry.conversationId}`);
    }
    return waiting.size;
  });

  // The unmuted, undismissed T1 waiting items in display order: every hard
  // wait, soft summon, and blocked/failed Task request once, after the same
  // four-level mute table the push layer uses. The Space already applies
  // visibility and dismissal. Retryable failed Task outcomes stay out.
  const unmutedWaiting = createMemo<{
    trustedCount: number;
    unknownCount: number;
    postProjectionMutedCount: number;
    postProjectionMutedKeys: string[];
    includedKeys: string[];
    excludedKeys: string[];
    uncertainKeys: string[];
    memberKeys: string[];
    trustedMemberKeys: string[];
    entries: AttentionEntry[];
    previewableEntries: AttentionEntry[];
    summons: SummonAttentionItem[];
    previewableSummons: SummonAttentionItem[];
    taskRequests: TaskRequestAttentionItem[];
    previewableTaskRequests: TaskRequestAttentionItem[];
  }>(() => {
    if (factOf({ kind: "space" }).state === "muted") {
      return {
        trustedCount: 0,
        unknownCount: 0,
        postProjectionMutedCount: 0,
        postProjectionMutedKeys: [],
        includedKeys: [],
        excludedKeys: [],
        uncertainKeys: [],
        memberKeys: [],
        trustedMemberKeys: [],
        entries: [],
        previewableEntries: [],
        summons: [],
        previewableSummons: [],
        taskRequests: [],
        previewableTaskRequests: [],
      };
    }
    // The raw attention_list item is the authority for a hard wait's
    // container kind, container id, and Bot. The local lists are only a
    // fallback for an older Space whose items carry no kind; a scope neither
    // source confirms stays out of previews instead of guessing another mute
    // key.
    const rawItems = new Map(chatState.attentionItems.map((item) => [item.id, item]));
    const seen = new Set<string>();
    const entries: AttentionEntry[] = [];
    const previewableEntries: AttentionEntry[] = [];
    const localBoards = () => boards?.() ?? [];
    const scopeLists = {
      groups: chatState.groups,
      chats: chatState.chats,
      boards: localBoards(),
    };
    let trustedCount = 0;
    let unknownCount = 0;
    let postProjectionMutedCount = 0;
    const postProjectionMutedKeys: string[] = [];
    const includedKeys: string[] = [];
    const excludedKeys: string[] = [];
    const uncertainKeys: string[] = [];
    const memberKeys: string[] = [];
    const trustedMemberKeys: string[] = [];
    const projectionRevision = chatState.attentionProjectionRevision ?? 0;
    const tally = (fact: AttentionMuteFact, scope: AttentionMuteScope, memberKey: string): void => {
      const projected: AttentionMuteState =
        muteAtProjection === undefined
          ? fact.state === "muted"
            ? "unknown"
            : "unmuted"
          : attentionScopeMuteState(muteAtProjection, scope);
      if (fact.state === "muted") {
        if (
          fact.revision !== null &&
          fact.revision > projectionRevision &&
          projected === "unmuted"
        ) {
          postProjectionMutedCount += 1;
          postProjectionMutedKeys.push(memberKey);
        } else if (projected === "muted") {
          // The Space's explicit total was computed while this scope was
          // already muted: the raw row still lists the request, but the total
          // already excluded it and a local receipt must not deduct again.
          excludedKeys.push(memberKey);
        } else {
          // The projection predates a confirmed table or its state at
          // projection time is unknown: inclusion is not proven.
          uncertainKeys.push(memberKey);
        }
        return;
      }
      memberKeys.push(memberKey);
      if (fact.state === "unmuted") {
        trustedCount += 1;
        trustedMemberKeys.push(memberKey);
      } else unknownCount += 1;
      if (projected === "muted") excludedKeys.push(memberKey);
      else if (projected === "unmuted" && fact.state !== "unknown") includedKeys.push(memberKey);
      else uncertainKeys.push(memberKey);
    };
    for (const entry of attentionEntries()) {
      const id = attentionId(entry);
      if (seen.has(id)) continue;
      seen.add(id);
      const raw = rawItems.get(id);
      const scope = resolveAttentionScope(
        {
          raw,
          conversationId: attentionEntryConversationId(entry),
          botId: attentionEntryBotId(entry),
        },
        scopeLists,
      );
      const mute = attentionScopeMuteState(muted, scope, muteCurrent);
      tally(attentionScopeMuteFact(factOf, scope), scope, id);
      if (mute === "muted") continue;
      entries.push(entry);
      if (mute === "unmuted") {
        if (scope.conversationKind !== null) previewableEntries.push(entry);
      }
    }
    const summons: SummonAttentionItem[] = [];
    const previewableSummons: SummonAttentionItem[] = [];
    for (const item of chatState.attentionSummons) {
      const id = `summon:${item.summon}`;
      if (seen.has(id)) continue;
      seen.add(id);
      const scope = resolveAttentionScope(
        {
          raw: {
            conversation: item.conversation,
            conversation_kind: item.conversation_kind,
            bot: item.bot,
          },
        },
        scopeLists,
      );
      const mute = attentionScopeMuteState(muted, scope, muteCurrent);
      tally(attentionScopeMuteFact(factOf, scope), scope, id);
      if (mute === "muted") continue;
      summons.push(item);
      if (mute === "unmuted") {
        previewableSummons.push(item);
      }
    }
    const taskRequests: TaskRequestAttentionItem[] = [];
    const previewableTaskRequests: TaskRequestAttentionItem[] = [];
    for (const item of chatState.attentionTaskRequests) {
      const id = `task:${item.task}`;
      if (seen.has(id)) continue;
      seen.add(id);
      const scope = resolveAttentionScope(
        {
          raw: {
            conversation: item.board,
            conversation_kind: item.conversation_kind,
            bot: item.bot ?? null,
          },
        },
        scopeLists,
      );
      const mute = attentionScopeMuteState(muted, scope, muteCurrent);
      tally(attentionScopeMuteFact(factOf, scope), scope, id);
      if (mute === "muted") continue;
      taskRequests.push(item);
      if (mute === "unmuted") {
        previewableTaskRequests.push(item);
      }
    }
    // A raw row whose hydrated entry already left (for example the local
    // answer's event landed before the next attention list) still belongs to
    // this projection's identity set. Classify it with the same mute-at-
    // projection rule so a cross-generation receipt cannot deduct it as if
    // the explicit total were proven to include it.
    for (const raw of chatState.attentionItems) {
      if (seen.has(raw.id)) continue;
      const scope = resolveAttentionScope(
        {
          raw,
          conversationId: raw.conversation,
          botId: raw.bot,
        },
        scopeLists,
      );
      const fact = attentionScopeMuteFact(factOf, scope);
      const projected: AttentionMuteState =
        muteAtProjection === undefined
          ? fact.state === "muted"
            ? "unknown"
            : "unmuted"
          : attentionScopeMuteState(muteAtProjection, scope);
      if (fact.state === "muted") {
        if (
          fact.revision !== null &&
          fact.revision > projectionRevision &&
          projected === "unmuted"
        ) {
          // Already subtracted from the explicit total by the post-projection
          // mute correction; the receipt must not subtract it again.
          postProjectionMutedKeys.push(raw.id);
        } else if (projected === "muted") {
          excludedKeys.push(raw.id);
        } else {
          uncertainKeys.push(raw.id);
        }
      } else if (projected === "muted") {
        excludedKeys.push(raw.id);
      } else if (projected === "unmuted" && fact.state !== "unknown") {
        includedKeys.push(raw.id);
      } else {
        uncertainKeys.push(raw.id);
      }
    }
    return {
      trustedCount,
      unknownCount,
      postProjectionMutedCount,
      postProjectionMutedKeys,
      includedKeys,
      excludedKeys,
      uncertainKeys,
      memberKeys,
      trustedMemberKeys,
      entries,
      previewableEntries,
      summons,
      previewableSummons,
      taskRequests,
      previewableTaskRequests,
    };
  });

  // The request identity of each unmuted member in the current projection.
  // Local successes compare against this so a cross-generation receipt only
  // deducts while the newer total still names the same valid request.
  const unmutedIdentities = createMemo(() => {
    return attentionMemberIdentities({
      entries: attentionEntries(),
      summons: chatState.attentionSummons,
      taskRequests: chatState.attentionTaskRequests,
      attentionItems: chatState.attentionItems,
    });
  });

  // One reconciliation feeds both the effective count and previews: a local
  // success is skipped in previews while the projection still names it, and
  // deducted from the total only when that total provably counted it.
  const localHandledReconciliation = createMemo(() => {
    const items = unmutedWaiting();
    return reconcileLocalHandled(chatState.attentionLocalHandled, {
      generation: chatState.attentionGeneration,
      identities: unmutedIdentities(),
      mutedKeys: new Set(items.postProjectionMutedKeys),
      trustedKeys: new Set(items.trustedMemberKeys),
      excludedKeys: new Set(items.excludedKeys),
      uncertainKeys: new Set(items.uncertainKeys),
    });
  });
  const localHandledWaitingKeys = createMemo(() => localHandledReconciliation().handledKeys);

  // The unmuted, undismissed T1 request item count the window title and Dock
  // badge show: every hard wait, soft summon, and blocked/failed Task request
  // counts once; Computer updates stay out. Retryable failed Task outcomes
  // are intentionally excluded: they appear in the Triage deck's Failed
  // section with Retry, and never light the Roster Inbox, title, or Dock count.
  const waitingRequests = createMemo(() => {
    const spaceCurrent = factOf({ kind: "space" }).state === "muted";
    // The Space's attention_list answer is the authority: it already applies
    // visibility, dismissal, and mutes, and it counts summons and Task
    // requests the page may not have hydrated yet. Older Spaces omit the field
    // and fall back to the local projection above.
    const authoritative = chatState.attentionWaitingRequests;
    const items = unmutedWaiting();
    const handled = localHandledReconciliation();
    if (typeof authoritative === "number") {
      // A current-generation Space mute is the newest fact and still hides a
      // stale explicit count; an old-generation carry cannot deny a fresh
      // authoritative answer.
      if (spaceCurrent) return 0;
      // A confirmed mute that truly postdates this projection removes its
      // local waiting members from the stale explicit total. Facts the Space
      // had already excluded are not subtracted again, and confirmed unmuted
      // local items are always a floor. The same effective count feeds the
      // digest card, the roster inbox, and the triage deck.
      return Math.max(
        0,
        authoritative - items.postProjectionMutedCount - handled.active,
        items.trustedCount - handled.trusted,
      );
    }
    if (spaceCurrent) return 0;
    // Without an explicit authoritative count (an older Space, or a modern
    // zero answer before its field support is known) only locally confirmed
    // unmuted requests are a definite wait. An unconfirmed scope cannot fill
    // the first-opening threshold or be reported as a total.
    return Math.max(0, items.trustedCount - handled.trusted);
  });
  // Whether waitingRequests is a current-generation explicit total from the
  // Space rather than the older Space's local fallback. Consumers that report
  // a suspended remainder use this to prefer the explicit number without
  // discarding the fallback's trusted unknown members.
  const waitingRequestsAuthoritative = createMemo(
    () => typeof chatState.attentionWaitingRequests === "number",
  );
  const digestWaitingMemberKeys = createMemo(() => unmutedWaiting().memberKeys);

  // The digest card uses the same unmuted count and the same filtered items
  // for its threshold, keep-last, signature, previews, and dismissal. Its
  // previews read only the safe field each request kind declares for the
  // reader: never an Approval's command detail, path, or credential value.
  const digestWaiting = waitingRequests;
  const digestWaitingUnknown = createMemo(() => {
    if (typeof chatState.attentionWaitingRequests === "number") return 0;
    return unmutedWaiting().unknownCount;
  });
  const digestWaitingPreviews = createMemo(() => {
    const limit = Math.min(2, digestWaiting());
    if (limit <= 0) return [] as string[];
    const previews: string[] = [];
    const items = unmutedWaiting();
    const localHandled = localHandledWaitingKeys();
    const push = (text: string | null | undefined) => {
      const trimmed = text?.trim() ?? "";
      if (trimmed !== "" && previews.length < limit) previews.push(trimmed);
    };
    for (const entry of items.previewableEntries) {
      if (previews.length >= limit) break;
      if (localHandled.has(attentionId(entry))) continue;
      if (entry.kind === "question") {
        push(entry.question.input.text || entry.detail);
      } else if (entry.kind === "approval") {
        const external = entry.approval.server != null;
        push(
          isBuiltInTool(entry.approval.tool) && !external
            ? toolDisplayName(entry.approval.tool, false)
            : waitingKindActionLabel("approval"),
        );
      } else if (entry.kind === "credential") {
        push(waitingKindActionLabel("credential"));
      } else {
        push(waitingKindActionLabel("control_request"));
      }
    }
    for (const summon of items.previewableSummons) {
      if (previews.length >= limit) break;
      if (localHandled.has(`summon:${summon.summon}`)) continue;
      push(summon.reason || summonKindLabel(summon.kind));
    }
    for (const request of items.previewableTaskRequests) {
      if (previews.length >= limit) break;
      if (localHandled.has(`task:${request.task}`)) continue;
      push(request.title || request.board_name);
    }
    return previews;
  });

  const chatStatus = (): ChatStatus => {
    const current = activeConversation();
    return current ? effectiveStatus(statusOf(chatState, current, isSubagentRun)) : "idle";
  };
  const holdsChat = (status: ChatStatus) => status === "working" || status === "waiting";
  // The Run the Chat on screen waits for its screen in: the one the Space names
  // as the Chat's, and whose wait the record named.
  const waitingRunOf = (): string | null => chatState.activeChat?.active_run ?? null;
  const waitingOf = (): RunWait | null => {
    const run = waitingRunOf();
    return run === null ? null : (chatState.waits[run] ?? null);
  };

  // What the activity card shows: the followed Run's activity while it works, or
  // the activity of the Run a queued follow waits behind. A Run waiting for an
  // approval shows its Card instead of an activity row.
  // The step the followed Run holds, as the projection of its Chat's Runs has
  // it: the record gave it that word, so it is what the page renders from.
  const followedStep = () => {
    const run = followed()?.run;
    if (!run || isSubagentRun(run)) return null;
    const chat = activeId() ?? runChatOf(run);
    return (chat !== undefined ? chatState.runs[chat]?.active[run] : undefined) ?? null;
  };
  const shownActivity = () => {
    const following = followed()?.run;
    // A Subagent Run is shown in the background line, never as the Chat's own
    // work: its steps, actions, and plan belong to no Activity card.
    if (following && isSubagentRun(following)) return null;
    // Read first, so the render follows the Run's activity whichever way the
    // Run it follows is holding.
    const shown = activity();
    if (following === undefined) return chatStatus() === "failed" ? shown : null;
    const step = followedStep();
    if (step === "queued") {
      // The Run the queue waits behind keeps the stream's activity row while
      // it works; one that waits on an approval shows its Card instead.
      const run = workingPredecessor();
      if (!run) return null;
      const id = activeId();
      const held = id ? chatState.runs[id]?.active[run] : undefined;
      return held === "running" ? (groupActivities()[run] ?? null) : null;
    }
    return step === "running" ? shown : null;
  };
  const shownActivities = (): RunActivity[] => {
    const group = chatState.activeGroup;
    if (group) {
      // A request takes the place of its Run's working row, not the other
      // Bots' rows, and a queued Run waits behind active work rather than
      // presenting itself as already thinking. Keep stored activities intact
      // so they appear as soon as the Run starts or resumes.
      const steps = chatState.runs[group.id]?.active;
      const summaryStatus = new Map(
        group.active_runs.map((summary) => [summary.run, summary.status]),
      );
      return Object.values(groupActivities())
        .filter((entry) => {
          const owner = runChatOf(entry.run);
          if (owner !== undefined && owner !== group.id) return false;
          if (entry.failed) return true;
          const step = steps?.[entry.run] ?? summaryStatus.get(entry.run);
          return step !== "waiting" && step !== "queued";
        })
        .map((entry) => {
          const threadId = runThreadOf?.(entry.run);
          const rootRun = isRootRun?.(entry.run) === true;
          if (threadId === undefined && !rootRun) return entry;
          return {
            ...entry,
            ...(threadId !== undefined ? { threadId } : {}),
            ...(rootRun ? { rootRun: true } : {}),
          };
        });
    }
    const shown = shownActivity();
    return shown ? [shown] : [];
  };

  // The Chat on screen works or waits for an approval: a Message sent now
  // queues behind its active Runs.
  const busyChat = () => holdsChat(chatStatus()) || chatState.queue !== null;

  // The Chat follows its current target. An open plan belongs to a specific
  // Run and must never offer Stop for the work that replaces it.
  const canStop = (run?: string) => {
    if (uncertain()) return false;
    const target = stopTargetRun({
      chatId: activeId(),
      activeChat: chatState.activeChat,
      activeGroup: chatState.activeGroup,
      runs: chatState.runs,
      followed: followed(),
      isSubagentRun,
      workingPredecessor: workingPredecessor(),
    });
    return target !== null && (run === undefined || target === run);
  };

  const queuedCancel = () =>
    queuedCancelTarget({
      chatId: activeId(),
      runs: chatState.runs,
      followed: followed(),
    });

  // An empty `<WorkJobline>`: online, a single Chat holds an active Run, but
  // no Activity card and no waiting card explains it. The runtime uses this
  // to run one quiet authoritative check after the shell has sat unexplained.
  const shellWorkJobline = (): boolean => {
    if (uncertain()) return false;
    if (!chatState.conversationLoaded) return false;
    const current = activeConversation();
    if (current === null || isGroup(current)) return false;
    if (chatState.runs[current.id] === undefined) return false;
    if (shownActivities().length > 0) return false;
    if (chatStatus() === "waiting" || waitingOf() !== null) return false;
    if (
      Object.values(chatState.pending).some(
        (card) => card.chat === current.id && isWaitingApproval(card) && card.expired !== true,
      )
    ) {
      return false;
    }
    if (
      Object.values(chatState.questions).some(
        (question) =>
          question.chat === current.id &&
          !question.decision &&
          !question.expired &&
          !question.closed,
      )
    ) {
      return false;
    }
    if (
      Object.values(chatState.credentials).some(
        (card) => !isRequestAnswered(card) && card.expired !== true,
      ) ||
      Object.values(chatState.requests).some(
        (card) => card.chat === current.id && !isRequestAnswered(card) && card.expired !== true,
      )
    ) {
      return false;
    }
    if (attentionEntries().some((entry) => entry.conversationId === current.id)) return false;
    return canStop();
  };

  return {
    attentionEntries,
    computerUpdates,
    busyChat,
    canStop,
    chatProgress,
    chatStates,
    chatStatus,
    connectionUncertain: uncertain,
    followedStep,
    groupProgress,
    groupStates,
    groupWaitingForMe,
    queuedCancelTarget: queuedCancel,
    shellWorkJobline,
    shownActivities,
    shownActivity,
    digestWaiting,
    digestWaitingUnknown,
    digestWaitingMemberKeys,
    digestWaitingPreviews,
    waitingBots,
    waitingRequests,
    waitingRequestsAuthoritative,
    waitingOf,
    waitingRunOf,
  };
}
