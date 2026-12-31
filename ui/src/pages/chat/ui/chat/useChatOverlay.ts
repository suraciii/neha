import {
  type Accessor,
  createEffect,
  createSignal,
  onCleanup,
  onSettled,
  type Setter,
  untrack,
} from "solid-js";
import { createMediaQuery } from "@/shared/lib/interaction";
import { type BoundedHistoryBackHandle, stepHistoryBackBounded } from "@/shared/lib/navigation";
import {
  clearPageOpenRequest,
  PAGE_OPEN_REQUEST_TTL_MS,
  pageOpenRequest,
} from "../../model/pageOpen";
import type { GroupAction } from "../GroupActionDialog";
import type { ChatViewProps } from "./props";

type ChatReader = { kind: "page"; page: string; thread?: string };

type ChatOverlay =
  | ChatReader
  | { kind: "members" }
  | { kind: "thread"; thread: string }
  | { kind: "group-action"; action: GroupAction }
  | { kind: "canvas" };

function isReader(overlay: ChatOverlay | null): overlay is ChatReader {
  return overlay?.kind === "page";
}

function recordedOverlay(conversationId: string): ChatOverlay | null {
  const state = history.state as { chat?: unknown; nehaOverlay?: unknown } | null;
  if (state?.chat !== conversationId) return null;
  const value = state.nehaOverlay;
  if (value === null || typeof value !== "object") return null;
  const candidate = value as Record<string, unknown>;
  const scope =
    typeof candidate.thread === "string" && candidate.thread !== ""
      ? { thread: candidate.thread }
      : {};
  if (candidate.kind === "page" && typeof candidate.page === "string" && candidate.page !== "") {
    return { kind: "page", page: candidate.page, ...scope };
  }
  if (candidate.kind === "members") return { kind: "members" };
  if (candidate.kind === "canvas") return { kind: "canvas" };
  if (
    candidate.kind === "thread" &&
    typeof candidate.thread === "string" &&
    candidate.thread !== ""
  ) {
    return { kind: "thread", thread: candidate.thread };
  }
  if (
    candidate.kind === "group-action" &&
    (candidate.action === "leave" ||
      candidate.action === "delete" ||
      candidate.action === "archive")
  ) {
    return { kind: "group-action", action: candidate.action };
  }
  return null;
}

function sameOverlay(left: ChatOverlay | null, right: ChatOverlay | null): boolean {
  if (left === null || right === null) return left === right;
  if (left.kind !== right.kind) return false;
  if (left.kind === "page" && right.kind === "page") {
    return left.page === right.page && left.thread === right.thread;
  }
  if (left.kind === "thread" && right.kind === "thread") return left.thread === right.thread;
  if (left.kind === "group-action" && right.kind === "group-action") {
    return left.action === right.action;
  }
  return true;
}

// The viewport from which a Page opens beside the Chat rather than over it.
// It is the shell's compact boundary: below it the roster takes a wider share
// and the conversation has no room for a second pane.
const PAGE_DOCK_MEDIA = "(min-width: 1080px)";

// The options the Chat view owns for the overlay domain: the sibling signals
// the overlays open and close, and the view callbacks a closing Thread needs.
export interface ChatOverlayOptions {
  membersOpen: Accessor<boolean>;
  setMembersOpen: Setter<boolean>;
  groupAction: Accessor<GroupAction | null>;
  setGroupAction: Setter<GroupAction | null>;
  threadId: Accessor<string | null>;
  setThreadId: Setter<string | null>;
  canvasOpen: Accessor<boolean>;
  setCanvasOpen: Setter<boolean>;
  setOpenedThreadFromBoard: Setter<boolean>;
  setThreadWide: Setter<boolean>;
  setThreadFocusRequest: Setter<number>;
  compactThread: () => boolean;
  loadThreads: (group: string) => Promise<void> | void;
  onCloseThread?: () => void;
  // Returns true when the host restored focus itself (e.g. the Threads or
  // Board directory row), so the overlay does not focus the old trigger too.
  onThreadClosed?: (thread: string) => boolean | undefined;
  onRetiring: () => void;
}

