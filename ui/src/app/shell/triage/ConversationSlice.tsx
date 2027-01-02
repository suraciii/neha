// One triage card: the scrollable tail of the real conversation above, and the
// original native waiting card (or Task notice) below. Hard waits carry no
// reply composer; only summons, blocked Tasks, and failed Tasks open the light
// reply bar.
import { createEffect, createMemo, createSignal, For, onCleanup, Show, untrack } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import { ThreadTaskNotice, type ThreadTaskPresentation } from "@/pages/chat";
import type {
  Account,
  Approval,
  BoardView,
  Bot,
  Card,
  Commands,
  Computer,
  Group,
  GroupApproval,
  Message,
  OutgoingDraftValues,
  QuestionDecision,
  QuestionView,
  TaskView,
  User,
  VaultEntry,
  VaultRequest,
} from "@/shared/api";
import { localSpacePage } from "@/shared/desktop";
import {
  applyDictationRestore,
  DICTATION_WAVE_BAR_FACTORS,
  dictationBarHeight,
  dictationPolishEnabled,
  formatDictationTime,
  insertDictationText,
} from "@/shared/dictation";
import { t } from "@/shared/i18n";
import { isAudienceApproval, messageFiles } from "@/shared/lib/chat";
import { computerCanControl, localComputerNeedsDirectAssistance } from "@/shared/lib/computers";
import { isSoloOwnerBoard, isSoloOwnerContainer } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { timeOfDay } from "@/shared/lib/format";
import type { ActionTarget } from "@/shared/lib/navigation";
import type { CredentialSubmission } from "@/shared/lib/vault";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Markdown, { InlineEntityText } from "@/shared/ui/Markdown";
import { LoadingState } from "@/shared/ui/Spinner";
import {
  createDictation,
  dictationFailureMessageKey,
  dictationNoticeMessageKey,
} from "@/shared/voice";
import {
  ApprovalCard,
  ControlRequestCard,
  CredentialCard,
  GroupApprovalCard,
  MessageCardRenderer,
  QuestionCard,
  type QuestionDraft,
  requestComputerPermissionGuide,
  type TaskRefCardReference,
} from "@/widgets/answer-cards";
import MessageFiles from "@/widgets/message-files";
import { PageCard } from "@/widgets/page-viewer";
import {
  approvalCanLast,
  EXPIRY_SOON_MS,
  machineOwnerFirstUse as sharedMachineOwnerFirstUse,
  type TriageItem,
  triageRoundKey,
} from "./triageQueue";
import { type TriageSliceReader, triageRefOfItem, useTriageSlice } from "./useTriageSlice";
import "@/pages/chat/ui/ThreadView.css";

export interface TriageConversationActions {
  decideApproval(
    entry: Extract<TriageItem["entry"], { kind: "approval" }>,
    approval: GroupApproval,
    allow: boolean,
    lasting: boolean,
    outgoingDraft?: OutgoingDraftValues,
  ): void;
  decideQuestion(
    entry: Extract<TriageItem["entry"], { kind: "question" }>,
    question: QuestionView,
    decision: QuestionDecision,
  ): void;
  saveCredential(
    entry: Extract<TriageItem["entry"], { kind: "credential" }>,
    request: VaultRequest,
    submission: CredentialSubmission,
  ): Promise<string | null>;
  grantCredential(
    entry: Extract<TriageItem["entry"], { kind: "credential" }>,
    request: VaultRequest,
    entryId: string,
    persistent: boolean,
  ): Promise<string | null>;
  declineCredential(
    entry: Extract<TriageItem["entry"], { kind: "credential" }>,
    request: VaultRequest,
  ): Promise<string | null>;
  decideControl(
    entry: Extract<TriageItem["entry"], { kind: "control_request" }>,
    takeControl: boolean,
    localAssistance?: boolean,
  ): void;
  ackSummon(item: TriageItem): void;
  acceptReview(item: TriageItem): void;
  dismissTask(item: TriageItem): void;
  continueTask(item: TriageItem): void;
  sendReply(item: TriageItem, text: string): Promise<void>;
  openFullConversation(): void;
  openPage(page: string): void;
  openTaskRef?(reference: TaskRefCardReference): Promise<string | null> | string | null;
  openAction?(target: ActionTarget): Promise<string | null> | string | null;
  openApprovalsSettings?(): void;
}

