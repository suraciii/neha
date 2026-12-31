// One page's Groups: the roster, membership and grant writes, and the Group
// approvals and Questions the Space projects to this User. The Space decides
// who may answer a Group's request; the page only mirrors the Board it reads.
import type { StoreSetter } from "solid-js";
import type {
  CommandArgs,
  Commands,
  Group,
  GroupApproval,
  GroupPrincipal,
  GroupRole,
  OutgoingDraftValues,
  QuestionView,
  RunActivity,
  Usage,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  approvalConversation,
  byGroupApproval,
  isAudienceApproval,
  isWaitingApproval,
  mergeGroupApprovals,
} from "@/shared/lib/chat";
import { messageFor } from "@/shared/lib/errors";
import { createRefreshDebounce } from "./refreshDebounce";
import type { ChatState } from "./store";

export interface GroupDeps {
  commands: Commands;
  chat: ChatState;
  setChatState: StoreSetter<ChatState>;
  updateChat(patch: Partial<ChatState>): void;
  updateShell(patch: { error?: unknown }): void;
  accountId: () => string | null;
  chatOf: (run: string) => string | undefined;
  seedGroups(groups: Group[]): void;
  evictMissingGroups?: (readableGroupIds: readonly string[]) => void;
  backToList(): void;
  retireActiveChat(): void;
  selectGroup(group: Group): Promise<void> | void;
  forgetGroup(group: string): void;
  noteRun: (run: string, chat: string, bot?: string | null) => void;
  setThread?: (run: string, thread: string) => void;
  acceptedUsage: (run: string) => Usage | null;
  setGroupActivities: (
    updater: (current: Record<string, RunActivity>) => Record<string, RunActivity>,
  ) => void;
  applyApprovalEvents(): void;
  readQuestions: (conversation: string) => Promise<QuestionView[] | null>;
  adoptQuestions: (questions: QuestionView[]) => void;
  isGroupConversation: (id: string) => boolean;
  queueAttentionRefresh(): void;
}

export interface GroupRuntime {
  /** Reads the Group roster. A record-driven burst coalesces into one read;
   * a caller that wants the answer now (a write, a first load, a session
   * switch) leaves `coalesce` unset and starts the read at once. */
  refreshGroups(options?: { coalesce?: boolean }): Promise<void>;
  refreshGroupApprovals(group: string): Promise<void>;
  refreshGroupQuestions(group: string): Promise<void>;
  showGroupApproval(card: GroupApproval): void;
  answerGroupApproval(approval: string, allow: boolean, outgoingDraft?: OutgoingDraftValues): void;
  expireGroupApproval(approval: string, conversation: string): void;
  createGroup(
    name: string,
    users: string[],
    bots: string[],
    isPublic: boolean,
    description?: string,
  ): Promise<string | null>;
  updateGroupDetails(groupId: string, name: string, description: string): Promise<string | null>;
  changeGroupGrant(
    group: Group,
    principal: GroupPrincipal,
    role: GroupRole | null,
  ): Promise<string | null>;
  changeGroupSubscription(
    group: Group,
    bot: string,
    subscription: "mentions" | "new_threads",
  ): Promise<string | null>;
  changeGroupMember(
    group: Group,
    member: Group["members"][number]["member"],
    add: boolean,
  ): Promise<string | null>;
  leaveGroup(group: Group): Promise<string | null>;
  deleteGroup(group: Group): Promise<string | null>;
  archiveGroup(group: Group, archived: boolean): Promise<string | null>;
  reconcileGroupAudience(run: string): void;
  /** Drops a pending coalesced read and retires the answers still on their
   * way, so a session switch cannot publish the previous session's Groups. */
  reset(): void;
}

