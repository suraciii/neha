import { Show } from "solid-js";
import type { Approval, ApprovalAudienceView, GroupApproval, VaultRequest } from "@/shared/api";
import { t } from "@/shared/i18n";
import { isAudienceApproval } from "@/shared/lib/chat";
import { isSoloOwnerGroup } from "@/shared/lib/domain";
import {
  ApprovalCard,
  type ApprovalThreadSource,
  CredentialCard,
  GroupApprovalCard,
  requestComputerPermissionGuide,
} from "@/widgets/answer-cards";
import { useChatView } from "./context";
import type { ChatIdentity } from "./identity";
import type { ChatStatusView } from "./status";

// One approval or credential Card placed in the stream. Ended Cards keep their
// chronological place; a waiting approval card and the credential dialog stay
// with the stream so their focus and draft survive card placement changes.
export type TimelineCard = GroupApproval | VaultRequest;

function isCredentialRequest(item: TimelineCard): item is VaultRequest {
  return "request" in item;
}

export default function MessageCardSlot(props: {
  item: TimelineCard;
  identity: ChatIdentity;
  status: ChatStatusView;
  ephemeralSubmitted: Record<string, boolean>;
  threadSourceFor?: (approval: GroupApproval) => ApprovalThreadSource | undefined;
  onOpenCredential: (request: VaultRequest, trigger: HTMLButtonElement | undefined) => void;
}) {
  const chat = useChatView();
  const unavailable = () => chat.team.chat()?.bot_usable === false;
  // A private Group whose only human member is the reader shares a Chat's
  // trust: the Bot's owner may make a lasting answer there.
  const soloGroup = () => {
    const group = chat.team.group();
    return group != null && isSoloOwnerGroup(group, chat.workspace.account().id);
  };

  function endedApproval(approval: GroupApproval) {
    const bot = () => props.identity.botOf(approval.bot);
    const draftEditable = () => {
      // Read the hello revision so a reconnect re-evaluates the protocol gate.
      chat.workspace.commands.connectionRevision?.();
      return chat.workspace.commands.supportsOutgoingDraftEdits?.() ?? false;
    };
    return (
      <Show
        when={isAudienceApproval(approval) ? (approval as ApprovalAudienceView) : null}
        fallback={
          <ApprovalCard
            approval={approval as Approval}
            computer={chat.session.computer()}
            computers={chat.session.computers()}
            homeComputer={chat.team.bot()?.computer ?? null}
            botName={bot()?.name ?? props.status.botName()}
            botPicture={bot()?.picture ?? chat.team.bot()?.picture ?? undefined}
            group={!soloGroup() && !!chat.team.group()}
            pending={false}
            readOnly={unavailable()}
            draftEditable={draftEditable()}
            threadSource={props.threadSourceFor?.(approval)}
            onOpenApprovalsSettings={chat.actions.onOpenApprovalsSettings}
            onPermissionGuide={(approval, permission) =>
              requestComputerPermissionGuide(chat.workspace.commands, approval, permission)
            }
            onDecide={chat.session.onDecide}
          />
        }
      >
        {(card) => (
          <GroupApprovalCard
            approval={card()}
            botName={bot()?.name ?? t("group.member")}
            botPicture={bot()?.picture ?? undefined}
            viewer={chat.workspace.account().id}
            waitingName={props.identity.userNameOf(card().waiting_on)}
            draftEditable={draftEditable()}
            threadSource={props.threadSourceFor?.(approval)}
            computer={chat.session.computer()}
            computers={chat.session.computers()}
          />
        )}
      </Show>
    );
  }

  function credentialCard(request: VaultRequest) {
    // A Group request may come from any member Bot, so the Card names
    // the Bot the request belongs to rather than the Chat's own.
    const bot = () => props.identity.botOf(request.bot);
    return (
      <CredentialCard
        request={request}
        botName={bot()?.name ?? props.identity.botNameOf(request.bot)}
        botPicture={bot()?.picture}
        group={!!chat.team.group()}
        entries={chat.session.vaultEntries()}
        pending={chat.session.answering() === request.request}
        readOnly={unavailable() || chat.chrome.retiring() === true}
        submittedEphemeral={props.ephemeralSubmitted[request.request] === true}
        onOpen={(trigger) => props.onOpenCredential(request, trigger)}
        onSave={chat.session.onSaveCredential}
        onGrant={chat.session.onGrantCredential}
        onDecline={chat.session.onDeclineCredential}
      />
    );
  }

  return (
    <Show
      when={isCredentialRequest(props.item)}
      fallback={endedApproval(props.item as GroupApproval)}
    >
      {credentialCard(props.item as VaultRequest)}
    </Show>
  );
}
