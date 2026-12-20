import { createEffect, createSignal, For, Match, onCleanup, Show, Switch } from "solid-js";
import type {
  Account,
  Approval,
  ApprovalAudienceView,
  BoardView,
  Bot,
  Commands,
  Computer,
  FileSummary,
  GroupApproval,
  Message,
  OutgoingDraftValues,
  QuestionDecision,
  QuestionView,
  RunWait,
  TaskView,
  User,
  VaultEntry,
  VaultRequest,
} from "@/shared/api";
import { unpackMessagePage } from "@/shared/api";
import { localComputerId as readLocalComputerId } from "@/shared/desktop";
import { locale, type MessageKey, t } from "@/shared/i18n";
import {
  isAudienceApproval,
  mergeApprovals,
  mergeGroupApprovals,
  messageFiles,
  normalizeOutgoingDraftValues,
} from "@/shared/lib/chat";
import { botDisplayName, computerCanControl } from "@/shared/lib/computers";
import {
  canManageBoard,
  canManageBoardTask,
  canPostBoard,
  isSoloOwnerBoard,
  taskExecutor,
} from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { dateTimeLabel } from "@/shared/lib/format";
import { createNarrowViewport } from "@/shared/lib/interaction";
import type { ActionTarget } from "@/shared/lib/navigation";
import { compareSeq, sameJson } from "@/shared/lib/primitives";
import { type CredentialSubmission, submitCredentialAnswer } from "@/shared/lib/vault";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import {
  ACTION_CARD_KIND,
  ActionBarCard,
  ApprovalCard,
  CredentialCard,
  GroupApprovalCard,
  INVITATION_CARD_KIND,
  InvitationCard,
  QuestionCard,
  TakeoverCard,
} from "@/shared/ui/AnswerCards";
import { BackgroundProcessesPill } from "@/shared/ui/BackgroundProcesses";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import { Field, Textarea } from "@/shared/ui/Field";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import Markdown from "@/shared/ui/Markdown";
import MessageFiles from "@/shared/ui/MessageFiles";
import PageHeader from "@/shared/ui/PageHeader";
import PageViewer, { CardPlaceholder, PageCard } from "@/shared/ui/PageViewer";
import { LoadingState } from "@/shared/ui/Spinner";
import StatePill, { type PillState } from "@/shared/ui/StatePill";
import TaskFormSheet from "@/shared/ui/TaskFormSheet";
import { VIEW_CARD_KIND, ViewCard } from "@/shared/ui/ViewCard";
import { boardCommandError } from "../model/errors";
import { createBoardPageOverlay } from "../model/pageOverlay";
import "./BoardThread.css";

interface BoardThreadProps {
  board: BoardView;
  boards: BoardView[];
  task: TaskView;
  title: string;
  account: Account;
  // A one-person Local Deployment has nobody to share a Page with.
  soloLocal?: boolean;
  // Whether the Space serves public Pages, so the Page viewer may offer an
  // owner a public read-only link.
  publicPagesEnabled?: boolean;
  users: User[];
  bots: Bot[];
  computers: Computer[];
  files: Record<string, FileSummary>;
  // Every credential request the page knows; the Board's own are read here.
  credentials: VaultRequest[];
  // The latest answer another client reported for an Approval, by approval.
  // A Board's waiting list stops naming an answered Card, so this Thread
  // updates the Card it still shows instead of dropping it.
  approvalDecisions?: () => Record<
    string,
    { decided: boolean; lasting?: boolean; outgoingDraft?: OutgoingDraftValues }
  >;
  vaultEntries: VaultEntry[];
  // Re-reads the User's Vault after a saved or granted entry.
  onVaultChanged: () => void;
  // Opens the Bot's own Chat, where its Screen is shown.
  onOpenBotChat: (bot: string) => void;
  // Opens Settings → Approvals from a waiting Approval Card without answering
  // it, so the Task's Run keeps waiting.
  onOpenApprovalsSettings?: () => void;
  // The Board's Tasks and Thread previews, for an owner's Task edit.
  tasks: TaskView[];
  titles: Record<string, string>;
  commands: Commands;
  // Moves when the record reports a Board, Task, or Message change.
  events: () => number;
  pageEvents: number;
  onClose: () => void;
  // Opens the Board's next personal request, when another one is waiting.
  onNextRequest?: () => void;
  // The Task's own state changed while the Thread was open.
  onTaskChanged: () => void;
  // Moves when the record reports an invitation or member change.
  peopleEvents?: number;
  // Opens an action Card's target.
  onOpenAction?: (target: ActionTarget) => Promise<string | null> | string | null;
}

