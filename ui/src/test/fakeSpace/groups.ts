//! The Group slice of the fake Space: list/show, grants, Bot subscriptions,
//! grant revocation, and thread summaries.

import type {
  CommandResultMap,
  EventKind,
  Group,
  GroupPrincipal,
  GroupRole,
  Message,
  ThreadSummary,
} from "@/shared/api";

export interface GroupState {
  groups: Group[];
  groupMessages: Message[];
  groupGrants: { group: string; principal: GroupPrincipal; role: GroupRole }[];
  groupSubscriptions: {
    group: string;
    bot: string;
    subscription: "mentions" | "new_threads";
  }[];
  groupGrantRevokes: { group: string; principal: GroupPrincipal }[];
  groupThreads: ThreadSummary[];
}

export function resetGroups(state: GroupState): void {
  state.groups = [];
  state.groupGrants = [];
  state.groupSubscriptions = [];
  state.groupGrantRevokes = [];
  state.groupThreads = [];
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
      const asked = args as { group: string };
      return JSON.parse(
        JSON.stringify(state.groupThreads.filter((summary) => summary.thread.chat === asked.group)),
      ) satisfies CommandResultMap["group_threads_list"];
    }
  }
}
