import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import { spaceEndpoints } from "@/generated/endpoints";
import type {
  Account,
  Approval,
  ApprovalAudienceView,
  AttentionEntry,
  BoardTaskOutcome,
  BoardView,
  Bot,
  Commands,
  Computer,
  ComputerUpdateNotice,
  ControlDecision,
  Group,
  OutcomeFile,
  OutgoingDraft,
  QuestionDecision,
  QuestionView,
  User,
  VaultEntry,
} from "@/shared/api";
import {
  localSpacePage,
  openSpaceFileInDesktop,
  localComputerId as readLocalComputerId,
  saveSpaceFileAsInDesktop,
  spacePageBridge,
} from "@/shared/desktop";
import { locale, t } from "@/shared/i18n";
import {
  approvalNoticeKind,
  isAudienceApproval,
  outgoingDraftSourceLabel,
} from "@/shared/lib/chat";
import {
  computerCanControl,
  computerUpdateAvailableHint,
  computerUpdateReason,
  computerUpdateStatusLabel,
  localComputerNeedsDirectAssistance,
} from "@/shared/lib/computers";
import {
  type AttentionGroups,
  attentionId,
  isSoloOwnerBoard,
  isSoloOwnerContainer,
  projectAttentionGroups,
} from "@/shared/lib/domain";
import { localizedFailureCopy, messageFor } from "@/shared/lib/errors";
import { escapeControls } from "@/shared/lib/format";
import { type CredentialSubmission, submitCredentialAnswer } from "@/shared/lib/vault";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import EmptyState from "@/shared/ui/EmptyState";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import {
  ApprovalCard,
  ControlRequestCard,
  CredentialCard,
  GroupApprovalCard,
  OutgoingDraftCard,
  QuestionCard,
  requestComputerPermissionGuide,
} from "@/widgets/answer-cards";
import "./BoardRequestsSheet.css";

// How long one handled row shows its "Handled" line before it leaves.
const SETTLED_MS = 1_000;
// The controls Enter, Tab, and the arrow keys move between inside one row.
const FOCUSABLE =
  "button:not([disabled]), a[href], textarea:not([disabled]), input:not([disabled]), select:not([disabled])";

interface SettledRow {
  key: string;
  title: string;
  message: string;
  group: "waiting" | "retryable";
}

interface BoardRequestsSheetProps {
  entries: AttentionEntry[];
  // Recently finished Board Task outcomes the Space named as unread.
  outcomes: BoardTaskOutcome[];
  boards: BoardView[];
  groups?: Group[];
  // The shared action projection built by the shell. When omitted, the sheet
  // derives the same projection from its own lists.
  attentionGroups?: AttentionGroups;
  users?: User[];
  bots?: Bot[];
  computers?: Computer[];
  // Local Computers the Space's attention_list says need an update or have
  // one available. Only UpdateRequired asks for attention; an available one
  // is listed quietly.
  computerUpdates?: ComputerUpdateNotice[];
  account: Account;
  commands: Commands;
  vaultEntries?: VaultEntry[];
  // Opens Settings → Approvals from an Approval Card's settings link.
  onOpenApprovalsSettings?: () => void;
  // Opens one Board request in its authoritative Task Thread.
  onOpen: (board: string, request: string) => void;
  // Opens the Conversation that holds a Chat or Group request, so the reader
  // can edit an outgoing draft there.
  onOpenConversation?: (entry: AttentionEntry) => void;
  // Opens a finished Task's Board Thread.
  onOpenOutcome: (outcome: BoardTaskOutcome) => void;
  // Opens one delivered Page in the viewer its source owns.
  onOpenPage?: (page: string, outcome: BoardTaskOutcome) => void;
  // Opens one Computer's Settings detail page.
  onOpenComputer?: (computer: string) => void;
  // Asks the page to reread the authoritative attention list.
  onChanged: () => void;
  // Marks the recent outcomes the sheet showed seen.
  onMarkSeen?: () => void;
  // Hands a takeover answer to the page's own screen-claim flow. It rejects
  // when the Space no longer holds the request or the Chat cannot be opened.
  onControlRequest?: (
    bot: string,
    run: string,
    request: string,
    decision: ControlDecision,
  ) => Promise<void> | void;
  onClose: () => void;
}

