//! The Group slice of the fake Space: list/show, grants, Bot subscriptions,
//! grant revocation, and thread summaries.

import type {
  CommandResultMap,
  EventKind,
  Group,
  GroupApproval,
  GroupPrincipal,
  GroupRole,
  Message,
  ThreadSummary,
} from "@/shared/api";
import type { FakeContext } from "./context";

export interface GroupState {
  groups: Group[];
  groupMessages: Message[];
  groupApprovals: GroupApproval[];
  groupCreates: {
    name: string;
    description?: string;
    users?: string[];
    bots?: string[];
    public?: boolean;
  }[];
  // The Group updates the Space was asked for, in order.
  groupUpdates: {
    group: string;
    name?: string | null;
    description?: string | null;
    clear_description?: boolean;
  }[];
  groupMemberAdds: { group: string; member: Group["members"][number]["member"] }[];
  groupMemberRemoves: { group: string; member: Group["members"][number]["member"] }[];
  groupGrants: { group: string; principal: GroupPrincipal; role: GroupRole }[];
  groupSubscriptions: {
    group: string;
    bot: string;
    subscription: "mentions" | "new_threads";
  }[];
  groupGrantRevokes: { group: string; principal: GroupPrincipal }[];
  groupThreads: ThreadSummary[];
  threadReadDelay: null | (() => Promise<void>);
  groupLeaves: string[];
  groupDeletes: string[];
  groupArchives: { group: string; archived: boolean }[];
}

export function groupState(): GroupState {
  return {
    groups: [] as Group[],
    groupMessages: [] as Message[],
    groupApprovals: [] as GroupApproval[],
    groupCreates: [] as {
      name: string;
      description?: string;
      users?: string[];
      bots?: string[];
      public?: boolean;
    }[],
    // The Group updates the Space was asked for, in order.
    groupUpdates: [] as {
      group: string;
      name?: string | null;
      description?: string | null;
      clear_description?: boolean;
    }[],
    groupMemberAdds: [] as { group: string; member: Group["members"][number]["member"] }[],
    groupMemberRemoves: [] as { group: string; member: Group["members"][number]["member"] }[],
    groupGrants: [] as { group: string; principal: GroupPrincipal; role: GroupRole }[],
    groupSubscriptions: [] as {
      group: string;
      bot: string;
      subscription: "mentions" | "new_threads";
    }[],
    groupGrantRevokes: [] as { group: string; principal: GroupPrincipal }[],
    groupThreads: [] as ThreadSummary[],
    threadReadDelay: null as null | (() => Promise<void>),
    groupLeaves: [] as string[],
    groupDeletes: [] as string[],
    groupArchives: [] as { group: string; archived: boolean }[],
  };
}

export function resetGroups(state: GroupState): void {
  Object.assign(state, groupState());
}

type GroupCommandName =
  | "group_list"
  | "group_show"
  | "group_grant_set"
  | "group_bot_subscribe"
  | "group_grant_revoke"
  | "group_threads_list";