export interface ConversationSliceProps {
  item: TriageItem;
  reader: TriageSliceReader;
  commands: Commands;
  account: Account;
  users?: User[];
  bots?: Bot[];
  computers?: Computer[];
  groups?: Group[];
  boards?: BoardView[];
  vaultEntries?: VaultEntry[];
  tasks?: TaskView[];
  pageEvents?: number;
  active?: boolean;
  pending?: boolean;
  offline?: boolean;
  localComputer?: string | null;
  now: number;
  settledLabel?: string | null;
  error?: string | null;
  focusReplyToken?: number;
  onReplyBusyChange?: (busy: boolean) => void;
  onReplyFocusChange?: (focused: boolean) => void;
  // Unsubmitted note/form drafts kept per Question so an automatic card switch
  // never discards the reader's words; returning to the card restores them.
  questionDraft?: (questionId: string) => Partial<QuestionDraft> | undefined;
  onQuestionDraftChange?: (questionId: string, draft: QuestionDraft) => void;
  replyDraft?: (itemKey: string) => string | undefined;
  onReplyDraftChange?: (itemKey: string, text: string) => void;
  outgoingDraft?: (itemKey: string) => Partial<OutgoingDraftValues> | undefined;
  onOutgoingDraftChange?: (itemKey: string, values: OutgoingDraftValues) => void;
  onOpenCredential?: (
    item: TriageItem,
    request: VaultRequest,
    trigger: HTMLButtonElement | undefined,
  ) => void;
  shortcutsEnabled?: () => boolean;
  onTakeOver?: () => void;
  actions: TriageConversationActions;
}

function parseTime(value: string | null | undefined): number | null {
  if (!value) return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : null;
}

function ageLabel(now: number, createdAt: string | null): string | null {
  const at = parseTime(createdAt);
  if (at === null) return null;
  const elapsed = Math.max(0, now - at);
  const minutes = Math.floor(elapsed / 60_000);
  if (minutes < 60) return t("triage.age.minutes", { count: minutes });
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return t("triage.age.hours", { count: hours });
  return t("triage.age.days", { count: Math.floor(hours / 24) });
}

function expiryLabel(now: number, expiresAt: string | null): string | null {
  const deadline = parseTime(expiresAt);
  if (deadline === null) return null;
  const remaining = deadline - now;
  if (remaining > EXPIRY_SOON_MS) return null;
  if (remaining <= 0) return t("triage.expired");
  return t("triage.expiresIn", { minutes: Math.max(1, Math.ceil(remaining / 60_000)) });
}

function placeLabel(item: TriageItem): string {
  if (item.conversationKind === "chat") return t("triage.place.chat");
  return item.conversationName;
}

function kindLabel(item: TriageItem): string {
  switch (item.kind) {
    case "approval":
      return t("boards.request.kind.approval");
    case "question":
      return t("boards.request.kind.question");
    case "credential":
      return t("boards.request.kind.credential");
    case "control_request":
      return t("boards.request.kind.controlRequest");
    case "review":
      return t("triage.kind.review");
    case "blocked":
      return t("triage.kind.blocked");
    case "failed":
      return t("triage.kind.failed");
    case "summon":
      return t("triage.kind.summon");
  }
}

function questionIdOf(item: TriageItem): string | null {
  return item.entry?.kind === "question" ? item.entry.question.question : null;
}

function needsReply(kind: TriageItem["kind"]): boolean {
  return kind === "summon" || kind === "review" || kind === "blocked" || kind === "failed";
}