export function createGroupRuntime(deps: GroupDeps): GroupRuntime {
  // Each answer belongs to the read that asked for it: a newer read replaces
  // the state, and an older answer that lands later is dropped.
  let groupsRefreshGeneration = 0;
  // The approval and Question reads use a monotonic epoch that reset() never
  // rewinds, so an answer already on its way when the session ends cannot
  // match a read of the same Group in the next session.
  let approvalRefreshEpoch = 0;
  let questionRefreshEpoch = 0;
  const approvalRefreshes = new Map<string, number>();
  const questionRefreshes = new Map<string, number>();

  async function readGroups(): Promise<void> {
    const generation = ++groupsRefreshGeneration;
    try {
      const groups = await deps.commands.command("group_list");
      if (generation !== groupsRefreshGeneration) return;
      const sorted = [...groups].sort((left, right) => left.id.localeCompare(right.id));
      deps.evictMissingGroups?.(sorted.map((group) => group.id));
      const current = deps.chat.activeGroup;
      const refreshed = current ? sorted.find((group) => group.id === current.id) : undefined;
      deps.seedGroups(sorted);
      deps.setGroupActivities((activities) => {
        const next = { ...activities };
        for (const group of sorted) {
          const active = new Set(group.active_runs.map((summary) => summary.run));
          for (const summary of group.active_runs) {
            deps.noteRun(summary.run, group.id, summary.bot);
            if (summary.thread_id) deps.setThread?.(summary.run, summary.thread_id);
            if (!next[summary.run]) {
              next[summary.run] = {
                run: summary.run,
                bot: summary.bot,
                step: 0,
                actions: [],
                plan: [],
                files: [],
                error: null,
                usage: deps.acceptedUsage(summary.run),
              };
            }
          }
          for (const run of Object.keys(next)) {
            if (deps.chatOf(run) === group.id && !active.has(run)) delete next[run];
          }
        }
        return next;
      });
      deps.updateChat({
        groups: sorted,
        ...(current && refreshed ? { activeGroup: refreshed } : {}),
      });
      if (current && !groups.some((group) => group.id === current.id)) deps.retireActiveChat();
    } catch {
      // A failed membership read leaves the record events the page already saw.
    }
  }

  const coalescedGroups = createRefreshDebounce(readGroups, () => undefined);

  function refreshGroups(options: { coalesce?: boolean } = {}): Promise<void> {
    if (options.coalesce === true) return coalescedGroups.schedule();
    return readGroups();
  }

  async function refreshGroupApprovals(group: string): Promise<void> {
    const generation = ++approvalRefreshEpoch;
    approvalRefreshes.set(group, generation);
    try {
      const approvals = await deps.commands.command("approval_list", { chat: group });
      if (approvalRefreshes.get(group) !== generation) return;
      deps.setChatState((draft) => {
        draft.groupApprovals[group] = mergeGroupApprovals(
          approvals,
          draft.groupApprovals[group] ?? [],
        );
      });
      deps.applyApprovalEvents();
    } catch {
      // A failed Approval read leaves the Cards the record already sent.
    }
  }

  async function refreshGroupQuestions(group: string): Promise<void> {
    const generation = ++questionRefreshEpoch;
    questionRefreshes.set(group, generation);
    const questions = await deps.readQuestions(group);
    if (questionRefreshes.get(group) !== generation) return;
    if (questions) deps.adoptQuestions(questions);
  }

  function showGroupApproval(card: GroupApproval): void {
    const conversation = approvalConversation(card);
    deps.setChatState((draft) => {
      if (!isAudienceApproval(card) && card.seq) {
        draft.approvalSeqs[card.approval] ??= card.seq;
      }
      const shown = draft.groupApprovals[conversation] ?? [];
      if (!shown.some((known) => known.approval === card.approval)) {
        draft.groupApprovals[conversation] = [...shown, card].sort(byGroupApproval);
      }
      const group = draft.groups.find((known) => known.id === conversation);
      if (group && isWaitingApproval(card)) group.status = "waiting";
      if (draft.activeGroup?.id === conversation && isWaitingApproval(card)) {
        draft.activeGroup.status = "waiting";
      }
    });
  }

  function answerGroupApproval(
    approval: string,
    allow: boolean,
    outgoingDraft?: OutgoingDraftValues,
  ): void {
    deps.setChatState((draft) => {
      for (const [conversation, cards] of Object.entries(draft.groupApprovals)) {
        draft.groupApprovals[conversation] = cards.map((card) =>
          card.approval === approval
            ? {
                ...card,
                decided: allow,
                ...(outgoingDraft !== undefined ? { decided_outgoing_draft: outgoingDraft } : {}),
              }
            : card,
        );
      }
    });
  }

  function expireGroupApproval(approval: string, conversation: string): void {
    deps.setChatState((draft) => {
      const cards = draft.groupApprovals[conversation] ?? [];
      if (!deps.isGroupConversation(conversation)) {
        // A Board hides outer Cards once they expire, but an outgoing draft
        // keeps its original text read-only as a record of what was not sent.
        const keepsDraft = (card: GroupApproval) =>
          "outgoing_draft" in card &&
          card.outgoing_draft !== undefined &&
          card.outgoing_draft !== null;
        for (const card of cards) {
          if (card.approval === approval && keepsDraft(card)) card.expired = true;
        }
        const remaining = cards.filter((card) => card.approval !== approval || keepsDraft(card));
        if (remaining.length === 0) delete draft.groupApprovals[conversation];
        else draft.groupApprovals[conversation] = remaining;
        return;
      }
      for (const card of cards) {
        if (card.approval === approval) card.expired = true;
      }
      if (cards.some((card) => isWaitingApproval(card) && card.expired !== true)) return;
      const settle = (group: Group) => {
        if (group.status === "waiting") {
          group.status = group.active_runs.length > 0 ? "working" : "idle";
        }
      };
      const group = draft.groups.find((known) => known.id === conversation);
      if (group) settle(group);
      if (draft.activeGroup?.id === conversation) settle(draft.activeGroup);
    });
  }

  async function createGroup(
    name: string,
    users: string[],
    bots: string[],
    isPublic: boolean,
    description?: string,
  ): Promise<string | null> {
    deps.updateShell({ error: null });
    try {
      const created = await deps.commands.command("group_create", {
        name,
        users,
        bots,
        public: isPublic,
        ...(description === undefined || description.trim() === "" ? {} : { description }),
      });
      const group = await deps.commands.command("group_show", { group: created.group });
      deps.seedGroups([group]);
      deps.updateChat({
        groups: [...deps.chat.groups.filter((known) => known.id !== group.id), group].sort(
          (left, right) => left.id.localeCompare(right.id),
        ),
      });
      await deps.selectGroup(group);
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  // Changes a Group's name or description for its managers, then shows the
  // record's answer so the roster and an open Group carry it at once. A value
  // the Group already holds is not written again.
  async function updateGroupDetails(
    groupId: string,
    name: string,
    description: string,
  ): Promise<string | null> {
    const known =
      deps.chat.groups.find((group) => group.id === groupId) ??
      (deps.chat.activeGroup?.id === groupId ? deps.chat.activeGroup : null);
    if (known === null) return t("error.record");
    const nextName = name.trim();
    const nextDescription = description.trim();
    const heldDescription = known.description ?? "";
    const patch: CommandArgs<"group_update"> = { group: groupId };
    if (nextName !== known.name) patch.name = nextName;
    if (nextDescription === "") {
      if (heldDescription !== "") patch.clear_description = true;
    } else if (nextDescription !== heldDescription) {
      patch.description = nextDescription;
    }
    if (patch.name === undefined && patch.description === undefined && !patch.clear_description) {
      return null;
    }
    deps.updateShell({ error: null });
    try {
      await deps.commands.command("group_update", patch);
      const shown = await deps.commands.command("group_show", { group: groupId });
      deps.seedGroups([shown]);
      deps.updateChat({
        groups: deps.chat.groups.map((group) => (group.id === shown.id ? shown : group)),
        ...(deps.chat.activeGroup?.id === shown.id ? { activeGroup: shown } : {}),
      });
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  async function changeGroupGrant(
    group: Group,
    principal: GroupPrincipal,
    role: GroupRole | null,
  ): Promise<string | null> {
    deps.updateShell({ error: null });
    const losesAllAccess =
      role === null &&
      principal.kind === "user" &&
      principal.id === deps.accountId() &&
      group.everyone === undefined;
    try {
      if (role === null) {
        await deps.commands.command("group_grant_revoke", { group: group.id, principal });
      } else {
        await deps.commands.command("group_grant_set", { group: group.id, principal, role });
      }
      let shown: Group;
      try {
        shown = await deps.commands.command("group_show", { group: group.id });
      } catch (reason) {
        if (losesAllAccess) {
          deps.forgetGroup(group.id);
          if (deps.chat.activeGroup?.id === group.id) deps.retireActiveChat();
          return null;
        }
        throw reason;
      }
      deps.updateChat({
        groups: deps.chat.groups.map((known) => (known.id === shown.id ? shown : known)),
        ...(deps.chat.activeGroup?.id === shown.id ? { activeGroup: shown } : {}),
      });
      deps.seedGroups([shown]);
      if (
        principal.kind === "user" &&
        principal.id === deps.accountId() &&
        !shown.members.some(
          (known) => known.member.kind === "user" && known.member.id === principal.id,
        ) &&
        shown.everyone === undefined
      ) {
        deps.forgetGroup(shown.id);
        if (deps.chat.activeGroup?.id === shown.id) deps.retireActiveChat();
      }
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  async function changeGroupSubscription(
    group: Group,
    bot: string,
    subscription: "mentions" | "new_threads",
  ): Promise<string | null> {
    deps.updateShell({ error: null });
    try {
      await deps.commands.command("group_bot_subscribe", { group: group.id, bot, subscription });
      const shown = await deps.commands.command("group_show", { group: group.id });
      deps.seedGroups([shown]);
      deps.updateChat({
        groups: deps.chat.groups.map((known) => (known.id === shown.id ? shown : known)),
        ...(deps.chat.activeGroup?.id === shown.id ? { activeGroup: shown } : {}),
      });
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  async function changeGroupMember(
    group: Group,
    member: Group["members"][number]["member"],
    add: boolean,
  ): Promise<string | null> {
    deps.updateShell({ error: null });
    try {
      await deps.commands.command(add ? "group_member_add" : "group_member_remove", {
        group: group.id,
        member,
      });
      const shown = await deps.commands.command("group_show", { group: group.id });
      deps.seedGroups([shown]);
      deps.updateChat({
        groups: deps.chat.groups.map((known) => (known.id === shown.id ? shown : known)),
        ...(deps.chat.activeGroup?.id === shown.id ? { activeGroup: shown } : {}),
      });
      if (!add && member.kind === "user" && member.id === deps.accountId()) {
        deps.forgetGroup(shown.id);
        if (deps.chat.activeGroup?.id === shown.id) deps.retireActiveChat();
      }
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  async function leaveGroup(group: Group): Promise<string | null> {
    deps.updateShell({ error: null });
    try {
      await deps.commands.command("group_leave", { group: group.id });
      deps.forgetGroup(group.id);
      if (deps.chat.activeGroup?.id === group.id) deps.retireActiveChat();
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  async function deleteGroup(group: Group): Promise<string | null> {
    deps.updateShell({ error: null });
    try {
      await deps.commands.command("group_delete", { group: group.id });
      deps.forgetGroup(group.id);
      if (deps.chat.activeGroup?.id === group.id) deps.retireActiveChat();
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  async function archiveGroup(group: Group, archived: boolean): Promise<string | null> {
    deps.updateShell({ error: null });
    try {
      await deps.commands.command("group_archive", { group: group.id, archived });
      const shown = await deps.commands.command("group_show", { group: group.id });
      deps.seedGroups([shown]);
      deps.updateChat({
        groups: deps.chat.groups.map((known) => (known.id === shown.id ? shown : known)),
        ...(deps.chat.activeGroup?.id === shown.id ? { activeGroup: shown } : {}),
      });
      return null;
    } catch (reason) {
      return messageFor(reason);
    }
  }

  function reconcileGroupAudience(run: string): void {
    const owner = deps.chatOf(run);
    if (
      owner !== undefined &&
      deps.chat.groups.some((group) => group.id === owner) &&
      (deps.chat.groupApprovals[owner] ?? []).some(isAudienceApproval)
    ) {
      deps.queueAttentionRefresh();
    }
  }

  function reset(): void {
    groupsRefreshGeneration += 1;
    approvalRefreshes.clear();
    questionRefreshes.clear();
    coalescedGroups.reset();
  }

  return {
    refreshGroups,
    refreshGroupApprovals,
    refreshGroupQuestions,
    showGroupApproval,
    answerGroupApproval,
    expireGroupApproval,
    createGroup,
    updateGroupDetails,
    changeGroupGrant,
    changeGroupSubscription,
    changeGroupMember,
    leaveGroup,
    deleteGroup,
    archiveGroup,
    reconcileGroupAudience,
    reset,
  };
}
