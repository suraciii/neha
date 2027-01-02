// The whole-page calibration read: every Chat, its Runs and waits, the Group
// list, and the one authoritative attention answer. A read that started before
// the session moved on is dropped; only what the page held before the read can
// be retired by it.
import type { StoreSetter } from "solid-js";
import type {
  Approval,
  AttentionListResult,
  Chat,
  Commands,
  Conversation,
  Group,
  GroupApproval,
  QuestionView,
  VaultList,
  VaultRequest,
} from "@/shared/api";
import { isGroup } from "@/shared/api";
import {
  approvalConversation,
  isAudienceApproval,
  isWaitingApproval,
  mergeGroupApprovals,
} from "@/shared/lib/chat";
import { isRequestAnswered } from "./credentials";
import { mergeQuestions } from "./questions";
import type { RuntimeEpochs } from "./runtimeEpochs";
import type { ActiveRunSnapshot, AttentionIdentities, ChatState } from "./store";
import {
  markUnread,
  reconcileChatRuns,
  rememberApprovalSeqs,
  seedRun,
  setWait,
  snapshotActiveRuns,
} from "./store";

export interface CalibrationDeps {
  commands: Commands;
  epochs: RuntimeEpochs;
  chat: ChatState;
  setChatState: StoreSetter<ChatState>;
  updateChat(patch: Partial<ChatState>): void;
  isBoardConversation(id: string): boolean;
  readsConversation(id: string): boolean;
  publishChatList(chats: Chat[]): Chat | undefined;
  evictMissingGroups?: (readableGroupIds: readonly string[]) => void;
  restoreActiveBot(chat: Chat): Promise<void>;
  seedGroups(groups: Group[]): void;
  seedChat(chat: string): void;
  pendingUnknownUnread(): Iterable<string>;
  clearPendingUnknownUnread(): void;
  isSettled(run: string): boolean;
  noteRun(run: string, chat: string, bot?: string | null): void;
  setThread?: (run: string, thread: string) => void;
  isSubagentRun(run: string | null | undefined): boolean;
  controlRequestRevision(): number;
  controlRequestRevisionOf(run: string): number;
  vaultRevisionOf(id: string): number;
  vaultAnswered(id: string): boolean;
  readVault(): Promise<VaultList | null>;
  // Captures the confirmed notification-mute facts and fact watermark when
  // the attention read is sent, and installs that snapshot when its answer
  // lands (returning the revision newer mutes must pass). A live mute fact
  // crossing the read makes the count unprovable: commit returns null and the
  // caller drops the stale count and asks for a fresh calibration.
  captureAttentionProjection(): import("./notifications").AttentionProjectionToken;
  commitAttentionProjection(
    token: import("./notifications").AttentionProjectionToken,
  ): number | null;
  requeueAttention(): void;
  attentionUnsupported(): boolean;
  markAttentionUnsupported(): void;
  applyApprovalEvents(): void;
  applyRequestEvents(): void;
  adoptVault(list: VaultList): void;
  pruneCalibrationRequests(waiting: string[], sent?: Map<string, number>): void;
  noteVaultRequest(request: VaultRequest): void;
  activeConversation(): Conversation | null;
  refreshActive(chat: Conversation, generation: number): Promise<void>;
  followNamed(run: string | null | undefined): void;
  clearFollowed(): void;
  followedRun?: () => string | null;
  clearGroupActivities?: (runs: Iterable<string>) => void;
}

// Whether a command failed because the Space predates it. An older Space
// cannot name the command in its frame enum, so it rejects the frame before
// dispatch; the page then falls back to the reads that Space does have.
function isUnsupportedAttention(reason: unknown): boolean {
  if (!(reason instanceof Error)) return false;
  const code =
    "code" in reason && typeof (reason as { code?: unknown }).code === "string"
      ? (reason as { code: string }).code
      : "";
  return (
    code === "protocol" ||
    code === "not_found" ||
    code === "invalid_argument" ||
    code === "unsupported" ||
    /not valid json|unknown command|not supported|unsupported/i.test(reason.message)
  );
}