function TriageReply(props: {
  item: TriageItem;
  commands: Commands;
  offline: boolean;
  focusToken: number;
  initialDraft?: string;
  onDraftChange?: (text: string) => void;
  onTakeOver?: () => void;
  onBusyChange?: (busy: boolean) => void;
  onFocusChange?: (focused: boolean) => void;
  sendReply: (item: TriageItem, text: string) => Promise<void>;
}) {
  const [draft, setDraft] = createSignal(untrack(() => props.initialDraft ?? ""));
  const [sending, setSending] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [restore, setRestore] = createSignal<{
    start: number;
    end: number;
    inserted: string;
    rawText: string;
    value: string;
  } | null>(null);
  let input: HTMLTextAreaElement | undefined;
  let replyTouched = false;
  let pendingSelection: { start: number; end: number } | undefined;
  let lastFocusToken = untrack(() => props.focusToken);

  const voiceSupported = () => {
    const commands = props.commands;
    if (typeof commands.connectionRevision === "function") commands.connectionRevision();
    return typeof commands.supportsVoiceInput === "function" && commands.supportsVoiceInput();
  };
  const micDisabled = () => !voiceSupported() || sending() || props.offline;

  function insertDictated(text: string, info: { rawText: string; polished: boolean }) {
    const selection = pendingSelection;
    pendingSelection = undefined;
    const current = draft();
    const insertion = insertDictationText(current, text, selection?.start, selection?.end);
    props.onTakeOver?.();
    setDraft(insertion.value);
    props.onDraftChange?.(insertion.value);
    if (info.polished && info.rawText !== text) {
      setRestore({
        start: insertion.start,
        end: insertion.start + text.length,
        inserted: text,
        rawText: info.rawText,
        value: insertion.value,
      });
    } else {
      setRestore(null);
    }
    queueMicrotask(() => {
      if (!input) return;
      input.focus();
      input.setSelectionRange(insertion.caret, insertion.caret);
    });
  }

  const dictation = createDictation({
    voiceSupported,
    polishEnabled: () => dictationPolishEnabled(),
    onInsert: insertDictated,
  });
  const dictating = () => {
    const phase = dictation.phase();
    return phase === "starting" || phase === "recording" || phase === "transcribing";
  };
  const dictationNotice = () => {
    const failure = dictation.failure();
    return failure !== null && dictation.phase() !== "failed" ? failure : null;
  };
  const dictationFailure = () => {
    const failure = dictation.failure();
    return failure !== null && dictation.phase() === "failed" ? failure : null;
  };

  function beginDictation() {
    if (micDisabled()) return;
    pendingSelection =
      replyTouched && input ? { start: input.selectionStart, end: input.selectionEnd } : undefined;
    setRestore(null);
    void dictation.toggle();
  }

  function restoreDictation() {
    const info = restore();
    if (info === null) return;
    setRestore(null);
    const restored = applyDictationRestore(draft(), info);
    if (restored === null) return;
    props.onTakeOver?.();
    setDraft(restored.value);
    props.onDraftChange?.(restored.value);
    queueMicrotask(() => {
      if (!input) return;
      input.focus();
      input.setSelectionRange(restored.caret, restored.caret);
    });
  }

  const onHidden = () => {
    void dictation.cancel();
  };
  const onVisibility = () => {
    if (document.hidden) onHidden();
  };
  document.addEventListener("visibilitychange", onVisibility);
  window.addEventListener("neha:window-hidden", onHidden);
  onCleanup(() => {
    document.removeEventListener("visibilitychange", onVisibility);
    window.removeEventListener("neha:window-hidden", onHidden);
    props.onBusyChange?.(false);
    props.onFocusChange?.(false);
    dictation.dispose();
  });

  createEffect(
    () => props.focusToken,
    (token) => {
      if (token === lastFocusToken) return;
      lastFocusToken = token;
      input?.focus();
    },
  );

  const placeholder = () => {
    if (props.item.kind === "failed") return t("triage.reply.task");
    if (props.item.kind === "blocked") return t("boards.threadPlaceholder");
    if (props.item.conversationKind === "chat") {
      return t("chat.placeholder", { name: props.item.botName });
    }
    return t("triage.reply.summon");
  };

  async function send(): Promise<void> {
    const text = draft().trim();
    if (text === "" || sending() || props.offline) return;
    setSending(true);
    setError(null);
    props.onBusyChange?.(true);
    try {
      await props.sendReply(props.item, text);
      setDraft("");
      setRestore(null);
      props.onDraftChange?.("");
    } catch (reason) {
      setError(messageFor(reason));
    } finally {
      setSending(false);
      props.onBusyChange?.(false);
    }
  }

  function onKeyDown(event: KeyboardEvent & { currentTarget: HTMLTextAreaElement }) {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.key === "Escape" && dictating()) {
      event.preventDefault();
      event.stopPropagation();
      void dictation.cancel();
      return;
    }
    if (event.key !== "Enter" || event.shiftKey || event.altKey) return;
    event.preventDefault();
    void send();
  }

  return (
    <div class="triage__reply" data-triage-no-swipe data-triage-reply>
      <Show when={error()}>
        {(said) => (
          <div class="triage__reply-error" role="alert">
            <span>{t("triage.reply.failed")}</span>
            <span class="triage__reply-error-detail">{said()}</span>
            <button
              type="button"
              class="triage__reply-retry"
              disabled={sending() || props.offline}
              onClick={() => void send()}
            >
              {t("triage.retry")}
            </button>
          </div>
        )}
      </Show>
      <Show when={dictationNotice() || restore() !== null}>
        <div class="triage__dictation-note" role="status">
          <Show when={dictationNotice()}>
            {(item) => <p>{t(dictationNoticeMessageKey(item()))}</p>}
          </Show>
          <Show when={restore() !== null}>
            <button type="button" class="triage__link-button" onClick={restoreDictation}>
              {t("chatActions.dictation.restore")}
            </button>
          </Show>
        </div>
      </Show>
      <Show when={dictationFailure()}>
        {(item) => (
          <div class="triage__dictation-failure">
            <p role="alert">{t(dictationFailureMessageKey(item()))}</p>
            <Show when={dictation.retryPending()}>
              <button
                type="button"
                class="triage__link-button"
                disabled={dictation.phase() === "transcribing"}
                onClick={() => void dictation.retry()}
              >
                {t("chatActions.dictation.retry")}
              </button>
            </Show>
          </div>
        )}
      </Show>
      <Show
        when={!dictating()}
        fallback={
          <div class="triage__dictation">
            <IconButton
              icon="x"
              size="sm"
              shape="circle"
              variant="quiet"
              label={t("chatActions.dictation.cancel")}
              onClick={() => void dictation.cancel()}
            />
            <div class="triage__dictation-body">
              <Show when={dictation.phase() === "transcribing"}>
                <span class="triage__dictation-line">
                  {t("chatActions.dictation.transcribing")}
                </span>
              </Show>
              <Show when={dictation.phase() === "starting"}>
                <span class="triage__dictation-line">{t("chatActions.dictation.preparing")}</span>
              </Show>
              <Show when={dictation.phase() === "recording"}>
                <span class="triage__dictation-time">
                  {formatDictationTime(dictation.elapsedMs())}
                </span>
                <span class="triage__dictation-wave" aria-hidden="true">
                  <For each={DICTATION_WAVE_BAR_FACTORS}>
                    {(factor) => (
                      <i style={{ height: dictationBarHeight(dictation.level(), factor) }} />
                    )}
                  </For>
                </span>
              </Show>
              <Show when={dictation.partial() !== ""}>
                <span class="triage__dictation-partial">{dictation.partial()}</span>
              </Show>
            </div>
            <Show when={dictation.phase() === "recording" || dictation.phase() === "starting"}>
              <IconButton
                icon="check"
                size="sm"
                shape="circle"
                variant="primary"
                label={t("chatActions.dictation.done")}
                onClick={() => void dictation.stop()}
              />
            </Show>
          </div>
        }
      >
        <div class="triage__reply-composer">
          <textarea
            ref={input}
            class="triage__reply-input"
            name="triage_reply"
            rows={1}
            maxlength={4000}
            value={draft()}
            placeholder={placeholder()}
            aria-label={placeholder()}
            disabled={sending() || props.offline}
            onFocus={() => {
              replyTouched = true;
              props.onFocusChange?.(true);
            }}
            onBlur={() => props.onFocusChange?.(false)}
            onInput={(event) => {
              replyTouched = true;
              props.onTakeOver?.();
              setDraft(event.currentTarget.value);
              props.onDraftChange?.(event.currentTarget.value);
              if (error() !== null) setError(null);
            }}
            onKeyDown={onKeyDown}
          />
          <Show when={voiceSupported()}>
            <IconButton
              icon="mic"
              size="sm"
              shape="circle"
              variant="quiet"
              label={t("chatActions.dictation.start")}
              disabled={micDisabled()}
              onClick={beginDictation}
            />
          </Show>
          <IconButton
            icon="arrow-up"
            size="sm"
            shape="circle"
            variant="primary"
            label={sending() ? t("boards.threadSending") : t("triage.reply.send")}
            disabled={sending() || props.offline || draft().trim() === ""}
            loading={sending()}
            onClick={() => void send()}
          />
        </div>
        <p class="triage__reply-hint">{t("triage.swipeSkip")}</p>
      </Show>
    </div>
  );
}

