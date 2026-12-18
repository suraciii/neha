import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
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
  Group,
  OutgoingDraft,
  QuestionDecision,
  QuestionView,
  TakeoverDecision,
  User,
  VaultEntry,
} from "@/shared/api";
import { localComputerId as readLocalComputerId } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { isAudienceApproval, outgoingDraftSourceLabel } from "@/shared/lib/approvals";
import { computerCanControl } from "@/shared/lib/computerControl";
import { attentionId } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { escapeControls } from "@/shared/lib/format";
import { isSoloOwnerBoard, isSoloOwnerContainer } from "@/shared/lib/soloContainer";
import { type CredentialSubmission, submitCredentialAnswer } from "@/shared/lib/vault";
import {
  ApprovalCard,
  CredentialCard,
  GroupApprovalCard,
  OutgoingDraftCard,
  QuestionCard,
  TakeoverCard,
} from "@/shared/ui/AnswerCards";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import EmptyState from "@/shared/ui/EmptyState";
import Icon from "@/shared/ui/Icon";
import "./BoardRequestsSheet.css";

// How long one handled row shows its "Handled" line before it leaves.
const SETTLED_MS = 1_000;
// The controls Enter, Tab, and the arrow keys move between inside one row.
const FOCUSABLE =
  "button:not([disabled]), a[href], textarea:not([disabled]), input:not([disabled]), select:not([disabled])";

interface SettledRow {
  key: string;
  source: string;
  label: string;
  title: string;
}

interface SheetSource {
  key: string;
  label: string;
  board: string | null;
  entries: AttentionEntry[];
  failed: BoardTaskOutcome[];
}

