import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import type { GroupAction } from "../GroupActionDialog";
import GroupActionDialog from "../GroupActionDialog";
import GroupMembers from "../GroupMembers";
import GroupThreads from "../GroupThreads";
import type { ChatViewProps } from "./props";

type ChatOverlaysProps = Pick<
  ChatViewProps,
  | "account"
  | "users"
  | "bots"
  | "group"
  | "commands"
  | "onChangeMember"
  | "onChangeGrant"
  | "onChangeSubscription"
  | "onSend"
  | "onOpenThreads"
  | "onGroupAction"
> & {
  membersOpen: boolean;
  threadsOpen: boolean;
  groupAction: GroupAction | null;
  onCloseMembers: () => void;
  onCloseThreads: () => void;
  onCloseGroupAction: () => void;
};

// The Chat's modal surfaces. They stay mounted over the same stream and
// composer, so closing one returns to the draft, panels, and scroll it covered.
export default function ChatOverlays(props: ChatOverlaysProps) {
  return (
    <>
      <Show
        when={
          props.group && props.groupAction
            ? { group: props.group, action: props.groupAction }
            : null
        }
      >
        {(choice) => (
          <GroupActionDialog
            action={choice().action}
            groupName={choice().group.name}
            onConfirm={() =>
              props.onGroupAction?.(choice().action) ?? Promise.resolve(t("error.generic"))
            }
            onClose={props.onCloseGroupAction}
          />
        )}
      </Show>

      <Show when={props.group && props.membersOpen ? props.group : null}>
        {(group) => (
          <GroupMembers
            account={props.account}
            users={props.users}
            bots={props.bots ?? []}
            group={group()}
            onChange={(member, add) => props.onChangeMember?.(member, add) ?? Promise.resolve(null)}
            onChangeGrant={(principal, role) =>
              props.onChangeGrant?.(principal, role) ?? Promise.resolve(null)
            }
            onChangeSubscription={(bot, subscription) =>
              props.onChangeSubscription?.(bot, subscription) ?? Promise.resolve(null)
            }
            onOpenThreads={props.onOpenThreads ?? (() => {})}
            onClose={props.onCloseMembers}
          />
        )}
      </Show>

      <Show when={props.group && props.threadsOpen ? props.group : null}>
        {(group) => (
          <GroupThreads
            account={props.account}
            users={props.users}
            bots={props.bots ?? []}
            group={group()}
            commands={props.commands}
            onSend={async (text, thread) => {
              const outcome = await props.onSend(
                text,
                null,
                thread ? { replyTo: thread } : undefined,
              );
              return outcome === "sent" ? null : outcome;
            }}
            onClose={props.onCloseThreads}
          />
        )}
      </Show>
    </>
  );
}