export default function ConversationSlice(props: ConversationSliceProps) {
  const ref = () => triageRefOfItem(props.item);
  const { slice, loadEarlier } = useTriageSlice(ref, props.reader);
  const [scrolled, setScrolled] = createSignal(false);
  let sliceEl: HTMLDivElement | undefined;
  let earlierAnchor: { height: number; top: number } | null = null;
  let anchoredKey = "";
  let anchoredMessages: readonly Message[] | null = null;

  const entry = () => (props.item.entry?.kind === "approval" ? props.item.entry : null);
  const approval = createMemo(() => entry()?.approval ?? null);
  const audience = createMemo(() => {
    const card = approval();
    return card !== null && isAudienceApproval(card) ? card : null;
  });
  const fullApproval = createMemo(() => {
    const card = approval();
    return card !== null && !isAudienceApproval(card) ? card : null;
  });
  const draftEditable = () => {
    if (typeof props.commands.connectionRevision === "function")
      props.commands.connectionRevision();
    return props.commands.supportsOutgoingDraftEdits?.() ?? false;
  };

  const botPicture = () =>
    props.bots?.find((bot) => bot.id === props.item.botId)?.picture ?? undefined;
  const userName = (id: string | null | undefined): string | null => {
    if (id === null || id === undefined) return null;
    return props.users?.find((user) => user.id === id)?.display_name ?? null;
  };
  const boardFor = (id: string) => props.boards?.find((board) => board.board === id) ?? null;
  function machineOwnerFirstUse(card: Approval): boolean {
    return sharedMachineOwnerFirstUse(card, props.computers, props.account.id);
  }

  function cardLasting(card: Approval): boolean {
    const source = props.item.entry;
    if (source?.kind !== "approval") return false;
    return approvalCanLast(source, card, props.boards ?? [], props.bots, props.account.id);
  }

  function approvalIsShared(): boolean {
    const source = props.item.entry;
    if (source?.kind !== "approval") return false;
    if (source.conversation === null) {
      const board = source.conversationId ? boardFor(source.conversationId) : null;
      return board === null || !isSoloOwnerBoard(board, props.account.id);
    }
    if ("members" in source.conversation) {
      return !isSoloOwnerContainer(source.conversation, props.account.id);
    }
    return false;
  }

  function canControlTakeover(): boolean {
    const bot = props.bots?.find((known) => known.id === props.item.botId) ?? null;
    const computer = props.computers?.find((known) => known.id === bot?.computer) ?? null;
    return computerCanControl(computer, bot, props.account.id, props.localComputer);
  }

  function localAssistanceTakeover(): boolean {
    const bot = props.bots?.find((known) => known.id === props.item.botId) ?? null;
    const computer = props.computers?.find((known) => known.id === bot?.computer) ?? null;
    const source = props.item.entry;
    const accepted = source?.kind === "control_request" && source.wait.answer === "take_control";
    return localComputerNeedsDirectAssistance(
      computer,
      bot,
      props.account.id,
      props.localComputer,
      localSpacePage(),
      accepted,
    );
  }

  const taskPresentation = (): ThreadTaskPresentation => {
    const failed = props.item.kind === "failed";
    return {
      placement: "notice",
      labelKey: failed ? "boards.task.failed" : "boards.task.blocked",
      state: props.item.taskRequest?.state ?? (failed ? "in_progress" : "blocked"),
      icon: "alert",
      reason: props.item.summary || undefined,
      tone: "danger",
    };
  };

  const summonMessageId = () => {
    if (props.item.source !== "summon") return null;
    const messages = slice()?.messages ?? [];
    if (
      props.item.focusMessageId &&
      messages.some((message) => message.id === props.item.focusMessageId)
    ) {
      return props.item.focusMessageId;
    }
    const lastBot = [...messages].reverse().find((message) => message.author.kind === "bot");
    return lastBot?.id ?? null;
  };

  const activeQuestionId = () =>
    props.item.entry?.kind === "question" ? props.item.entry.question.question : null;
  const isActiveQuestionMessage = (message: Message): boolean => {
    if (message.card?.kind !== "question") return false;
    const active = activeQuestionId();
    if (active === null) return false;
    return (
      message.card.question === active ||
      (props.item.focusMessageId !== null && message.id === props.item.focusMessageId)
    );
  };
  const visibleMessages = () => {
    const messages = slice()?.messages ?? [];
    return messages.filter((message) => {
      if (messageFiles(message).length > 0) return true;
      if (isActiveQuestionMessage(message)) return false;
      if (message.text.trim() !== "") return true;
      return messageCard(message) !== null;
    });
  };

  const messageCard = (message: Message): Card | null => {
    const card = message.card ?? null;
    if (card === null || card.kind === "question") return null;
    return card;
  };

  const createdLabel = () => ageLabel(props.now, props.item.createdAt);
  const deadlineLabel = () => expiryLabel(props.now, props.item.expiresAt);
  const expiring = () => deadlineLabel() !== null;

  async function loadMore(): Promise<void> {
    if (!sliceEl) return;
    const current = slice();
    if (!current?.hasEarlier || current.loadingEarlier) return;
    earlierAnchor = { height: sliceEl.scrollHeight, top: sliceEl.scrollTop };
    const loaded = await loadEarlier();
    if (!loaded) earlierAnchor = null;
  }

  createEffect(
    () => ({
      key: props.item.key,
      loaded: slice()?.loaded === true,
      loading: slice()?.loading === true,
      loadingEarlier: slice()?.loadingEarlier === true,
      messages: slice()?.messages,
    }),
    ({ key, loaded, loading, loadingEarlier, messages }) => {
      if (!loaded || messages === undefined) return;
      if (anchoredKey !== key) {
        // A cached tail paints immediately even while its background refresh
        // runs; an empty loading state waits for its first real page.
        if (loading && messages.length === 0) return;
        anchoredKey = key;
        anchoredMessages = messages;
        earlierAnchor = null;
        setScrolled(false);
        queueMicrotask(() => {
          if (sliceEl && anchoredKey === key) {
            sliceEl.scrollTop = sliceEl.scrollHeight;
            setScrolled(false);
          }
        });
        return;
      }
      // Loading an earlier page changes loadingEarlier before the merged
      // messages arrive; keep the saved scroll anchor until they do.
      if (loadingEarlier) return;
      if (earlierAnchor !== null && sliceEl && messages !== anchoredMessages) {
        const anchor = earlierAnchor;
        earlierAnchor = null;
        sliceEl.scrollTop = anchor.top + (sliceEl.scrollHeight - anchor.height);
        anchoredMessages = messages;
        return;
      }
      anchoredMessages = messages;
    },
  );

  function messageAuthor(message: Message): { name: string; picture?: Bot["picture"] } {
    if (message.author.kind === "user") {
      const name =
        message.author.id === props.account.id
          ? props.account.display_name
          : (userName(message.author.id) ?? t("group.member"));
      return { name };
    }
    const known = props.bots?.find((bot) => bot.id === message.author.id);
    return {
      name: known?.name ?? (message.author.id === props.item.botId ? props.item.botName : "Bot"),
      picture: known?.picture,
    };
  }

  return (
    <article
      class="triage__slide"
      data-triage-card={props.item.key}
      data-triage-kind={props.item.kind}
      aria-label={props.item.title}
    >
      <header class="triage__identity">
        <BotAvatar
          name={props.item.botName}
          picture={botPicture()}
          state="waiting"
          showDot={false}
          size="sm"
        />
        <div class="triage__identity-copy">
          <h2 class="triage__title">{props.item.title}</h2>
          <p class="triage__by">
            <span>{props.item.botName}</span>
            <span aria-hidden="true">·</span>
            <span>{placeLabel(props.item)}</span>
          </p>
        </div>
        <div class="triage__identity-meta">
          <Show when={expiring() ? deadlineLabel() : createdLabel()}>
            {(label) => (
              <span class={expiring() ? "triage__time triage__time--soon" : "triage__time"}>
                <Icon name="clock" size="sm" />
                <span>{label()}</span>
              </span>
            )}
          </Show>
          <button
            type="button"
            class="triage__full triage__full--desktop"
            data-triage-full-desktop
            onClick={() => props.actions.openFullConversation()}
          >
            <Icon name="arrow-up-right" size="sm" />
            <span>{t("triage.fullChat")}</span>
          </button>
        </div>
      </header>

      <div class="triage__reading">
        <div class="triage__history">
          <Show when={slice()?.hasEarlier}>
            <button
              type="button"
              class="triage__earlier"
              disabled={slice()?.loadingEarlier === true}
              onClick={() => void loadMore()}
            >
              <Icon name="chevron-up" size="sm" />
              <span>
                {slice()?.loadingEarlier === true
                  ? t("chat.loadEarlier")
                  : t("triage.scrollEarlier")}
              </span>
            </button>
          </Show>
          <section
            ref={sliceEl}
            class={`triage__slice${scrolled() ? " triage__slice--scrolled" : ""}`}
            aria-label={t("triage.tailLabel")}
            // biome-ignore lint/a11y/noNoninteractiveTabindex: the transcript scroll region takes focus so keyboard users can scroll the conversation.
            tabindex={0}
            onScroll={(event) => {
              const element = event.currentTarget;
              setScrolled(element.scrollTop > 4);
              if (
                element.scrollTop <= 24 &&
                slice()?.hasEarlier === true &&
                slice()?.loadingEarlier !== true
              ) {
                void loadMore();
              }
            }}
          >
            <Show when={slice()?.error && (slice()?.messages.length ?? 0) > 0}>
              {(said) => (
                <p class="triage__slice-error" role="alert">
                  {said()}
                </p>
              )}
            </Show>
            <Show
              when={slice() !== undefined && !(slice()?.loading === true && !slice()?.loaded)}
              fallback={
                <div class="triage__slice-loading">
                  <LoadingState label={t("common.loading")} />
                </div>
              }
            >
              <Show when={slice()?.error && (slice()?.messages.length ?? 0) === 0}>
                {(said) => (
                  <div class="triage__slice-error" role="alert">
                    <span>{said()}</span>
                    <button
                      type="button"
                      class="triage__link-button"
                      onClick={() => props.reader.ensure(ref(), { force: true })}
                    >
                      {t("triage.retry")}
                    </button>
                  </div>
                )}
              </Show>
              <ol class="triage__messages">
                <For each={visibleMessages()}>
                  {(message) => {
                    const author = () => messageAuthor(message);
                    const isBot = () => message.author.kind === "bot";
                    const isChat = () => props.item.conversationKind === "chat";
                    const isSummon = () => summonMessageId() === message.id;
                    const files = () => messageFiles(message);
                    return (
                      <li
                        class={`triage__message ${
                          isBot() ? "triage__message--bot" : "triage__message--user"
                        }${isSummon() ? " triage__message--summon" : ""}${
                          isChat() ? " triage__message--chat" : ""
                        }`}
                        data-message-id={message.id}
                      >
                        <Show when={!isChat()}>
                          <div class="triage__message-head">
                            <Show when={isBot()}>
                              <BotAvatar
                                name={author().name}
                                picture={author().picture}
                                state="idle"
                                showDot={false}
                                size="sm"
                              />
                            </Show>
                            <span class="triage__message-author">{author().name}</span>
                            <time class="triage__message-time" datetime={message.at}>
                              {timeOfDay(message.at)}
                            </time>
                          </div>
                        </Show>
                        <div class="triage__bubble">
                          <Show
                            when={isBot()}
                            fallback={
                              <Show when={message.text.trim() !== ""}>
                                <p class="triage__message-text">
                                  <InlineEntityText text={message.text} />
                                </p>
                              </Show>
                            }
                          >
                            <Show
                              when={message.text.trim() !== "" && !isActiveQuestionMessage(message)}
                            >
                              <Markdown text={message.text} />
                            </Show>
                          </Show>
                          <Show when={messageCard(message)}>
                            {(card) => (
                              <Show
                                when={card().kind === "page"}
                                fallback={
                                  <MessageCardRenderer
                                    card={card()}
                                    messageId={message.id}
                                    files={slice()?.files ?? {}}
                                    tasks={props.tasks}
                                    taskStatus={message.task_status ?? null}
                                    messageAt={message.at}
                                    groups={props.groups}
                                    boards={props.boards}
                                    currentGroupId={props.item.conversationId}
                                    currentThreadId={props.item.threadId ?? null}
                                    onOpenTaskDetail={props.actions.openTaskRef}
                                    canPromote={false}
                                    onOpenTaskRef={props.actions.openTaskRef}
                                    onOpenAction={props.actions.openAction}
                                    onOpenPage={(page) => props.actions.openPage(page)}
                                  />
                                }
                              >
                                <PageCard
                                  card={card()}
                                  commands={props.commands}
                                  pageEvents={props.pageEvents ?? 0}
                                  onOpen={(page) => props.actions.openPage(page)}
                                />
                              </Show>
                            )}
                          </Show>
                          <Show when={files().length > 0}>
                            <MessageFiles
                              ids={files()}
                              files={slice()?.files ?? {}}
                              messageId={message.id}
                              chatId={props.item.conversationId}
                            />
                          </Show>
                        </div>
                        <Show when={isChat()}>
                          <time class="triage__message-time" datetime={message.at}>
                            {timeOfDay(message.at)}
                          </time>
                        </Show>
                      </li>
                    );
                  }}
                </For>
              </ol>
            </Show>
          </section>
        </div>

        <section class="triage__request" aria-label={kindLabel(props.item)}>
          <Show when={props.item.entry?.kind === "question" ? props.item.entry.question : null}>
            {(question) => (
              <QuestionCard
                question={question()}
                text={question().input.text}
                viewer={props.account.id}
                canAnswer={question().can_answer !== false}
                waitDirect={question().direct ?? question().acting === props.account.id}
                closed={question().closed}
                direct={props.item.conversationKind === "chat"}
                inactive={props.active === false}
                shortcutsEnabled={props.shortcutsEnabled}
                offline={props.offline === true}
                actingName={
                  userName(question().acting) ??
                  userName(props.item.entry?.waitingOn) ??
                  t("group.member")
                }
                pending={props.pending === true}
                initialDraft={(() => {
                  const questionId = untrack(() => questionIdOf(props.item));
                  return questionId === null ? undefined : props.questionDraft?.(questionId);
                })()}
                onDraftChange={(draft) => {
                  const questionId = untrack(() => questionIdOf(props.item));
                  if (questionId !== null) props.onQuestionDraftChange?.(questionId, draft);
                }}
                onTakeOver={props.onTakeOver}
                onDecide={(card, decision) => {
                  const source = props.item.entry;
                  if (source?.kind === "question") {
                    props.actions.decideQuestion(source, card, decision);
                  }
                }}
              />
            )}
          </Show>

          <Show when={approval()}>
            {(_card) => (
              <Show
                when={audience()}
                fallback={
                  <Show when={fullApproval()}>
                    {(full) => (
                      <ApprovalCard
                        approval={full()}
                        botName={props.item.botName}
                        botPicture={botPicture()}
                        computers={props.computers}
                        group={approvalIsShared()}
                        machineOwnerFirstUse={machineOwnerFirstUse(full())}
                        homeComputer={
                          props.bots?.find((bot) => bot.id === full().bot)?.computer ?? null
                        }
                        onOpenApprovalsSettings={props.actions.openApprovalsSettings}
                        onPermissionGuide={(approval, permission) =>
                          requestComputerPermissionGuide(props.commands, approval, permission)
                        }
                        canLasting={cardLasting(full())}
                        pending={props.pending === true}
                        offline={props.offline === true}
                        draftEditable={draftEditable()}
                        draftEditableCheck={draftEditable}
                        initialDraft={props.outgoingDraft?.(triageRoundKey(props.item))}
                        onDraftChange={(values) =>
                          props.onOutgoingDraftChange?.(triageRoundKey(props.item), values)
                        }
                        onTakeOver={props.onTakeOver}
                        onDecide={(decided, allow, lasting, outgoingDraft) => {
                          const source = props.item.entry;
                          if (source?.kind === "approval") {
                            props.actions.decideApproval(
                              source,
                              decided,
                              allow,
                              lasting,
                              outgoingDraft,
                            );
                          }
                        }}
                      />
                    )}
                  </Show>
                }
              >
                {(aud) => (
                  <GroupApprovalCard
                    approval={aud()}
                    botName={props.item.botName}
                    botPicture={botPicture()}
                    viewer={props.account.id}
                    waitingName={userName(props.item.entry?.waitingOn) ?? t("group.member")}
                    canAnswer={aud().can_answer !== false}
                    pending={props.pending === true}
                    offline={props.offline === true}
                    draftEditable={draftEditable()}
                    draftEditableCheck={draftEditable}
                    initialDraft={props.outgoingDraft?.(triageRoundKey(props.item))}
                    onDraftChange={(values) =>
                      props.onOutgoingDraftChange?.(triageRoundKey(props.item), values)
                    }
                    onTakeOver={props.onTakeOver}
                    computers={props.computers}
                    onPermissionGuide={(approval, permission) =>
                      requestComputerPermissionGuide(props.commands, approval, permission)
                    }
                    onDecide={(decided, allow, outgoingDraft, lasting) => {
                      const source = props.item.entry;
                      if (source?.kind === "approval") {
                        props.actions.decideApproval(
                          source,
                          decided,
                          allow,
                          lasting === true,
                          outgoingDraft,
                        );
                      }
                    }}
                  />
                )}
              </Show>
            )}
          </Show>

          <Show when={props.item.entry?.kind === "credential" ? props.item.entry.request : null}>
            {(request) => (
              <CredentialCard
                request={request()}
                botName={props.item.botName}
                botPicture={botPicture()}
                group={props.item.conversationKind !== "chat"}
                entries={props.vaultEntries}
                pending={props.pending === true}
                offline={props.offline === true}
                showInlineDecline
                onOpen={
                  props.onOpenCredential === undefined
                    ? undefined
                    : (trigger) => props.onOpenCredential?.(props.item, request(), trigger)
                }
                onTakeOver={props.onTakeOver}
                onSave={(card, submission) => {
                  const source = props.item.entry;
                  if (source?.kind === "credential") {
                    return props.actions.saveCredential(source, card, submission);
                  }
                  return Promise.resolve(null);
                }}
                onGrant={(card, entryId, persistent) => {
                  const source = props.item.entry;
                  if (source?.kind === "credential") {
                    return props.actions.grantCredential(source, card, entryId, persistent);
                  }
                  return Promise.resolve(null);
                }}
                onDecline={(card) => {
                  const source = props.item.entry;
                  if (source?.kind === "credential") {
                    return props.actions.declineCredential(source, card);
                  }
                  return Promise.resolve(null);
                }}
              />
            )}
          </Show>

          <Show when={props.item.entry?.kind === "control_request" ? props.item.entry : null}>
            {(source) => (
              <ControlRequestCard
                botName={props.item.botName}
                botPicture={botPicture()}
                waitId={source().wait.request ?? source().run}
                text={source().wait.text ?? null}
                accepted={source().wait.answer === "take_control"}
                pending={props.pending === true}
                offline={props.offline === true}
                canControl={canControlTakeover()}
                localAssistance={localAssistanceTakeover()}
                onDecide={(takeControl, localAssistance) =>
                  props.actions.decideControl(source(), takeControl, localAssistance)
                }
              />
            )}
          </Show>

          <Show when={props.item.source === "task_request" && props.item.taskRequest}>
            {(request) => (
              <div class="triage__task-notice">
                <ThreadTaskNotice
                  presentation={taskPresentation()}
                  taskId={request().task}
                  kind="notice"
                  action={
                    props.item.kind === "failed"
                      ? {
                          labelKey:
                            props.item.botId !== null ? "chat.activity.continue" : "task.retry",
                          tone: "primary",
                          disabled: props.pending === true || props.offline === true,
                          onClick: () => props.actions.continueTask(props.item),
                        }
                      : undefined
                  }
                />
              </div>
            )}
          </Show>

          <Show
            when={
              props.item.source === "summon" &&
              props.item.kind === "blocked" &&
              props.item.summon &&
              (props.item.summon.tasks?.length ?? 0) > 0
            }
          >
            <div class="triage__task-notice">
              <ThreadTaskNotice
                presentation={taskPresentation()}
                taskId={props.item.summon?.tasks?.[0] ?? ""}
                kind="notice"
              />
            </div>
          </Show>

          <Show when={props.item.source === "summon" && props.item.summon}>
            <div class="triage__ack-row">
              <Show
                when={props.item.kind === "review" && (props.item.summon?.tasks?.length ?? 0) > 0}
              >
                <button
                  type="button"
                  class="triage__ack triage__ack--accept"
                  disabled={props.pending === true || props.offline === true}
                  onClick={() => props.actions.acceptReview(props.item)}
                >
                  <Icon name="check" size="sm" />
                  <span>{t("triage.accept")}</span>
                </button>
              </Show>
              <button
                type="button"
                class="triage__ack"
                disabled={props.pending === true || props.offline === true}
                onClick={() => props.actions.ackSummon(props.item)}
              >
                <Icon name="check" size="sm" />
                <span>{t("triage.ack")}</span>
              </button>
            </div>
          </Show>

          <Show
            when={
              props.item.source === "task_request" &&
              props.item.kind === "blocked" &&
              props.item.taskRequest
            }
          >
            <div class="triage__ack-row">
              <button
                type="button"
                class="triage__ack"
                disabled={props.pending === true || props.offline === true}
                onClick={() => props.actions.dismissTask(props.item)}
              >
                <Icon name="check" size="sm" />
                <span>{t("triage.ack")}</span>
              </button>
            </div>
          </Show>

          <Show when={props.settledLabel}>
            {(label) => (
              <p class="triage__settled" role="status">
                <Icon name="check" size="sm" />
                <span>{label()}</span>
              </p>
            )}
          </Show>

          <Show when={props.error}>
            {(said) => (
              <p class="triage__card-error" role="alert">
                {said()}
              </p>
            )}
          </Show>

          <Show when={needsReply(props.item.kind)}>
            <TriageReply
              item={props.item}
              commands={props.commands}
              offline={props.offline === true}
              focusToken={props.focusReplyToken ?? 0}
              initialDraft={props.replyDraft?.(triageRoundKey(props.item))}
              onDraftChange={(text) => props.onReplyDraftChange?.(triageRoundKey(props.item), text)}
              onTakeOver={props.onTakeOver}
              onBusyChange={props.onReplyBusyChange}
              onFocusChange={props.onReplyFocusChange}
              sendReply={props.actions.sendReply}
            />
          </Show>
        </section>
      </div>
    </article>
  );
}