// The Chat's overlay stack: the Page viewer, Members sheet, Thread, Group
// action sheet, and Canvas dialog. Each phone overlay is its own history step
// so Back closes the top surface before the Chat; a wide window keeps the
// Escape behavior without a step. The hook owns the stack and restores a
// recorded overlay when the Conversation arrives.
export function useChatOverlay(ports: ChatViewProps, options: ChatOverlayOptions) {
  const {
    membersOpen,
    setMembersOpen,
    groupAction,
    setGroupAction,
    threadId,
    setThreadId,
    canvasOpen,
    setCanvasOpen,
    setOpenedThreadFromBoard,
    setThreadWide,
    setThreadFocusRequest,
    compactThread,
    loadThreads,
    onCloseThread,
    onThreadClosed,
    onRetiring,
  } = options;
  let threadFocusSerial = 0;

  // The Page the viewer shows, and the control that opened it so closing the
  // viewer gives the keyboard back. On a wide viewport the viewer is a pane
  // beside the Chat, which stays usable; otherwise it is an overlay: the Chat
  // stays mounted underneath with its draft and scroll.
  const [openPage, setOpenPage] = createSignal<string | null>(null);
  let pageTrigger: HTMLElement | null = null;
  let threadTrigger: HTMLElement | null = null;
  // A phone overlay is a history step of its own. Android's Back action asks
  // the page to step history, so the sheet, Thread, or viewer closes before the
  // Chat beneath it. Wide windows keep the same Escape behavior without a step.
  const overlayClosers: (() => void)[] = [];
  const overlayStack: ChatOverlay[] = [];
  let disposed = false;
  let overlayClosing = false;
  let pendingBack: BoundedHistoryBackHandle | null = null;
  let closeWaiters: (() => void)[] = [];
  let currentOverlay: ChatOverlay | null = null;
  let threadRestoreFocus = true;

  function cancelPendingBack() {
    pendingBack?.cancel();
    pendingBack = null;
  }

  function resolveCloseWaiters() {
    if (closeWaiters.length === 0) return;
    for (const resolve of closeWaiters.splice(0)) resolve();
  }

  function waitForOverlayClose(): Promise<void> {
    return new Promise<void>((resolve) => {
      closeWaiters.push(resolve);
    });
  }
  // Whether the open Page stands beside the Chat: the viewport is wide, and
  // the workspace left for this Chat has room for two panes. A Thread or the
  // Canvas dialog already takes that place, so a Page covers it instead.
  const pageDockWide = createMediaQuery(PAGE_DOCK_MEDIA);
  const groupPhone = createMediaQuery("(max-width: 900px)");
  const pageDocked = () =>
    openPage() !== null &&
    pageDockWide() &&
    !compactThread() &&
    threadId() === null &&
    !canvasOpen();

  function showOverlay(overlay: ChatOverlay) {
    currentOverlay = overlay;
    overlayStack.push(overlay);
    if (overlay.kind === "page") {
      overlayClosers.push(closePageLayer);
      setOpenPage(overlay.page);
    } else if (overlay.kind === "members") {
      overlayClosers.push(closeMembersLayer);
      setMembersOpen(true);
    } else if (overlay.kind === "thread") {
      overlayClosers.push(closeThreadLayer);
      setThreadId(overlay.thread);
    } else if (overlay.kind === "canvas") {
      overlayClosers.push(closeCanvasLayer);
      setCanvasOpen(true);
    } else {
      overlayClosers.push(closeGroupActionLayer);
      setGroupAction(overlay.action);
    }
  }

  function openOverlay(overlay: ChatOverlay) {
    // A reader opened from the Thread returns to that same Thread.
    // The Canvas is a modal document over whichever conversation or panel is
    // open, so it is the one layer that may stack on top of the current one.
    if (
      currentOverlay &&
      !(isReader(overlay) && currentOverlay.kind === "thread") &&
      overlay.kind !== "canvas"
    ) {
      // A Page beside the Chat leaves the Chat usable, so a sheet may open
      // over it; a Thread takes the pane's place instead.
      if (!(currentOverlay.kind === "page" && pageDocked())) return;
      if (overlay.kind === "thread") replaceDockedPage();
    }
    if (compactThread()) {
      history.pushState({ ...(history.state ?? {}), nehaOverlay: overlay }, "");
    }
    showOverlay(overlay);
  }

  // The docked Page layer leaves without giving the keyboard back: the Thread
  // that takes its place is about to take the keyboard itself.
  function replaceDockedPage() {
    const at = overlayClosers.lastIndexOf(closePageLayer);
    if (at !== -1) overlayClosers.splice(at, 1);
    overlayStack.splice(overlayStack.length - 1, 1);
    setOpenPage(null);
    currentOverlay = overlayStack.at(-1) ?? null;
  }

  const closePageLayer = () => {
    setOpenPage(null);
    queueMicrotask(() => {
      if (pageTrigger?.isConnected) pageTrigger.focus();
    });
  };
  const closeMembersLayer = () => setMembersOpen(false);
  const closeThreadLayer = () => {
    const closing = threadId();
    const restoreFocus = threadRestoreFocus;
    threadRestoreFocus = true;
    setThreadId(null);
    setOpenedThreadFromBoard(false);
    setThreadWide(false);
    setThreadFocusRequest(0);
    const restored =
      closing !== null &&
      restoreFocus &&
      ports.chrome.retiring() !== true &&
      onThreadClosed?.(closing) === true;
    if (restoreFocus && !restored && ports.chrome.retiring() !== true) {
      queueMicrotask(() => {
        if (threadTrigger?.isConnected) threadTrigger.focus({ preventScroll: true });
      });
    }
  };
  const closeGroupActionLayer = () => setGroupAction(null);
  const closeCanvasLayer = () => setCanvasOpen(false);

  function visibleOverlay(): ChatOverlay | null {
    if (canvasOpen()) return { kind: "canvas" };
    const page = openPage();
    if (page !== null) return { kind: "page", page };
    const thread = threadId();
    if (thread !== null) return { kind: "thread", thread };
    if (membersOpen()) return { kind: "members" };
    const action = groupAction();
    if (action !== null) return { kind: "group-action", action };
    return null;
  }

  // A restored tab at the start of its history can step nowhere: history.back()
  // leaves the overlay entry in place and never fires popstate. Close the layer
  // directly and replace the recorded overlay so the next navigation proceeds.
  function closeLayerFallback(close: () => void) {
    overlayClosing = false;
    const at = overlayClosers.lastIndexOf(close);
    if (at !== -1) {
      overlayClosers.splice(at, 1);
      overlayStack.splice(at, 1);
    }
    close();
    currentOverlay = overlayStack.at(-1) ?? null;
    const conversation = ports.session.conversationId();
    if (recordedOverlay(conversation) !== null) {
      history.replaceState({ ...(history.state ?? {}), nehaOverlay: currentOverlay }, "");
    }
  }

  function closeOverlay(close: () => void): boolean {
    if (disposed || overlayClosing) return false;
    const at = overlayClosers.lastIndexOf(close);
    if (at === -1) {
      close();
      currentOverlay = visibleOverlay();
      return false;
    }
    const recorded = recordedOverlay(ports.session.conversationId());
    if (
      at === overlayStack.length - 1 &&
      recorded !== null &&
      sameOverlay(recorded, currentOverlay)
    ) {
      // popstate owns the close: removing the closer before stepping history
      // would leave the overlay on screen with nothing left to close it.
      overlayClosing = true;
      cancelPendingBack();
      pendingBack = stepHistoryBackBounded(() => {
        pendingBack = null;
        if (disposed || !overlayClosing) return;
        closeLayerFallback(close);
        resolveCloseWaiters();
      });
      return overlayClosing;
    }
    overlayClosers.splice(at, 1);
    overlayStack.splice(at, 1);
    close();
    currentOverlay = overlayStack.at(-1) ?? null;
    return false;
  }

  function showPage(page: string) {
    // Another Page chosen while a Page is open swaps it: one viewer, one
    // layer, and the same way back (docked or over the Chat).
    if (currentOverlay?.kind === "page") {
      const next: ChatReader = {
        kind: "page",
        page,
        ...(currentOverlay.thread ? { thread: currentOverlay.thread } : {}),
      };
      const at = overlayStack.length - 1;
      if (overlayStack[at]?.kind === "page") overlayStack[at] = next;
      else overlayStack.push(next);
      currentOverlay = next;
      setOpenPage(page);
      if (compactThread() && recordedOverlay(ports.session.conversationId())?.kind === "page") {
        history.replaceState({ ...(history.state ?? {}), nehaOverlay: next }, "");
      }
      return;
    }
    pageTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const thread = currentOverlay?.kind === "thread" ? currentOverlay.thread : null;
    openOverlay({ kind: "page", page, ...(thread ? { thread } : {}) });
  }

  function closePage(): void | Promise<void> {
    if (disposed || openPage() === null) return;
    if (overlayClosing) {
      return waitForOverlayClose().then(() => {
        if (disposed) return;
        if (openPage() !== null && overlayClosing) closeLayerFallback(closePageLayer);
        return closePage();
      });
    }
    const stepped = closeOverlay(closePageLayer);
    if (!stepped || !overlayClosing) {
      if (!disposed && openPage() !== null) closeLayerFallback(closePageLayer);
      return;
    }
    return waitForOverlayClose().then(() => {
      if (disposed) return;
      if (openPage() !== null) closeLayerFallback(closePageLayer);
    });
  }

  function openMembers() {
    openOverlay({ kind: "members" });
  }

  function closeMembers() {
    closeOverlay(closeMembersLayer);
  }

  function openThread(thread: string, focus = false, fromBoard = false) {
    if (threadId() === thread) {
      if (fromBoard) setOpenedThreadFromBoard(true);
      if (focus) setThreadFocusRequest(++threadFocusSerial);
      return;
    }
    // A Page beside the Chat gives way to the Thread; any other overlay keeps
    // its place and refuses the Thread.
    if (
      currentOverlay !== null &&
      currentOverlay.kind !== "thread" &&
      !(currentOverlay.kind === "page" && pageDocked())
    ) {
      return;
    }
    setOpenedThreadFromBoard(fromBoard);
    threadRestoreFocus = true;
    threadTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setThreadFocusRequest(focus ? ++threadFocusSerial : 0);
    if (currentOverlay?.kind === "thread") {
      currentOverlay = { kind: "thread", thread };
      const at = overlayStack.length - 1;
      if (at >= 0) overlayStack[at] = { kind: "thread", thread };
      setThreadId(thread);
      if (compactThread() && recordedOverlay(ports.session.conversationId())?.kind === "thread") {
        history.replaceState(
          { ...(history.state ?? {}), nehaOverlay: { kind: "thread", thread } },
          "",
        );
      }
      const group = ports.team.group();
      if (group) void loadThreads(group.id);
      return;
    }
    const group = ports.team.group();
    if (group) void loadThreads(group.id);
    openOverlay({ kind: "thread", thread });
  }

  function closeThread(restoreFocus = true) {
    threadRestoreFocus = restoreFocus;
    onCloseThread?.();
    closeOverlay(closeThreadLayer);
  }

  function openCanvas() {
    if (!ports.team.group() || ports.chrome.retiring() || canvasOpen()) return;
    openOverlay({ kind: "canvas" });
  }

  function closeCanvas() {
    closeOverlay(closeCanvasLayer);
  }

  function openGroupAction(action: GroupAction) {
    openOverlay({ kind: "group-action", action });
  }

  function closeGroupAction() {
    closeOverlay(closeGroupActionLayer);
  }

  function restoreRecordedOverlay(conversationId: string, retiring: boolean) {
    const initial = retiring ? null : recordedOverlay(conversationId);
    if (initial === null || currentOverlay !== null) return;
    if (isReader(initial) && initial.thread) {
      showOverlay({ kind: "thread", thread: initial.thread });
    }
    showOverlay(initial);
  }

  createEffect(
    () =>
      [
        ports.session.conversationId(),
        ports.chrome.retiring() === true,
        ports.session.conversationLoaded(),
      ] as const,
    ([conversationId, retiring]) => restoreRecordedOverlay(conversationId, retiring),
  );

  // The window can become a narrow workspace (or the reverse) while a Thread
  // or reader is open. Give already-open overlays their own Back steps when
  // the workspace becomes compact, in stack order, so Web Back visits each
  // surface before the Chat closes. An earlier overlay may already have its
  // step from the phone; only the missing suffix is pushed.
  createEffect(
    () => compactThread(),
    (compact, previous) => {
      if (previous === undefined || !compact || overlayClosing || overlayStack.length === 0) {
        return;
      }
      const recorded = recordedOverlay(ports.session.conversationId());
      let recordedAt = -1;
      if (recorded) {
        for (let index = overlayStack.length - 1; index >= 0; index -= 1) {
          if (sameOverlay(overlayStack[index] ?? null, recorded)) {
            recordedAt = index;
            break;
          }
        }
      }
      for (const overlay of overlayStack.slice(recordedAt + 1)) {
        history.pushState({ ...(history.state ?? {}), nehaOverlay: overlay }, "");
      }
    },
  );

  onSettled(() => {
    const onPopState = () => {
      if (ports.chrome.retiring()) return;
      cancelPendingBack();
      overlayClosing = false;
      try {
        const next = recordedOverlay(ports.session.conversationId());
        if (sameOverlay(next, currentOverlay)) return;
        const previous = currentOverlay;
        // A Canvas may sit over any conversation view, Thread, or reader. Back
        // closes only the Canvas and leaves the surface beneath it untouched;
        // Forward opens it again without rebuilding that surface.
        if (previous?.kind === "canvas") {
          overlayClosers.pop()?.();
          overlayStack.pop();
          currentOverlay = next;
          const beneath = overlayStack.at(-1) ?? null;
          if (next !== null && (beneath === null || !sameOverlay(beneath, next))) {
            showOverlay(next);
          }
          return;
        }
        if (next?.kind === "canvas") {
          showOverlay(next);
          return;
        }
        // Keep the Thread mounted beneath its reader on Back and Forward.
        if (isReader(next) && previous?.kind === "thread") {
          showOverlay(next);
          return;
        }
        overlayClosers.pop()?.();
        overlayStack.pop();
        currentOverlay = next;
        if (next?.kind === "thread" && isReader(previous)) return;
        if (next !== null) showOverlay(next);
      } finally {
        resolveCloseWaiters();
      }
    };
    window.addEventListener("popstate", onPopState);
    return () => window.removeEventListener("popstate", onPopState);
  });

  onCleanup(() => {
    disposed = true;
    cancelPendingBack();
    overlayClosing = false;
    resolveCloseWaiters();
  });

  // A view the page is retiring takes its overlays with it, so a hidden Chat
  // never keeps a viewer, Thread, or member sheet over the surface that replaced it.
  createEffect(
    () => (ports.chrome.retiring() ? ports.session.conversationId() : null),
    (conversationId) => {
      if (conversationId === null) return;
      cancelPendingBack();
      onRetiring();
      for (const close of overlayClosers.splice(0)) close();
      overlayStack.splice(0);
      overlayClosing = false;
      currentOverlay = null;
      if (recordedOverlay(conversationId) !== null) {
        history.replaceState({ ...(history.state ?? {}), nehaOverlay: null }, "");
      }
      resolveCloseWaiters();
    },
  );

  createEffect(
    () =>
      [
        ports.team.group()?.id,
        ports.chrome.retiring() === true,
        ports.team.threadRequest(),
        pageDocked(),
        // Track blocking overlays so closing the top overlay re-runs this effect
        // until the requested Thread can open.
        openPage(),
        threadId(),
        membersOpen(),
        groupAction(),
        canvasOpen(),
      ] as const,
    ([groupId, retiring, request, dockedPage]) => {
      if (retiring || !request || request.group !== groupId) return;
      if (
        currentOverlay !== null &&
        currentOverlay.kind !== "thread" &&
        !(currentOverlay.kind === "page" && dockedPage)
      ) {
        const closer = overlayClosers.at(-1);
        if (closer !== undefined) {
          untrack(() => closeOverlay(closer));
          return;
        }
      }
      ports.team.onClearThreadRequest?.();
      untrack(() => openThread(request.thread));
    },
  );

  createEffect(
    () =>
      [
        ports.session.conversationId(),
        ports.chrome.retiring() === true,
        pageOpenRequest(),
        // The overlays decide what gives way; each is a signal, so a sheet
        // that closes re-offers the request.
        openPage(),
        threadId(),
        membersOpen(),
        groupAction(),
        canvasOpen(),
      ] as const,
    ([conversationId, retiring, asked]) => {
      if (asked === null || asked.conversation !== conversationId || retiring) return;
      if (Date.now() - asked.at > PAGE_OPEN_REQUEST_TTL_MS) {
        clearPageOpenRequest();
        return;
      }
      // A Page already open gives way to the asked one.
      if (currentOverlay?.kind === "page") {
        clearPageOpenRequest();
        untrack(() => showPage(asked.page));
        return;
      }
      // A sheet over the Chat closes first, the way its own Back would close
      // it; a Thread stays beneath the viewer.
      if (currentOverlay !== null && currentOverlay.kind !== "thread") {
        const closer = overlayClosers.at(-1);
        if (closer !== undefined) closeOverlay(closer);
        return;
      }
      clearPageOpenRequest();
      untrack(() => showPage(asked.page));
    },
  );

  return {
    closeCanvas,
    closeGroupAction,
    closeMembers,
    closePage,
    closeThread,
    groupPhone,
    openCanvas,
    openGroupAction,
    openMembers,
    openPage,
    openThread,
    pageDockWide,
    pageDocked,
    recordedOverlay,
    restoreRecordedOverlay,
    showPage,
  };
}
