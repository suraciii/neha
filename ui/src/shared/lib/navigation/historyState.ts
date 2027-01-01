// The atomic history-state contract shared by the route and the Chat overlays.
// An entry keeps the route's Screen fields and may carry one in-conversation
// overlay and the origin that led to it. Optional keys are omitted when they
// have no value so exact Screen assertions stay unchanged.

export type HistoryNavOriginKind =
  | "group"
  | "group-board"
  | "chat"
  | "thread"
  | "board"
  | "all-tasks"
  | "roster"
  | "page"
  | "deep-link";

export interface HistoryNavOrigin {
  kind: HistoryNavOriginKind;
  label?: string;
}

export type ChatOverlay =
  | { kind: "page"; page: string; thread?: string }
  | { kind: "members" }
  | { kind: "thread"; thread: string }
  | { kind: "group-action"; action: "leave" | "delete" | "archive" }
  | { kind: "canvas" };

const ORIGIN_KINDS: ReadonlySet<string> = new Set([
  "group",
  "group-board",
  "chat",
  "thread",
  "board",
  "all-tasks",
  "roster",
  "page",
  "deep-link",
]);

export function readChatOverlay(value: unknown): ChatOverlay | null {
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

export function readHistoryNavOrigin(value: unknown): HistoryNavOrigin | null {
  if (value === null || typeof value !== "object") return null;
  const candidate = value as Record<string, unknown>;
  if (typeof candidate.kind !== "string" || !ORIGIN_KINDS.has(candidate.kind)) return null;
  const kind = candidate.kind as HistoryNavOriginKind;
  const label =
    typeof candidate.label === "string" && candidate.label !== "" ? candidate.label : undefined;
  return label === undefined ? { kind } : { kind, label };
}

export function sameChatOverlay(
  left: ChatOverlay | null | undefined,
  right: ChatOverlay | null | undefined,
): boolean {
  const a = left ?? null;
  const b = right ?? null;
  if (a === null || b === null) return a === b;
  if (a.kind !== b.kind) return false;
  if (a.kind === "page" && b.kind === "page") {
    return a.page === b.page && a.thread === b.thread;
  }
  if (a.kind === "thread" && b.kind === "thread") return a.thread === b.thread;
  if (a.kind === "group-action" && b.kind === "group-action") return a.action === b.action;
  return true;
}

// Whether a history entry carries a Screen this client wrote (as opposed to a
// blank entry or another surface's state such as the Console's step counter).
export function hasRestorableScreen(written: unknown): boolean {
  if (written === null || typeof written !== "object") return false;
  const entry = written as Record<string, unknown>;
  if ("surface" in entry) return false;
  return (
    typeof entry.chat === "string" ||
    entry.chat === null ||
    typeof entry.view === "string" ||
    typeof entry.settings === "boolean" ||
    typeof entry.search === "boolean" ||
    typeof entry.section === "string" ||
    entry.section === null ||
    typeof entry.bot === "string" ||
    entry.bot === null
  );
}

// The overlay a mounted Chat currently shows. The route asks this before a
// contextual jump so a wide-window overlay that never wrote its own history
// step (a docked Page or a beside-the-group Thread) is anchored into the
// current entry before the target is pushed over it.
export interface ActiveHistoryOverlay {
  conversationId: string;
  overlay: ChatOverlay | null;
  // Closes the mounted overlay synchronously without touching history.
  dismiss?: () => void;
}

const overlayProviders = new Map<symbol, () => ActiveHistoryOverlay | null>();

export function registerHistoryOverlayProvider(
  provider: () => ActiveHistoryOverlay | null,
): () => void {
  const token = Symbol("history-overlay");
  overlayProviders.set(token, provider);
  return () => {
    overlayProviders.delete(token);
  };
}

export function currentHistoryOverlay(conversationId: string | null): ChatOverlay | null {
  if (conversationId === null) return null;
  let found: ChatOverlay | null = null;
  for (const provider of overlayProviders.values()) {
    const snapshot = provider();
    if (snapshot !== null && snapshot.conversationId === conversationId) {
      found = snapshot.overlay;
    }
  }
  return found;
}

// Closes the overlay a mounted Chat shows for this conversation without
// stepping or rewriting history. Used after a jump writes a bare Chat step, so
// the live overlay matches the entry instead of outliving it.
export function dismissHistoryOverlay(conversationId: string | null): void {
  if (conversationId === null) return;
  for (const provider of overlayProviders.values()) {
    const snapshot = provider();
    if (snapshot !== null && snapshot.conversationId === conversationId) {
      snapshot.dismiss?.();
    }
  }
}

// One source-of-truth reading of the screen the reader is leaving, shared by
// the route's Search jump and the navigation controller's contextual jumps.
// The screen view wins over a stale background Chat id (a Board keeps the
// previous Chat id while its view is open), and a live Thread or Page overlay
// names that surface before the Chat or Group beneath it.
export interface HistoryOriginSource {
  current: { chat: string | null; view: string; board?: string | null };
  boardName: (board: string) => string | undefined;
  overlay: (chat: string | null) => ChatOverlay | null;
  groupName: (group: string) => string | null;
  chatName: (chat: string) => string | null;
}

export function resolveHistoryOrigin(source: HistoryOriginSource): HistoryNavOrigin {
  const current = source.current;
  if (current.view === "board" && current.board != null) {
    const name = source.boardName(current.board);
    return { kind: "board", ...(name ? { label: name } : {}) };
  }
  if (current.view === "all-tasks") return { kind: "all-tasks" };
  if (current.view === "chats" && current.chat !== null) {
    const overlay = source.overlay(current.chat);
    if (overlay?.kind === "thread") return { kind: "thread" };
    if (overlay?.kind === "page") return { kind: "page" };
    const groupName = source.groupName(current.chat);
    if (groupName !== null) {
      return { kind: "group", ...(groupName ? { label: groupName } : {}) };
    }
    const chatName = source.chatName(current.chat);
    return { kind: "chat", ...(chatName ? { label: chatName } : {}) };
  }
  return { kind: "roster" };
}