export function groupCommand(
  state: GroupState,
  account: { id: string },
  emit: (kind: EventKind, data: Record<string, unknown>) => void,
  refuse: (code: string, message: string) => Error,
  groupRole: (group: Group) => GroupRole | null,
  name: GroupCommandName,
  args: unknown,
): CommandResultMap[GroupCommandName] {
  switch (name) {
    case "group_list":
      return JSON.parse(
        JSON.stringify(
          state.groups
            .filter(
              (group) =>
                group.everyone !== undefined ||
                group.members.some(
                  (member) => member.member.kind === "user" && member.member.id === account.id,
                ),
            )
            .map((group) => {
              const latest = state.groupMessages
                .filter((message) => message.chat === group.id)
                .at(-1);
              return latest
                ? {
                    ...group,
                    last_message_preview: {
                      text: latest.text,
                      file: latest.file !== null,
                      card: latest.card != null,
                      at: latest.at,
                    },
                  }
                : group;
            }),
        ),
      ) satisfies CommandResultMap["group_list"];
    case "group_show": {
      const asked = args as { group: string };
      const known = state.groups.find((group) => group.id === asked.group);
      if (!known) throw refuse("not_found", "no such Group");
      return JSON.parse(JSON.stringify(known)) satisfies CommandResultMap["group_show"];
    }
    case "group_grant_set": {
      const asked = args as { group: string; principal: GroupPrincipal; role: GroupRole };
      const known = state.groups.find((group) => group.id === asked.group);
      if (!known) throw refuse("not_found", "no such Group");
      if (asked.principal.kind === "user" && asked.principal.id === known.owner) {
        throw refuse("invalid_argument", "the Group Owner's role is implicit");
      }
      if (asked.principal.kind === "bot" && asked.role !== "post") {
        throw refuse("invalid_argument", "a Bot holds Post");
      }
      if (asked.principal.kind === "everyone" && asked.role === "manage") {
        throw refuse("invalid_argument", "everyone holds Read or Post");
      }
      state.groupGrants.push(asked);
      if (asked.principal.kind === "everyone") {
        known.everyone = asked.role;
      } else {
        const member = known.members.find(
          (known) =>
            known.member.kind === asked.principal.kind && known.member.id === asked.principal.id,
        );
        if (member) member.role = asked.role;
        else {
          known.members.push({
            member: asked.principal,
            role: asked.role,
            ...(asked.principal.kind === "bot" ? { subscription: "mentions" as const } : {}),
          });
        }
      }
      emit("neha.group.grant_set", { ...asked });
      return {
        ...asked,
        group: known.id,
        user: account.id,
      } satisfies CommandResultMap["group_grant_set"];
    }
    case "group_bot_subscribe": {
      const asked = args as {
        group: string;
        bot: string;
        subscription: "mentions" | "new_threads";
      };
      const known = state.groups.find((group) => group.id === asked.group);
      if (!known) throw refuse("not_found", "no such Group");
      const member = known.members.find(
        (entry) => entry.member.kind === "bot" && entry.member.id === asked.bot,
      );
      if (!member) throw refuse("not_found", "no such Bot");
      state.groupSubscriptions.push(asked);
      member.subscription = asked.subscription;
      return {
        group: known.id,
        bot: asked.bot,
        subscription: asked.subscription,
        user: account.id,
      } satisfies CommandResultMap["group_bot_subscribe"];
    }
    case "group_grant_revoke": {
      const asked = args as { group: string; principal: GroupPrincipal };
      const known = state.groups.find((group) => group.id === asked.group);
      if (!known) throw refuse("not_found", "no such Group");
      state.groupGrantRevokes.push(asked);
      if (asked.principal.kind === "everyone") delete known.everyone;
      else {
        known.members = known.members.filter(
          (member) =>
            member.member.kind !== asked.principal.kind || member.member.id !== asked.principal.id,
        );
      }
      emit("neha.group.grant_revoked", { ...asked });
      return {
        group: known.id,
        principal: asked.principal,
        user: account.id,
      } satisfies CommandResultMap["group_grant_revoke"];
    }
    case "group_threads_list": {
      const asked = args as {
        group: string;
        archived?: "exclude" | "only" | "include";
      };
      const filter = asked.archived ?? "exclude";
      return JSON.parse(
        JSON.stringify(
          state.groupThreads.filter(
            (summary) =>
              summary.thread.chat === asked.group &&
              (filter === "include" ||
                (filter === "only"
                  ? summary.thread.archived_at != null
                  : summary.thread.archived_at == null)),
          ),
        ),
      ) satisfies CommandResultMap["group_threads_list"];
    }
  }
}

