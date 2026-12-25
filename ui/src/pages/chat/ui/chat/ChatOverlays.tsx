import { createEffect, Loading, lazy, Show } from "solid-js";
import { t } from "@/shared/i18n";
import type { GroupMembersRequest } from "../../model/groupView";
import type { GroupAction } from "../GroupActionDialog";
import type { ChatViewProps } from "./props";

const GroupActionDialog = lazy(() => import("../GroupActionDialog"));
const GroupMembers = lazy(() => import("../GroupMembers"));

type ChatOverlaysProps = Pick<
  ChatViewProps,
  | "account"
  | "users"
  | "bots"
  | "computers"
  | "soloLocal"
  | "group"
  | "commands"
  | "onChangeMember"
  | "onChangeGrant"
  | "onChangeSubscription"
  | "onOpenThreads"
  | "onOpenBotMemory"
  | "onOpenBotModel"
  | "onGroupAction"
> & {
  membersOpen: boolean;
  groupAction: GroupAction | null;
  groupMembersRequest?: GroupMembersRequest | null;
  onOpenMembersRequest?: () => void;
  onClearGroupMembersRequest?: () => void;
  onCloseMembers: () => void;
  onCloseGroupAction: () => void;
};

// The Chat's modal surfaces. They stay mounted over the same stream and
// composer, so closing one returns to the draft, panels, and scroll it covered.
export default function ChatOverlays(props: ChatOverlaysProps) {
  // A navigation target from a Card or startup link asks the Group that is
  // already open to show its Members sheet. The request is consumed once it
  // reaches the matching Group, even when the Group was already active.
  createEffect(
    () => {
      const request = props.groupMembersRequest;
      if (!request || !props.group || props.group.id !== request.group) return null;
      return {
        request: request.request,
        open: props.onOpenMembersRequest,
        clear: props.onClearGroupMembersRequest,
      };
    },
    (pending) => {
      if (pending === null) return;
      // Opening the sheet reads the route viewport; defer it out of the
      // effect callback so those reads stay outside the reactive scope.
      queueMicrotask(() => {
        pending.open?.();
        pending.clear?.();
      });
    },
  );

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
          <Loading fallback={null}>
            <GroupActionDialog
              action={choice().action}
              groupName={choice().group.name}
              onConfirm={() =>
                props.onGroupAction?.(choice().action) ?? Promise.resolve(t("error.generic"))
              }
              onClose={props.onCloseGroupAction}
            />
          </Loading>
        )}
      </Show>

      <Show when={props.group && props.membersOpen ? props.group : null}>
        {(group) => (
          <Loading fallback={null}>
            <GroupMembers
              account={props.account}
              users={props.users}
              bots={props.bots ?? []}
              computers={props.computers ?? []}
              soloLocal={props.soloLocal}
              group={group()}
              onChange={(member, add) =>
                props.onChangeMember?.(member, add) ?? Promise.resolve(null)
              }
              onChangeGrant={(principal, role) =>
                props.onChangeGrant?.(principal, role) ?? Promise.resolve(null)
              }
              onChangeSubscription={(bot, subscription) =>
                props.onChangeSubscription?.(bot, subscription) ?? Promise.resolve(null)
              }
              onOpenThreads={props.onOpenThreads ?? (() => {})}
              onOpenBotMemory={props.onOpenBotMemory}
              onOpenBotModel={props.onOpenBotModel}
              onClose={props.onCloseMembers}
            />
          </Loading>
        )}
      </Show>
    </>
  );
}