export function createCalibrationRuntime(deps: CalibrationDeps) {
  function reconcileRunsFromLists(
    chats: readonly Chat[],
    groups: readonly Group[],
    groupsRead: boolean,
    knownBeforeRead: ActiveRunSnapshot = {},
  ): void {
    // A resumed snapshot can carry a Group Message before the Group list.
    // Now that the kind is known, an unread mark deferred for an unread
    // Conversation can be applied; a Chat keeps the private-Chat rule.
    if (groupsRead) {
      for (const id of deps.pendingUnknownUnread()) {
        if (groups.some((group) => group.id === id) && !deps.readsConversation(id)) {
          markUnread(deps.setChatState, id);
        }
      }
      deps.clearPendingUnknownUnread();
    }
    const retired = new Set<string>();
    const retire = (runs: string[]) => {
      for (const run of runs) retired.add(run);
    };
    // The Space's word about each Chat becomes part of the page's own
    // projection of Runs, so a Run the page never saw an event for still
    // counts: its Chat waits while it waits, and its end lands on the Chat it
    // belongs to. A Run the page already heard end is not put back to work:
    // an answer about the record as it was does not unmake the User's news.
    // Every Chat, including idle and failed ones, also retires the Runs the
    // page held before this read that the Space no longer names.
    for (const chat of chats) {
      const run = chat.active_run;
      const active = run && !deps.isSettled(run) ? [run] : [];
      retire(
        reconcileChatRuns(
          deps.setChatState,
          chat.id,
          active,
          knownBeforeRead[chat.id],
          chat.status,
          { preserveSiblings: true },
        ),
      );
      if (!run || deps.isSettled(run)) continue;
      deps.noteRun(run, chat.id, chat.bot);
      // The Space's answer about a screen wait is the authority for a Chat
      // the page has not read: it names the Run and why it waits, and a Run
      // it no longer says waits keeps none.
      setWait(deps.setChatState, run, chat.waiting ?? null);
      if (chat.status !== "working" && chat.status !== "waiting") continue;
      seedRun(deps.setChatState, chat.id, run, chat.status === "waiting" ? "waiting" : "running");
      deps.seedChat(chat.id);
    }
    // A Group snapshot names every Run it follows, including Runs whose
    // diagnostics belong to another member. They contribute to the Group's
    // aggregate state without becoming readable or stoppable here. The Group's
    // active_runs list is authoritative for the Group's own projection too.
    for (const group of groups) {
      const activeRuns = group.active_runs.filter((summary) => !deps.isSettled(summary.run));
      retire(
        reconcileChatRuns(
          deps.setChatState,
          group.id,
          activeRuns.map((summary) => summary.run),
          knownBeforeRead[group.id],
          group.status,
        ),
      );
      for (const summary of activeRuns) {
        deps.noteRun(summary.run, group.id, summary.bot);
        if (summary.thread_id) deps.setThread?.(summary.run, summary.thread_id);
        seedRun(
          deps.setChatState,
          group.id,
          summary.run,
          summary.status === "waiting"
            ? "waiting"
            : summary.status === "queued"
              ? "queued"
              : "running",
        );
        deps.seedChat(group.id);
      }
    }
    // A Conversation the lists no longer name keeps no stale active Runs. A
    // standalone Board is not in these lists and keeps its live projection.
    if (groupsRead) {
      const listed = new Set<string>([
        ...chats.map((chat) => chat.id),
        ...groups.map((group) => group.id),
      ]);
      for (const id of Object.keys(knownBeforeRead)) {
        if (listed.has(id) || deps.isBoardConversation(id)) continue;
        retire(reconcileChatRuns(deps.setChatState, id, [], knownBeforeRead[id], "idle"));
      }
    }
    if (retired.size > 0) {
      deps.clearGroupActivities?.(retired);
      const followed = deps.followedRun?.() ?? null;
      if (followed !== null && retired.has(followed)) deps.clearFollowed();
    }
  }

  async function calibrate(options?: { skipListsAndActive?: boolean }) {
    const skipListsAndActive = options?.skipListsAndActive === true;
    const session = deps.epochs.session();
    // The page's own active Runs before the list read: only these may be
    // retired by the answer, so a Run started while the read was in flight
    // survives the older snapshot.
    const knownActiveRunsBeforeRead = snapshotActiveRuns(deps.chat.runs);
    try {
      let chats: Chat[];
      let groups: Group[] = [];
      let groupsRead = false;
      if (skipListsAndActive) {
        chats = [...deps.chat.chats];
        groups = [...deps.chat.groups];
        groupsRead = groups.length > 0;
      } else {
        try {
          chats = await deps.commands.command("chat_list");
        } catch {
          // A read that failed leaves the replayed events as the answer.
          return;
        }
        if (session !== deps.epochs.session()) return;
        const refreshed = deps.publishChatList(chats);
        if (
          refreshed !== undefined &&
          refreshed.bot_usable !== false &&
          deps.chat.conversationLoaded &&
          deps.chat.activeBot === null
        ) {
          await deps.restoreActiveBot(refreshed);
          if (session !== deps.epochs.session()) return;
        }
        try {
          groups = await deps.commands.command("group_list");
          if (session !== deps.epochs.session()) return;
          deps.evictMissingGroups?.(groups.map((group) => group.id));
          deps.seedGroups(groups);
          deps.updateChat({
            groups: [...groups].sort((left, right) => left.id.localeCompare(right.id)),
          });
          groupsRead = true;
        } catch {
          // A failed Group read leaves the live membership events as the answer.
          // Its emptiness is not the Space saying the User left every Group.
        }
        // A reset closes the socket and rejects its waiters; issuing the next
        // read here would reconnect the signed-out page before the stale-write
        // check below could stop it.
        if (session !== deps.epochs.session()) return;
        reconcileRunsFromLists(chats, groups, groupsRead, knownActiveRunsBeforeRead);
      }
      // The read cannot answer for a request that landed while it was in
      // flight. Only what the page held before the read is retired by it; an
      // item a live event added meanwhile stays until a later read settles it.
      const knownQuestions = new Set(Object.keys(deps.chat.questions));
      const knownTakeovers = new Set(
        Object.entries(deps.chat.waits)
          .filter(([, wait]) => wait.reason === "control_request" && wait.answer !== "not_now")
          .map(([run]) => run),
      );
      // The identities the page held before this read. A write-back only
      // retires these; an id a concurrent read added while the answer was in
      // flight stays until a later authoritative answer names or retires it.
      const knownAttention = {
        questions: new Set(Object.keys(deps.chat.attention.questions)),
        approvals: new Set(Object.keys(deps.chat.attention.approvals)),
        requests: new Set(Object.keys(deps.chat.attention.requests)),
        takeovers: new Set(Object.keys(deps.chat.attention.takeovers)),
      };
      // The global revision at the moment this read began. Comparing against it
      // catches a confirmation or withdrawal of any Run during the read,
      // including one that was already withdrawn before the read and therefore
      // kept an old per-Run value.
      const startTakeoverRevision = deps.controlRequestRevision();
      const controlRequestChanged = (run: string) =>
        deps.controlRequestRevisionOf(run) > startTakeoverRevision;
      // A Vault refresh may land while the attention answer is on its way; the
      // revision snapshot must predate the await so that refresh's new request
      // is not pruned by a read that never saw it.
      const sentRequestRevisions = new Map(
        Object.keys(deps.chat.requests).map((id) => [id, deps.vaultRevisionOf(id)]),
      );
      if (deps.attentionUnsupported()) {
        await calibrateLegacy(groups, session, skipListsAndActive);
        return;
      }
      let attention: AttentionListResult;
      // Bind the projection to the session, mute generation, and fact
      // watermark when the read leaves. A mute fact that lands while it is in
      // flight cannot prove whether the Space already excluded the scope.
      const projectionToken = deps.captureAttentionProjection();
      try {
        // One read names every request that waits for this User in every Chat
        // and Group, so calibration hydrates one authoritative list instead of
        // joining per-Conversation reads that miss the ones never opened.
        attention = await deps.commands.command("attention_list", undefined, undefined, undefined, {
          certainOnFrameError: true,
        });
      } catch (reason) {
        if (session !== deps.epochs.session()) return;
        if (isUnsupportedAttention(reason)) {
          deps.markAttentionUnsupported();
          await calibrateLegacy(groups, session, skipListsAndActive);
          return;
        }
        // A transient failure keeps the Runs hydrated above and the page's
        // event state; only an answer from the Space may retire them.
        if (!skipListsAndActive && deps.activeConversation())
          await deps.refreshActive(deps.activeConversation()!, deps.epochs.run());
        return;
      }
      if (session !== deps.epochs.session()) return;
      const projectionRevision = deps.commitAttentionProjection(projectionToken);
      if (projectionRevision === null) {
        // A newer mute fact (or generation) crossed this read. Drop the stale
        // count and re-read instead of letting it overwrite the newer effective
        // number or double-subtract a scope the Space may already exclude.
        deps.requeueAttention();
        return;
      }
      const items = attention.items;
      // The one authoritative list hydrates every projection the attention
      // entries, the waiting-Bot count, and the title read. Each item also
      // places its Run, so a request in a Conversation the page never opened
      // still shows its roster row waiting.
      const fullCards: Approval[] = [];
      const listedQuestions: QuestionView[] = [];
      const listedRequests: VaultRequest[] = [];
      const groupCards = new Map<string, GroupApproval[]>();
      const boardCardIds = new Set<string>();
      for (const item of items) {
        if (item.approval) {
          if ("chat" in item.approval) fullCards.push(item.approval);
          if (item.conversation_kind === "group" || item.conversation_kind === "board") {
            const cards = groupCards.get(item.conversation) ?? [];
            cards.push(item.approval);
            groupCards.set(item.conversation, cards);
            if (item.conversation_kind === "board") boardCardIds.add(item.conversation);
          }
        }
        if (item.question) listedQuestions.push(item.question);
        if (item.request) listedRequests.push(item.request);
        if (item.wait) {
          if (deps.isSettled(item.run)) continue;
          // A Run confirmed or withdrawn while this answer was in flight keeps
          // that newer projection; an older answer may not revive its wait.
          if (controlRequestChanged(item.run)) continue;
          deps.noteRun(item.run, item.conversation, item.bot);
          if (!deps.isSubagentRun(item.run)) {
            seedRun(deps.setChatState, item.conversation, item.run, "waiting");
            deps.seedChat(item.conversation);
          }
          setWait(deps.setChatState, item.run, item.wait);
          continue;
        }
        if (deps.isSettled(item.run)) continue;
        deps.noteRun(item.run, item.conversation, item.bot);
        // A Subagent's wait belongs to its background line, not to the Chat's
        // own state: the snapshot's background list already registered it.
        if (deps.isSubagentRun(item.run)) continue;
        seedRun(deps.setChatState, item.conversation, item.run, "waiting");
        deps.seedChat(item.conversation);
      }
      rememberApprovalSeqs(deps.setChatState, fullCards);
      // The Space's answer is the authority: an Approval it no longer lists is
      // answered, wherever the page last heard about it. A Group keeps the
      // cards this page watched answer; the read only replaces the waiting
      // ones. The listed Questions mark their answerability for the browser's
      // own entry filter, and a Question no longer listed stops counting.
      const listedQuestionIds = new Set(listedQuestions.map((question) => question.question));
      const listedApprovalIds = new Set(
        items.flatMap((item) => (item.approval ? [item.approval.approval] : [])),
      );
      const listedTakeoverRuns = new Set(items.flatMap((item) => (item.wait ? [item.run] : [])));
      // The one answer replaces the whole identity table. An event that landed
      // while the reads ran is replayed over this answer by the record feed,
      // and its handler adds the identity the Space just sent.
      const listedAttention: AttentionIdentities = {
        questions: Object.fromEntries(listedQuestions.map((known) => [known.question, known.chat])),
        approvals: Object.fromEntries(
          items.flatMap((item) =>
            item.approval ? [[item.approval.approval, item.conversation] as const] : [],
          ),
        ),
        requests: Object.fromEntries(
          listedRequests.map((request) => [request.request, request.chat]),
        ),
        takeovers: Object.fromEntries(
          items.flatMap((item) => (item.wait ? [[item.run, item.conversation] as const] : [])),
        ),
      };
      const groupIds = new Set(groups.map((group) => group.id));
      // The Groups the answer names or the page already holds, so a failed
      // Group read cannot empty the Cards and an item can rebuild one whose
      // Card the page never saw.
      const groupKeys = new Set([
        ...groupIds,
        ...Object.keys(deps.chat.groupApprovals),
        ...groupCards.keys(),
      ]);
      deps.setChatState((draft) => {
        // Only the ids this page held before the read may be retired by it. An
        // id a concurrent path added while the answer was in flight (a Vault
        // refresh or a screen-wait read) survives; a later answer names it.
        for (const kind of ["questions", "approvals", "requests", "takeovers"] as const) {
          for (const id of knownAttention[kind]) {
            if (kind === "takeovers" && controlRequestChanged(id)) continue;
            if (!(id in listedAttention[kind])) delete draft.attention[kind][id];
          }
          for (const [id, conversation] of Object.entries(listedAttention[kind])) {
            if (kind === "takeovers" && controlRequestChanged(id)) continue;
            draft.attention[kind][id] = conversation;
          }
        }
        // The Space's answer names the recent unread Board Task outcomes; an
        // older Space omits the field and the page treats it as none.
        draft.recentOutcomes = attention.recent_outcomes ?? [];
        // Soft summons and blocked/failed Task requests join the authoritative
        // T1 request count; older Spaces omit both lists.
        draft.attentionSummons = attention.summons ?? [];
        draft.attentionTaskRequests = attention.task_requests ?? [];
        draft.attentionItems = items;
        const hasWaitingCount = typeof attention.waiting_requests === "number";
        // A modern Space omits empty summons/task_requests and a zero
        // waiting_requests; an older Space omits all three unconditionally.
        // Any observed modern field records that capability so a later omitted
        // zero means zero. Before that history exists, a missing count stays
        // null: selectors treat the local projection as provisional and count
        // only confirmed unmuted items, never unconfirmed candidates.
        const supportsWaitingCount =
          hasWaitingCount ||
          attention.summons !== undefined ||
          attention.task_requests !== undefined ||
          draft.attentionWaitingRequestsSupported;
        draft.attentionWaitingRequestsSupported = supportsWaitingCount;
        draft.attentionWaitingRequests = hasWaitingCount
          ? attention.waiting_requests!
          : supportsWaitingCount
            ? 0
            : null;
        draft.attentionProjectionRevision = projectionRevision;
        const previousGeneration = draft.attentionGeneration;
        const nextGeneration = previousGeneration + 1;
        // Reconcile local successes by the new list's original members: a
        // request still named by the new projection is still contained in its
        // explicit total and stays deducted; one the new projection dropped
        // lets the explicit total take over without a second deduction.
        const memberKeys = new Set<string>([
          ...items.map((item) => item.id),
          ...(attention.summons ?? []).map((summon) => `summon:${summon.summon}`),
          ...(attention.task_requests ?? []).map((request) => `task:${request.task}`),
        ]);
        const nextHandled: Record<string, number> = {};
        for (const [key, generation] of Object.entries(draft.attentionLocalHandled ?? {})) {
          if (generation === previousGeneration && memberKeys.has(key)) {
            nextHandled[key] = nextGeneration;
          }
        }
        draft.attentionGeneration = nextGeneration;
        draft.attentionLocalHandled = nextHandled;
        // The Local Computers the Space says need attention, if any. An older
        // Space omits the field and the page treats it as none.
        draft.computerUpdates = attention.computer_updates ?? [];
        draft.attentionLoaded = true;
        // Every pending Approval, not only the ones in the new Group list: a
        // Group the page left while offline is gone from the list, and its old
        // Card must not keep counting.
        for (const id of Object.keys(draft.pending)) {
          if (!listedApprovalIds.has(id)) delete draft.pending[id];
        }
        for (const approval of fullCards) draft.pending[approval.approval] = approval;
        for (const id of groupKeys) {
          const held = draft.groupApprovals[id] ?? [];
          // `attention_list` names only L1 requests; a waiting L2/L3 audience
          // card the Group's own read delivered must survive this merge.
          const keptAudience = held.filter(
            (card) =>
              isWaitingApproval(card) &&
              card.expired !== true &&
              isAudienceApproval(card) &&
              card.direct !== true,
          );
          const merged = mergeGroupApprovals(
            [...(groupCards.get(id) ?? []), ...keptAudience],
            held,
          );
          const remaining = merged.filter((card) => {
            if (!isWaitingApproval(card)) return true;
            if (listedApprovalIds.has(card.approval)) return true;
            // `attention_list` names only L1 requests. L2/L3 audience
            // cards come from the Group's own `approval_list` refresh and
            // must survive an attention read that does not list them.
            return isAudienceApproval(card) && card.direct !== true;
          });
          // A Group the Space's new list no longer names, or one with no card
          // left, keeps no projection at all. A failed Group read names no
          // Group, so it leaves every Card where the attention answer put it.
          if (
            (groupsRead &&
              !groupIds.has(id) &&
              !boardCardIds.has(id) &&
              !deps.isBoardConversation(id)) ||
            remaining.length === 0
          ) {
            delete draft.groupApprovals[id];
          } else {
            draft.groupApprovals[id] = remaining;
          }
        }
        for (const [id, question] of Object.entries(draft.questions)) {
          if (listedQuestionIds.has(id)) continue;
          // A Question the record answered, closed, expired, or made
          // unanswerable leaves the page's projection; one that landed while
          // the read was in flight keeps its place.
          if (
            knownQuestions.has(id) &&
            !question.decision &&
            !question.expired &&
            question.closed !== true &&
            // A non-direct (L2/L3) Question is not in the L1 attention list;
            // its lifecycle follows the Group's question_list and events.
            question.direct !== false
          ) {
            delete draft.questions[id];
          }
        }
        draft.questions = mergeQuestions(listedQuestions, draft.questions);
        // The Space's word about a screen wait is the authority: a takeover it
        // no longer lists (answered, withdrawn, or no longer answerable) stops
        // counting.
        for (const [run, wait] of Object.entries(draft.waits)) {
          if (wait.reason !== "control_request" || wait.answer === "not_now") continue;
          if (controlRequestChanged(run)) continue;
          if (knownTakeovers.has(run) && !listedTakeoverRuns.has(run)) delete draft.waits[run];
        }
      });
      deps.applyApprovalEvents();
      // Credential requests hydrate the same attention list: the Space names
      // only the acting User's requests, even in a Group, so the map keeps the
      // strict visibility the record gives them.
      const waitingRequests = listedRequests.filter(
        (request) => !isRequestAnswered(request) && !deps.vaultAnswered(request.request),
      );
      for (const request of waitingRequests) deps.noteVaultRequest(request);
      deps.setChatState((draft) => {
        for (const request of waitingRequests) draft.requests[request.request] = { ...request };
      });
      // The Space's answer is the authority: a request it no longer lists is
      // answered. What landed while the read ran is replayed over it, so an ask
      // the page already showed stays shown.
      deps.pruneCalibrationRequests(
        waitingRequests.map((request) => request.request),
        sentRequestRevisions,
      );
      deps.applyRequestEvents();
      if (skipListsAndActive) return;
      // The Chat on screen takes the Space's word about itself over the copy it
      // holds: the header, the badge and the composer read the same projection,
      // and the page follows the Run the Space names for it — the one that
      // works, not the one that queued behind it. The write is staged while the
      // answer is read back, so the answer itself is what answers.
      const current = deps.activeConversation();
      const answered = current
        ? isGroup(current)
          ? { ...current, ...groups.find((group) => group.id === current.id) }
          : { ...current, ...chats.find((chat) => chat.id === current.id) }
        : null;
      if (answered) {
        // The Space's word is the authority: when it names a Run other than the
        // one the page follows, the page follows the one it names — the Run the
        // User let work while the page was away, not the one it last heard
        // about.
        if (!isGroup(answered)) deps.followNamed(answered.active_run);
        if (session !== deps.epochs.session()) return;
        if (isGroup(answered)) deps.updateChat({ activeGroup: answered });
        else deps.updateChat({ activeChat: answered });
        await deps.refreshActive(answered, deps.epochs.run());
      }
    } catch {
      // A failed read leaves the replayed events as the answer.
    }
  }

  async function calibrateLegacy(
    groups: Group[],
    session: number,
    skipRefreshActive = false,
  ): Promise<void> {
    // Each read commits on its own. A failed read leaves that class's old
    // projections and identities alone; only an answer, including an empty
    // one, is authoritative.
    let approvals: GroupApproval[] | null = null;
    try {
      approvals = await deps.commands.command("approval_list", {});
    } catch {
      // The read failed: the events and the last answer remain the page's word.
    }
    if (session !== deps.epochs.session()) return;
    const fullCards =
      approvals?.filter((card): card is Approval => !isAudienceApproval(card)) ?? [];
    const groupCards = new Map<string, GroupApproval[]>();
    for (const card of approvals ?? []) {
      if (!isAudienceApproval(card)) continue;
      const conversation = approvalConversation(card);
      const cards = groupCards.get(conversation) ?? [];
      cards.push(card);
      groupCards.set(conversation, cards);
    }
    if (approvals !== null) rememberApprovalSeqs(deps.setChatState, fullCards);
    const sentRequestRevisions = new Map(
      Object.keys(deps.chat.requests).map((id) => [id, deps.vaultRevisionOf(id)]),
    );
    const vaultList = await deps.readVault();
    if (session !== deps.epochs.session()) return;
    const waitingRequests =
      vaultList?.requests.filter(
        (request) => !isRequestAnswered(request) && !deps.vaultAnswered(request.request),
      ) ?? [];
    deps.setChatState((draft) => {
      if (approvals !== null) {
        for (const id of Object.keys(draft.pending)) {
          if (!fullCards.some((card) => card.approval === id)) delete draft.pending[id];
        }
        for (const card of fullCards) draft.pending[card.approval] = card;
        for (const groupId of new Set([...groups.map((group) => group.id), ...groupCards.keys()])) {
          draft.groupApprovals[groupId] = mergeGroupApprovals(
            groupCards.get(groupId) ?? [],
            draft.groupApprovals[groupId] ?? [],
          );
        }
        draft.attention.approvals = Object.fromEntries(
          approvals
            .filter(
              (card) =>
                !isAudienceApproval(card) ||
                card.direct === true ||
                (card.direct === undefined && card.can_answer === true),
            )
            .map((card) => [card.approval, approvalConversation(card)]),
        );
      }
      if (vaultList !== null) {
        draft.attention.requests = Object.fromEntries(
          waitingRequests.map((request) => [request.request, request.chat]),
        );
      }
    });
    deps.applyApprovalEvents();
    if (vaultList !== null) {
      deps.adoptVault(vaultList);
      deps.pruneCalibrationRequests(
        waitingRequests.map((request) => request.request),
        sentRequestRevisions,
      );
      deps.applyRequestEvents();
    }
    if (!skipRefreshActive && deps.activeConversation())
      await deps.refreshActive(deps.activeConversation()!, deps.epochs.run());
  }
  return { calibrate, reconcileRunsFromLists };
}