// Group creation, updates, membership, leave, and deletion.
export function groupAdminCommand(ctx: FakeContext, name: string, args: unknown): unknown {
  const { space, account, emit, refuseCommand, groupRole } = ctx;
  switch (name) {
    case "group_create": {
      const asked = args as {
        name: string;
        description?: string;
        users?: string[];
        bots?: string[];
        public?: boolean;
      };
      space.groupCreates.push(asked);
      const id = `g${space.groups.length + 1}`;
      const group: Group = {
        id,
        owner: account.id,
        name: asked.name,
        description: asked.description ?? null,
        created: "2026-01-01T00:00:00.000Z",
        members: [
          { member: { kind: "user", id: account.id }, role: "manage" },
          ...(asked.users ?? []).map((user) => ({
            member: { kind: "user" as const, id: user },
            role: "post" as const,
          })),
          ...(asked.bots ?? []).map((bot) => ({
            member: { kind: "bot" as const, id: bot },
            added_by: account.id,
            role: "post" as const,
            subscription: "mentions" as const,
          })),
        ],
        ...(asked.public ? { everyone: "read" as const } : {}),
        status: "idle",
        active_runs: [],
      };
      space.groups = [...space.groups, group];
      emit("neha.group.created", {
        group: id,
        owner: account.id,
        name: asked.name,
        ...(asked.description === undefined ? {} : { description: asked.description }),
      });
      for (const member of group.members.slice(1)) {
        emit("neha.group.member_added", {
          group: id,
          member: member.member,
          added_by: account.id,
        });
      }
      return {
        group: id,
        created: true,
        user: account.id,
        public: false,
      } satisfies CommandResultMap["group_create"];
    }
    case "group_update": {
      // Only a Group manager changes it, exactly as the Space decides.
      const asked = args as {
        group: string;
        name?: string | null;
        description?: string | null;
        clear_description?: boolean;
      };
      const known = space.groups.find((group) => group.id === asked.group);
      if (!known) throw refuseCommand("not_found", "no such Group");
      if (groupRole(known) !== "manage") {
        throw refuseCommand("forbidden", "only a Group manager changes it");
      }
      space.groupUpdates.push(asked);
      const changed: Record<string, unknown> = {};
      if (typeof asked.name === "string") {
        known.name = asked.name.trim();
        changed.name = known.name;
      }
      if (asked.clear_description === true) {
        known.description = null;
        changed.clear_description = true;
      } else if (typeof asked.description === "string") {
        known.description = asked.description.trim();
        changed.description = known.description;
      }
      emit("neha.group.updated", { group: known.id, ...changed });
      return { group: known.id, user: account.id } satisfies CommandResultMap["group_update"];
    }
    case "group_member_add":
    case "group_member_remove": {
      const asked = args as { group: string; member: Group["members"][number]["member"] };
      const known = space.groups.find((group) => group.id === asked.group);
      if (!known) throw refuseCommand("not_found", "no such Group");
      const add = name === "group_member_add";
      if (add) {
        space.groupMemberAdds.push(asked);
        known.members = [
          ...known.members,
          {
            member: asked.member,
            ...(asked.member.kind === "bot" ? { added_by: account.id } : {}),
            role: "post" as const,
            ...(asked.member.kind === "bot" ? { subscription: "mentions" as const } : {}),
          },
        ];
        emit("neha.group.member_added", {
          group: known.id,
          member: asked.member,
          added_by: account.id,
        });
      } else {
        space.groupMemberRemoves.push(asked);
        known.members = known.members.filter(
          (member) =>
            member.member.kind !== asked.member.kind || member.member.id !== asked.member.id,
        );
        emit("neha.group.member_removed", {
          group: known.id,
          member: asked.member,
          removed_by: account.id,
        });
      }
      return {
        group: known.id,
        user: account.id,
      } satisfies CommandResultMap["group_member_remove"];
    }
    case "group_leave": {
      const asked = args as { group: string };
      const known = space.groups.find((group) => group.id === asked.group);
      if (!known) throw refuseCommand("not_found", "no such Group");
      space.groupLeaves.push(known.id);
      known.members = known.members.filter(
        (member) => member.member.kind !== "user" || member.member.id !== account.id,
      );
      emit("neha.group.member_removed", {
        group: known.id,
        member: { kind: "user", id: account.id },
        removed_by: account.id,
      });
      return { group: known.id, user: account.id } satisfies CommandResultMap["group_leave"];
    }
    case "group_archive": {
      const asked = args as { group: string; archived: boolean };
      const known = space.groups.find((group) => group.id === asked.group);
      if (!known) throw refuseCommand("not_found", "no such Group");
      if (groupRole(known) !== "manage") {
        throw refuseCommand("forbidden", "only a Group manager changes its archive state");
      }
      space.groupArchives.push(asked);
      known.archived = asked.archived;
      if (asked.archived) {
        known.status = "idle";
        known.active_runs = [];
        space.tasks = space.tasks.map((task) =>
          task.group === known.id && (task.state === "claimed" || task.state === "blocked")
            ? {
                ...task,
                state: "ready" as const,
                active_run: null,
                claimed_by: null,
                changed_seq: String(space.seq + 1),
              }
            : task,
        );
      }
      emit("neha.group.archived", { group: known.id, archived: asked.archived });
      return {
        group: known.id,
        archived: asked.archived,
      } satisfies CommandResultMap["group_archive"];
    }
    case "group_delete": {
      const asked = args as { group: string };
      const known = space.groups.find((group) => group.id === asked.group);
      if (!known) throw refuseCommand("not_found", "no such Group");
      space.groupDeletes.push(known.id);
      space.groups = space.groups.filter((group) => group.id !== known.id);
      space.groupMessages = space.groupMessages.filter((message) => message.chat !== known.id);
      space.groupApprovals = space.groupApprovals.filter((card) =>
        "conversation" in card ? card.conversation !== known.id : card.chat !== known.id,
      );
      emit("neha.group.deleted", {
        group: known.id,
        deleted_by: account.id,
        members: known.members.flatMap((member) =>
          member.member.kind === "user" ? [member.member.id] : [],
        ),
      });
      return {
        group: known.id,
        deleted: true,
        user: account.id,
      } satisfies CommandResultMap["group_delete"];
    }
  }
  throw new Error(`the fake Space cannot answer ${name}`);
}
