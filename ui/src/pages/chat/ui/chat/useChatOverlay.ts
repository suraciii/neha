import {
  type Accessor,
  createEffect,
  createSignal,
  onCleanup,
  onSettled,
  type Setter,
  untrack,
} from "solid-js";
import type { AttentionEntry } from "@/shared/api";
import { createMediaQuery } from "@/shared/lib/interaction";
import {
  type BoundedHistoryBackHandle,
  type ChatOverlay,
  type HistoryNavOrigin,
  readChatOverlay,
  registerHistoryOverlayProvider,
  sameChatOverlay,
  stepHistoryBackBounded,
} from "@/shared/lib/navigation";
import {
  clearPageOpenRequest,
  PAGE_OPEN_REQUEST_TTL_MS,
  pageOpenRequest,
} from "../../model/pageOpen";
import type { GroupAction } from "../GroupActionDialog";
import type { ChatViewProps } from "./props";

type ChatReader = { kind: "page"; page: string; thread?: string };

function isReader(overlay: ChatOverlay | null): overlay is ChatReader {
  return overlay?.kind === "page";
}

function recordedOverlay(conversationId: string): ChatOverlay | null {
  const state = history.state as { chat?: unknown; nehaOverlay?: unknown } | null;
  if (state?.chat !== conversationId) return null;
  return readChatOverlay(state.nehaOverlay);
}

function sameOverlay(left: ChatOverlay | null, right: ChatOverlay | null): boolean {
  return sameChatOverlay(left, right);
}