// The Space's one on-demand waiting sheet: every request that waits for this
// User across Chats, Groups, and Boards, plus the recent finished Board Tasks
// the User has not seen. Every row answers in place through the same commands
// and Cards its own surface uses; the Space stays the authority on who may
// answer and what an answer settles. The entry point is hidden at zero, so an
// empty Space shows no inbox anywhere.
export default function BoardRequestsSheet(props: BoardRequestsSheetProps) {
  let root: HTMLDivElement | undefined;
  const [busy, setBusy] = createSignal<Record<string, true>>({});
  const [answered, setAnswered] = createSignal<Record<string, true>>({});
  const [settled, setSettled] = createSignal<SettledRow[]>([]);
  const [error, setError] = createSignal<string | null>(null);
  const [fileBusy, setFileBusy] = createSignal<string | null>(null);
  const [fileNotice, setFileNotice] = createSignal<string | null>(null);
  const [localComputer, setLocalComputer] = createSignal<string | null | undefined>(undefined);
  const [loadedComputers, setLoadedComputers] = createSignal<Computer[] | undefined>(undefined);
  let computersRequested = false;
  let disposed = false;
  const timers = new Set<number>();
  const localizedPreview = (raw: string) => {
    const copy = localizedFailureCopy(
      raw,
      undefined,
      locale(),
      props.account.role === "owner" || props.account.role === "admin",
    );
    return copy === null ? raw : t(copy.key, copy.params);
  };

  // The Sheet can open over a Chat, whose own page has not read the Computer
  // list yet. Read it once so machine names, the first-use answer, and takeover
  // control use the same inventory a Board or Group Thread would.
  const computers = () => {
    const known = props.computers;
    return known !== undefined && known.length > 0 ? known : loadedComputers();
  };
  createEffect(
    () => (props.computers?.length ?? 0) > 0,
    (shellHasComputers) => {
      if (computersRequested || shellHasComputers) return;
      computersRequested = true;
      void props.commands.command("computer_list").then(
        (list) => {
          if (!disposed) setLoadedComputers(list);
        },
        () => {},
      );
    },
  );

  // The paired Local Computer decides whether a takeover may claim a screen
  // from this client. A browser answers no local id.
  createEffect(
    () => true,
    () => {
      void readLocalComputerId().then(
        (id) => {
          if (!disposed) setLocalComputer(id);
        },
        () => {
          if (!disposed) setLocalComputer(null);
        },
      );
    },
  );

  onCleanup(() => {
    disposed = true;
    for (const timer of timers) window.clearTimeout(timer);
    timers.clear();
  });

  function setPending(key: string, pending: boolean) {
    setBusy((current) => {
      const next = { ...current };
      if (pending) next[key] = true;
      else delete next[key];
      return next;
    });
  }

  function boardIdOf(entry: AttentionEntry): string | null {
    if (entry.conversation !== null) return null;
    const id = entry.conversationId ?? null;
    return id !== null && props.boards.some((board) => board.board === id) ? id : null;
  }

  function sourceOf(entry: AttentionEntry): { key: string; label: string; board: string | null } {
    const boardId = boardIdOf(entry);
    if (boardId !== null) {
      const board = props.boards.find((known) => known.board === boardId);
      if (board) {
        return { key: `board:${board.board}`, label: board.name, board: board.board };
      }
    }
    const conversation = entry.conversation;
    if (conversation && "members" in conversation) {
      return { key: `group:${conversation.id}`, label: conversation.name, board: null };
    }
    const id = entry.conversation?.id ?? entry.conversationId ?? entry.bot ?? "chat";
    return {
      key: `chat:${id}`,
      label: entry.botName || t("group.member"),
      board: null,
    };
  }

  function boardFor(id: string): BoardView | null {
    return props.boards.find((known) => known.board === id) ?? null;
  }

  function groupFor(id: string): Group | null {
    return props.groups?.find((known) => known.id === id) ?? null;
  }

  // A Board keeps its own section, a Group shares one section with its waiting
  // rows, and an unloaded container falls back to the name the Space sent.
  function sourceForContainer(
    id: string,
    fallbackLabel: string,
  ): { key: string; label: string; board: string | null } {
    const board = boardFor(id);
    if (board) return { key: `board:${board.board}`, label: board.name, board: board.board };
    const group = groupFor(id);
    if (group) return { key: `group:${group.id}`, label: group.name, board: null };
    return { key: `board:${id}`, label: fallbackLabel, board: id };
  }

  function sourceForOutcome(outcome: BoardTaskOutcome): {
    key: string;
    label: string;
    board: string | null;
  } {
    return sourceForContainer(outcome.board, outcome.board_name || t("boards.title"));
  }

  function entryTitle(entry: AttentionEntry): string {
    if (entry.kind === "question") return entry.question.input.text;
    return entry.detail;
  }

  function outcomeKey(outcome: BoardTaskOutcome): string {
    return `task:${outcome.task}:${outcome.seq}`;
  }

  // One shared projection decides which action group every request and Task
  // outcome belongs to. The shell hands the same result to the roster and the
  // digest card; this sheet only adds its transient answered state on top.
  const projection = createMemo<AttentionGroups>(() => {
    if (props.attentionGroups !== undefined) return props.attentionGroups;
    return projectAttentionGroups({
      entries: props.entries,
      outcomes: props.outcomes,
      boards: props.boards,
      groups: props.groups ?? [],
      account: props.account,
    });
  });

  function liveEntries(): readonly AttentionEntry[] {
    return projection().waiting.filter((entry) => answered()[attentionId(entry)] !== true);
  }

  function liveRetryable(): readonly BoardTaskOutcome[] {
    return projection().retryable.filter((outcome) => answered()[outcomeKey(outcome)] !== true);
  }

  function liveProgress(): readonly BoardTaskOutcome[] {
    return projection().progress;
  }

  function liveDone(): readonly BoardTaskOutcome[] {
    return projection().done;
  }

  function waitingSettled(): SettledRow[] {
    return settled().filter((row) => row.group === "waiting");
  }

  function retryableSettled(): SettledRow[] {
    return settled().filter((row) => row.group === "retryable");
  }

  const hasContent = () =>
    liveEntries().length > 0 ||
    liveRetryable().length > 0 ||
    liveProgress().length > 0 ||
    liveDone().length > 0 ||
    settled().length > 0 ||
    (props.computerUpdates?.length ?? 0) > 0;

  // The one watermark covers failures and finished Tasks together. Marking
  // seen is safe only while nothing failed is still in this batch; a mixed
  // batch hides the group action instead of pretending to ack just the done
  // items or swallowing the retryable ones.
  const canMarkSeen = () =>
    projection().done.length > 0 &&
    projection().retryable.length === 0 &&
    projection().progress.length === 0;

  function settle(
    entryKey: string,
    title: string,
    message = t("attention.settled"),
    group: SettledRow["group"] = entryKey.startsWith("task:") ? "retryable" : "waiting",
  ) {
    const items = [...(root?.querySelectorAll<HTMLElement>("[data-attention-item]") ?? [])];
    const index = items.findIndex((item) => item.dataset.attentionItem === entryKey);
    const next = items[index + 1] ?? items[index - 1] ?? null;
    setAnswered((current) => ({ ...current, [entryKey]: true }));
    setSettled((current) => [
      ...current.filter((row) => row.key !== entryKey),
      { key: entryKey, title, message, group },
    ]);
    const timer = window.setTimeout(() => {
      timers.delete(timer);
      const remaining = settled().filter((row) => row.key !== entryKey);
      setSettled(remaining);
      queueMicrotask(() => {
        // Unread completed outcomes keep the sheet open so the User can read
        // them or mark them seen instead of losing them to an auto-close.
        if (
          liveEntries().length === 0 &&
          liveRetryable().length === 0 &&
          liveProgress().length === 0 &&
          liveDone().length === 0 &&
          settled().length === 0 &&
          (props.computerUpdates?.length ?? 0) === 0
        ) {
          props.onClose();
        }
      });
    }, SETTLED_MS);
    timers.add(timer);
    queueMicrotask(() => {
      focusRow(next?.isConnected ? next : null);
    });
  }

  function fail(reason: unknown) {
    setError(messageFor(reason));
  }

  // The owner of the target Computer may answer a first-use card with "allow
  // all my Bots", even in a shared container, as the Chat and Board surfaces do.
  function machineOwnerFirstUse(approval: Approval): boolean {
    return (
      (approval.reason === "first_use_local" ||
        approval.reason === "app_access" ||
        approval.reason === "app_foreground") &&
      (computers() ?? []).some(
        (computer) => computer.id === approval.computer && computer.owner === props.account.id,
      )
    );
  }

  // Whether an ordinary lasting rule may come from this card: a solo Board or
  // solo Group owns its trust, a Chat only offers it to the Bot's owner, and a
  // shared or unloaded container keeps one-time answers.
  function cardLasting(entry: AttentionEntry, approval: Approval): boolean {
    if (entry.conversation === null) {
      const board = entry.conversationId ? boardFor(entry.conversationId) : null;
      return board !== null && isSoloOwnerBoard(board, props.account.id);
    }
    if ("members" in entry.conversation) {
      return isSoloOwnerContainer(entry.conversation, props.account.id);
    }
    const bot = props.bots?.find((known) => known.id === approval.bot);
    return bot === undefined || bot.owner === props.account.id;
  }

  // Whether the Approval Card is in a shared container, which hides its
  // ordinary Always allow answer; the first-use machine owner keeps theirs.
  function approvalIsShared(entry: AttentionEntry): boolean {
    if (entry.conversation === null) {
      const board = entry.conversationId ? boardFor(entry.conversationId) : null;
      return board === null || !isSoloOwnerBoard(board, props.account.id);
    }
    if ("members" in entry.conversation) {
      return !isSoloOwnerContainer(entry.conversation, props.account.id);
    }
    return false;
  }

  async function decideApproval(
    entry: AttentionEntry,
    approval: Approval,
    allow: boolean,
    lasting: boolean,
  ) {
    const key = attentionId(entry);
    setPending(key, true);
    setError(null);
    try {
      const sentLasting =
        allow && (cardLasting(entry, approval) || machineOwnerFirstUse(approval)) && lasting;
      await props.commands.command("approval_decide", {
        approval: approval.approval,
        allow,
        lasting: sentLasting,
      });
      settle(key, entryTitle(entry));
      props.onChanged();
    } catch (reason) {
      fail(reason);
    } finally {
      setPending(key, false);
    }
  }

  async function decideAudience(
    entry: AttentionEntry,
    approval: ApprovalAudienceView,
    allow: boolean,
    lasting = false,
  ) {
    const key = attentionId(entry);
    setPending(key, true);
    setError(null);
    try {
      await props.commands.command("approval_decide", {
        approval: approval.approval,
        allow,
        lasting: allow && approval.can_last === true && lasting,
      });
      settle(key, entryTitle(entry));
      props.onChanged();
    } catch (reason) {
      fail(reason);
    } finally {
      setPending(key, false);
    }
  }

  async function decideQuestion(
    entry: AttentionEntry,
    question: QuestionView,
    decision: QuestionDecision,
  ) {
    const key = attentionId(entry);
    setPending(key, true);
    setError(null);
    try {
      await props.commands.command("question_decide", {
        question: question.question,
        decision,
      });
      settle(key, entryTitle(entry));
      props.onChanged();
    } catch (reason) {
      fail(reason);
    } finally {
      setPending(key, false);
    }
  }

  async function answerCredential(
    entry: AttentionEntry,
    run: () => Promise<void>,
  ): Promise<string | null> {
    const key = attentionId(entry);
    setPending(key, true);
    setError(null);
    try {
      await run();
      settle(key, entryTitle(entry));
      props.onChanged();
      return null;
    } catch (reason) {
      return messageFor(reason);
    } finally {
      setPending(key, false);
    }
  }

  async function decideControlRequest(
    entry: AttentionEntry,
    takeControl: boolean,
    localAssistance = false,
  ) {
    if (entry.kind !== "control_request") return;
    const wait = entry.wait;
    const key = attentionId(entry);
    const request = wait.request ?? null;
    const botId =
      entry.bot ??
      (entry.conversation !== null && !("members" in entry.conversation)
        ? entry.conversation.bot
        : null);
    if (request === null || botId === null) {
      // A wait recorded before requests had an identity cannot be answered.
      // Refuse it here as stale instead of inventing the Run as its request,
      // then reread the authoritative list.
      setError(t("chat.controlRequest.stale"));
      setAnswered((current) => ({ ...current, [key]: true }));
      props.onChanged();
      return;
    }
    setPending(key, true);
    setError(null);
    try {
      const decision = await props.commands.command("control_decide", {
        run: entry.run,
        request,
        take_control: takeControl,
        ...(localAssistance && takeControl ? { handled: true } : {}),
      });
      if (localAssistance && takeControl && decision.status !== "declined") {
        const stale = decision.status === "stale_request" || decision.status === "already_resolved";
        throw new Error(t(stale ? "chat.controlRequest.stale" : "chat.controlRequest.unavailable"));
      }
      if (takeControl && !localAssistance) {
        if (!props.onControlRequest) throw new Error(t("chat.controlRequest.unavailable"));
        // Taking control is a real handoff: the page validates the Space's
        // decision, opens the Bot's Chat, and enters the same screen-claim
        // state its own Takeover Card uses. A stale answer stays in the sheet.
        await props.onControlRequest(botId, entry.run, request, decision);
        props.onChanged();
        return;
      }
      settle(key, entryTitle(entry));
      props.onChanged();
    } catch (reason) {
      if (takeControl) props.onChanged();
      fail(reason);
    } finally {
      setPending(key, false);
    }
  }

  async function retryOutcome(outcome: BoardTaskOutcome) {
    const key = outcomeKey(outcome);
    if (busy()[key] === true) return;
    setPending(key, true);
    setError(null);
    try {
      await props.commands.command("task_reopen", { task: outcome.task });
      // Reopening only requeues the Task; the outcome leaves this list after
      // the Space reads again and the Task finishes in its own Thread.
      settle(
        key,
        outcome.title == null ? outcome.board_name : localizedPreview(outcome.title),
        t("attention.retry.queued"),
        "retryable",
      );
      props.onChanged();
    } catch (reason) {
      // Keep the row and say why, then reread authority without resending.
      fail(reason);
      props.onChanged();
    } finally {
      setPending(key, false);
    }
  }

  function userName(id: string | null | undefined): string | null {
    if (id === null || id === undefined) return null;
    return props.users?.find((user) => user.id === id)?.display_name ?? null;
  }

  function botPicture(entry: AttentionEntry) {
    return props.bots?.find((bot) => bot.id === entry.bot)?.picture ?? undefined;
  }

  function computerNoticeReason(notice: ComputerUpdateNotice): string {
    if (notice.status === "update_available") {
      return computerUpdateAvailableHint(notice.missing_capabilities);
    }
    return computerUpdateReason(notice.status) ?? t("computer.update.reason.offline");
  }

  function computerNoticeLabel(notice: ComputerUpdateNotice): string {
    return computerUpdateStatusLabel(notice.status) ?? t("chat.online");
  }

  function isPrivateChat(entry: AttentionEntry): boolean {
    return entry.conversation !== null && !("members" in entry.conversation);
  }

  function draftOf(entry: AttentionEntry): OutgoingDraft | null {
    return entry.kind === "approval" ? (entry.approval.outgoing_draft ?? null) : null;
  }

  // The action that opens the request where its outgoing draft can be edited:
  // a Board Task Thread, or the Chat or Group that holds the approval.
  function openConversationAction(entry: AttentionEntry): (() => void) | null {
    if (entry.conversation !== null) {
      if (!props.onOpenConversation) return null;
      return () => props.onOpenConversation?.(entry);
    }
    const boardId = boardIdOf(entry);
    return boardId === null ? null : () => props.onOpen(boardId, attentionId(entry));
  }

  function canControlTakeover(entry: AttentionEntry): boolean {
    const bot = props.bots?.find((known) => known.id === entry.bot) ?? null;
    const computer = computers()?.find((known) => known.id === bot?.computer) ?? null;
    return computerCanControl(computer, bot, props.account.id, localComputer());
  }

  function localAssistanceTakeover(entry: AttentionEntry): boolean {
    const bot = props.bots?.find((known) => known.id === entry.bot) ?? null;
    const computer = computers()?.find((known) => known.id === bot?.computer) ?? null;
    const accepted = entry.kind === "control_request" && entry.wait.answer === "take_control";
    return localComputerNeedsDirectAssistance(
      computer,
      bot,
      props.account.id,
      localComputer(),
      localSpacePage(),
      accepted,
    );
  }

  // The desktop shell opens and saves Space Files itself; a browser keeps
  // plain download links, matching FileCard and the digest card.
  const desktopFiles = () => {
    const bridge = spacePageBridge();
    return (
      typeof bridge?.openSpaceFile === "function" && typeof bridge?.saveSpaceFileAs === "function"
    );
  };

  async function openOutcomeFile(file: OutcomeFile) {
    if (fileBusy() !== null) return;
    const label = file.name ?? t("digest.file");
    setFileBusy(file.id);
    setFileNotice(null);
    try {
      const answer = await openSpaceFileInDesktop(file.id, label);
      if (answer.revealed) setFileNotice(t("file.revealed"));
      else if (answer.ok === false) {
        setFileNotice(
          answer.error ? t("file.openFailed", { error: answer.error }) : t("file.unavailable"),
        );
      }
    } finally {
      setFileBusy(null);
    }
  }

  async function saveOutcomeFile(file: OutcomeFile) {
    if (fileBusy() !== null) return;
    const label = file.name ?? t("digest.file");
    setFileBusy(file.id);
    setFileNotice(null);
    try {
      const answer = await saveSpaceFileAsInDesktop(file.id, label);
      if (answer.ok === false && !answer.canceled) {
        setFileNotice(
          answer.error ? t("file.saveFailed", { error: answer.error }) : t("file.unavailable"),
        );
      }
    } finally {
      setFileBusy(null);
    }
  }

  // The inline answer control leads a row: the row's top "Open task" link,
  // card settings shortcut, and detail toggles are secondary paths, not the
  // first action a keyboard reader came for.
  function preferredFocusable(item: HTMLElement | null): HTMLElement | null {
    if (item === null) return null;
    const candidates = [...item.querySelectorAll<HTMLElement>(FOCUSABLE)];
    return (
      candidates.find(
        (candidate) =>
          candidate.dataset.openTask !== "true" &&
          !candidate.classList.contains("approval__settings") &&
          !candidate.classList.contains("approval__toggle"),
      ) ??
      candidates[0] ??
      item
    );
  }

  function focusRow(item: HTMLElement | null) {
    const target = preferredFocusable(item);
    if (target === null) return;
    target.focus({ preventScroll: true });
    if (typeof target.scrollIntoView === "function") {
      target.scrollIntoView({ block: "nearest" });
    }
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    const target = event.target as HTMLElement | null;
    if (
      target !== null &&
      (target.tagName === "TEXTAREA" ||
        target.tagName === "INPUT" ||
        target.tagName === "SELECT" ||
        target.isContentEditable)
    ) {
      return;
    }
    const items = [...(root?.querySelectorAll<HTMLElement>("[data-attention-item]") ?? [])];
    if (items.length === 0) return;
    const current = items.findIndex((item) => item.contains(document.activeElement));
    const next =
      current === -1
        ? event.key === "ArrowDown"
          ? 0
          : items.length - 1
        : Math.min(items.length - 1, Math.max(0, current + (event.key === "ArrowDown" ? 1 : -1)));
    event.preventDefault();
    focusRow(items[next] ?? null);
  }

  return (
    <DialogShell
      title={t("attention.sheet.title")}
      closeLabel={t("common.close")}
      size="md"
      bodyClass="board-requests-sheet__body"
      initialFocus={() =>
        preferredFocusable(root?.querySelector<HTMLElement>("[data-attention-item]") ?? null) ??
        undefined
      }
      onClose={props.onClose}
    >
      {/* biome-ignore lint/a11y/noStaticElementInteractions: the sheet moves focus between its rows with the arrow keys; every row keeps its own native controls and roles. */}
      <div
        class="board-requests-sheet"
        ref={(element) => {
          root = element;
        }}
        onKeyDown={onKeyDown}
      >
        <Show when={error()}>
          {(message) => (
            <p class="board-requests-sheet__error" role="alert">
              {message()}
            </p>
          )}
        </Show>
        <Show when={fileNotice()}>
          {(notice) => (
            <p class="board-requests-sheet__notice" role="status">
              {notice()}
            </p>
          )}
        </Show>
        <Show
          when={hasContent()}
          fallback={
            <EmptyState
              class="board-requests-sheet__empty"
              size="sm"
              title={t("attention.empty")}
            />
          }
        >
          <Show when={(props.computerUpdates?.length ?? 0) > 0}>
            <section
              class="board-requests-sheet__bucket board-requests-sheet__bucket--computers"
              aria-labelledby="board-requests-computers-title"
            >
              <div class="board-requests-sheet__bucket-head">
                <h2 class="board-requests-sheet__bucket-title" id="board-requests-computers-title">
                  <span>{t("attention.section.computers")}</span>
                  <span class="board-requests-sheet__count">{props.computerUpdates?.length}</span>
                </h2>
              </div>
              <ul class="board-requests-sheet__list">
                <For each={props.computerUpdates}>
                  {(notice) => (
                    <li
                      class="board-requests-sheet__item"
                      data-attention-item={`computer:${notice.computer_id}`}
                      data-computer-update={notice.computer_id}
                      data-update-status={notice.status}
                      tabindex={-1}
                    >
                      <div class="board-requests-sheet__item-head">
                        <div class="board-requests-sheet__item-copy">
                          <span class="board-requests-sheet__meta">
                            <strong>{notice.name}</strong>
                          </span>
                          <span class="board-requests-sheet__board">
                            {computerNoticeReason(notice)}
                          </span>
                        </div>
                        <span
                          class={`board-requests-sheet__status${
                            notice.status === "update_available"
                              ? ""
                              : " board-requests-sheet__status--required"
                          }`}
                        >
                          {computerNoticeLabel(notice)}
                        </span>
                      </div>
                      <Show when={props.onOpenComputer}>
                        <div class="board-requests-sheet__actions">
                          <Button
                            variant="quiet"
                            size="sm"
                            data-open-computer={notice.computer_id}
                            onClick={() => props.onOpenComputer?.(notice.computer_id)}
                          >
                            {t("computer.update.open")}
                          </Button>
                        </div>
                      </Show>
                    </li>
                  )}
                </For>
              </ul>
            </section>
          </Show>
          <Show when={liveEntries().length > 0 || waitingSettled().length > 0}>
            <section
              class="board-requests-sheet__bucket board-requests-sheet__bucket--waiting"
              aria-labelledby="board-requests-waiting-title"
            >
              <div class="board-requests-sheet__bucket-head">
                <h2 class="board-requests-sheet__bucket-title" id="board-requests-waiting-title">
                  <span>{t("attention.section.waiting")}</span>
                  <span class="board-requests-sheet__count">{liveEntries().length}</span>
                </h2>
              </div>
              <ul class="board-requests-sheet__list">
                <For each={liveEntries()}>
                  {(entry) => {
                    const key = () => attentionId(entry);
                    const pending = () => busy()[key()] === true;
                    const board = () => boardIdOf(entry);
                    const source = () => sourceOf(entry);
                    const label = () => entry.botName || t("group.member");
                    return (
                      <li
                        class="board-requests-sheet__item"
                        data-attention-item={key()}
                        tabindex={-1}
                      >
                        <div class="board-requests-sheet__item-head">
                          <span class="board-requests-sheet__meta">
                            <span class="board-requests-sheet__board">{source().label}</span>
                            <Show when={source().label !== label()}>
                              <strong>{label()}</strong>
                            </Show>
                            <span>
                              {draftOf(entry) === null
                                ? kindLabel(entry.kind)
                                : t("outgoingDraft.headline", {
                                    source: escapeControls(
                                      outgoingDraftSourceLabel(draftOf(entry)!.source),
                                    ),
                                  })}
                            </span>
                          </span>
                          <Show when={board()}>
                            {(boardId) => (
                              <Button
                                variant="quiet"
                                size="sm"
                                data-board-request={key()}
                                data-open-task="true"
                                onClick={() => props.onOpen(boardId(), key())}
                              >
                                {t("attention.openTask")}
                              </Button>
                            )}
                          </Show>
                        </div>
                        <Show when={entry.kind === "question" ? entry.question : null}>
                          {(question) => (
                            <QuestionCard
                              question={question()}
                              text={question().input.text}
                              viewer={props.account.id}
                              canAnswer={true}
                              waitDirect={question().direct ?? true}
                              closed={question().closed}
                              actingName={
                                userName(question().acting) ??
                                userName(entry.waitingOn) ??
                                t("group.member")
                              }
                              pending={pending()}
                              onDecide={(card, decision) =>
                                void decideQuestion(entry, card, decision)
                              }
                            />
                          )}
                        </Show>
                        <Show when={entry.kind === "approval" ? entry.approval : null}>
                          {(approval) => (
                            <Show
                              when={approval().outgoing_draft}
                              fallback={
                                <Show
                                  when={isAudienceApproval(approval())}
                                  fallback={
                                    <ApprovalCard
                                      approval={approval() as Approval}
                                      botName={entry.botName || t("group.member")}
                                      botPicture={botPicture(entry)}
                                      computers={computers()}
                                      group={approvalIsShared(entry)}
                                      machineOwnerFirstUse={machineOwnerFirstUse(
                                        approval() as Approval,
                                      )}
                                      homeComputer={
                                        props.bots?.find(
                                          (bot) => bot.id === (approval() as Approval).bot,
                                        )?.computer ?? null
                                      }
                                      onOpenApprovalsSettings={props.onOpenApprovalsSettings}
                                      onPermissionGuide={(approval, permission) =>
                                        requestComputerPermissionGuide(
                                          props.commands,
                                          approval,
                                          permission,
                                        )
                                      }
                                      canLasting={cardLasting(entry, approval() as Approval)}
                                      pending={pending()}
                                      onDecide={(card, allow, lasting) =>
                                        void decideApproval(entry, card, allow, lasting)
                                      }
                                    />
                                  }
                                >
                                  <GroupApprovalCard
                                    approval={approval() as ApprovalAudienceView}
                                    botName={entry.botName || t("group.member")}
                                    botPicture={botPicture(entry)}
                                    viewer={props.account.id}
                                    waitingName={userName(entry.waitingOn) ?? t("group.member")}
                                    canAnswer={
                                      (approval() as ApprovalAudienceView).can_answer !== false
                                    }
                                    pending={pending()}
                                    computers={computers()}
                                    onPermissionGuide={(card, permission) =>
                                      requestComputerPermissionGuide(
                                        props.commands,
                                        card,
                                        permission,
                                      )
                                    }
                                    onDecide={(card, allow, _outgoingDraft, lasting) =>
                                      void decideAudience(entry, card, allow, lasting === true)
                                    }
                                  />
                                </Show>
                              }
                            >
                              {(draft) => {
                                const audience = () =>
                                  isAudienceApproval(approval())
                                    ? (approval() as ApprovalAudienceView)
                                    : null;
                                const answerable = () =>
                                  approval().expired !== true &&
                                  (approval().decided === undefined ||
                                    approval().decided === null) &&
                                  (audience() === null || audience()?.can_answer !== false);
                                const open = openConversationAction(entry);
                                return (
                                  <OutgoingDraftCard
                                    embedded
                                    draft={draft()}
                                    cardKey={approval().approval}
                                    decided={approval().decided}
                                    decidedValues={approval().decided_outgoing_draft}
                                    expired={approval().expired}
                                    pending={pending()}
                                    editable={false}
                                    canAnswer={answerable()}
                                    noticeKind={
                                      audience() !== null
                                        ? approvalNoticeKind(audience()!, props.account.id)
                                        : null
                                    }
                                    waitingName={userName(entry.waitingOn) ?? t("group.member")}
                                    onSend={() => {
                                      if (audience() !== null)
                                        void decideAudience(entry, audience()!, true);
                                      else
                                        void decideApproval(
                                          entry,
                                          approval() as Approval,
                                          true,
                                          false,
                                        );
                                    }}
                                    onDecline={() => {
                                      if (audience() !== null)
                                        void decideAudience(entry, audience()!, false);
                                      else
                                        void decideApproval(
                                          entry,
                                          approval() as Approval,
                                          false,
                                          false,
                                        );
                                    }}
                                    onOpenConversation={open ?? undefined}
                                  />
                                );
                              }}
                            </Show>
                          )}
                        </Show>
                        <Show when={entry.kind === "credential" ? entry.request : null}>
                          {(request) => (
                            <CredentialCard
                              request={request()}
                              botName={entry.botName || t("group.member")}
                              botPicture={botPicture(entry)}
                              group={!isPrivateChat(entry)}
                              entries={props.vaultEntries}
                              pending={pending()}
                              onSave={(card, submission: CredentialSubmission) =>
                                answerCredential(entry, () =>
                                  submitCredentialAnswer(props.commands, card, submission),
                                )
                              }
                              onGrant={(card, entryId, persistent) =>
                                answerCredential(entry, async () => {
                                  await props.commands.command("vault_submit_scoped", {
                                    request: card.request,
                                    grant: { entry: entryId, persistent },
                                    ephemeral: false,
                                  });
                                })
                              }
                              onDecline={(card) =>
                                answerCredential(entry, async () => {
                                  await props.commands.command("vault_decline", {
                                    request: card.request,
                                  });
                                })
                              }
                            />
                          )}
                        </Show>
                        <Show when={entry.kind === "control_request" ? entry.wait : null}>
                          {(wait) => (
                            <ControlRequestCard
                              botName={entry.botName || t("group.member")}
                              botPicture={botPicture(entry)}
                              text={wait().text ?? null}
                              accepted={wait().answer === "take_control"}
                              pending={pending()}
                              canControl={canControlTakeover(entry)}
                              localAssistance={localAssistanceTakeover(entry)}
                              onDecide={(takeControl, assistance) =>
                                void decideControlRequest(entry, takeControl, assistance)
                              }
                            />
                          )}
                        </Show>
                      </li>
                    );
                  }}
                </For>
                <For each={waitingSettled()}>
                  {(row) => (
                    <li
                      class="board-requests-sheet__item board-requests-sheet__item--settled"
                      data-settled-item={row.key}
                      role="status"
                    >
                      <Icon name="check" size="sm" />
                      <span class="board-requests-sheet__summary">
                        {row.message} · {row.title}
                      </span>
                    </li>
                  )}
                </For>
              </ul>
            </section>
          </Show>
          <Show when={liveRetryable().length > 0 || retryableSettled().length > 0}>
            <section
              class="board-requests-sheet__bucket board-requests-sheet__bucket--retry"
              aria-labelledby="board-requests-retry-title"
            >
              <div class="board-requests-sheet__bucket-head">
                <h2 class="board-requests-sheet__bucket-title" id="board-requests-retry-title">
                  <span>{t("attention.section.retryable")}</span>
                  <span class="board-requests-sheet__count">{liveRetryable().length}</span>
                </h2>
              </div>
              <ul class="board-requests-sheet__list">
                <For each={liveRetryable()}>
                  {(outcome) => {
                    const key = outcomeKey(outcome);
                    const pending = () => busy()[key] === true;
                    const source = () => sourceForOutcome(outcome);
                    return (
                      <li
                        class="board-requests-sheet__item"
                        data-attention-item={key}
                        data-retry-row={outcome.task}
                        tabindex={-1}
                      >
                        <div class="board-requests-sheet__item-head">
                          <div class="board-requests-sheet__item-copy">
                            <span class="board-requests-sheet__board">{source().label}</span>
                            <strong class="board-requests-sheet__title">
                              {outcome.title == null
                                ? outcome.board_name
                                : localizedPreview(outcome.title)}
                            </strong>
                          </div>
                          <span class="board-requests-sheet__status board-requests-sheet__status--failed">
                            {t("attention.outcome.failed")}
                          </span>
                        </div>
                        <Show when={outcome.result_hint}>
                          {(hint) => (
                            <p class="board-requests-sheet__summary board-requests-sheet__summary--failed">
                              {localizedPreview(hint())}
                            </p>
                          )}
                        </Show>
                        <div class="board-requests-sheet__actions">
                          <Button
                            variant="primary"
                            size="sm"
                            loading={pending()}
                            disabled={pending()}
                            data-retry-task={outcome.task}
                            onClick={() => void retryOutcome(outcome)}
                          >
                            {t("task.retry")}
                          </Button>
                          <Button
                            variant="quiet"
                            size="sm"
                            data-open-outcome={outcome.task}
                            data-open-task="true"
                            onClick={() => props.onOpenOutcome(outcome)}
                          >
                            {t("attention.openTask")}
                          </Button>
                        </div>
                      </li>
                    );
                  }}
                </For>
                <For each={retryableSettled()}>
                  {(row) => (
                    <li
                      class="board-requests-sheet__item board-requests-sheet__item--settled"
                      data-settled-item={row.key}
                      role="status"
                    >
                      <Icon name="check" size="sm" />
                      <span class="board-requests-sheet__summary">
                        {row.message} · {row.title}
                      </span>
                    </li>
                  )}
                </For>
              </ul>
            </section>
          </Show>
          <Show when={liveProgress().length > 0}>
            <section
              class="board-requests-sheet__bucket board-requests-sheet__bucket--progress"
              aria-labelledby="board-requests-progress-title"
            >
              <div class="board-requests-sheet__bucket-head">
                <h2 class="board-requests-sheet__bucket-title" id="board-requests-progress-title">
                  <span>{t("attention.section.progress")}</span>
                  <span class="board-requests-sheet__count">{liveProgress().length}</span>
                </h2>
              </div>
              <ul class="board-requests-sheet__list">
                <For each={liveProgress()}>
                  {(outcome) => {
                    const key = outcomeKey(outcome);
                    const source = () => sourceForOutcome(outcome);
                    return (
                      <li
                        class="board-requests-sheet__item"
                        data-attention-item={key}
                        data-progress-task={outcome.task}
                        tabindex={-1}
                      >
                        <div class="board-requests-sheet__item-head">
                          <div class="board-requests-sheet__item-copy">
                            <span class="board-requests-sheet__board">{source().label}</span>
                            <strong class="board-requests-sheet__title">
                              {outcome.title == null
                                ? outcome.board_name
                                : localizedPreview(outcome.title)}
                            </strong>
                          </div>
                          <span class="board-requests-sheet__status board-requests-sheet__status--failed">
                            {t("attention.outcome.failed")}
                          </span>
                        </div>
                        <Show when={outcome.result_hint}>
                          {(hint) => (
                            <p class="board-requests-sheet__summary board-requests-sheet__summary--failed">
                              {localizedPreview(hint())}
                            </p>
                          )}
                        </Show>
                        <div class="board-requests-sheet__actions">
                          <Button
                            variant="quiet"
                            size="sm"
                            data-open-outcome={outcome.task}
                            data-open-task="true"
                            onClick={() => props.onOpenOutcome(outcome)}
                          >
                            {t("attention.openTask")}
                          </Button>
                        </div>
                      </li>
                    );
                  }}
                </For>
              </ul>
            </section>
          </Show>
          <Show when={liveDone().length > 0}>
            <section
              class="board-requests-sheet__bucket board-requests-sheet__bucket--done"
              aria-labelledby="board-requests-done-title"
            >
              <div class="board-requests-sheet__bucket-head">
                <h2 class="board-requests-sheet__bucket-title" id="board-requests-done-title">
                  <span>{t("attention.section.done")}</span>
                  <span class="board-requests-sheet__count">{liveDone().length}</span>
                </h2>
                <Show when={props.onMarkSeen && canMarkSeen()}>
                  <Button
                    variant="quiet"
                    size="sm"
                    data-mark-seen
                    onClick={() => props.onMarkSeen?.()}
                  >
                    {t("attention.markSeen")}
                  </Button>
                </Show>
              </div>
              <ul class="board-requests-sheet__list">
                <For each={liveDone()}>
                  {(outcome) => {
                    const source = () => sourceForOutcome(outcome);
                    const files = () => outcome.files ?? [];
                    const pages = () => outcome.pages ?? [];
                    return (
                      <li
                        class="board-requests-sheet__item"
                        data-attention-item={`completed:${outcome.task}:${outcome.seq}`}
                        data-completed-task={outcome.task}
                        tabindex={-1}
                      >
                        <div class="board-requests-sheet__item-head">
                          <div class="board-requests-sheet__item-copy">
                            <span class="board-requests-sheet__board">{source().label}</span>
                            <strong class="board-requests-sheet__title">
                              {outcome.title == null
                                ? outcome.board_name
                                : localizedPreview(outcome.title)}
                            </strong>
                          </div>
                          <Button
                            variant="quiet"
                            size="sm"
                            data-open-outcome={outcome.task}
                            data-open-task="true"
                            onClick={() => props.onOpenOutcome(outcome)}
                          >
                            {t("attention.openTask")}
                          </Button>
                        </div>
                        <Show when={outcome.result_hint}>
                          {(hint) => (
                            <p class="board-requests-sheet__summary">{localizedPreview(hint())}</p>
                          )}
                        </Show>
                        <Show when={files().length > 0 || pages().length > 0}>
                          <ul
                            class="board-requests-sheet__deliverables"
                            aria-label={t("digest.deliverables")}
                          >
                            <For each={files()}>
                              {(file) => {
                                const name = () => file.name ?? t("digest.file");
                                return (
                                  <li class="board-requests-sheet__deliverable">
                                    <Show
                                      when={desktopFiles()}
                                      fallback={
                                        <Button
                                          variant="quiet"
                                          size="sm"
                                          icon="download"
                                          href={spaceEndpoints.filesById(file.id)}
                                          download={name()}
                                          ariaLabel={t("chat.file.download", { name: name() })}
                                          data-outcome-file={file.id}
                                        >
                                          {name()}
                                        </Button>
                                      }
                                    >
                                      <span class="board-requests-sheet__deliverable-name">
                                        {name()}
                                      </span>
                                      <IconButton
                                        variant="quiet"
                                        size="sm"
                                        icon="external"
                                        label={t("file.openNamed", { name: name() })}
                                        title={t("file.open")}
                                        loading={fileBusy() === file.id}
                                        disabled={fileBusy() !== null}
                                        data-outcome-file={file.id}
                                        onClick={() => void openOutcomeFile(file)}
                                      />
                                      <IconButton
                                        variant="quiet"
                                        size="sm"
                                        icon="download"
                                        label={t("file.saveAsNamed", { name: name() })}
                                        title={t("file.saveAs")}
                                        disabled={fileBusy() !== null}
                                        data-outcome-file-save={file.id}
                                        onClick={() => void saveOutcomeFile(file)}
                                      />
                                    </Show>
                                  </li>
                                );
                              }}
                            </For>
                            <For each={pages()}>
                              {(page) => {
                                const title = () => page.title ?? t("digest.page");
                                return (
                                  <li class="board-requests-sheet__deliverable">
                                    <Show
                                      when={props.onOpenPage}
                                      fallback={
                                        <span class="board-requests-sheet__deliverable-name">
                                          {title()}
                                        </span>
                                      }
                                    >
                                      {(openPage) => (
                                        <Button
                                          variant="quiet"
                                          size="sm"
                                          icon="presentation"
                                          data-outcome-page={page.id}
                                          onClick={() => openPage()(page.id, outcome)}
                                        >
                                          {title()}
                                        </Button>
                                      )}
                                    </Show>
                                  </li>
                                );
                              }}
                            </For>
                          </ul>
                        </Show>
                      </li>
                    );
                  }}
                </For>
              </ul>
            </section>
          </Show>
        </Show>
      </div>
    </DialogShell>
  );
}

function kindLabel(kind: AttentionEntry["kind"]): string {
  switch (kind) {
    case "question":
      return t("boards.request.kind.question");
    case "approval":
      return t("boards.request.kind.approval");
    case "credential":
      return t("boards.request.kind.credential");
    case "control_request":
      return t("boards.request.kind.controlRequest");
  }
}
