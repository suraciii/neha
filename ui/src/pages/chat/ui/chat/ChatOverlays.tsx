import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import type { GroupAction } from "../GroupActionDialog";
import GroupActionDialog from "../GroupActionDialog";
import GroupMembers from "../GroupMembers";
import type { ChatViewProps } from "./props";

type ChatOverlaysProps = Pick<
  ChatViewProps,
  "account" | "users" | "bots" | "group" | "onChangeMember" | "onGroupAction"
> & {
  membersOpen: boolean;
  groupAction: GroupAction | null;
  onCloseMembers: () => void;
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
            group={group()}
            users={props.users}
            bots={props.bots ?? []}
            onChange={(member, add) => props.onChangeMember?.(member, add) ?? Promise.resolve(null)}
            onClose={props.onCloseMembers}
          />
        )}
      </Show>
    </>
  );
}