// One Task's Thread: its work log, read from the Board's Record. A Board
// Thread follows the same Grants as the Board, so an archived Board or a
// reader without Post sees the log without a composer; the Cards a Task waits
// on are answered here, so a Board Task can finish without opening a Chat.
export default function BoardThread(props: BoardThreadProps) {
  const [messages, setMessages] = createSignal<Message[]>([]);
  const [hasEarlier, setHasEarlier] = createSignal(false);
  const [olderCursor, setOlderCursor] = createSignal<string | null>(null);
  const [loadingEarlier, setLoadingEarlier] = createSignal(false);
  const [loading, setLoading] = createSignal(true);
  const [error, setError] = createSignal<string | null>(null);
  const [draft, setDraft] = createSignal("");
  let replyInput: HTMLTextAreaElement | undefined;
  const [sending, setSending] = createSignal(false);
  const [sendError, setSendError] = createSignal<string | null>(null);
  // The Cards that wait on this Task's Thread.
  const [approvals, setApprovals] = createSignal<Array<Approval | ApprovalAudienceView>>([]);
  const [questions, setQuestions] = createSignal<QuestionView[]>([]);
  const [wait, setWait] = createSignal<RunWait | null>(null);
  const [runBot, setRunBot] = createSignal<string | null>(null);
  const [answeredCredentials, setAnsweredCredentials] = createSignal<string[]>([]);
  const [busyApproval, setBusyApproval] = createSignal<string | null>(null);
  const [busyQuestion, setBusyQuestion] = createSignal<string | null>(null);
  const [busyCredential, setBusyCredential] = createSignal<string | null>(null);
  const [busyTakeover, setBusyTakeover] = createSignal(false);
  const [cardError, setCardError] = createSignal<string | null>(null);
  // The owner's Task changes: the one shared Task form and the two state
  // changes the Task Card offers a Group also live on a Board Task.
  const [editing, setEditing] = createSignal(false);
  const [cancelArmed, setCancelArmed] = createSignal(false);
  const [taskBusy, setTaskBusy] = createSignal(false);
  const [taskError, setTaskError] = createSignal<string | null>(null);
  const [localComputerId, setLocalComputerId] = createSignal<string | null | undefined>(undefined);
  const pageOverlay = createBoardPageOverlay(() => `${props.board.board}:${props.task.thread}`);
  const narrow = createNarrowViewport();
  let generation = 0;
  let visitGeneration = 0;
  let cardsGeneration = 0;
  let settled = false;
  let lastEvent = -1;
  let shownThread = "";
  let moreTrigger: HTMLButtonElement | undefined;
  let bodyEl: HTMLDivElement | undefined;

  const archived = () => props.board.archived;
  // A standalone private Board with one human member (the reader) shares a
  // solo Group's trust. A shared or archived Board keeps one-time answers.
  const soloBoard = () => isSoloOwnerBoard(props.board, props.account.id);
  // The owner of the target Computer may answer its first-use card with
  // "allow all my Bots", even in a shared Board.
  const machineOwnerFirstUse = (card: Approval | ApprovalAudienceView) =>
    "reason" in card &&
    card.reason === "first_use_local" &&
    (props.computers ?? []).some(
      (computer) => computer.id === card.computer && computer.owner === props.account.id,
    );
  const canPost = () => canPostBoard(props.board, props.account) && !archived();
  const messageIds = () => new Set(messages().map((message) => message.id));
  const taskBot = () => {
    const id = props.task.claimed_by ?? props.task.assignee ?? runBot();
    return id === null ? undefined : props.bots.find((bot) => bot.id === id);
  };
  const taskComputer = () => {
    const computer = taskBot()?.computer;
    return computer === undefined
      ? null
      : (props.computers.find((known) => known.id === computer) ?? null);
  };

  async function load(
    board = props.board.board,
    thread = props.task.thread,
    commands = props.commands,
  ): Promise<void> {
    const current = ++generation;
    if (!settled) setLoading(true);
    setError(null);
    try {
      const answer = await commands.command("conversation_read", {
        conversation: board,
        thread,
        limit: 50,
      });
      if (current !== generation) return;
      settled = true;
      const page = unpackMessagePage(answer);
      const previous = messages();
      const prior = new Map(previous.map((message) => [message.id, message]));
      const nextPage = page.messages.map((incoming) => {
        const existing = prior.get(incoming.id);
        return existing && sameJson(existing, incoming) ? existing : incoming;
      });
      const firstLatest = nextPage[0];
      const latestIds = new Set(nextPage.map((message) => message.id));
      const overlaps = previous.some((message) => latestIds.has(message.id));
      if (page.has_more && overlaps && firstLatest !== undefined) {
        const earlier = previous.filter(
          (message) =>
            message.seq !== "optimistic" &&
            !latestIds.has(message.id) &&
            compareSeq(message.seq, firstLatest.seq) < 0,
        );
        const merged = [...earlier, ...nextPage];
        setMessages(merged);
        if (earlier.length === 0) {
          setHasEarlier(page.has_more);
          setOlderCursor(page.older_cursor ?? null);
        }
      } else {
        setMessages(nextPage);
        setHasEarlier(page.has_more);
        setOlderCursor(page.older_cursor ?? null);
      }
    } catch (reason) {
      if (current !== generation) return;
      setError(messageFor(reason));
    } finally {
      if (current === generation) setLoading(false);
    }
  }

  async function loadEarlier(): Promise<void> {
    const cursor = olderCursor();
    if (!cursor || !hasEarlier() || loadingEarlier()) return;
    const currentVisit = visitGeneration;
    const el = bodyEl;
    const beforeHeight = el?.scrollHeight ?? 0;
    const beforeTop = el?.scrollTop ?? 0;
    setLoadingEarlier(true);
    try {
      const answer = await props.commands.command("conversation_read", {
        conversation: props.board.board,
        thread: props.task.thread,
        before_seq: cursor,
        limit: 50,
      });
      if (currentVisit !== visitGeneration) return;
      const page = unpackMessagePage(answer);
      setMessages((previous) => {
        const known = new Set(previous.map((message) => message.id));
        const fresh = page.messages.filter((message) => !known.has(message.id));
        if (fresh.length === 0) return previous;
        return [...fresh, ...previous].sort((left, right) => compareSeq(left.seq, right.seq));
      });
      setHasEarlier(page.has_more);
      setOlderCursor(page.older_cursor ?? null);
      if (page.messages.length > 0 && el) {
        queueMicrotask(() => {
          const delta = el.scrollHeight - beforeHeight;
          if (delta > 0) el.scrollTop = beforeTop + delta;
        });
      }
    } catch (reason) {
      if (currentVisit === visitGeneration) setError(messageFor(reason));
    } finally {
      if (currentVisit === visitGeneration) setLoadingEarlier(false);
    }
  }

  // The Cards this Thread's Task waits on. The approval and Question reads are
  // granted by the Board; a Run read names a Control request, and a refusal
  // there only means no Card is shown.
  async function loadCards(
    board = props.board.board,
    activeRun = props.task.active_run,
    commands = props.commands,
  ): Promise<void> {
    const current = ++cardsGeneration;
    const [approvalRows, questionRows, runRow] = await Promise.all([
      commands.command("approval_list", { chat: board }).catch(() => []),
      commands.command("question_list", { conversation: board }).catch(() => []),
      activeRun === null
        ? Promise.resolve(null)
        : commands.command("run_show", { run: activeRun }).catch(() => null),
    ]);
    if (current !== cardsGeneration) return;
    const listed = Array.isArray(approvalRows)
      ? (approvalRows as Array<Approval | ApprovalAudienceView>)
      : [];
    const decisions = props.approvalDecisions?.() ?? {};
    const decided = (card: Approval | ApprovalAudienceView) =>
      withApprovalDecision(card, decisions[card.approval]);
    setApprovals((shown) => mergeBoardApprovals(listed.map(decided), shown.map(decided)));
    setQuestions(Array.isArray(questionRows) ? questionRows : []);
    setWait(runRow?.waiting ?? null);
    setRunBot(runRow?.bot ?? null);
  }

  createEffect(
    () =>
      [
        props.board.board,
        props.task.thread,
        props.events(),
        props.task.active_run,
        props.commands,
      ] as const,
    ([board, thread, events, activeRun, commands]) => {
      const key = `${board}\u0000${thread}`;
      if (key !== shownThread) {
        // A different Thread starts its own read; the open draft belongs to
        // the one the reader left.
        shownThread = key;
        visitGeneration += 1;
        settled = false;
        setMessages([]);
        setHasEarlier(false);
        setOlderCursor(null);
        setLoadingEarlier(false);
        setApprovals([]);
        setQuestions([]);
        setLoading(true);
        setDraft("");
        setSendError(null);
        setError(null);
        setCardError(null);
        setTaskError(null);
        setEditing(false);
        setCancelArmed(false);
        setWait(null);
        setRunBot(null);
        setAnsweredCredentials([]);
        lastEvent = events;
        void load(board, thread, commands);
        void loadCards(board, activeRun, commands);
        return;
      }
      // A quiet event refresh keeps the reader's draft on screen.
      if (events !== lastEvent || !settled) {
        lastEvent = events;
        void load(board, thread, commands);
        void loadCards(board, activeRun, commands);
      }
    },
  );

  // Another client's answer reaches this Thread through the record's decision
  // map even when the Board event itself does not reload the list.
  createEffect(
    () => {
      const decisions = props.approvalDecisions?.();
      if (!decisions) return null;
      const entries = Object.entries(decisions);
      if (entries.length === 0) return null;
      return Object.fromEntries(
        entries.map(([id, decision]) => [
          id,
          {
            decided: decision.decided,
            ...(decision.lasting === undefined ? {} : { lasting: decision.lasting }),
            ...(decision.outgoingDraft === undefined
              ? {}
              : { outgoingDraft: decision.outgoingDraft }),
          },
        ]),
      );
    },
    (decisions) => {
      if (!decisions) return;
      setApprovals((cards) => {
        const next = cards.map((card) => withApprovalDecision(card, decisions[card.approval]));
        return next.some((card, index) => card !== cards[index]) ? next : cards;
      });
    },
  );

  onCleanup(() => {
    generation += 1;
    visitGeneration += 1;
    cardsGeneration += 1;
  });

  // The local machine id decides whether a Local Screen may be claimed. The
  // shell answers it narrowly; a known answer survives a failed reread.
  createEffect(
    () => taskComputer()?.id ?? "",
    (computer) => {
      if (computer === "") return;
      void readLocalComputerId(computer).then(
        (id) => setLocalComputerId(id),
        () => setLocalComputerId(null),
      );
    },
  );

  function authorName(message: Message): string {
    if (message.author.kind === "user") {
      if (message.author.id === props.account.id) return props.account.display_name;
      return (
        props.users.find((known) => known.id === message.author.id)?.display_name ??
        t("group.member")
      );
    }
    return botName(message.author.id);
  }

  function userName(id: string | null | undefined): string {
    if (id === null || id === undefined) return t("group.member");
    return props.users.find((known) => known.id === id)?.display_name ?? t("group.member");
  }

  function botName(id: string | null | undefined): string {
    if (id === null || id === undefined) return t("group.member");
    const known = props.bots.find((bot) => bot.id === id);
    // The Thread reads no Computers, so same-named Bots keep an ID tail.
    if (known) return botDisplayName(known, props.bots, []);
    const deleted = props.board.deleted_bots?.find((bot) => bot.bot === id);
    return deleted
      ? t("group.botDeleted", { name: deleted.name })
      : t("boards.task.botUnavailable");
  }

  // A Task's readable name comes from its Thread preview; a missing preview
  // stays neutral instead of showing the internal Task ID.
  function taskLabel(task: TaskView): string {
    const preview = props.titles[task.root_message] ?? props.titles[task.thread];
    return preview !== undefined && preview.trim() !== "" ? preview : t("boards.task.untitled");
  }

  // The phone head's one Bot line names the acting Bot. A deleted Bot keeps
  // the name it had, and an ID this page cannot resolve says so instead of
  // showing the internal ID itself.
  function executorName(id: string): string {
    const known = props.bots.find((bot) => bot.id === id);
    if (known) return botDisplayName(known, props.bots, []);
    const deleted = props.board.deleted_bots?.find((bot) => bot.bot === id);
    return deleted
      ? t("group.botDeleted", { name: deleted.name })
      : t("boards.task.botUnavailable");
  }

  async function send(event: SubmitEvent) {
    event.preventDefault();
    const text = draft().trim();
    if (text === "" || sending() || !canPost()) return;
    setSending(true);
    setSendError(null);
    try {
      await props.commands.command("message_send", {
        chat: props.board.board,
        text,
        reply_to: props.task.thread,
        locale: locale(),
      });
      setDraft("");
      props.onTaskChanged();
      await load();
      await loadCards();
    } catch (reason) {
      setSendError(messageFor(reason));
    } finally {
      setSending(false);
    }
  }

  // The Approval Cards this reader sees: waiting ones and the answers made in
  // this Thread, kept with the exact first-use outcome. A Board's Approval
  // list carries the Acting User's complete Card and a bounded audience
  // projection for every other member. The projection never offers another
  // member's answer: its `can_answer` and `waiting_on` decide, exactly as a
  // Group Thread does.
  const readableApprovals = () =>
    approvals().filter((approval) => {
      if (approval.thread != null && approval.thread !== props.task.thread) return false;
      if (isAudienceApproval(approval)) return true;
      return (
        (approval.acting ?? props.account.id) === props.account.id ||
        approval.reason !== "space_management"
      );
    });
  const waitingApprovals = () =>
    readableApprovals().filter(
      (approval) =>
        approval.decided !== true && approval.decided !== false && approval.expired !== true,
    );
  const answeredApprovals = () =>
    readableApprovals().filter(
      (approval) => approval.decided === true || approval.decided === false,
    );
  const expiredDraftApprovals = () =>
    readableApprovals().filter(
      (approval) =>
        approval.expired === true &&
        approval.outgoing_draft !== undefined &&
        approval.outgoing_draft !== null,
    );
  const shownApprovals = () => [
    ...waitingApprovals(),
    ...expiredDraftApprovals(),
    ...answeredApprovals(),
  ];
  const waitingQuestions = () => {
    const ids = messageIds();
    return questions().filter(
      (question) =>
        !question.decision && !question.expired && !question.closed && ids.has(question.message),
    );
  };
  const waitingCredentials = () =>
    props.task.owner === props.account.id
      ? props.credentials.filter(
          (request) =>
            request.chat === props.board.board &&
            request.run === props.task.active_run &&
            request.saved !== true &&
            request.declined !== true &&
            request.expired !== true &&
            request.granted_entry == null &&
            !answeredCredentials().includes(request.request),
        )
      : [];
  const takeover = () => {
    const current = wait();
    if (
      current === null ||
      props.task.owner !== props.account.id ||
      current.reason !== "takeover" ||
      current.answer === "not_now" ||
      current.request == null
    ) {
      return null;
    }
    return {
      run: props.task.active_run ?? "",
      request: current.request,
      text: current.text ?? null,
      accepted: current.answer === "take_control",
    };
  };
  const canControl = () =>
    computerCanControl(taskComputer(), taskBot(), props.account.id, localComputerId());
  const waitingCards = () =>
    waitingApprovals().length +
      waitingQuestions().length +
      waitingCredentials().length +
      (takeover() === null ? 0 : 1) >
    0;
  const requestCards = () =>
    waitingCards() || expiredDraftApprovals().length > 0 || answeredApprovals().length > 0;

  async function decideApproval(
    approval: Approval | ApprovalAudienceView,
    allow: boolean,
    lasting: boolean,
    outgoingDraft?: OutgoingDraftValues,
  ): Promise<void> {
    if (busyApproval() !== null) return;
    setBusyApproval(approval.approval);
    setCardError(null);
    try {
      const carriesDraft =
        approval.outgoing_draft !== undefined && approval.outgoing_draft !== null;
      // An outgoing draft is sent one time and never creates a lasting rule.
      const sentLasting =
        !carriesDraft && (soloBoard() || machineOwnerFirstUse(approval)) && lasting;
      const values =
        allow && carriesDraft && outgoingDraft !== undefined
          ? normalizeOutgoingDraftValues(outgoingDraft)
          : undefined;
      await props.commands.command("approval_decide", {
        approval: approval.approval,
        allow,
        // Only a solo Board offers a lasting answer, plus the machine owner's
        // own first-use answer, which sets that machine's policy.
        lasting: sentLasting,
        ...(values !== undefined ? { outgoing_draft: values } : {}),
      });
      setApprovals((cards) =>
        cards.map((card) => {
          if (card.approval !== approval.approval) return card;
          if (isAudienceApproval(card))
            return {
              ...card,
              decided: allow,
              ...(values !== undefined ? { decided_outgoing_draft: values } : {}),
            };
          return {
            ...card,
            decided: allow,
            decidedLasting: sentLasting,
            ...(values !== undefined ? { decided_outgoing_draft: values } : {}),
          };
        }),
      );
      await loadCards();
      props.onTaskChanged();
    } catch (reason) {
      setCardError(boardCommandError(reason));
    } finally {
      setBusyApproval(null);
    }
  }

  async function decideQuestion(question: QuestionView, decision: QuestionDecision): Promise<void> {
    if (busyQuestion() !== null) return;
    setBusyQuestion(question.question);
    setCardError(null);
    try {
      await props.commands.command("question_decide", {
        question: question.question,
        decision,
      });
      await loadCards();
      props.onTaskChanged();
    } catch (reason) {
      setCardError(messageFor(reason));
    } finally {
      setBusyQuestion(null);
    }
  }

  async function saveCredential(
    request: VaultRequest,
    submission: CredentialSubmission,
  ): Promise<void> {
    if (busyCredential() !== null) return;
    setBusyCredential(request.request);
    setCardError(null);
    try {
      await submitCredentialAnswer(props.commands, request, submission);
      setAnsweredCredentials([...answeredCredentials(), request.request]);
      props.onVaultChanged();
      props.onTaskChanged();
    } catch (reason) {
      setCardError(boardCommandError(reason));
    } finally {
      setBusyCredential(null);
    }
  }

  async function grantCredential(
    request: VaultRequest,
    entry: string,
    persistent: boolean,
  ): Promise<void> {
    if (busyCredential() !== null) return;
    setBusyCredential(request.request);
    setCardError(null);
    try {
      await props.commands.command("vault_submit_scoped", {
        request: request.request,
        grant: { entry, persistent },
        ephemeral: false,
      });
      setAnsweredCredentials([...answeredCredentials(), request.request]);
      props.onVaultChanged();
      props.onTaskChanged();
    } catch (reason) {
      setCardError(boardCommandError(reason));
    } finally {
      setBusyCredential(null);
    }
  }

  async function declineCredential(request: VaultRequest): Promise<void> {
    if (busyCredential() !== null) return;
    setBusyCredential(request.request);
    setCardError(null);
    try {
      await props.commands.command("vault_decline", { request: request.request });
      setAnsweredCredentials([...answeredCredentials(), request.request]);
      props.onTaskChanged();
    } catch (reason) {
      setCardError(boardCommandError(reason));
    } finally {
      setBusyCredential(null);
    }
  }

  async function decideTakeover(takeControl: boolean): Promise<void> {
    const current = takeover();
    if (current === null || busyTakeover()) return;
    setBusyTakeover(true);
    setCardError(null);
    try {
      await props.commands.command("takeover_decide", {
        run: current.run,
        request: current.request,
        take_control: takeControl,
      });
      await loadCards();
      props.onTaskChanged();
    } catch (reason) {
      setCardError(boardCommandError(reason));
    } finally {
      setBusyTakeover(false);
    }
  }

  // The Task owner or a Board manager edits and cancels; the owner reopens or
  // retries a completed or failed Task; the Task owner, Bot owner, or a Board
  // manager may stop an active Run.
  const manageable = () => canManageBoardTask(props.board, props.account, props.task);
  const stoppable = () =>
    !archived() &&
    props.task.active_run !== null &&
    (props.task.state === "claimed" || props.task.state === "blocked") &&
    (props.task.owner === props.account.id ||
      taskBot()?.owner === props.account.id ||
      canManageBoard(props.board, props.account));
  const cancellable = () =>
    manageable() && props.task.state !== "completed" && props.task.state !== "canceled";
  const reopenable = () =>
    canPostBoard(props.board, props.account) &&
    props.task.owner === props.account.id &&
    (props.task.state === "completed" || props.task.state === "failed");

  // The dependency context reads the Board's own Task list: the direct
  // prerequisites this Task still lists, and the Tasks that name it. It is a
  // reading list of the open Thread, not a graph, and it never reads a Task
  // the Board did not hand over, so an unreadable need stays unnamed.
  const byTask = () => new Map(props.tasks.map((task) => [task.task, task]));
  const directNeeds = () => {
    const known = byTask();
    return props.task.needs.flatMap((need) => {
      const prerequisite = known.get(need);
      return prerequisite === undefined ? [] : [prerequisite];
    });
  };
  const unresolvedNeeds = () => {
    const known = byTask();
    return props.task.needs.some((need) => !known.has(need));
  };
  const dependents = () =>
    props.tasks.filter(
      (task) => task.task !== props.task.task && task.needs.includes(props.task.task),
    );
  const hasDependencies = () =>
    directNeeds().length > 0 || unresolvedNeeds() || dependents().length > 0;

  // The phone head's single menu. Each change keeps the predicate the wide
  // head already authorizes, and each press reuses that button's handler.
  function taskActions(): ActionMenuItem[] {
    const items: ActionMenuItem[] = [];
    if (manageable()) {
      items.push({
        label: t("task.edit"),
        disabled: taskBusy(),
        onSelect: () => setEditing(true),
      });
    }
    if (stoppable()) {
      items.push({
        label: t("chat.stop"),
        disabled: taskBusy(),
        onSelect: () => void stopTaskRun(),
      });
    }
    if (reopenable()) {
      items.push({
        label: props.task.state === "failed" ? t("task.retry") : t("task.reopen"),
        disabled: taskBusy(),
        onSelect: () => void reopenTask(),
      });
    }
    if (cancellable()) {
      items.push({
        label: t("task.cancel"),
        danger: true,
        disabled: taskBusy(),
        onSelect: () => setCancelArmed(true),
      });
    }
    return items;
  }

  const taskPillState = (): PillState => {
    switch (props.task.state) {
      case "blocked":
        return "attention";
      case "claimed":
      case "completed":
        return "connected";
      case "failed":
        return "failed";
      default:
        return "idle";
    }
  };

  function inlineQuestionFor(message: Message): QuestionView | null {
    const found = questions().find(
      (known) =>
        (message.card?.question != null && known.question === message.card.question) ||
        known.message === message.id,
    );
    if (!found) return null;
    if (!archived() && !found.decision && !found.expired && !found.closed) return null;
    return found;
  }

  async function stopTaskRun(): Promise<void> {
    const run = props.task.active_run;
    if (taskBusy() || run === null) return;
    setTaskBusy(true);
    setTaskError(null);
    try {
      await props.commands.command("run_stop", { run });
      props.onTaskChanged();
      await loadCards();
    } catch (reason) {
      setTaskError(boardCommandError(reason));
    } finally {
      setTaskBusy(false);
    }
  }

  async function cancelTask(): Promise<void> {
    if (taskBusy()) return;
    setTaskBusy(true);
    setTaskError(null);
    try {
      await props.commands.command("task_cancel", { task: props.task.task });
      setCancelArmed(false);
      props.onTaskChanged();
      await loadCards();
    } catch (reason) {
      setTaskError(boardCommandError(reason));
    } finally {
      setTaskBusy(false);
    }
  }

  async function reopenTask(): Promise<void> {
    if (taskBusy()) return;
    setTaskBusy(true);
    setTaskError(null);
    try {
      await props.commands.command("task_reopen", { task: props.task.task });
      props.onTaskChanged();
      await loadCards();
    } catch (reason) {
      setTaskError(boardCommandError(reason));
    } finally {
      setTaskBusy(false);
    }
  }

  // The draft edit gate follows the hello: an older Space keeps the draft
  // read-only, and a reconnect re-reads the negotiated protocol.
  const draftEditable = () => {
    props.commands.connectionRevision?.();
    return props.commands.supportsOutgoingDraftEdits?.() ?? false;
  };

  return (
    <section class="board-thread" aria-label={t("boards.taskThread")}>
      <PageHeader
        title={props.title}
        backLabel={t("common.back")}
        onBack={props.onClose}
        actions={
          <Show
            when={narrow()}
            fallback={
              <div class="board-thread__head-actions">
                {/* This Thread's own processes: the Board's container plus the
                    Task Thread, so another Task's command never shows here. */}
                <BackgroundProcessesPill
                  commands={props.commands}
                  chat={props.board.board}
                  thread={props.task.thread}
                />
                <StatePill state={taskPillState()} label={t(`task.state.${props.task.state}`)} />
                <Show when={!archived() && (manageable() || reopenable() || stoppable())}>
                  <Show when={stoppable()}>
                    <Button
                      variant="quiet"
                      disabled={taskBusy()}
                      onClick={() => void stopTaskRun()}
                    >
                      {t("chat.stop")}
                    </Button>
                  </Show>
                  <Show when={manageable()}>
                    <Button variant="quiet" disabled={taskBusy()} onClick={() => setEditing(true)}>
                      {t("task.edit")}
                    </Button>
                  </Show>
                  <Show when={reopenable()}>
                    <Button variant="quiet" disabled={taskBusy()} onClick={() => void reopenTask()}>
                      {props.task.state === "failed" ? t("task.retry") : t("task.reopen")}
                    </Button>
                  </Show>
                  <Show when={cancellable()}>
                    <InlineConfirm
                      armed={cancelArmed()}
                      label={t("task.cancel")}
                      confirmLabel={t("task.cancel")}
                      hint={t("approval.caution.notUndoable")}
                      disabled={taskBusy()}
                      onArm={() => setCancelArmed(true)}
                      onCancel={() => setCancelArmed(false)}
                      onConfirm={cancelTask}
                    />
                  </Show>
                </Show>
              </div>
            }
          >
            {/* A phone keeps its first row to Back, the title, and one menu:
                the state, the acting Bot, and the process pill move to the
                meta row below. */}
            <Show when={!archived() && (manageable() || reopenable() || stoppable())}>
              <ActionMenu
                label={t("boards.more", { name: props.title })}
                items={taskActions()}
                disabled={taskBusy()}
                onTrigger={(trigger) => {
                  moreTrigger = trigger;
                }}
              />
            </Show>
          </Show>
        }
      >
        <Show
          when={narrow()}
          fallback={
            <span class="board-thread__meta">
              <Show when={!props.soloLocal}>
                {t("boards.threadOwner", { name: userName(props.task.owner) })}
              </Show>
              <Show when={props.task.assignee}>
                {(bot) => (
                  <span>
                    {t("task.assignee")}: {botName(bot())}
                  </span>
                )}
              </Show>
            </span>
          }
        >
          <span class="board-thread__meta board-thread__meta--phone">
            <Show when={!props.soloLocal}>
              <span class="board-thread__meta-text">
                {t("boards.threadOwner", { name: userName(props.task.owner) })}
              </span>
            </Show>
            <Show when={taskExecutor(props.task)}>
              {(bot) => (
                <span class="board-thread__meta-text">
                  {props.task.claimed_by === null ? t("task.assignee") : t("boards.task.working")}:{" "}
                  {executorName(bot())}
                </span>
              )}
            </Show>
            <StatePill state={taskPillState()} label={t(`task.state.${props.task.state}`)} />
            <BackgroundProcessesPill
              commands={props.commands}
              chat={props.board.board}
              thread={props.task.thread}
            />
          </span>
        </Show>
      </PageHeader>

      {/* The cancel confirmation keeps its row under the head on a phone, so
          the menu can close before the Task's name and warning appear. */}
      <Show when={narrow() && !archived() && cancellable()}>
        <div class="board-thread__confirm" hidden={!cancelArmed()}>
          <InlineConfirm
            armed={cancelArmed()}
            hiddenTrigger
            label={t("task.cancel")}
            confirmLabel={t("task.cancel")}
            hint={t("approval.caution.notUndoable")}
            disabled={taskBusy()}
            fallback={() => moreTrigger}
            onArm={() => setCancelArmed(true)}
            onCancel={() => setCancelArmed(false)}
            onConfirm={cancelTask}
          />
        </div>
      </Show>

      <Show when={taskError() ?? cardError()}>
        {(said) => (
          <Banner tone="error" class="board-thread__banner">
            {said()}
          </Banner>
        )}
      </Show>

      <div
        class="board-thread__body"
        ref={(element) => {
          bodyEl = element;
        }}
      >
        <Show when={error()}>
          {(said) => (
            <Banner
              tone="error"
              action={
                <Button variant="quiet" onClick={() => void load()}>
                  {t("boards.retry")}
                </Button>
              }
            >
              {said()}
            </Banner>
          )}
        </Show>
        <Show when={!error() && loading()}>
          <LoadingState label={t("common.loading")} />
        </Show>
        <Show when={!error() && !loading()}>
          <Show when={!archived() && requestCards()}>
            <section class="board-thread__requests" aria-label={t("boards.thread.requests")}>
              <h2 class="board-thread__requests-title">{t("boards.thread.requests")}</h2>
              <Show when={!canPost() && waitingApprovals().length > 0}>
                <p class="board-thread__note">
                  {props.soloLocal
                    ? t("boards.thread.waitingApprovalPersonal")
                    : t("boards.thread.waitingApproval")}
                </p>
              </Show>
              <For each={shownApprovals()}>
                {(approval) =>
                  isAudienceApproval(approval) ? (
                    <GroupApprovalCard
                      approval={approval}
                      botName={botName(approval.bot)}
                      botPicture={props.bots.find((bot) => bot.id === approval.bot)?.picture}
                      waitingName={userName(approval.waiting_on)}
                      canAnswer={canPost() && approval.can_answer === true}
                      pending={busyApproval() === approval.approval}
                      draftEditable={draftEditable()}
                      onDecide={(card, allow, outgoingDraft) =>
                        void decideApproval(card, allow, false, outgoingDraft)
                      }
                    />
                  ) : (
                    <ApprovalCard
                      approval={approval}
                      botName={botName(approval.bot)}
                      botPicture={props.bots.find((bot) => bot.id === approval.bot)?.picture}
                      pending={busyApproval() === approval.approval}
                      group={!soloBoard()}
                      machineOwnerFirstUse={machineOwnerFirstUse(approval)}
                      allowAllOffered={false}
                      canLasting={soloBoard()}
                      draftEditable={draftEditable()}
                      computers={props.computers}
                      onOpenApprovalsSettings={props.onOpenApprovalsSettings}
                      homeComputer={
                        props.bots.find((bot) => bot.id === approval.bot)?.computer ?? null
                      }
                      onDecide={(card, allow, lasting, outgoingDraft) =>
                        void decideApproval(card, allow, lasting, outgoingDraft)
                      }
                    />
                  )
                }
              </For>
              <For each={waitingQuestions()}>
                {(question) => (
                  <QuestionCard
                    question={question}
                    text={
                      messages().find((message) => message.id === question.message)?.text ??
                      question.input.text
                    }
                    viewer={props.account.id}
                    canAnswer={canPost()}
                    actingName={userName(question.acting)}
                    pending={busyQuestion() === question.question}
                    onDecide={(card, decision) => void decideQuestion(card, decision)}
                  />
                )}
              </For>
              <For each={waitingCredentials()}>
                {(request) => (
                  <CredentialCard
                    request={request}
                    botName={botName(request.bot)}
                    group={true}
                    entries={props.vaultEntries}
                    pending={busyCredential() === request.request}
                    onSave={(card, submission) => void saveCredential(card, submission)}
                    onGrant={(card, entry, persistent) =>
                      void grantCredential(card, entry, persistent)
                    }
                    onDecline={(card) => void declineCredential(card)}
                  />
                )}
              </For>
              <Show when={takeover()}>
                {(current) => (
                  <>
                    <TakeoverCard
                      botName={botName(taskBot()?.id ?? runBot())}
                      botPicture={taskBot()?.picture}
                      text={current().text}
                      accepted={current().accepted}
                      pending={busyTakeover()}
                      canControl={canControl()}
                      readOnly={archived()}
                      onDecide={(takeControl) => void decideTakeover(takeControl)}
                    />
                    <p class="board-thread__note">{t("boards.thread.controlScreen")}</p>
                    <Show when={taskBot()}>
                      {(bot) => (
                        <Button variant="quiet" onClick={() => props.onOpenBotChat(bot().id)}>
                          {t("boards.thread.openBotChat")}
                        </Button>
                      )}
                    </Show>
                  </>
                )}
              </Show>
            </section>
          </Show>

          <Show when={props.onNextRequest && !waitingCards()}>
            <Button
              variant="quiet"
              class="board-thread__next-request"
              onClick={() => props.onNextRequest?.()}
            >
              {t("boards.requests.next")}
            </Button>
          </Show>

          <Show when={hasDependencies()}>
            <section class="board-thread__deps" aria-label={t("boards.thread.dependencies")}>
              <Show when={directNeeds().length > 0}>
                <h2 class="board-thread__deps-title">{t("boards.thread.needs")}</h2>
                <ul class="board-thread__dep-list">
                  <For each={directNeeds()}>
                    {(task) => (
                      <li class="board-thread__dep">
                        <span class="board-thread__dep-title">{taskLabel(task)}</span>
                        <span class="board-thread__dep-label">
                          {t(`task.state.${task.state}` as MessageKey)}
                        </span>
                      </li>
                    )}
                  </For>
                </ul>
              </Show>
              <Show when={unresolvedNeeds()}>
                <p class="board-thread__dep-unknown">{t("boards.thread.needsUnknown")}</p>
              </Show>
              <Show when={dependents().length > 0}>
                <h2 class="board-thread__deps-title">{t("boards.thread.dependents")}</h2>
                <ul class="board-thread__dep-list">
                  <For each={dependents()}>
                    {(task) => <li class="board-thread__dep-title">{taskLabel(task)}</li>}
                  </For>
                </ul>
              </Show>
            </section>
          </Show>

          <h2 class="board-thread__log">{t("boards.thread.log")}</h2>

          <Show
            when={messages().length > 0}
            fallback={
              <EmptyState
                class="board-thread__empty"
                size="sm"
                align="start"
                title={t("boards.threadEmpty")}
              />
            }
          >
            <Show when={hasEarlier()}>
              <div class="board-thread__load-earlier">
                <Button
                  variant="quiet"
                  disabled={loadingEarlier()}
                  ariaBusy={loadingEarlier()}
                  onClick={() => void loadEarlier()}
                >
                  {loadingEarlier() ? t("common.working") : t("chat.loadEarlier")}
                </Button>
              </div>
            </Show>
            <ol class="board-thread__messages">
              <For each={messages()}>
                {(message) => (
                  <li class="board-thread__message" data-message={message.id}>
                    <header class="board-thread__message-head">
                      <span class="board-thread__author">{authorName(message)}</span>
                      <span class="board-thread__time">{dateTimeLabel(message.at)}</span>
                    </header>
                    <Show
                      when={message.author.kind === "bot"}
                      fallback={
                        <Show when={message.text.trim() !== ""}>
                          <p class="board-thread__text">{message.text}</p>
                        </Show>
                      }
                    >
                      <Show when={message.text.trim() !== ""}>
                        <div class="board-thread__markdown">
                          <Markdown text={message.text} />
                        </div>
                      </Show>
                    </Show>
                    <Show when={message.card}>
                      {(card) => (
                        <Switch fallback={<CardPlaceholder kind={card().kind} />}>
                          <Match when={card().kind === "task"}>{null}</Match>
                          <Match when={card().kind === INVITATION_CARD_KIND}>
                            <InvitationCard card={card()} peopleEvents={props.peopleEvents ?? 0} />
                          </Match>
                          <Match when={card().kind === ACTION_CARD_KIND}>
                            <ActionBarCard
                              card={card()}
                              onOpen={(target) => props.onOpenAction?.(target) ?? null}
                            />
                          </Match>
                          <Match when={card().kind === VIEW_CARD_KIND}>
                            <ViewCard
                              card={card()}
                              onPrompt={
                                canPost() && !sending()
                                  ? (text) => {
                                      const current = draft();
                                      const next =
                                        current.trim() === ""
                                          ? text
                                          : `${current.trimEnd()}\n${text}`;
                                      setDraft(next);
                                      replyInput?.focus();
                                      queueMicrotask(() => {
                                        if (!replyInput) return;
                                        const end = next.length;
                                        replyInput.setSelectionRange(end, end);
                                      });
                                    }
                                  : undefined
                              }
                            />
                          </Match>
                          <Match when={card().kind === "page"}>
                            <PageCard
                              card={card()}
                              commands={props.commands}
                              pageEvents={props.pageEvents}
                              onOpen={(page) => pageOverlay.open(page)}
                            />
                          </Match>
                          <Match when={card().kind === "question"}>
                            <Show when={inlineQuestionFor(message)}>
                              {(question) => (
                                <QuestionCard
                                  question={question()}
                                  text={message.text}
                                  viewer={props.account.id}
                                  canAnswer={false}
                                  actingName={userName(question().acting)}
                                  pending={false}
                                  closed={question().closed === true}
                                  readOnly
                                  onDecide={() => {}}
                                />
                              )}
                            </Show>
                          </Match>
                        </Switch>
                      )}
                    </Show>
                    <MessageFiles ids={messageFiles(message)} files={props.files} />
                  </li>
                )}
              </For>
            </ol>
          </Show>

          <Show when={archived()}>
            <p class="board-thread__note">{t("boards.threadArchived")}</p>
          </Show>
          <Show when={!archived() && !canPost()}>
            <p class="board-thread__note">{t("boards.threadReadOnly")}</p>
          </Show>
          <form
            class={`board-thread__composer${canPost() ? "" : " board-thread__composer--readonly"}`}
            onSubmit={(event) => void send(event)}
          >
            <Field label={t("boards.threadReply")} error={sendError() ?? undefined}>
              <Textarea
                ref={(element) => {
                  replyInput = element;
                }}
                class="board-thread__input"
                name="board_reply"
                rows={3}
                value={draft()}
                placeholder={canPost() ? t("boards.threadPlaceholder") : undefined}
                disabled={!canPost() || sending()}
                onInput={(event) => setDraft(event.currentTarget.value)}
              />
            </Field>
            <div class="board-thread__composer-actions">
              <Button
                variant="primary"
                type="submit"
                class="board-thread__send"
                disabled={!canPost() || sending() || draft().trim() === ""}
              >
                {sending() ? t("boards.threadSending") : t("boards.threadSend")}
              </Button>
            </div>
          </form>
        </Show>
      </div>

      <Show when={editing()}>
        <TaskFormSheet
          mode="edit"
          group={props.board}
          task={props.task}
          tasks={props.tasks}
          titles={props.titles}
          bots={props.bots}
          commands={props.commands}
          onClose={() => setEditing(false)}
          onSaved={() => {
            setEditing(false);
            props.onTaskChanged();
            void loadCards();
          }}
        />
      </Show>
      <Show when={pageOverlay.openPage()}>
        {(page) => (
          <PageViewer
            page={page()}
            commands={props.commands}
            account={props.account}
            users={props.users}
            boards={props.boards}
            soloLocal={props.soloLocal}
            publicPagesEnabled={props.publicPagesEnabled}
            pageEvents={props.pageEvents}
            onClose={pageOverlay.close}
          />
        )}
      </Show>
    </section>
  );
}

