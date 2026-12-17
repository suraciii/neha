// The Primary Bot's single digest card: when it may open, how it refreshes in
// place, and when the Space forgets the backlog.
//
// The card is never a Message and never a list: one card state lives in
// `ChatState.digest`, so new events replace its summary instead of stacking
// another card, and nothing is written to the Chat stream. It opens only after
// the User returns from being away with at least two items waiting, or when
// the User asks the Primary Bot about progress. The Space decides the backlog
// and generates the summary; a page that is signed in and active stays quiet.

import type { Commands, Conversation, DigestSnapshotResult } from "@/shared/api";
import { isGroup } from "@/shared/api";
import type { ChatState, DigestCardState, DigestTrigger } from "./store";

// How long the User must be away before returning opens the digest window.
export const DIGEST_AWAY_MS = 15 * 60_000;
// Where this browser remembers its last active instant across visits.
export const DIGEST_LAST_ACTIVE_KEY = "neha.attention.lastActive.v1";
// How often an active visit refreshes that remembered instant.
const DIGEST_SAVE_INTERVAL_MS = 60_000;

// Whether one User Message asks the Primary Bot to report progress. The card
// answers the same progress question the Bot's own reply does, so only a
// direct progress or stuck-item request words it: an ordinary instruction
// ("summarize this file", "总结这个文件") never opens it.
export function looksLikeProgressAsk(text: string): boolean {
  const trimmed = text.trim();
  if (trimmed === "") return false;
  return /(进展|进度|汇报|卡住|卡在|待办|什么情况|忙完|status|progress|catch me up|what happened)/i.test(
    trimmed,
  );
}

export interface DigestDeps {
  commands: Commands;
  chat: ChatState;
  updateChat: (patch: Partial<ChatState>) => void;
  // The signed-in User, so only their own Primary Bot Chat qualifies.
  accountId: () => string | null;
  // How many requests wait for the User in the attention table.
  waitingCount: () => number;
  // Which Conversation is on screen, so an ask in another Chat opens nothing.
  activeConversation: () => Conversation | null;
  // Re-reads the authoritative attention list after the watermark moves.
  refreshAttention: () => void;
}

export interface DigestRuntime {
  // Reads the Space's snapshot and opens or refreshes the one card.
  refresh(trigger: DigestTrigger | "refresh"): Promise<void>;
  // Marks every recent outcome seen and removes the card and its traces.
  ack(): Promise<void>;
  // Folds or unfolds the card without marking anything seen.
  toggleCollapsed(): void;
  // Closes the card and marks its backlog seen.
  dismiss(): void;
  // Checks whether one outgoing User Message asks about progress.
  noteUserMessage(text: string): void;
  // Starts and stops the away-return watcher and the backlog effect.
  start(): void;
  stop(): void;
  dispose(): void;
}

// The Primary Bot's own Chat for this account, when the page knows it. A card
// never appears in a Group, a Board, or another Bot's Chat.
export function primaryBotChatId(chat: ChatState, accountId: string | null): string | null {
  if (accountId === null) return null;
  const primary = chat.bots.find((bot) => bot.primary === true && bot.owner === accountId);
  if (!primary) return null;
  const own = chat.chats.find((known) => known.bot === primary.id && known.owner === accountId);
  return own?.id ?? null;
}

function readStorage(): Storage | null {
  try {
    return typeof window === "undefined" ? null : window.localStorage;
  } catch {
    return null;
  }
}

function readLastActive(): number | null {
  const raw = readStorage()?.getItem(DIGEST_LAST_ACTIVE_KEY);
  if (raw === null || raw === undefined) return null;
  const value = Number(raw);
  return Number.isFinite(value) && value > 0 ? value : null;
}

function writeLastActive(at: number): void {
  try {
    readStorage()?.setItem(DIGEST_LAST_ACTIVE_KEY, String(at));
  } catch {
    // A browser that refuses storage still keeps the visit-local wait.
  }
}