interface BoardRequestsSheetProps {
  entries: AttentionEntry[];
  // Recently finished Board Task outcomes the Space named as unread.
  outcomes: BoardTaskOutcome[];
  boards: BoardView[];
  groups?: Group[];
  users?: User[];
  bots?: Bot[];
  computers?: Computer[];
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
  // Asks the page to reread the authoritative attention list.
  onChanged: () => void;
  // Marks the recent outcomes the sheet showed seen.
  onMarkSeen?: () => void;
  // Hands a takeover answer to the page's own screen-claim flow. It rejects
  // when the Space no longer holds the request or the Chat cannot be opened.
  onTakeover?: (
    bot: string,
    run: string,
    request: string,
    decision: TakeoverDecision,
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
  const [localComputer, setLocalComputer] = createSignal<string | null | undefined>(undefined);
  const [loadedComputers, setLoadedComputers] = createSignal<Computer[] | undefined>(undefined);
  let computersRequested = false;
  const timers = new Set<number>();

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
      void props.commands.command("computer_list").then(setLoadedComputers, () => {});
    },
  );

  // The paired Local Computer decides whether a takeover may claim a screen
  // from this client. A browser answers no local id.
  createEffect(
    () => true,
    () => {
      void readLocalComputerId().then(setLocalComputer, () => setLocalComputer(null));
    },
  );

  onCleanup(() => {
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

  function sourceForKey(key: string, fallbackLabel: string) {
    if (key.startsWith("board:")) {
      return sourceForContainer(key.slice("board:".length), fallbackLabel);
    }
    if (key.startsWith("group:")) {
      const group = groupFor(key.slice("group:".length));
      return { key, label: group?.name ?? fallbackLabel, board: null };
    }
    return { key, label: fallbackLabel, board: null };
  }

  function entryTitle(entry: AttentionEntry): string {
    if (entry.kind === "question") return entry.question.input.text;
    return entry.detail;
  }

  function failedOutcomes(): BoardTaskOutcome[] {
    return props.outcomes.filter(
      (outcome) => outcome.state === "failed" && answered()[outcomeKey(outcome)] !== true,
    );
  }

  function completedOutcomes(): BoardTaskOutcome[] {
    return props.outcomes.filter((outcome) => outcome.state === "completed");
  }

  function outcomeKey(outcome: BoardTaskOutcome): string {
    return `task:${outcome.task}:${outcome.seq}`;
  }

  function liveEntries(): AttentionEntry[] {
    return props.entries.filter((entry) => answered()[attentionId(entry)] !== true);
  }

  function liveFailed(): BoardTaskOutcome[] {
    return failedOutcomes();
  }

  function liveActionableCount(): number {
    return liveEntries().length + liveFailed().length;
  }

  // The sections group the waiting rows by Chat, Group, or Board. Settled
  // rows keep their section alive for the brief feedback before it collapses.
  const sources = createMemo<SheetSource[]>(() => {
    const sections = new Map<string, SheetSource>();
    const ensure = (source: { key: string; label: string; board: string | null }): SheetSource => {
      const known = sections.get(source.key);
      if (known) return known;
      const created: SheetSource = {
        key: source.key,
        label: source.label,
        board: source.board,
        entries: [],
        failed: [],
      };
      sections.set(source.key, created);
      return created;
    };
    for (const entry of liveEntries()) {
      ensure(sourceOf(entry)).entries.push(entry);
    }
    for (const outcome of liveFailed()) {
      // Snapshot the outcome inside the memo's tracking scope: the rows read
      // its fields outside any scope, so they must not touch a store proxy.
      ensure(sourceForOutcome(outcome)).failed.push({ ...outcome });
    }
    for (const row of settled()) {
      if (!sections.has(row.source)) {
        const source = sourceForKey(row.source, row.label);
        sections.set(row.source, {
          key: row.source,
          label: source.label,
          board: source.board,
          entries: [],
          failed: [],
        });
      }
    }
    return [...sections.values()];
  });

  const completedGroups = createMemo<
    Array<{ board: string; label: string; rows: BoardTaskOutcome[] }>
  >(() => {
    const groups: Array<{ board: string; label: string; rows: BoardTaskOutcome[] }> = [];
    for (const outcome of completedOutcomes()) {
      const known = groups.find((group) => group.board === outcome.board);
      if (known) known.rows.push(outcome);
      else groups.push({ board: outcome.board, label: outcome.board_name, rows: [outcome] });
    }
    return groups;
  });

  const isWaitingEmpty = () => sources().length === 0;
  const isRecentEmpty = () => completedGroups().length === 0;

  function settle(entryKey: string, source: string, label: string, title: string) {
    const items = [...(root?.querySelectorAll<HTMLElement>("[data-attention-item]") ?? [])];
    const index = items.findIndex((item) => item.dataset.attentionItem === entryKey);
    const next = items[index + 1] ?? items[index - 1] ?? null;
    setAnswered((current) => ({ ...current, [entryKey]: true }));
    setSettled((current) => [
      ...current.filter((row) => row.key !== entryKey),
      { key: entryKey, source, label, title },
    ]);
    const timer = window.setTimeout(() => {
      timers.delete(timer);
      const remaining = settled().filter((row) => row.key !== entryKey);
      setSettled(remaining);
      queueMicrotask(() => {
        // Unread completed outcomes keep the sheet open so the User can read
        // them or mark them seen instead of losing them to an auto-close.
        if (
          liveActionableCount() === 0 &&
          settled().length === 0 &&
          completedOutcomes().length === 0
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
      approval.reason === "first_use_local" &&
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
      settle(key, sourceOf(entry).key, sourceOf(entry).label, entryTitle(entry));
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
  ) {
    const key = attentionId(entry);
    setPending(key, true);
    setError(null);
    try {
      await props.commands.command("approval_decide", {
        approval: approval.approval,
        allow,
        lasting: false,
      });
      settle(key, sourceOf(entry).key, sourceOf(entry).label, entryTitle(entry));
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
      settle(key, sourceOf(entry).key, sourceOf(entry).label, entryTitle(entry));
      props.onChanged();
    } catch (reason) {
      fail(reason);
    } finally {
      setPending(key, false);
    }
  }

  async function answerCredential(entry: AttentionEntry, run: () => Promise<void>) {
    const key = attentionId(entry);
    setPending(key, true);
    setError(null);
    try {
      await run();
      settle(key, sourceOf(entry).key, sourceOf(entry).label, entryTitle(entry));
      props.onChanged();
    } catch (reason) {
      fail(reason);
    } finally {
      setPending(key, false);
    }
  }

  async function decideTakeover(entry: AttentionEntry, takeControl: boolean) {
    if (entry.kind !== "takeover") return;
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
      setError(t("chat.takeover.stale"));
      setAnswered((current) => ({ ...current, [key]: true }));
      props.onChanged();
      return;
    }
    setPending(key, true);
    setError(null);
    try {
      const decision = await props.commands.command("takeover_decide", {
        run: entry.run,
        request,
        take_control: takeControl,
      });
      if (takeControl) {
        if (!props.onTakeover) throw new Error(t("chat.takeover.unavailable"));
        // Taking control is a real handoff: the page validates the Space's
        // decision, opens the Bot's Chat, and enters the same screen-claim
        // state its own Takeover Card uses. A stale answer stays in the sheet.
        await props.onTakeover(botId, entry.run, request, decision);
        props.onChanged();
        return;
      }
      settle(key, sourceOf(entry).key, sourceOf(entry).label, entryTitle(entry));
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
    setPending(key, true);
    setError(null);
    try {
      await props.commands.command("task_reopen", { task: outcome.task });
      const source = sourceForOutcome(outcome);
      settle(key, source.key, source.label, outcome.title ?? outcome.board_name);
      props.onChanged();
    } catch (reason) {
      fail(reason);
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

  // The inline answer control leads a row: the row's top "Open task" link is
  // the detail path, not the first action a keyboard reader came for.
  function preferredFocusable(item: HTMLElement | null): HTMLElement | null {
    if (item === null) return null;
    const candidates = [...item.querySelectorAll<HTMLElement>(FOCUSABLE)];
    return (
      candidates.find((candidate) => candidate.dataset.openTask !== "true") ?? candidates[0] ?? item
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

  function settledRowsIn(source: string): SettledRow[] {
    return settled().filter((row) => row.source === source);
  }

  return (
    <DialogShell
      title={t("attention.sheet.title")}
      closeLabel={t("common.close")}
      size="md"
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
        <Show
          when={!isWaitingEmpty() || !isRecentEmpty()}
          fallback={
            <EmptyState
              class="board-requests-sheet__empty"
              size="sm"
              title={t("attention.empty")}
            />
          }
        >
          <Show when={!isWaitingEmpty()}>
            <section
              class="board-requests-sheet__section"
              aria-label={t("attention.section.waiting")}
            >
              <h2 class="board-requests-sheet__section-title">{t("attention.section.waiting")}</h2>
              <For each={sources()}>
                {(source) => (
                  <section class="board-requests-sheet__group" aria-label={source.label}>
                    <h3 class="board-requests-sheet__board">{source.label}</h3>
                    <ul class="board-requests-sheet__list">
                      <For each={source.entries}>
                        {(entry) => {
                          const key = () => attentionId(entry);
                          const pending = () => busy()[key()] === true;
                          const board = () => boardIdOf(entry);
                          return (
                            <li
                              class="board-requests-sheet__item"
                              data-attention-item={key()}
                              tabindex={-1}
                            >
                              <div class="board-requests-sheet__item-head">
                                <span class="board-requests-sheet__meta">
                                  <strong>{entry.botName || t("group.member")}</strong>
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
                                          waitingName={
                                            userName(entry.waitingOn) ?? t("group.member")
                                          }
                                          canAnswer={
                                            (approval() as ApprovalAudienceView).can_answer !==
                                            false
                                          }
                                          pending={pending()}
                                          onDecide={(card, allow) =>
                                            void decideAudience(entry, card, allow)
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
                                          waitingName={
                                            userName(entry.waitingOn) ?? t("group.member")
                                          }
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
                                    group={!isPrivateChat(entry)}
                                    entries={props.vaultEntries}
                                    pending={pending()}
                                    onSave={(card, submission: CredentialSubmission) =>
                                      void answerCredential(entry, () =>
                                        submitCredentialAnswer(props.commands, card, submission),
                                      )
                                    }
                                    onGrant={(card, entryId, persistent) =>
                                      void answerCredential(entry, async () => {
                                        await props.commands.command("vault_submit_scoped", {
                                          request: card.request,
                                          grant: { entry: entryId, persistent },
                                          ephemeral: false,
                                        });
                                      })
                                    }
                                    onDecline={(card) =>
                                      void answerCredential(entry, async () => {
                                        await props.commands.command("vault_decline", {
                                          request: card.request,
                                        });
                                      })
                                    }
                                  />
                                )}
                              </Show>
                              <Show when={entry.kind === "takeover" ? entry.wait : null}>
                                {(wait) => (
                                  <TakeoverCard
                                    botName={entry.botName || t("group.member")}
                                    botPicture={botPicture(entry)}
                                    text={wait().text ?? null}
                                    accepted={wait().answer === "take_control"}
                                    pending={pending()}
                                    canControl={canControlTakeover(entry)}
                                    onDecide={(takeControl) =>
                                      void decideTakeover(entry, takeControl)
                                    }
                                  />
                                )}
                              </Show>
                            </li>
                          );
                        }}
                      </For>
                      <For each={source.failed}>
                        {(outcome) => {
                          const key = outcomeKey(outcome);
                          const pending = () => busy()[key] === true;
                          return (
                            <li
                              class="board-requests-sheet__item"
                              data-attention-item={key}
                              tabindex={-1}
                            >
                              <div class="board-requests-sheet__item-head">
                                <span class="board-requests-sheet__meta">
                                  <strong>{outcome.title ?? outcome.board_name}</strong>
                                  <span>{t("attention.outcome.failed")}</span>
                                </span>
                              </div>
                              <Show when={outcome.result_hint}>
                                {(hint) => <p class="board-requests-sheet__summary">{hint()}</p>}
                              </Show>
                              <div class="board-requests-sheet__actions">
                                <Button
                                  variant="primary"
                                  size="sm"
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
                      <For each={settledRowsIn(source.key)}>
                        {(row) => (
                          <li
                            class="board-requests-sheet__item board-requests-sheet__item--settled"
                            data-settled-item={row.key}
                            role="status"
                          >
                            <Icon name="check" size="sm" />
                            <span class="board-requests-sheet__summary">
                              {t("attention.settled")} · {row.title}
                            </span>
                          </li>
                        )}
                      </For>
                    </ul>
                  </section>
                )}
              </For>
            </section>
          </Show>
          <Show when={!isRecentEmpty()}>
            <section
              class="board-requests-sheet__section"
              aria-label={t("attention.section.recent")}
            >
              <div class="board-requests-sheet__section-head">
                <h2 class="board-requests-sheet__section-title">{t("attention.section.recent")}</h2>
                <Show when={props.onMarkSeen}>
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
              <For each={completedGroups()}>
                {(group) => (
                  <section class="board-requests-sheet__group" aria-label={group.label}>
                    <h3 class="board-requests-sheet__board">{group.label}</h3>
                    <ul class="board-requests-sheet__list">
                      <For each={group.rows}>
                        {(outcome) => (
                          <li
                            class="board-requests-sheet__item"
                            data-attention-item={`completed:${outcome.task}:${outcome.seq}`}
                            data-completed-task={outcome.task}
                            tabindex={-1}
                          >
                            <div class="board-requests-sheet__item-head">
                              <span class="board-requests-sheet__meta">
                                <strong>{outcome.title ?? outcome.board_name}</strong>
                                <span>{t("attention.outcome.completed")}</span>
                              </span>
                              <Button
                                variant="quiet"
                                size="sm"
                                data-open-outcome={outcome.task}
                                onClick={() => props.onOpenOutcome(outcome)}
                              >
                                {t("attention.openTask")}
                              </Button>
                            </div>
                            <Show when={outcome.result_hint}>
                              {(hint) => <p class="board-requests-sheet__summary">{hint()}</p>}
                            </Show>
                          </li>
                        )}
                      </For>
                    </ul>
                  </section>
                )}
              </For>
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
    case "takeover":
      return t("boards.request.kind.takeover");
  }
}