// Keeps the answers this Thread showed while a reread lists only what still
// waits. The Space omits an answered Card from that list and its answer
// carries no lasting field on the list path, so the Card in memory keeps the
// outcome and a Card rebuilt from a read without it falls back to the generic
// answer word.
function mergeBoardApprovals(
  listed: Array<Approval | ApprovalAudienceView>,
  shown: Array<Approval | ApprovalAudienceView>,
): Array<Approval | ApprovalAudienceView> {
  const merged = new Map<string, Approval | ApprovalAudienceView>();
  for (const card of mergeApprovals(
    listed.filter((card): card is Approval => !isAudienceApproval(card)),
    shown.filter((card): card is Approval => !isAudienceApproval(card)),
  )) {
    merged.set(card.approval, card);
  }
  for (const card of mergeGroupApprovals(
    listed.filter(isAudienceApproval) as GroupApproval[],
    shown.filter(isAudienceApproval) as GroupApproval[],
  )) {
    merged.set(card.approval, card);
  }
  return [...merged.values()].sort((left, right) => left.approval.localeCompare(right.approval));
}

// Applies a decision another client reported to the Card this Thread still
// shows, keeping a known lasting outcome when the decision names one.
function withApprovalDecision(
  card: Approval | ApprovalAudienceView,
  decision:
    | { decided: boolean; lasting?: boolean; outgoingDraft?: OutgoingDraftValues }
    | undefined,
): Approval | ApprovalAudienceView {
  if (!decision) return card;
  const outgoingDraft = decision.outgoingDraft;
  if (isAudienceApproval(card)) {
    if (
      card.decided === decision.decided &&
      (outgoingDraft === undefined || card.decided_outgoing_draft === outgoingDraft)
    ) {
      return card;
    }
    return {
      ...card,
      decided: decision.decided,
      ...(outgoingDraft === undefined ? {} : { decided_outgoing_draft: outgoingDraft }),
    };
  }
  const lasting = decision.lasting;
  if (
    card.decided === decision.decided &&
    (lasting === undefined || card.decidedLasting === lasting) &&
    (outgoingDraft === undefined || card.decided_outgoing_draft === outgoingDraft)
  ) {
    return card;
  }
  return {
    ...card,
    decided: decision.decided,
    ...(lasting === undefined ? {} : { decidedLasting: lasting }),
    ...(outgoingDraft === undefined ? {} : { decided_outgoing_draft: outgoingDraft }),
  };
}