// The route's Screen fields, read only to decide whether a Back/Forward left
// this conversation's Chats view. The route owns the screen when any other
// field changes (a Board keeps the old chat id while its view changes).
function screenOfState(written: unknown): {
  chat: string | null;
  view: string;
  settings: boolean;
  search: boolean;
  bot: string | null;
} {
  const entry = (written ?? {}) as Record<string, unknown>;
  const view = typeof entry.view === "string" ? entry.view : "chats";
  return {
    chat: typeof entry.chat === "string" ? entry.chat : null,
    view,
    settings: entry.settings === true || view === "settings" || view === "vault",
    search: entry.search === true,
    bot: typeof entry.bot === "string" ? entry.bot : null,
  };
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
  onFocusWait?: (thread: string, id: string, kind: AttentionEntry["kind"]) => void;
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
    onFocusWait,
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
  let closeGeneration = 0;
  const closeWaiters: (() => void)[] = [];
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

  function abortPendingClose() {
    closeGeneration += 1;
    cancelPendingBack();
    overlayClosing = false;
    resolveCloseWaiters();
  }

  function waitForOverlayClose(): Promise<void> {
    return new Promise<void>((resolve) => {
      closeWaiters.push(resolve);
    });
  }

  function dismissOverlay() {
    abortPendingClose();
    for (const close of overlayClosers.splice(0)) close();
    overlayStack.splice(0);
    currentOverlay = null;
  }

  // The route asks this mounted Chat for the overlay it shows before a
  // contextual jump, so a wide-window overlay that wrote no history step of
  // its own is anchored into the current entry before the target is pushed.
  onCleanup(
    registerHistoryOverlayProvider(() => ({
      conversationId: ports.session.conversationId(),
      overlay: currentOverlay,
      dismiss: dismissOverlay,
    })),
  );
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

  function stateRecord() {
    return history.state !== null && typeof history.state === "object"
      ? (history.state as Record<string, unknown>)
      : null;
  }

  // Writes one overlay into the current history step, replacing it in place.
  // Origin is preserved unless the caller names one; `null` removes it.
  function replaceOverlayInCurrentStep(
    overlay: ChatOverlay,
    origin?: HistoryNavOrigin | null,
  ): void {
    const base =
      stateRecord() ??
      ({
        chat: ports.session.conversationId(),
        view: "chats",
        settings: false,
        search: false,
        section: null,
        bot: null,
      } as Record<string, unknown>);
    const next: Record<string, unknown> = { ...base, nehaOverlay: overlay };
    if (origin !== undefined) {
      if (origin === null) delete next.nehaNavOrigin;
      else next.nehaNavOrigin = origin;
    }
    history.replaceState(next, "");
  }

  // Removes the overlay and origin from the current step without moving
  // history; used when a wide-window Thread closes to stay in its Group.
  function stripOverlayFromCurrentStep(): void {
    const state = stateRecord();
    if (state === null) return;
    if (!("nehaOverlay" in state) && !("nehaNavOrigin" in state)) return;
    const next = { ...state };
    delete next.nehaOverlay;
    delete next.nehaNavOrigin;
    history.replaceState(next, "");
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
    abortPendingClose();
    const recorded = recordedOverlay(ports.session.conversationId());
    if (compactThread() && !(recorded !== null && sameOverlay(recorded, overlay))) {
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
      const next = { ...(history.state ?? {}), nehaOverlay: currentOverlay } as Record<
        string,
        unknown
      >;
      if (currentOverlay === null) delete next.nehaNavOrigin;
      history.replaceState(next, "");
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
      abortPendingClose();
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
    const gen = closeGeneration;
    if (overlayClosing) {
      return waitForOverlayClose().then(() => {
        if (disposed || gen !== closeGeneration) return;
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
      if (disposed || gen !== closeGeneration) return;
      if (openPage() !== null) closeLayerFallback(closePageLayer);
    });
  }

  function openMembers() {
    openOverlay({ kind: "members" });
  }

  function closeMembers() {
    closeOverlay(closeMembersLayer);
  }

  function openThread(
    thread: string,
    focus = false,
    fromBoard = false,
    options: { history?: "push" | "replace" | "none"; origin?: HistoryNavOrigin | null } = {},
  ) {
    if (threadId() === thread) {
      abortPendingClose();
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
    abortPendingClose();
    setOpenedThreadFromBoard(fromBoard);
    threadRestoreFocus = true;
    threadTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    setThreadFocusRequest(focus ? ++threadFocusSerial : 0);
    const group = ports.team.group();
    const target: ChatOverlay = { kind: "thread", thread };
    const recorded = recordedOverlay(ports.session.conversationId());
    const alreadyRecorded = recorded !== null && sameOverlay(recorded, target);
    const writeHistory = options.history ?? "push";
    if (currentOverlay?.kind === "thread") {
      currentOverlay = target;
      const at = overlayStack.length - 1;
      if (at >= 0) overlayStack[at] = target;
      setThreadId(thread);
      if (!alreadyRecorded && writeHistory !== "none") {
        // A link inside a Thread already pushed its atomic target step, so the
        // recorded overlay matches and nothing is written here. A sidebar or
        // main-pane switch replaces the current step instead of stacking one.
        replaceOverlayInCurrentStep(target, options.origin);
      }
      if (group) void loadThreads(group.id);
      return;
    }
    if (group) void loadThreads(group.id);
    if (currentOverlay?.kind === "page" && pageDocked()) replaceDockedPage();
    if (alreadyRecorded || writeHistory === "none") {
      showOverlay(target);
      return;
    }
    if (compactThread()) {
      if (writeHistory === "replace") {
        replaceOverlayInCurrentStep(target, options.origin);
      } else {
        const origin: HistoryNavOrigin = {
          kind: fromBoard ? "group-board" : "group",
          ...(group?.name ? { label: group.name } : {}),
        };
        history.pushState(
          { ...(history.state ?? {}), nehaOverlay: target, nehaNavOrigin: origin },
          "",
        );
      }
    } else {
      // A wide window keeps a beside-the-group Thread on the current step;
      // replacing it never grows the Back stack.
      replaceOverlayInCurrentStep(target, options.origin);
    }
    showOverlay(target);
  }

  function closeThreadToGroup(restoreFocus = true): void {
    cancelPendingBack();
    const closing = threadId();
    threadRestoreFocus = restoreFocus;
    onCloseThread?.();
    const at = overlayClosers.lastIndexOf(closeThreadLayer);
    if (at !== -1) {
      overlayClosers.splice(at, 1);
      overlayStack.splice(at, 1);
    }
    closeThreadLayer();
    currentOverlay = overlayStack.at(-1) ?? null;
    overlayClosing = false;
    const state = stateRecord();
    if (state !== null && state.chat === ports.session.conversationId()) {
      const overlay = readChatOverlay(state.nehaOverlay);
      if (overlay?.kind === "thread" && (closing === null || overlay.thread === closing)) {
        stripOverlayFromCurrentStep();
      }
    }
    resolveCloseWaiters();
  }

  // Phone Up channel: open the owning Group as a new history step and close
  // the Thread locally, so Back returns to the Thread and then to the source.
  function goToGroup(): void {
    const group = ports.team.group();
    if (!group) return;
    cancelPendingBack();
    history.pushState(
      {
        chat: group.id,
        view: "chats",
        settings: false,
        search: false,
        section: null,
        bot: null,
        board: null,
      },
      "",
    );
    closeThreadToGroup(true);
  }

  // A Thread's own Back (phone <, desktop ← 返回 {origin}) steps history when
  // the entry records this overlay; a restored tab at index 0 falls back to
  // staying in the Group in place.
  function backToOrigin(): void {
    if (disposed || overlayClosing) return;
    const recorded = recordedOverlay(ports.session.conversationId());
    const at = overlayClosers.lastIndexOf(closeThreadLayer);
    if (
      recorded !== null &&
      sameOverlay(recorded, currentOverlay) &&
      at !== -1 &&
      at === overlayStack.length - 1
    ) {
      threadRestoreFocus = true;
      onCloseThread?.();
      overlayClosing = true;
      cancelPendingBack();
      pendingBack = stepHistoryBackBounded(() => {
        pendingBack = null;
        if (disposed || !overlayClosing) return;
        closeThreadToGroup(true);
      });
      return;
    }
    closeThreadToGroup(true);
  }

  function closeThread(restoreFocus = true) {
    if (!compactThread()) {
      closeThreadToGroup(restoreFocus);
      return;
    }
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
        // A step pushed by narrowing is a local overlay over the current
        // Group, not a continuation of an external jump's origin.
        const next = { ...(history.state ?? {}), nehaOverlay: overlay } as Record<string, unknown>;
        delete next.nehaNavOrigin;
        history.pushState(next, "");
      }
    },
  );

  onSettled(() => {
    const onPopState = () => {
      if (ports.chrome.retiring()) return;
      cancelPendingBack();
      overlayClosing = false;
      try {
        // The route owns every move that leaves this conversation's Chats view
        // (a Board keeps the old chat id while its view changes). Yield silently
        // so no ghost Group frame flashes before the route renders the target.
        const nextScreen = screenOfState(history.state);
        if (
          nextScreen.chat !== ports.session.conversationId() ||
          nextScreen.view !== "chats" ||
          nextScreen.settings ||
          nextScreen.search ||
          nextScreen.bot !== null
        ) {
          return;
        }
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
        // Keep the Thread mounted beneath its reader on Back and Forward, but
        // only when the reader still belongs to that same Thread.
        if (
          isReader(next) &&
          previous?.kind === "thread" &&
          next.thread !== undefined &&
          next.thread === previous.thread
        ) {
          showOverlay(next);
          return;
        }
        overlayClosers.pop()?.();
        overlayStack.pop();
        currentOverlay = next;
        if (
          next?.kind === "thread" &&
          isReader(previous) &&
          sameOverlay(overlayStack.at(-1) ?? null, next)
        ) {
          return;
        }
        // A reader restored from a Thread owns that Thread as its base. When
        // Back reaches it from another Thread, rebuild the base first so the
        // screen and history entry agree on which Thread is underneath.
        if (isReader(next) && next.thread !== undefined) {
          const beneath = overlayStack.at(-1) ?? null;
          if (!sameOverlay(beneath, { kind: "thread", thread: next.thread })) {
            showOverlay({ kind: "thread", thread: next.thread });
          }
        }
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
        const state = { ...(history.state ?? {}) } as Record<string, unknown>;
        delete state.nehaOverlay;
        delete state.nehaNavOrigin;
        history.replaceState(state, "");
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
      if (request.waitFocus) {
        untrack(() =>
          onFocusWait?.(request.thread, request.waitFocus!.id, request.waitFocus!.kind),
        );
      }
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
    closeThreadToGroup,
    goToGroup,
    backToOrigin,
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
