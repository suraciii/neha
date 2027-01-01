import { type Accessor, createSignal, onCleanup, untrack } from "solid-js";

import {
  createTextSelectionController,
  type TextSelectionController,
} from "@/shared/lib/interaction";

// One page-local memory for the long-press lesson. The value is only "shown or
// opened a sheet before"; no Message content is ever stored. A browser that
// refuses storage keeps the same fact in this module for the page lifetime;
// reads combine it with storage because some browsers allow reads but refuse
// writes.
export const HOLD_LESSON_STORAGE_KEY = "neha.chat.hold-lesson";
export const HOLD_HINT_MS = 5_000;
export const HOLD_SCROLL_DISTANCE_PX = 48;
export const DM_RECEIPT_MS = 1600;

let memoryLearned = false;

function readLearned(): boolean {
  if (memoryLearned) return true;
  try {
    return localStorage.getItem(HOLD_LESSON_STORAGE_KEY) === "1";
  } catch {
    return false;
  }
}

function rememberLesson(): void {
  try {
    localStorage.setItem(HOLD_LESSON_STORAGE_KEY, "1");
  } catch {
    // A blocked storage (file:// or private mode) keeps the in-page memory.
    memoryLearned = true;
  }
}

export interface DmInteractionController {
  selection: TextSelectionController;
  picking: Accessor<boolean>;
  hintVisible: Accessor<boolean>;
  // One short visible receipt shared by selection, Sheet copy, and code copy.
  receipt: Accessor<string>;
  showReceipt: (text: string) => void;
  // The latest persistent copy failure, surfaced at the reader's current
  // position so the row-end error need not be on screen to retry it.
  copyFailure: Accessor<DmCopyFailure | null>;
  showCopyFailure: (messageId: string, retry: () => void) => void;
  clearCopyFailure: (messageId?: string) => void;
  /** Hides the current-position entry for this failure; the row keeps its
   * persistent inline error and Retry. */
  dismissCopyFailure: () => void;
  startPicking: () => void;
  cancelPicking: () => void;
  /** Shows the one-time placeholder hint when the first touch scroll qualifies. */
  maybeShowHoldHint: (eligible: boolean) => void;
  /** Remembers the lesson only once the hint is actually visible in the field. */
  markHintShown: () => void;
  dismissHint: () => void;
  /** Remembers that the reader has opened the Sheet before and clears any hint. */
  markOpenedSheet: () => void;
  dispose: () => void;
}

export interface DmCopyFailure {
  messageId: string;
  retry: () => void;
}

export interface DmWidthControlsState {
  group: boolean;
  retiring: boolean;
  screenOpen: boolean;
  openPage: boolean;
  pageDocked: boolean;
  selectionActive: boolean;
  picking: boolean;
}

// The width handles belong only to a live, unobstructed one-to-one stream.
export function dmWidthControlsActive(state: DmWidthControlsState): boolean {
  return (
    !state.group &&
    !state.retiring &&
    !state.screenOpen &&
    (!state.openPage || state.pageDocked) &&
    !state.selectionActive &&
    !state.picking
  );
}

export function createDmInteraction(): DmInteractionController {
  const selection = createTextSelectionController();
  const [picking, setPicking] = createSignal(false);
  const [hintVisible, setHintVisible] = createSignal(false);
  const [receipt, setReceipt] = createSignal("");
  // The failed-copy banner follows the owning Message's copy state, so its
  // signal is updated from the row's effect and cleanup as that row mounts and
  // leaves.
  const [copyFailure, setCopyFailure] = createSignal<DmCopyFailure | null>(null, {
    ownedWrite: true,
  });
  let hintTimer: ReturnType<typeof setTimeout> | null = null;
  let receiptTimer: ReturnType<typeof setTimeout> | null = null;
  let disposed = false;

  function clearHintTimer(): void {
    if (hintTimer !== null) {
      clearTimeout(hintTimer);
      hintTimer = null;
    }
  }

  function clearReceiptTimer(): void {
    if (receiptTimer !== null) {
      clearTimeout(receiptTimer);
      receiptTimer = null;
    }
  }

  function showReceipt(text: string): void {
    if (disposed) return;
    clearReceiptTimer();
    // A new success takes over the current-position slot from an older
    // failure; the old row keeps its own inline error.
    setCopyFailure(null);
    setReceipt(text);
    receiptTimer = setTimeout(() => {
      receiptTimer = null;
      if (!disposed) setReceipt("");
    }, DM_RECEIPT_MS);
  }

  function dismissHint(): void {
    clearHintTimer();
    if (!disposed) setHintVisible(false);
  }

  function showCopyFailure(messageId: string, retry: () => void): void {
    if (disposed) return;
    clearReceiptTimer();
    setReceipt("");
    setCopyFailure({ messageId, retry });
  }

  function clearCopyFailure(messageId?: string): void {
    if (disposed) return;
    setCopyFailure((current) =>
      current === null || (messageId !== undefined && current.messageId !== messageId)
        ? current
        : null,
    );
  }

  function dismissCopyFailure(): void {
    if (!disposed) setCopyFailure(null);
  }

  function startPicking(): void {
    dismissHint();
    if (!disposed) setPicking(true);
  }

  function cancelPicking(): void {
    if (!disposed) setPicking(false);
  }

  function maybeShowHoldHint(eligible: boolean): void {
    if (!eligible || disposed || readLearned()) return;
    clearHintTimer();
    setHintVisible(true);
    hintTimer = setTimeout(() => {
      hintTimer = null;
      if (!disposed) setHintVisible(false);
    }, HOLD_HINT_MS);
  }

  function markHintShown(): void {
    if (disposed || !untrack(hintVisible)) return;
    rememberLesson();
  }

  function markOpenedSheet(): void {
    rememberLesson();
    dismissHint();
  }

  function dispose(): void {
    if (disposed) return;
    disposed = true;
    clearHintTimer();
    clearReceiptTimer();
    setCopyFailure(null);
    selection.dispose();
  }

  onCleanup(dispose);

  return {
    selection,
    picking,
    hintVisible,
    receipt,
    showReceipt,
    copyFailure,
    showCopyFailure,
    clearCopyFailure,
    dismissCopyFailure,
    startPicking,
    cancelPicking,
    maybeShowHoldHint,
    markHintShown,
    dismissHint,
    markOpenedSheet,
    dispose,
  };
}
