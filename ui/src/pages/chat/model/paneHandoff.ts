// The Chat panes: the Conversation on screen, and the one the reader just left
// while its apps answer the host's teardown request. A pane is kept by
// identity, so a view that stays mounted is never remounted — a remount would
// replace every app's frame and lose the document that must answer.

import { createSignal, untrack } from "solid-js";
import type { ChatPane, FrozenChat } from "./panes";
import { CHAT_HANDOFF_MS } from "./panes";

interface PaneHandoffDeps {
  /// The Conversation the page now shows.
  current: () => string | null;
  /// What the Chat on screen shows now, or null when it has no app to wait for.
  snapshot: () => FrozenChat | null;
}

export function createPaneHandoff({ current, snapshot }: PaneHandoffDeps) {
  const [panes, setPanes] = createSignal<ChatPane[]>([]);
  // What the Chat the reader left showed, while its apps close. The page never
  // reads its own state through this: it is only what the leaving view renders.
  const [leavingChat, setLeavingChat] = createSignal<{ id: string; frozen: FrozenChat } | null>(
    null,
  );
  // The bounded wait for a leaving view whose apps never answer.
  let handoffTimer: number | null = null;

  // Stops the bounded wait and forgets the view that was leaving.
  function endHandoff() {
    if (handoffTimer !== null) {
      window.clearTimeout(handoffTimer);
      handoffTimer = null;
    }
    setLeavingChat(null);
  }

  // The view of a Chat that left has nothing more to wait for: its apps all
  // answered, or the bounded wait ended. Only now may the view — and its frames
  // — leave.
  function dropChatPane(id: string) {
    endHandoff();
    setPanes((current) => current.filter((pane) => pane.id !== id));
  }

  // The page rendered for a leaving Chat stops waiting once its last app closed.
  // It runs from the view's effect phase, so it reads the current leaving view
  // rather than tracking it.
  function finishChatRetire(id: string) {
    const leaving = untrack(leavingChat);
    if (leaving === null || leaving.id !== id) return;
    dropChatPane(id);
  }

  // Starts the bounded wait: a document that never answers the host's teardown
  // request must not hold the view forever.
  function armHandoff(id: string) {
    if (handoffTimer !== null) window.clearTimeout(handoffTimer);
    handoffTimer = window.setTimeout(() => {
      handoffTimer = null;
      setLeavingChat(null);
      setPanes((current) => current.filter((pane) => pane.id !== id));
    }, CHAT_HANDOFF_MS);
  }

  // The reader moved to another Chat, or back to the list. The view of the Chat
  // they left stays mounted — hidden — while its apps answer the host's teardown
  // request: a frame removed before its document answers is gone for good. A
  // Chat with no app card has nothing to keep, so the switch is immediate.
  function handOffChat(next: string | null) {
    const known = panes();
    const currentId = current();
    if (currentId !== null && currentId === next) {
      // Re-opening the Conversation already on screen changes no view.
      if (!known.some((pane) => pane.id === next)) setPanes([...known, { id: next }]);
      return;
    }
    const frozen = snapshot();
    const target = next === null ? undefined : known.find((pane) => pane.id === next);
    const left = currentId === null ? undefined : known.find((pane) => pane.id === currentId);
    const stale = leavingChat();
    const nextPanes: ChatPane[] = [];
    for (const pane of known) {
      if (pane === target) {
        // The reader came back to a Chat that had not finished leaving: it takes
        // the screen again, in the place it already held.
        nextPanes.push(pane);
        continue;
      }
      if (pane === left) {
        if (frozen !== null) nextPanes.push(pane);
        continue;
      }
      // Only the Chat the reader just left keeps a view: one already leaving is
      // dropped, so the page never stacks transitions.
      if (stale !== null && pane.id === stale.id) continue;
      nextPanes.push(pane);
    }
    if (next !== null && !nextPanes.some((pane) => pane.id === next)) {
      nextPanes.push({ id: next });
    }
    setPanes(nextPanes);
    if (frozen !== null && left !== undefined) {
      setLeavingChat({ id: left.id, frozen });
      armHandoff(left.id);
    } else {
      endHandoff();
    }
  }

  function dispose() {
    if (handoffTimer !== null) {
      window.clearTimeout(handoffTimer);
      handoffTimer = null;
    }
  }

  return {
    panes,
    leavingChat,
    handOffChat,
    finishChatRetire,
    dispose,
  };
}
