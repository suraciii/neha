import { type Accessor, createEffect, createSignal, getOwner, onCleanup, untrack } from "solid-js";
import type {
  Approval,
  Commands,
  Group,
  GroupApproval,
  Message,
  QuestionView,
  RecordEvent,
  VaultRequest,
} from "@/shared/api";
import { locale as currentLocale, type Locale } from "@/shared/i18n";
import { isWaitingApproval, nextPromptEnabled } from "@/shared/lib/chat";
import { isRequestAnswered } from "./credentials";
import type { RecordHost } from "./recordHost";

// The server accepts a suggestion only while the Bot reply is fresh; the
// client mirrors that five-minute window and keeps its own result cache for
// the same span so clearing a draft restores the suggestion without a call.
const FRESH_MS = 5 * 60_000;
const RESULT_TTL_MS = 5 * 60_000;
const RESULT_CACHE_LIMIT = 64;

/** What a finished foreground Run tells the next-prompt controller. */
export interface NextPromptTrigger {
  chat: string;
  thread: string | null;
  reply: string;
  botId: string | null;
  latestHuman: Message | null;
  replyMessage: Message | null;
  at: string;
}

type NextPromptListener = (trigger: NextPromptTrigger) => void;

const listeners = new Set<NextPromptListener>();

/** Listens for finished foreground Bot replies that may predict a next message. */
export function subscribeNextPromptRunFinished(listener: NextPromptListener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function mergeMessages(primary: readonly Message[], extra: readonly Message[]): Message[] {
  const byId = new Map<string, Message>();
  for (const message of [...primary, ...extra]) {
    if (!byId.has(message.id)) byId.set(message.id, message);
  }
  const merged = [...byId.values()];
  if (merged.every((message) => /^\d+$/.test(message.seq))) {
    merged.sort((left, right) => Number(left.seq) - Number(right.seq));
  }
  return merged;
}

/**
 * Emits the foreground Run's reply context after a successful finish.
 *
 * Called from the record fold after the Run has settled so busy/status and the
 * reply Message are already projected. A Subagent, quiet Run, background Chat,
 * Board, or a Chat/Thread the reader is not looking at never emits.
 */
export function notifyNextPromptRunFinished(
  host: RecordHost,
  event: RecordEvent,
  run: string,
): void {
  if (event.kind !== "neha.run.finished") return;
  if (event.data.status !== "succeeded") return;
  const reply = event.data.reply;
  if (typeof reply !== "string" || reply === "") return;
  const chat = host.registry.chatOf(run);
  if (!chat || host.activeId() !== chat) return;
  if (host.readsConversation && !host.readsConversation(chat)) return;
  if (host.isBoardConversation?.(chat)) return;
  const thread = host.registry.threadOf(run) ?? null;
  if ((host.activeThreadId?.() ?? null) !== thread) return;
  const retained = host.retention.withCards(chat, []);
  const source =
    thread === null
      ? host.chat.messages
      : (host.threadCache?.getThread(chat, thread)?.messages ?? host.chat.messages);
  const scopedRetained =
    thread === null
      ? retained
      : retained.filter((message) => message.thread_id === thread || message.id === thread);
  const messages = mergeMessages(source, scopedRetained);
  const replyMessage = messages.find((message) => message.id === reply) ?? null;
  const latestHuman =
    [...messages].reverse().find((message) => message.author.kind === "user") ?? null;
  const trigger: NextPromptTrigger = {
    chat,
    thread,
    reply,
    botId: host.registry.botOf(run) ?? null,
    latestHuman,
    replyMessage,
    at: event.at,
  };
  for (const listener of [...listeners]) listener(trigger);
}

/** The live sources the controller reads for its gates and command arguments. */
export interface NextPromptDeps {
  commands: Commands;
  accountId: () => string | null;
  chatId: () => string | null;
  thread: () => string | null;
  messages: () => readonly Message[];
  group: () => Group | null | undefined;
  archived: () => boolean;
  busy: () => boolean;
  approvals: () => readonly (Approval | GroupApproval)[];
  credentials: () => readonly VaultRequest[];
  questions: () => Record<string, QuestionView> | readonly QuestionView[];
  draft: () => string;
  attachmentsCount: () => number;
  mentionOpen: () => boolean;
  controlPending?: () => boolean;
  isBoard?: () => boolean;
  now?: () => number;
  locale?: () => Locale;
  enabled?: () => boolean;
  supports?: () => boolean;
  visible?: () => boolean;
}

export interface NextPromptAccept {
  handled: boolean;
  text: string | null;
}

/** The Composer-facing controller for one mounted Conversation or Thread. */
export interface NextPromptController {
  suggestion: Accessor<string | null>;
  pending: Accessor<boolean>;
  focused: Accessor<boolean>;
  acceptedText: Accessor<string | null>;
  accept: () => NextPromptAccept;
  dismiss: () => void;
  clearAccepted: () => void;
  focus: () => void;
  blur: () => void;
  onInput: () => void;
  onCompositionStart: () => void;
  onCompositionEnd: () => void;
  onPasteAttachment: () => void;
  onSend: () => void;
  cancel: () => void;
  dispose: () => void;
}

interface Candidate {
  key: string;
  chat: string;
  thread: string | null;
  reply: string;
  botId: string | null;
  latestHuman: Message | null;
  replyMessage: Message | null;
}

interface FlightKey {
  key: string;
  cacheKey: string;
  chat: string;
  thread: string | null;
  lastMessageId: string;
}

interface CachedResult {
  /** `null` caches a valid `show: "no"` answer for the same five minutes. */
  message: string | null;
  cachedAt: number;
}

function isDocumentVisible(): boolean {
  return typeof document === "undefined" || document.visibilityState !== "hidden";
}

function readAnswer(answer: unknown): { message: string | null } | null {
  if (typeof answer !== "object" || answer === null || !("message" in answer)) return null;
  const message = (answer as { message?: unknown }).message;
  if (message === null || message === undefined) return { message: null };
  if (typeof message !== "string") return null;
  return { message: message.trim() === "" ? null : message };
}

/**
 * One mounted Chat's or Thread's next-message suggestion controller.
 *
 * It subscribes to finished foreground replies, checks the eight client gates,
 * shares the server's five-minute result cache in memory, and cancels the
 * upstream request on every event that makes the suggestion stale.
 */
export function createNextPromptController(deps: NextPromptDeps): NextPromptController {
  let disposed = false;
  let generation = 0;
  let current: Candidate | null = null;
  let requestedKey: string | null = null;
  let inflight: FlightKey | null = null;
  let queuedAccept = false;
  let windowHidden = false;
  let documentVisible = isDocumentVisible();
  let previousDraft: string | undefined;
  let previousConversation: string | null = null;
  let previousEnabled: boolean | undefined;
  let previousVisible: boolean | undefined;

  const resultCache = new Map<string, CachedResult>();
  const consumedKeys = new Set<string>();
  const dismissedKeys = new Set<string>();
  const [suggestion, setSuggestion] = createSignal<string | null>(null, { ownedWrite: true });
  const [pending, setPending] = createSignal(false, { ownedWrite: true });
  const [focused, setFocused] = createSignal(false, { ownedWrite: true });
  const [acceptedText, setAcceptedText] = createSignal<string | null>(null, { ownedWrite: true });
  const [composing, setComposing] = createSignal(false, { ownedWrite: true });

  const now = () => deps.now?.() ?? Date.now();
  const prefOn = () => deps.enabled?.() ?? nextPromptEnabled();
  const supports = () => {
    deps.commands.connectionRevision?.();
    return deps.supports?.() ?? deps.commands.supportsChatNextPrompt?.() ?? true;
  };
  const visibleNow = () => (deps.visible?.() ?? true) && documentVisible && !windowHidden;
  const requestedLocale = () => {
    const value = deps.locale?.() ?? currentLocale();
    return value.startsWith("zh") ? "zh" : "en";
  };
  const cacheKeyFor = (candidate: Candidate) => `${candidate.key}|${requestedLocale()}`;
  function cachedFor(candidate: Candidate): CachedResult | null {
    const cacheKey = cacheKeyFor(candidate);
    const cached = resultCache.get(cacheKey);
    if (cached === undefined) return null;
    if (now() - cached.cachedAt > RESULT_TTL_MS) {
      resultCache.delete(cacheKey);
      return null;
    }
    return cached;
  }

  function pruneCache(): void {
    const cutoff = now() - RESULT_TTL_MS;
    for (const [key, entry] of resultCache) {
      if (entry.cachedAt <= cutoff) resultCache.delete(key);
    }
    while (resultCache.size > RESULT_CACHE_LIMIT) {
      const oldest = resultCache.keys().next().value as string | undefined;
      if (oldest === undefined) break;
      resultCache.delete(oldest);
    }
  }

  function sendCancel(flight: FlightKey): void {
    const args = {
      chat: flight.chat,
      ...(flight.thread !== null ? { thread: flight.thread } : {}),
      last_message_id: flight.lastMessageId,
    };
    try {
      const result = deps.commands.command("chat_next_prompt_cancel", args);
      void Promise.resolve(result).catch(() => {});
    } catch {
      // Cancellation is best effort; the dropped response is still ignored.
    }
  }

  function cancel(): void {
    if (disposed) return;
    generation += 1;
    queuedAccept = false;
    if (suggestion() !== null) setSuggestion(null);
    if (pending()) setPending(false);
    const flight = inflight;
    inflight = null;
    if (flight !== null) sendCancel(flight);
  }

  function resolveCurrent(): { latest: Message; latestHuman: Message | null } | null {
    if (current === null) return null;
    const listed = deps.messages();
    const all =
      listed.length > 0 ? listed : current.replyMessage !== null ? [current.replyMessage] : [];
    const latest = all[all.length - 1] ?? null;
    if (latest === null || latest.id !== current.reply) return null;
    const latestHuman =
      [...all].reverse().find((message) => message.author.kind === "user") ??
      current.latestHuman ??
      null;
    return { latest, latestHuman };
  }

  function canShowForCurrent(): { latest: Message; latestHuman: Message | null } | null {
    if (current === null) return null;
    const account = deps.accountId();
    const chat = deps.chatId();
    const thread = deps.thread() ?? null;
    if (!account || !chat || chat !== current.chat || thread !== current.thread) return null;
    if (!prefOn() || !supports()) return null;
    if (!visibleNow()) return null;
    if (deps.archived() || deps.isBoard?.() === true) return null;
    if (consumedKeys.has(current.key) || dismissedKeys.has(current.key)) return null;
    if (composing() || deps.mentionOpen()) return null;
    if (deps.draft() !== "") return null;
    if (deps.attachmentsCount() !== 0) return null;
    if (deps.busy()) return null;
    if (deps.controlPending?.() === true) return null;
    if (
      deps
        .approvals()
        .some(
          (approval) =>
            isWaitingApproval(approval as Approval) &&
            (approval as { expired?: boolean }).expired !== true,
        )
    ) {
      return null;
    }
    if (
      deps.credentials().some((request) => !isRequestAnswered(request) && request.expired !== true)
    ) {
      return null;
    }
    const questions = deps.questions();
    const questionList = Array.isArray(questions) ? questions : Object.values(questions);
    if (
      questionList.some((question) => !question.decision && !question.expired && !question.closed)
    ) {
      return null;
    }
    const group = deps.group() ?? null;
    if (group !== null) {
      if (thread === null) return null;
    } else if (thread !== null) {
      return null;
    }
    const resolved = resolveCurrent();
    if (resolved === null) return null;
    const { latest, latestHuman } = resolved;
    if (latest.author.kind !== "bot" || latest.text.trim() === "") return null;
    const createdAt = Date.parse(latest.at);
    if (!Number.isFinite(createdAt) || now() - createdAt > FRESH_MS) return null;
    if (latestHuman === null || latestHuman.author.kind !== "user") return null;
    if (latestHuman.author.id !== account) return null;
    if ((latestHuman as { source_channel?: unknown }).source_channel != null) return null;
    return resolved;
  }

  function startRequest(candidate: Candidate): void {
    generation += 1;
    const requestGeneration = generation;
    requestedKey = candidate.key;
    const flight: FlightKey = {
      key: candidate.key,
      cacheKey: cacheKeyFor(candidate),
      chat: candidate.chat,
      thread: candidate.thread,
      lastMessageId: candidate.reply,
    };
    inflight = flight;
    queuedAccept = false;
    setPending(true);
    setSuggestion(null);
    const args = {
      chat: candidate.chat,
      ...(candidate.thread !== null ? { thread: candidate.thread } : {}),
      last_message_id: candidate.reply,
      locale: requestedLocale(),
    };
    let answer: Promise<unknown>;
    try {
      answer = Promise.resolve(deps.commands.command("chat_next_prompt", args));
    } catch {
      if (requestGeneration === generation && inflight?.key === flight.key) {
        inflight = null;
        setPending(false);
      }
      return;
    }
    void answer
      .then((result) => {
        if (disposed || requestGeneration !== generation || inflight?.key !== flight.key) return;
        inflight = null;
        setPending(false);
        const reply = readAnswer(result);
        if (reply === null) {
          queuedAccept = false;
          return;
        }
        resultCache.set(flight.cacheKey, { message: reply.message, cachedAt: now() });
        pruneCache();
        if (canShowForCurrent() === null) {
          queuedAccept = false;
          return;
        }
        if (reply.message === null) {
          queuedAccept = false;
          setSuggestion(null);
          return;
        }
        setSuggestion(reply.message);
        if (queuedAccept) {
          queuedAccept = false;
          if (
            focused() &&
            deps.draft() === "" &&
            !deps.mentionOpen() &&
            !composing() &&
            deps.attachmentsCount() === 0
          ) {
            if (current !== null) consumedKeys.add(current.key);
            setSuggestion(null);
            setAcceptedText(reply.message);
          }
        }
      })
      .catch(() => {
        if (disposed || requestGeneration !== generation || inflight?.key !== flight.key) return;
        inflight = null;
        setPending(false);
        queuedAccept = false;
      });
  }

  function attemptFirstRequest(): void {
    if (disposed || current === null) return;
    if (requestedKey === current.key) return;
    // A Group Thread's local message list may load asynchronously after the
    // run finished event; wait until it actually reaches this reply.
    if (resolveCurrent() === null) return;
    requestedKey = current.key;
    if (canShowForCurrent() === null) {
      if (suggestion() !== null) setSuggestion(null);
      queuedAccept = false;
      return;
    }
    const cached = cachedFor(current);
    if (cached !== null) {
      setSuggestion(cached.message);
      return;
    }
    startRequest(current);
  }

  function restoreCached(): void {
    if (disposed) return;
    if (canShowForCurrent() === null) {
      if (suggestion() !== null) setSuggestion(null);
      queuedAccept = false;
      return;
    }
    if (current === null) return;
    const cached = cachedFor(current);
    setSuggestion(cached?.message ?? null);
  }

  function handleTrigger(trigger: NextPromptTrigger): void {
    if (disposed) return;
    const chat = deps.chatId();
    const thread = deps.thread() ?? null;
    if (!chat || chat !== trigger.chat || thread !== trigger.thread) return;
    const account = deps.accountId() ?? "";
    const key = `${account}|${trigger.chat}|${trigger.thread ?? ""}|${trigger.reply}`;
    if (current?.key !== key) {
      if (suggestion() !== null || pending() || inflight !== null) cancel();
      requestedKey = null;
    }
    current = {
      key,
      chat: trigger.chat,
      thread: trigger.thread,
      reply: trigger.reply,
      botId: trigger.botId,
      latestHuman: trigger.latestHuman,
      replyMessage: trigger.replyMessage,
    };
    attemptFirstRequest();
  }

  function accept(): NextPromptAccept {
    if (disposed) return { handled: false, text: null };
    if (canShowForCurrent() === null) return { handled: false, text: null };
    if (suggestion() !== null && deps.draft() === "" && !deps.mentionOpen() && !composing()) {
      const text = suggestion() as string;
      if (current !== null) consumedKeys.add(current.key);
      queuedAccept = false;
      setSuggestion(null);
      setAcceptedText(text);
      return { handled: true, text };
    }
    if (
      pending() &&
      inflight !== null &&
      current !== null &&
      deps.draft() === "" &&
      !deps.mentionOpen() &&
      !composing() &&
      focused()
    ) {
      queuedAccept = true;
      return { handled: true, text: null };
    }
    return { handled: false, text: null };
  }

  function dismiss(): void {
    if (disposed) return;
    if (current !== null) dismissedKeys.add(current.key);
    cancel();
  }

  function onInput(): void {
    if (disposed) return;
    queuedAccept = false;
    if (suggestion() !== null || pending() || inflight !== null) cancel();
  }

  function onCompositionStart(): void {
    if (disposed) return;
    queuedAccept = false;
    setComposing(true);
    if (suggestion() !== null || pending() || inflight !== null) cancel();
  }

  function onCompositionEnd(): void {
    if (disposed) return;
    setComposing(false);
    restoreCached();
  }

  function onPasteAttachment(): void {
    if (disposed) return;
    queuedAccept = false;
    if (suggestion() !== null || pending() || inflight !== null) cancel();
  }

  function onSend(): void {
    if (disposed) return;
    queuedAccept = false;
    if (current !== null) consumedKeys.add(current.key);
    if (suggestion() !== null || pending() || inflight !== null) cancel();
  }

  function onVisibilityChange(): void {
    documentVisible = isDocumentVisible();
    if (!documentVisible || windowHidden) cancel();
    else restoreCached();
  }

  function onWindowHidden(): void {
    windowHidden = true;
    cancel();
  }

  function onWindowFocus(): void {
    if (!windowHidden) return;
    windowHidden = false;
    documentVisible = isDocumentVisible();
    restoreCached();
  }

  function cleanup(): void {
    if (disposed) return;
    disposed = true;
    unsubscribe();
    if (typeof document !== "undefined") {
      document.removeEventListener("visibilitychange", onVisibilityChange);
    }
    if (typeof window !== "undefined") {
      window.removeEventListener("neha:window-hidden", onWindowHidden);
      window.removeEventListener("focus", onWindowFocus);
    }
    generation += 1;
    queuedAccept = false;
    const flight = inflight;
    inflight = null;
    if (flight !== null) sendCancel(flight);
    setSuggestion(null);
    setPending(false);
    setAcceptedText(null);
  }

  const unsubscribe = subscribeNextPromptRunFinished(handleTrigger);
  if (typeof document !== "undefined") {
    document.addEventListener("visibilitychange", onVisibilityChange);
  }
  if (typeof window !== "undefined") {
    window.addEventListener("neha:window-hidden", onWindowHidden);
    window.addEventListener("focus", onWindowFocus);
  }
  if (getOwner() !== null) onCleanup(cleanup);

  createEffect(
    () => deps.draft(),
    (draft) =>
      untrack(() => {
        if (previousDraft === undefined) {
          previousDraft = draft;
          return;
        }
        if (draft === previousDraft) return;
        previousDraft = draft;
        if (draft !== "") {
          queuedAccept = false;
          if (suggestion() !== null || pending() || inflight !== null) cancel();
        } else {
          restoreCached();
        }
      }),
  );

  createEffect(
    () => `${deps.chatId() ?? ""}|${deps.thread() ?? ""}`,
    (conversation) =>
      untrack(() => {
        if (previousConversation === null) {
          previousConversation = conversation;
          return;
        }
        if (conversation === previousConversation) return;
        previousConversation = conversation;
        current = null;
        requestedKey = null;
        queuedAccept = false;
        cancel();
        setAcceptedText(null);
        setSuggestion(null);
      }),
  );

  createEffect(
    () => prefOn() && supports(),
    (enabled) =>
      untrack(() => {
        if (previousEnabled === undefined) {
          previousEnabled = enabled;
          return;
        }
        if (enabled === previousEnabled) return;
        previousEnabled = enabled;
        if (!enabled) cancel();
        else restoreCached();
      }),
  );

  createEffect(
    () => deps.visible?.() ?? true,
    (visible) =>
      untrack(() => {
        if (previousVisible === undefined) {
          previousVisible = visible;
          return;
        }
        if (visible === previousVisible) return;
        previousVisible = visible;
        if (!visible) cancel();
        else restoreCached();
      }),
  );

  createEffect(
    () => {
      const list = deps.messages();
      return {
        length: list.length,
        lastId: list.length > 0 ? (list[list.length - 1]?.id ?? null) : null,
      };
    },
    ({ lastId }) =>
      untrack(() => {
        if (disposed || current === null) return;
        if (lastId !== current.reply) {
          queuedAccept = false;
          requestedKey = null;
          if (suggestion() !== null || pending() || inflight !== null) cancel();
          return;
        }
        if (requestedKey !== current.key) {
          attemptFirstRequest();
        } else if (inflight === null && suggestion() === null) {
          restoreCached();
        }
      }),
  );

  createEffect(
    () => {
      deps.archived();
      deps.busy();
      deps.approvals();
      deps.credentials();
      deps.questions();
      deps.controlPending?.();
      const blockedByMenu = deps.mentionOpen() || composing();
      const attachments = deps.attachmentsCount();
      return { blockedByMenu, attachments };
    },
    ({ blockedByMenu, attachments }) =>
      untrack(() => {
        if (disposed) return;
        if (blockedByMenu || attachments !== 0) {
          queuedAccept = false;
          if (suggestion() !== null || pending() || inflight !== null) cancel();
          return;
        }
        restoreCached();
      }),
  );

  return {
    suggestion,
    pending,
    focused,
    acceptedText,
    accept,
    dismiss,
    clearAccepted: () => setAcceptedText(null),
    focus: () => {
      if (disposed) return;
      setFocused(true);
    },
    blur: () => {
      if (disposed) return;
      queuedAccept = false;
      setFocused(false);
      restoreCached();
    },
    onInput,
    onCompositionStart,
    onCompositionEnd,
    onPasteAttachment,
    onSend,
    cancel,
    dispose: cleanup,
  };
}
