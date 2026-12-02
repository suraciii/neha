import { createEffect, createSignal, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { createNotificationMuteToggle } from "../model/notifications";
import ChatHeader from "./chat/ChatHeader";
import ChatOverlays from "./chat/ChatOverlays";
import ChatScreen from "./chat/ChatScreen";
import Composer from "./chat/Composer";
import { createChatIdentity } from "./chat/identity";
import MessageTimeline from "./chat/MessageTimeline";
import type { ChatViewProps } from "./chat/props";
import { createChatStatus } from "./chat/status";
import { createComposer } from "./chat/useComposer";
import { createMessageTimeline } from "./chat/useMessageTimeline";
import type { GroupAction } from "./GroupActionDialog";
import PageViewer from "./PageViewer";
import "./ChatView.css";

export type { ChatViewProps } from "./chat/props";

// The Chat page's assembly root. Record state and drafts belong to ChatPage;
// the controllers below own the stream, composer, and shared status projection
// for one mounted view. This component only wires those capabilities together
// and holds the overlay state that more than one of them opens.
export default function ChatView(props: ChatViewProps) {
  const [membersOpen, setMembersOpen] = createSignal(false);
  const [groupAction, setGroupAction] = createSignal<GroupAction | null>(null);
  const groupNotifications = createNotificationMuteToggle({
    muted: () =>
      props.group !== null &&
      props.group !== undefined &&
      (props.notificationMuted?.({ kind: "group", group: props.group.id }) ?? false),
    busy: () =>
      props.group !== null &&
      props.group !== undefined &&
      (props.notificationBusy?.({ kind: "group", group: props.group.id }) ?? false),
    change: (muted) =>
      props.group !== null && props.group !== undefined && props.onNotificationMute !== undefined
        ? props.onNotificationMute({ kind: "group", group: props.group.id }, muted)
        : Promise.resolve(false),
  });

  // The Page the viewer shows, and the control that opened it so closing the
  // viewer gives the keyboard back. The viewer is an overlay: the Chat stays
  // mounted underneath with its draft and scroll.
  const [openPage, setOpenPage] = createSignal<string | null>(null);
  let pageTrigger: HTMLElement | null = null;

  const identity = createChatIdentity(props);
  const status = createChatStatus(props, identity);
  const timeline = createMessageTimeline(props, status);
  const composer = createComposer(props, identity, timeline.joinFoot);

  // A view the page is retiring takes its overlays with it, so a hidden Chat
  // never keeps a viewer or member sheet over the surface that replaced it.
  createEffect(
    () => props.retiring,
    (leaving) => {
      if (!leaving) return;
      setOpenPage(null);
      setMembersOpen(false);
    },
  );

  // A Page Card opens the Page's current version. The Card itself names only the
  // version its Message showed, and never asks for content.
  function showPage(page: string) {
    pageTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setOpenPage(page);
  }

  function closePage() {
    setOpenPage(null);
    queueMicrotask(() => pageTrigger?.focus());
  }

  return (
    <section
      class="chat"
      aria-label={
        props.group
          ? t("group.aria", { name: status.title() })
          : t("chat.aria", { name: status.title() })
      }
    >
      <ChatHeader
        {...props}
        status={status}
        groupNotifications={groupNotifications}
        onJumpToWait={timeline.jumpToWait}
        onOpenMembers={() => setMembersOpen(true)}
        onGroupAction={setGroupAction}
      />

      <Show when={props.error || groupNotifications.errorText()}>
        <div class="banner banner--error banner--inchat" role="alert">
          <Icon name="alert" size="sm" />
          {props.error ?? groupNotifications.errorText()}
        </div>
      </Show>

      <ChatScreen {...props} />

      <MessageTimeline
        {...props}
        identity={identity}
        status={status}
        timeline={timeline}
        onOpenPage={showPage}
        onReply={composer.replyTo}
      />

      <Composer {...props} identity={identity} status={status} composer={composer} />

      <ChatOverlays
        {...props}
        membersOpen={membersOpen()}
        groupAction={groupAction()}
        onCloseMembers={() => setMembersOpen(false)}
        onCloseGroupAction={() => setGroupAction(null)}
      />

      {/* The Page viewer covers the Chat without unmounting it: closing returns
          to the same scroll, draft, and panels. */}
      <Show when={openPage()}>
        {(page) => (
          <PageViewer
            page={page()}
            commands={props.commands}
            account={props.account}
            users={props.users}
            pageEvents={props.pageEvents}
            onClose={closePage}
          />
        )}
      </Show>
    </section>
  );
}