export function createDigestRuntime(deps: DigestDeps): DigestRuntime {
  let inflight = false;
  let nextTrigger: DigestTrigger | "refresh" | null = null;
  let started = false;
  let hiddenAt: number | null = null;
  let lastActive = 0;
  let lastSaved = 0;
  let cleanup: (() => void) | null = null;

  async function runRefresh(trigger: DigestTrigger | "refresh"): Promise<void> {
    let snapshot: DigestSnapshotResult;
    try {
      snapshot = await deps.commands.command("digest_snapshot", undefined, undefined, undefined, {
        certainOnFrameError: true,
      });
    } catch {
      // An older Space or a transient failure stays quiet: no card, no error.
      return;
    }
    if (
      snapshot.backlog < 2 ||
      snapshot.summary === null ||
      snapshot.summary === undefined ||
      snapshot.fingerprint === null ||
      snapshot.fingerprint === undefined
    ) {
      if (deps.chat.digest !== null) deps.updateChat({ digest: null });
      return;
    }
    const current = deps.chat.digest;
    const opened: DigestTrigger = trigger === "refresh" ? (current?.trigger ?? "away") : trigger;
    const next: DigestCardState = {
      fingerprint: snapshot.fingerprint,
      summary: snapshot.summary,
      source: snapshot.summary_source === "model" ? "model" : "fallback",
      waiting: snapshot.waiting,
      unreadOutcomes: snapshot.unread_outcomes,
      backlog: snapshot.backlog,
      collapsed: current?.collapsed ?? false,
      trigger: opened,
    };
    deps.updateChat({ digest: next });
  }

  async function refresh(trigger: DigestTrigger | "refresh"): Promise<void> {
    if (trigger === "refresh") {
      const current = deps.chat.digest;
      if (current === null) return;
      const backlog = deps.waitingCount() + deps.chat.recentOutcomes.length;
      if (backlog < 2) {
        deps.updateChat({ digest: null });
        return;
      }
      if (backlog === current.waiting + current.unreadOutcomes) return;
    }
    if (inflight) {
      // A refresh that arrives while a read is on its way runs once after it;
      // an explicit open outranks the refresh it interrupted.
      if (nextTrigger === null || trigger !== "refresh") nextTrigger = trigger;
      return;
    }
    inflight = true;
    try {
      await runRefresh(trigger);
    } finally {
      inflight = false;
      const queued = nextTrigger;
      nextTrigger = null;
      if (queued !== null) void refresh(queued);
    }
  }

  async function ack(): Promise<void> {
    deps.updateChat({ digest: null, recentOutcomes: [] });
    try {
      await deps.commands.command("digest_ack", undefined, undefined, undefined, {
        certainOnFrameError: true,
      });
      deps.refreshAttention();
    } catch {
      // An older Space keeps no watermark; the page stays quiet either way.
    }
  }

  function toggleCollapsed(): void {
    const current = deps.chat.digest;
    if (current === null) return;
    deps.updateChat({ digest: { ...current, collapsed: !current.collapsed } });
  }

  function dismiss(): void {
    void ack();
  }

  function noteUserMessage(text: string): void {
    if (!looksLikeProgressAsk(text)) return;
    const conversation = deps.activeConversation();
    if (conversation === null || isGroup(conversation)) return;
    const primary = primaryBotChatId(deps.chat, deps.accountId());
    if (primary === null || conversation.id !== primary) return;
    void refresh("asked");
  }

  function onReturn(): void {
    void refresh("away");
  }

  function onVisibility(): void {
    const now = Date.now();
    if (document.visibilityState === "hidden") {
      hiddenAt = now;
      writeLastActive(now);
      return;
    }
    if (hiddenAt !== null && now - hiddenAt >= DIGEST_AWAY_MS) onReturn();
    hiddenAt = null;
    lastActive = now;
    writeLastActive(now);
  }

  function onFocus(): void {
    const now = Date.now();
    if (hiddenAt !== null && now - hiddenAt >= DIGEST_AWAY_MS) onReturn();
    hiddenAt = null;
    lastActive = now;
    writeLastActive(now);
  }

  function onBlur(): void {
    const now = Date.now();
    lastActive = now;
    writeLastActive(now);
  }

  function onPageHide(): void {
    writeLastActive(Date.now());
  }

  function touch(): void {
    const now = Date.now();
    if (now - lastActive >= DIGEST_AWAY_MS) onReturn();
    lastActive = now;
    if (now - lastSaved >= DIGEST_SAVE_INTERVAL_MS) {
      lastSaved = now;
      writeLastActive(now);
    }
  }

  function start(): void {
    if (started || typeof window === "undefined") return;
    started = true;
    const now = Date.now();
    lastActive = now;
    lastSaved = now;
    const stored = readLastActive();
    // A visit that returns to a remembered active time after the threshold
    // opens the digest window. The first visit writes its own time.
    if (stored !== null && now - stored >= DIGEST_AWAY_MS) onReturn();
    writeLastActive(now);
    hiddenAt = document.visibilityState === "hidden" ? now : null;
    const listeners: Array<[string, EventListener, AddEventListenerOptions | undefined]> = [
      ["pointerdown", touch, { passive: true }],
      ["keydown", touch, { passive: true }],
      ["wheel", touch, { passive: true }],
      ["touchstart", touch, { passive: true }],
      ["focus", onFocus, undefined],
      ["blur", onBlur, undefined],
      ["pagehide", onPageHide, undefined],
    ];
    for (const [event, listener, options] of listeners) {
      window.addEventListener(event, listener, options);
    }
    document.addEventListener("visibilitychange", onVisibility);
    cleanup = () => {
      for (const [event, listener, options] of listeners) {
        window.removeEventListener(event, listener, options);
      }
      document.removeEventListener("visibilitychange", onVisibility);
      cleanup = null;
    };
  }

  function stop(): void {
    if (!started) return;
    started = false;
    hiddenAt = null;
    cleanup?.();
  }

  function dispose(): void {
    stop();
  }

  return {
    refresh,
    ack,
    toggleCollapsed,
    dismiss,
    noteUserMessage,
    start,
    stop,
    dispose,
  };
}
