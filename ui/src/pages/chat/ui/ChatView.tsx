import { createEffect, createSignal, onSettled, Show } from "solid-js";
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

type ChatOverlay =
  | { kind: "page"; page: string }
  | { kind: "members" }
  | { kind: "threads" }
  | { kind: "group-action"; action: GroupAction };

function recordedOverlay(conversationId: string): ChatOverlay | null {
  const state = history.state as { chat?: unknown; nehaOverlay?: unknown } | null;
  if (state?.chat !== conversationId) return null;
  const value = state.nehaOverlay;
  if (value === null || typeof value !== "object") return null;
  const candidate = value as Record<string, unknown>;
  if (candidate.kind === "page" && typeof candidate.page === "string" && candidate.page !== "") {
    return { kind: "page", page: candidate.page };
  }
  if (candidate.kind === "members") return { kind: "members" };
  if (candidate.kind === "threads") return { kind: "threads" };
  if (
    candidate.kind === "group-action" &&
    (candidate.action === "leave" || candidate.action === "delete")
  ) {
    return { kind: "group-action", action: candidate.action };
  }
  return null;
}

function sameOverlay(left: ChatOverlay | null, right: ChatOverlay | null): boolean {
  if (left === null || right === null) return left === right;
  if (left.kind !== right.kind) return false;
  if (left.kind === "page" && right.kind === "page") return left.page === right.page;
  if (left.kind === "group-action" && right.kind === "group-action") {
    return left.action === right.action;
  }
  return true;
}

// The Chat page's assembly root. Record state and drafts belong to ChatPage;
// the controllers below own the stream, composer, and shared status projection
// for one mounted view. This component only wires those capabilities together
// and holds the overlay state that more than one of them opens.
export default function ChatView(props: ChatViewProps) {
  const [membersOpen, setMembersOpen] = createSignal(false);
  const [threadsOpen, setThreadsOpen] = createSignal(false);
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
  // A phone overlay is a history step of its own. Android's Back action asks
  // the page to step history, so the sheet or viewer closes before the Chat
  // beneath it. Wide windows keep the same Escape behavior without a step.
  const overlayClosers: (() => void)[] = [];
  let overlayClosing = false;
  let currentOverlay: ChatOverlay | null = null;

  function showOverlay(overlay: ChatOverlay) {
    currentOverlay = overlay;
    if (overlay.kind === "page") {
      overlayClosers.push(closePageLayer);
      setOpenPage(overlay.page);
    } else if (overlay.kind === "members") {
      overlayClosers.push(closeMembersLayer);
      setMembersOpen(true);
    } else if (overlay.kind === "threads") {
      overlayClosers.push(closeThreadsLayer);
      setThreadsOpen(true);
    } else {
      overlayClosers.push(closeGroupActionLayer);
      setGroupAction(overlay.action);
    }
  }

  function openOverlay(overlay: ChatOverlay) {
    if (currentOverlay !== null) return;
    if (props.mobile) {
      history.pushState({ ...(history.state ?? {}), nehaOverlay: overlay }, "");
    }
    showOverlay(overlay);
  }

  const closePageLayer = () => {
    setOpenPage(null);
    queueMicrotask(() => {
      if (pageTrigger?.isConnected) pageTrigger.focus();
    });
  };
  const closeMembersLayer = () => setMembersOpen(false);
  const closeThreadsLayer = () => setThreadsOpen(false);
  const closeGroupActionLayer = () => setGroupAction(null);

  function closeOverlay(close: () => void) {
    if (overlayClosing) return;
    const at = overlayClosers.lastIndexOf(close);
    if (at === -1) {
      close();
      return;
    }
    if (recordedOverlay(props.conversationId) !== null) {
      // popstate owns the close: removing the closer before stepping history
      // would leave the overlay on screen with nothing left to close it.
      overlayClosing = true;
      history.back();
      return;
    }
    overlayClosers.splice(at, 1);
    currentOverlay = null;
    close();
  }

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
      for (const close of overlayClosers.splice(0)) close();
      overlayClosing = false;
      currentOverlay = null;
      if (recordedOverlay(props.conversationId) !== null) {
        history.replaceState({ ...(history.state ?? {}), nehaOverlay: null }, "");
      }
    },
  );

  // A Page Card opens the Page's current version. The Card itself names only the
  // version its Message showed, and never asks for content.
  function showPage(page: string) {
    pageTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    openOverlay({ kind: "page", page });
  }

  function closePage() {
    closeOverlay(closePageLayer);
  }

  function openMembers() {
    openOverlay({ kind: "members" });
  }

  function closeMembers() {
    closeOverlay(closeMembersLayer);
  }

  function openThreads() {
    openOverlay({ kind: "threads" });
  }

  function closeThreads() {
    closeOverlay(closeThreadsLayer);
  }

  // On a phone the members sheet is one history step. Opening Threads from it
  // replaces that step instead of closing and reopening, so Back still returns
  // to the Group stream exactly once.
  function openThreadsFromMembers() {
    if (!membersOpen()) {
      openThreads();
      return;
    }
    setMembersOpen(false);
    const at = overlayClosers.lastIndexOf(closeMembersLayer);
    if (at !== -1) overlayClosers.splice(at, 1);
    currentOverlay = null;
    if (props.mobile && recordedOverlay(props.conversationId) !== null) {
      history.replaceState({ ...(history.state ?? {}), nehaOverlay: { kind: "threads" } }, "");
    }
    overlayClosers.push(closeThreadsLayer);
    showOverlay({ kind: "threads" });
  }

  function openGroupAction(action: GroupAction) {
    openOverlay({ kind: "group-action", action });
  }

  function closeGroupAction() {
    closeOverlay(closeGroupActionLayer);
  }

  onSettled(() => {
    const initial = props.retiring ? null : recordedOverlay(props.conversationId);
    if (initial !== null && currentOverlay === null) showOverlay(initial);
    const onPopState = () => {
      if (props.retiring) return;
      overlayClosing = false;
      const next = recordedOverlay(props.conversationId);
      if (sameOverlay(next, currentOverlay)) return;
      overlayClosers.pop()?.();
      currentOverlay = next;
      if (next !== null) showOverlay(next);
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  });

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
        onOpenMembers={openMembers}
        onGroupAction={openGroupAction}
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
        threadsOpen={threadsOpen()}
        groupAction={groupAction()}
        onOpenThreads={openThreadsFromMembers}
        onCloseMembers={closeMembers}
        onCloseThreads={closeThreads}
        onCloseGroupAction={closeGroupAction}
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
