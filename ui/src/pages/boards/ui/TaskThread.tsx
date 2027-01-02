import {
  createEffect,
  createMemo,
  createSignal,
  For,
  Match,
  onCleanup,
  Show,
  Switch,
  untrack,
} from "solid-js";
import { createDiagramLightbox, FileCard } from "@/entities/file";
import type {
  Account,
  Approval,
  ApprovalAudienceView,
  BoardView,
  Bot,
  BotTombstone,
  Commands,
  Computer,
  EntityRefKind,
  FileSummary,
  Group,
  LiveActivity,
  Message,
  OutgoingDraftValues,
  QuestionDecision,
  QuestionView,
  RunWait,
  SendOutcome,
  TaskStatusEntryHydration,
  TaskStatusHydration,
  TaskView,
  UnreadThreadSummary,
  User,
  VaultEntry,
  VaultRequest,
  WorkPlanSummary,
} from "@/shared/api";
import { unpackMessagePage } from "@/shared/api";
import { localSpacePage, localComputerId as readLocalComputerId } from "@/shared/desktop";
import { locale, type MessageKey, t } from "@/shared/i18n";
import {
  approvalIntent,
  isAudienceApproval,
  isHighRiskApproval,
  messageFiles,
  normalizeOutgoingDraftValues,
} from "@/shared/lib/chat";
import {
  botDisplayName,
  computerCanControl,
  computerDisplayName,
  createQueueSettle,
  hostedWorkerState,
  localComputerNeedsDirectAssistance,
  onlineLocalComputer,
  type QueueHintKind,
  queueHintKind,
} from "@/shared/lib/computers";
import {
  assignableBots,
  type TaskSourceKind,
  taskDisplayTitle,
  taskExecutor,
} from "@/shared/lib/domain";
import { isAccessLost, localizedFailureCopy, messageFor } from "@/shared/lib/errors";
import { dateTimeLabel } from "@/shared/lib/format";
import { createCopyFeedback, createNarrowViewport } from "@/shared/lib/interaction";
import type { ActionTarget } from "@/shared/lib/navigation";
import { compareSeq, sameJson } from "@/shared/lib/primitives";
import { type CredentialSubmission, submitCredentialAnswer } from "@/shared/lib/vault";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Markdown, {
  InlineEntityText,
  markdownToClipboard,
  useEntityRefResolver,
} from "@/shared/ui/Markdown";
import QueueHint from "@/shared/ui/QueueHint";
import { LoadingState } from "@/shared/ui/Spinner";
import {
  ApprovalCard,
  ControlRequestCard,
  CredentialCard,
  GroupApprovalCard,
  MessageCardRenderer,
  parseTaskDetailCardInput,
  QuestionCard,
  requestComputerPermissionGuide,
  sanitizeTaskStatusText,
  TASK_DETAIL_CARD_KIND,
  type TaskListCardInput,
  type TaskOpenWaitFocus,
  type TaskRefCardReference,
} from "@/widgets/answer-cards";
import MessageFiles from "@/widgets/message-files";
import { PageCard, pageCardReference } from "@/widgets/page-viewer";
import { boardCommandError } from "../model/errors";
import { mergeTaskApprovals, withApprovalDecision } from "../model/taskDialogData";
import type { TaskThreadCache } from "../model/taskThreadCache";
import "./TaskThread.css";

// The Task discussion's only added affordance: a light copy control for one
// Message's text. It is not a context menu and never changes the Thread's
// structure, Cards, or Files.
function TaskMessageCopy(props: { text: string; markdown?: boolean }) {
  const entityResolver = useEntityRefResolver();
  const feedback = createCopyFeedback();
  const label = () => {
    switch (feedback.state()) {
      case "copied":
        return t("chat.message.copied");
      case "failed":
        return t("chat.message.copyFailed");
      default:
        return t("chat.message.copy");
    }
  };
  const icon = (): "copy" | "check" | "alert" => {
    switch (feedback.state()) {
      case "copied":
        return "check";
      case "failed":
        return "alert";
      default:
        return "copy";
    }
  };
  const copy = () => {
    if (props.markdown) {
      const resolveEntity = (kind: EntityRefKind, id: string): string | undefined => {
        const resolution = entityResolver?.lookup(id, kind);
        return resolution?.status === "resolved"
          ? resolution.entity.title.trim() || undefined
          : undefined;
      };
      const resolveBare = (id: string): string | undefined => {
        const resolution = entityResolver?.lookup(id);
        return resolution?.status === "resolved"
          ? resolution.entity.title.trim() || undefined
          : undefined;
      };
      const rendered = markdownToClipboard(props.text, resolveEntity, resolveBare);
      void feedback.copyRich(rendered.html, rendered.plain);
    } else {
      void feedback.copy(props.text);
    }
  };
  return (
    <>
      <IconButton
        class="task-dialog__message-copy"
        icon={icon()}
        size="sm"
        label={label()}
        data-state={feedback.state()}
        onClick={copy}
      />
      <span class="sr-only" role="status" aria-live="polite">
        {feedback.state() === "copied"
          ? t("chat.message.copied")
          : feedback.state() === "failed"
            ? t("chat.message.copyFailed")
            : ""}
      </span>
    </>
  );
}

export interface TaskThreadProps {
  kind: TaskSourceKind;
  containerId: string;
  task: TaskView;
  // The Chat runtime's Thread snapshots; absent in isolated view tests.
  threadCache?: TaskThreadCache;
  account: Account;
  users: User[];
  bots: Bot[];
  computers: Computer[];
  deletedBots: BotTombstone[];
  files: Record<string, FileSummary>;
  credentials: VaultRequest[];
  vaultEntries: VaultEntry[];
  approvalDecisions?: () => Record<
    string,
    { decided: boolean; lasting?: boolean; outgoingDraft?: OutgoingDraftValues }
  >;
  commands: Commands;
  events: () => number;
  pageEvents: number;
  peopleEvents?: number;
  soloLocal?: boolean;
  soloOwner: boolean;
  archived: boolean;
  canPost: boolean;
  tasks: TaskView[];
  titles: Record<string, string>;
  tasksError: string | null;
  onRetryTasks: () => void;
  // Moves after a mutation outside this component (a reply, a Task action, or
  // an edit) so the work log and cards read the record again.
  refreshKey: number;
  onVaultChanged: () => void;
  onOpenBotChat: (bot: string) => void;
  // Opens the active Run's Bot Computer settings from its queued hint, without
  // stopping the Run or its queue entry.
  onOpenBotComputerSettings?: (botId: string) => void;
  // Opens the Computer add flow from a queued hint, without stopping the Run.
  onOpenComputers?: () => void;
  onOpenApprovalsSettings?: () => void;
  onOpenAction?: (target: ActionTarget) => Promise<string | null> | string | null;
  onOpenTaskRef?: (
    reference: TaskRefCardReference,
    waitFocus?: TaskOpenWaitFocus,
  ) => Promise<string | null> | string | null;
  // Optional live work-progress lookup for Task Cards inside the discussion.
  workPlanOf?: (group: string, thread: string, task?: string) => WorkPlanSummary | null;
  groups?: Group[];
  boards?: BoardView[];
  onOpenPage: (page: string, trigger?: HTMLElement) => void;
  onOpenTask: (task: TaskView) => void;
  onOpenAllTasks?: () => void;
  onOpenGroupBoard?: (group: string) => void;
  focusWait?: TaskOpenWaitFocus;
  // The Task's authoritative live execution state from the dialog, when read.
  liveActivity?: LiveActivity;
  // A ViewCard's prompt action fills the Task's own reply draft.
  onUsePrompt?: (text: string) => void;
  onSend?: (text: string) => Promise<SendOutcome>;
  // The dialog's scrolling reading pane, for keeping the reader's place when
  // older Messages join the top of the log.
  scrollContainer?: () => HTMLElement | undefined;
  // The Task changed: the dialog re-reads the Task and tells the shell.
  onChanged: () => void;
  // The first read settled (or failed): the dialog restores its trail focus
  // and scroll once the content it returns to is in the page.
  onReady?: () => void;
  nextRequest?: { label: string; onOpen: () => void } | null;
  readSeqs?: Record<string, string>;
  readBaselineSeq?: string | null;
  unreadThreads?: Record<string, UnreadThreadSummary>;
  onMarkThreadRead?: (conversationId: string, threadId: string, upToSeq?: string | null) => void;
  // A Message to scroll to and focus once this Thread has loaded.
  focusMessage?: string | null;
  // The focus request landed; the dialog clears it so a later trail remount
  // does not steal focus again.
  onFocusMessageConsumed?: (message: string) => void;
}

// One Task's reading body: first the reader's Requests and the current block,
// then its prerequisites and dependents, its accessible deliverables, and the
// full work log or discussion. It reads the container's own record, never
// another Task's discussion.
export default function TaskThread(props: TaskThreadProps) {
  const workPlanOf = (group: string, thread: string, task?: string): WorkPlanSummary | null => {
    if (props.workPlanOf !== undefined) return props.workPlanOf(group, thread, task);
    const known = task
      ? props.tasks.find((entry) => entry.task === task)
      : props.tasks.find((entry) => entry.thread === thread || entry.root_message === thread);
    return known?.work_plan_summary ?? null;
  };
  const initialCached = untrack(() =>
    props.threadCache?.getThread(props.containerId, props.task.thread),
  );
  const diagramLightbox = createDiagramLightbox();
  const [messages, setMessages] = createSignal<Message[]>(initialCached?.messages ?? []);
  const [hasEarlier, setHasEarlier] = createSignal(initialCached?.hasEarlierMessages ?? false);
  const [olderCursor, setOlderCursor] = createSignal<string | null>(
    initialCached?.olderCursor ?? null,
  );
  const [loadingEarlier, setLoadingEarlier] = createSignal(false);
  const [loading, setLoading] = createSignal(initialCached === undefined);
  const [loaded, setLoaded] = createSignal(initialCached !== undefined);
  const [error, setError] = createSignal<string | null>(null);
  const [approvals, setApprovals] = createSignal<Array<Approval | ApprovalAudienceView>>(
    initialCached?.approvals ?? [],
  );
  const [questions, setQuestions] = createSignal<QuestionView[]>(initialCached?.questions ?? []);
  const [wait, setWait] = createSignal<RunWait | null>(initialCached?.wait ?? null);
  const [runBot, setRunBot] = createSignal<string | null>(initialCached?.runBot ?? null);
  const [runBusyElsewhere, setRunBusyElsewhere] = createSignal(false);
  const [answeredCredentials, setAnsweredCredentials] = createSignal<string[]>([]);
  const [busyApproval, setBusyApproval] = createSignal<string | null>(null);
  const [bulkApproving, setBulkApproving] = createSignal(false);
  const [selectedWaitingId, setSelectedWaitingId] = createSignal<string | null>(null);
  function openTaskList(input: TaskListCardInput): Promise<string | null> | string | null {
    const groups = new Set(input.items.map((item) => item.group));
    if (groups.size === 1) {
      const group = [...groups][0];
      if (group) {
        if ((props.groups ?? []).some((known) => known.id === group)) {
          if (props.onOpenGroupBoard) {
            props.onOpenGroupBoard(group);
            return null;
          }
          return (
            props.onOpenAction?.({
              kind: "group",
              group_id: group,
              open: "view",
            }) ?? null
          );
        }
        if ((props.boards ?? []).some((known) => known.board === group)) {
          return (
            props.onOpenAction?.({
              kind: "board",
              board_id: group,
              open: "view",
            }) ?? null
          );
        }
      }
    }
    props.onOpenAllTasks?.();
    return null;
  }
  let waitFocusToken = 0;
  let waitFocusTimer: ReturnType<typeof setTimeout> | null = null;
  let sectionsEl: HTMLDivElement | undefined;
  onCleanup(() => {
    waitFocusToken += 1;
    if (waitFocusTimer !== null) {
      clearTimeout(waitFocusTimer);
      waitFocusTimer = null;
    }
  });
  createEffect(
    () => props.focusWait,
    (request) => {
      if (!request) {
        waitFocusToken += 1;
        if (waitFocusTimer !== null) {
          clearTimeout(waitFocusTimer);
          waitFocusTimer = null;
        }
        return;
      }
      const token = ++waitFocusToken;
      if (waitFocusTimer !== null) {
        clearTimeout(waitFocusTimer);
        waitFocusTimer = null;
      }
      if (request.kind === "approval") setSelectedWaitingId(request.id);
      const attempt = (remaining: number) => {
        if (token !== waitFocusToken) return;
        let found: HTMLElement | null = null;
        for (const element of sectionsEl?.querySelectorAll<HTMLElement>("[data-wait-card]") ?? []) {
          if (element.dataset.waitCard === request.id && element.isConnected) {
            found = element;
            break;
          }
        }
        if (found) {
          found.scrollIntoView?.({ block: "center", inline: "nearest" });
          found.focus?.({ preventScroll: true });
          return;
        }
        if (remaining > 0) {
          waitFocusTimer = setTimeout(() => {
            waitFocusTimer = null;
            attempt(remaining - 1);
          }, 25);
        }
      };
      attempt(80);
    },
  );
  const [busyQuestion, setBusyQuestion] = createSignal<string | null>(null);
  const [busyCredential, setBusyCredential] = createSignal<string | null>(null);
  const [busyTakeover, setBusyControlRequest] = createSignal(false);
  const [cardError, setCardError] = createSignal<string | null>(null);
  const [cardsError, setCardsError] = createSignal<string | null>(null);
  const [localComputerId, setLocalComputerId] = createSignal<string | null | undefined>(undefined);
  const [pageTitles, setPageTitles] = createSignal<Record<string, string>>({});
  const [initialReadSeq, setInitialReadSeq] = createSignal<string | null>(null);
  let lastMarkedKey = "";
  const narrow = createNarrowViewport();
  let generation = 0;
  let visitGeneration = 0;
  let cardsGeneration = 0;
  let pageTitleGeneration = 0;
  let settled = initialCached !== undefined;
  let cardsReady = initialCached !== undefined;
  let lastEvent = -1;
  let lastRefresh = -1;
  let lastActiveRun: string | null | undefined;
  let shownThread = "";

  const archived = () => props.archived;
  const canPost = () => props.canPost;
  const soloOwner = () => props.soloOwner;
  const transactionError = (reason: unknown) =>
    props.kind === "board" ? boardCommandError(reason) : messageFor(reason);
  const machineOwnerFirstUse = (card: Approval | ApprovalAudienceView) =>
    "reason" in card &&
    (card.reason === "first_use_local" ||
      card.reason === "app_access" ||
      card.reason === "app_foreground") &&
    (props.computers ?? []).some(
      (computer) => computer.id === card.computer && computer.owner === props.account.id,
    );
  const loadBot = (id: string | null | undefined): Bot | undefined => {
    const executor = taskExecutor(props.task);
    const resolved = id ?? executor ?? runBot();
    return resolved === null || resolved === undefined
      ? undefined
      : props.bots.find((bot) => bot.id === resolved);
  };
  const taskBot = () => loadBot(undefined);
  const taskComputer = () => {
    const computer = taskBot()?.computer;
    return computer === undefined
      ? null
      : (props.computers.find((known) => known.id === computer) ?? null);
  };
  // The Hosted Computer the active Run waits to wake, while it is queued.
  const queuedComputer = () => {
    if (props.task.active_run === null) return null;
    const computer = taskComputer();
    return computer !== null && hostedWorkerState(computer, false) === "queued" ? computer : null;
  };
  // A queued target keeps the ordinary waking phrase for five seconds; a
  // target change, leaving the queue, or the Task ending cancels the wait.
  const queuedTargetKey = createMemo(() => {
    const computer = queuedComputer();
    return computer === null ? null : `${props.task.active_run}:${computer.id}`;
  });
  const queueSettled = createQueueSettle(queuedTargetKey);
  const queueComputerName = (computer: Computer): string =>
    computer.space ? t("computer.space") : computer.name;
  // The reader's own online Local Computer, when they have one to switch to.
  const localComputer = () => onlineLocalComputer(props.computers, props.account.id);
  const localComputerName = () => {
    const local = localComputer();
    return local === null ? "" : computerDisplayName(local, props.computers);
  };
  // The quiet hint under the queued wake, chosen by who the reader is and what
  // they have at hand. Only the Bot's owner may change its Computer.
  const queueHint = (): QueueHintKind | null => {
    const bot = taskBot();
    return queueHintKind({
      live: true,
      settled: queueSettled(),
      botOwner: bot !== undefined && bot.owner === props.account.id,
      queueExhausted: false,
      local: localComputer(),
      narrow: narrow(),
      canOpenBotComputer: props.onOpenBotComputerSettings !== undefined && bot !== undefined,
      canOpenComputers: props.onOpenComputers !== undefined,
    });
  };
  const openBotComputer = () => {
    const bot = taskBot();
    if (bot !== undefined) props.onOpenBotComputerSettings?.(bot.id);
  };
  // A failed Bot Message is shown and copied in the reader's language.
  const viewerIsAdmin = () => props.account.role === "owner" || props.account.role === "admin";
  const shownMessageText = (message: Message): string => {
    if (message.author.kind !== "bot") return message.text;
    const copy = localizedFailureCopy(message.text, undefined, locale(), viewerIsAdmin());
    return copy === null ? message.text : t(copy.key, copy.params);
  };

  function commandError(reason: unknown): string {
    return transactionError(reason);
  }

  async function load(
    container = props.containerId,
    thread = props.task.thread,
    commands = props.commands,
    options: { hot?: boolean } = {},
  ): Promise<void> {
    const current = ++generation;
    const hot = options.hot === true;
    const cache = untrack(() => props.threadCache);
    const kind = untrack(() => props.kind);
    const token = cache?.beginThreadFetch(container, thread, kind);
    if (!hot && !settled) setLoading(true);
    setError(null);
    try {
      const answer = await commands.command("conversation_read", {
        conversation: container,
        thread,
        limit: 50,
      });
      if (current !== generation) return;
      settled = true;
      const page = unpackMessagePage(answer);
      const previous = untrack(() => messages());
      const prior = new Map(previous.map((message) => [message.id, message]));
      const nextPage = page.messages.map((incoming) => {
        const existing = prior.get(incoming.id);
        return existing && sameJson(existing, incoming) ? existing : incoming;
      });
      const firstLatest = nextPage[0];
      const latestIds = new Set(nextPage.map((message) => message.id));
      const overlaps = previous.some((message) => latestIds.has(message.id));
      let merged: Message[];
      let nextHasEarlier = page.has_more;
      let nextOlderCursor = page.older_cursor ?? null;
      if (page.has_more && overlaps && firstLatest !== undefined) {
        const earlier = previous.filter(
          (message) =>
            message.seq !== "optimistic" &&
            !latestIds.has(message.id) &&
            compareSeq(message.seq, firstLatest.seq) < 0,
        );
        merged = [...earlier, ...nextPage];
        if (earlier.length === 0) {
          nextHasEarlier = page.has_more;
          nextOlderCursor = page.older_cursor ?? null;
        } else {
          nextHasEarlier = untrack(hasEarlier);
          nextOlderCursor = untrack(olderCursor);
        }
      } else {
        merged = nextPage;
      }
      setMessages(merged);
      setHasEarlier(nextHasEarlier);
      setOlderCursor(nextOlderCursor);
      setLoaded(true);
      if (cache && token) {
        const cards = cardsReady
          ? {
              approvals: untrack(approvals),
              questions: untrack(questions),
              wait: untrack(wait),
              runBot: untrack(runBot),
            }
          : {};
        cache.commitThread(container, thread, token, {
          kind,
          messages: merged,
          hasEarlierMessages: nextHasEarlier,
          olderCursor: nextOlderCursor,
          ...cards,
        });
      }
    } catch (reason) {
      if (isAccessLost(reason)) {
        cache?.evictThread(container, thread);
        if (current !== generation) return;
        settled = false;
        cardsReady = false;
        setMessages([]);
        setHasEarlier(false);
        setOlderCursor(null);
        setApprovals([]);
        setQuestions([]);
        setWait(null);
        setRunBot(null);
        setLoaded(false);
        setError(messageFor(reason));
        return;
      }
      if (current !== generation) return;
      if (hot) cache?.markThreadDirty(container, thread);
      setError(messageFor(reason));
    } finally {
      if (current === generation) setLoading(false);
    }
  }

  async function loadEarlier(): Promise<void> {
    const cursor = olderCursor();
    if (!cursor || !hasEarlier() || loadingEarlier()) return;
    const currentVisit = visitGeneration;
    const el = props.scrollContainer?.();
    const beforeHeight = el?.scrollHeight ?? 0;
    const beforeTop = el?.scrollTop ?? 0;
    const container = props.containerId;
    const thread = props.task.thread;
    const commands = props.commands;
    setLoadingEarlier(true);
    try {
      const answer = await commands.command("conversation_read", {
        conversation: container,
        thread,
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
      if (page.messages.length > 0 && el !== undefined) {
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

  // The Cards this Task's Thread waits on. The approval and Question reads are
  // granted by the container; a Run read names a Control request, and a
  // refusal there only means no Card is shown. A failed list is kept visible
  // with Retry rather than passed off as no request.
  async function loadCards(
    container = untrack(() => props.containerId),
    activeRun = untrack(() => props.task.active_run),
    commands = untrack(() => props.commands),
    thread = untrack(() => props.task.thread),
  ): Promise<void> {
    const current = ++cardsGeneration;
    const cache = untrack(() => props.threadCache);
    const [approvalRows, questionRows, runRow] = await Promise.all([
      commands.command("approval_list", { chat: container }).then(
        (value) => ({ ok: true as const, value }),
        (reason: unknown) => ({ ok: false as const, reason }),
      ),
      commands.command("question_list", { conversation: container }).then(
        (value) => ({ ok: true as const, value }),
        (reason: unknown) => ({ ok: false as const, reason }),
      ),
      activeRun === null
        ? Promise.resolve({ ok: true as const, value: null })
        : commands.command("run_show", { run: activeRun }).then(
            (value) => ({ ok: true as const, value }),
            () => ({ ok: true as const, value: null }),
          ),
    ]);
    const approvalLost = !approvalRows.ok && isAccessLost(approvalRows.reason);
    const questionLost = !questionRows.ok && isAccessLost(questionRows.reason);
    if (approvalLost || questionLost) {
      cache?.evictThread(container, thread);
      if (current !== cardsGeneration) return;
      cardsReady = false;
      setApprovals([]);
      setQuestions([]);
      setWait(null);
      setRunBot(null);
      const lostReason =
        approvalLost && !approvalRows.ok
          ? approvalRows.reason
          : !questionRows.ok
            ? questionRows.reason
            : null;
      setCardsError(messageFor(lostReason));
      return;
    }
    if (current !== cardsGeneration) return;
    const decisions = untrack(() => props.approvalDecisions?.() ?? {});
    const decided = (card: Approval | ApprovalAudienceView) =>
      withApprovalDecision(card, decisions[card.approval]);
    let failed: string | null = null;
    if (approvalRows.ok) {
      const listed = Array.isArray(approvalRows.value)
        ? (approvalRows.value as Array<Approval | ApprovalAudienceView>)
        : [];
      setApprovals((shown) => mergeTaskApprovals(listed.map(decided), shown.map(decided)));
    } else {
      failed = messageFor(approvalRows.reason);
    }
    if (questionRows.ok) {
      setQuestions(Array.isArray(questionRows.value) ? (questionRows.value as QuestionView[]) : []);
    } else {
      failed = messageFor(questionRows.reason);
    }
    const run = runRow.value as {
      waiting?: RunWait | null;
      bot?: string | null;
      status?: string;
      busy_elsewhere?: boolean;
    } | null;
    setWait(run?.waiting ?? null);
    setRunBot(run?.bot ?? null);
    setRunBusyElsewhere(run?.status === "queued" && run.busy_elsewhere === true);
    setCardsError(failed);
    if (failed === null) {
      cardsReady = true;
      cache?.saveThreadCards(container, thread, {
        approvals: untrack(approvals),
        questions: untrack(questions),
        wait: untrack(wait),
        runBot: untrack(runBot),
      });
    }
  }

  function retryCards(): void {
    setCardsError(null);
    void loadCards(props.containerId, props.task.active_run, props.commands, props.task.thread);
  }

  function retryAll(): void {
    setError(null);
    setCardsError(null);
    setCardError(null);
    void load(props.containerId, props.task.thread);
    void loadCards(props.containerId, props.task.active_run, props.commands, props.task.thread);
  }

  createEffect(
    () => ({
      container: props.containerId,
      thread: props.task.thread,
      activeRun: props.task.active_run,
      events: props.events(),
      refresh: props.refreshKey,
    }),
    ({ container, thread, activeRun, events, refresh }) => {
      const key = `${container}\u0000${thread}`;
      if (key !== shownThread) {
        shownThread = key;
        visitGeneration += 1;
        settled = false;
        cardsReady = false;
        lastMarkedKey = "";
        setInitialReadSeq(
          untrack(() => {
            const wasUnread = Boolean(props.unreadThreads?.[thread]);
            if (!wasUnread) return null;
            const stored = props.readSeqs?.[`${container}/${thread}`];
            const baseline = props.readBaselineSeq;
            const seq =
              stored && baseline
                ? compareSeq(stored, baseline) >= 0
                  ? stored
                  : baseline
                : (stored ?? baseline ?? "0");
            return seq !== "0" ? seq : null;
          }),
        );
        const cached = untrack(() => props.threadCache?.getThread(container, thread));
        if (cached) {
          setMessages(cached.messages);
          setHasEarlier(cached.hasEarlierMessages);
          setOlderCursor(cached.olderCursor);
          setApprovals(cached.approvals);
          setQuestions(cached.questions);
          setWait(cached.wait);
          setRunBot(cached.runBot);
          setLoaded(true);
          setLoading(false);
          setError(null);
          settled = true;
          cardsReady = true;
        } else {
          setMessages([]);
          setHasEarlier(false);
          setOlderCursor(null);
          setApprovals([]);
          setQuestions([]);
          setLoaded(false);
          setLoading(true);
          setError(null);
          setWait(null);
          setRunBot(null);
        }
        setLoadingEarlier(false);
        setCardError(null);
        setCardsError(null);
        setRunBusyElsewhere(false);
        setAnsweredCredentials([]);
        setBusyApproval(null);
        setBusyQuestion(null);
        setBusyCredential(null);
        setBusyControlRequest(false);
        lastEvent = events;
        lastRefresh = refresh;
        lastActiveRun = activeRun;
        void load(
          container,
          thread,
          untrack(() => props.commands),
          { hot: cached !== undefined },
        );
        void loadCards(
          container,
          activeRun,
          untrack(() => props.commands),
          thread,
        );
        return;
      }
      if (events !== lastEvent || refresh !== lastRefresh) {
        lastEvent = events;
        lastRefresh = refresh;
        lastActiveRun = activeRun;
        void load(container, thread);
        void loadCards(container, activeRun, undefined, thread);
        return;
      }
      if (activeRun !== lastActiveRun) {
        lastActiveRun = activeRun;
        void loadCards(container, activeRun, undefined, thread);
        return;
      }
      if (!settled) {
        void load(container, thread);
        void loadCards(container, activeRun, undefined, thread);
      }
    },
  );

  // Another client's answer reaches this Task through the record's decision
  // map even when the container event itself does not reload the list.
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
    pageTitleGeneration += 1;
  });

  // The local machine id decides whether a Local Screen may be claimed. The
  // shell answers it narrowly; a known answer survives a failed reread.
  const taskComputerId = createMemo(() => taskComputer()?.id ?? "");
  createEffect(taskComputerId, (computer) => {
    if (computer === "") return;
    let cancelled = false;
    void readLocalComputerId(computer).then(
      (id) => {
        if (!cancelled) setLocalComputerId(id);
      },
      () => {
        if (!cancelled) setLocalComputerId(null);
      },
    );
    return () => {
      cancelled = true;
    };
  });

  createEffect(
    () => ({ settledNow: !loading(), onReady: props.onReady }),
    ({ settledNow, onReady }) => {
      if (settledNow) onReady?.();
    },
  );

  // Advance this Task Thread's persisted read cursor once messages have landed
  // and as live replies arrive while visible.
  function markTaskThreadRead(container: string, thread: string, list: readonly Message[]) {
    if (typeof document !== "undefined" && document.visibilityState === "hidden") return;
    let newestSeq: string | null = null;
    for (const message of list) {
      if (message.seq === "optimistic") continue;
      if (newestSeq === null || compareSeq(message.seq, newestSeq) > 0) {
        newestSeq = message.seq;
      }
    }
    const key = `${container}\0${thread}\0${newestSeq ?? ""}`;
    if (key === lastMarkedKey) return;
    lastMarkedKey = key;
    props.onMarkThreadRead?.(container, thread, newestSeq);
  }
  createEffect(
    () => ({
      container: props.containerId,
      thread: props.task.thread,
      ready: !loading() && error() === null,
      list: messages(),
    }),
    ({ container, thread, ready, list }) => {
      if (!ready) return;
      untrack(() => markTaskThreadRead(container, thread, list));
    },
  );
  if (typeof document !== "undefined") {
    const onVisible = () => {
      if (document.visibilityState !== "visible") return;
      if (untrack(loading) || untrack(error) !== null) return;
      markTaskThreadRead(props.containerId, props.task.thread, untrack(messages));
    };
    document.addEventListener("visibilitychange", onVisible);
    onCleanup(() => document.removeEventListener("visibilitychange", onVisible));
  }
  const firstUnreadLogMessageId = createMemo<string | null>(() => {
    const after = initialReadSeq();
    if (!after) return null;
    for (const message of logMessages()) {
      if (message.seq === "optimistic") continue;
      if (message.author.kind === "user" && message.author.id === props.account.id) continue;
      if (compareSeq(message.seq, after) > 0) return message.id;
    }
    return null;
  });
  let handledFocusMessage: string | null = null;

  function taskLabel(task: TaskView): string {
    return taskDisplayTitle(task, props.titles, t("boards.task.untitled"), viewerIsAdmin());
  }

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
    if (known) return botDisplayName(known, props.bots, []);
    const deleted = props.deletedBots.find((bot) => bot.bot === id);
    return deleted
      ? t("group.botDeleted", { name: deleted.name })
      : t("boards.task.botUnavailable");
  }

  function executorName(id: string | null | undefined): string {
    if (id === null || id === undefined) return t("task.unassigned");
    return botName(id);
  }

  const messageIds = () => new Set(messages().map((message) => message.id));

  // The Approval Cards this reader sees: waiting ones and the answers made in
  // this Thread, kept with the exact first-use outcome. A Board's Approval
  // list carries the Acting User's complete Card and a bounded audience
  // projection for every other member; a Group uses the same projection.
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
  const activeWaitingApproval = createMemo(() => {
    const list = waitingApprovals();
    if (list.length === 0) return null;
    const selected = selectedWaitingId();
    if (selected !== null) {
      const found = list.find((approval) => approval.approval === selected);
      if (found) return found;
    }
    return list[0] ?? null;
  });
  const navigateWaitingApproval = (step: number) => {
    const list = waitingApprovals();
    const next = list[Math.min(Math.max(step, 0), list.length - 1)];
    setSelectedWaitingId(next ? next.approval : null);
  };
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
  const displayedApprovals = () => {
    const active = activeWaitingApproval();
    return [
      ...(active === null ? [] : [active]),
      ...expiredDraftApprovals(),
      ...answeredApprovals(),
    ];
  };
  const canBulkApproveCard = (card: Approval) =>
    card.reason !== "cross_computer_pivot" &&
    card.reason !== "computer_permission" &&
    card.reason !== "app_access" &&
    card.reason !== "app_foreground" &&
    (card.outgoing_draft === undefined || card.outgoing_draft === null) &&
    !isHighRiskApproval(card, approvalIntent(card));
  const allowAllOffered = () =>
    canPost() &&
    soloOwner() &&
    !archived() &&
    waitingApprovals().length > 1 &&
    waitingApprovals().every((card) => !isAudienceApproval(card) && canBulkApproveCard(card));
  const waitingQuestions = () => {
    const ids = messageIds();
    return questions().filter(
      (question) =>
        !question.decision && !question.expired && !question.closed && ids.has(question.message),
    );
  };
  const taskRunIds = createMemo(() => {
    const ids = new Set<string>();
    if (props.task.active_run) ids.add(props.task.active_run);
    for (const message of messages()) {
      if (message.run) ids.add(message.run);
      for (const run of message.runs ?? []) ids.add(run);
    }
    const group = props.groups?.find((entry) => entry.id === props.containerId);
    for (const summary of group?.active_runs ?? []) {
      if (summary.thread_id === props.task.thread) ids.add(summary.run);
    }
    return ids;
  });
  const waitingCredentials = () => {
    const runs = taskRunIds();
    return props.credentials.filter(
      (request) =>
        request.chat === props.containerId &&
        (request.thread != null ? request.thread === props.task.thread : runs.has(request.run)) &&
        request.saved !== true &&
        request.declined !== true &&
        request.expired !== true &&
        request.granted_entry == null &&
        !answeredCredentials().includes(request.request),
    );
  };
  const takeover = () => {
    const current = wait();
    if (
      current === null ||
      props.task.owner !== props.account.id ||
      current.reason !== "control_request" ||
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
  const localAssistance = () =>
    localComputerNeedsDirectAssistance(
      taskComputer(),
      taskBot(),
      props.account.id,
      localComputerId(),
      localSpacePage(),
      takeover()?.accepted === true,
    );
  const waitingCards = () =>
    waitingApprovals().length +
      waitingQuestions().length +
      waitingCredentials().length +
      (takeover() === null ? 0 : 1) >
    0;
  const ownWaiting = () => {
    const mine = waitingApprovals().filter(
      (approval) => !isAudienceApproval(approval) || approval.can_answer === true,
    );
    return (
      mine.length +
      waitingQuestions().length +
      waitingCredentials().length +
      (takeover() === null ? 0 : 1)
    );
  };
  const otherWaitingApproval = () =>
    waitingApprovals().some(
      (approval) => isAudienceApproval(approval) && approval.can_answer !== true,
    );
  const hasRequests = () =>
    shownApprovals().length > 0 ||
    waitingQuestions().length > 0 ||
    waitingCredentials().length > 0 ||
    takeover() !== null;
  const pendingNote = () => {
    if (props.task.state !== "blocked" || ownWaiting() > 0) return null;
    return otherWaitingApproval()
      ? t("boards.dialog.waitingApprovalOther")
      : t("boards.dialog.waitingReply");
  };
  const liveTaskStatusEntry = createMemo<TaskStatusEntryHydration | null>(() => {
    const task = props.task;
    const group = props.groups?.find((known) => known.id === task.group);
    const assigneeId = task.claimed_by ?? task.assignee ?? undefined;
    const assigneeName = assigneeId
      ? props.bots.find((bot) => bot.id === assigneeId)?.name
      : undefined;
    const threadRuns = (group?.active_runs ?? []).filter((run) => run.thread_id === task.thread);
    const waiting =
      waitingApprovals().length > 0 ||
      waitingQuestions().length > 0 ||
      waitingCredentials().length > 0 ||
      takeover() !== null ||
      threadRuns.some((run) => run.status === "waiting");
    const running =
      task.active_run !== null ||
      threadRuns.some((run) => run.status === "running" || run.status === "queued");
    const activity: LiveActivity = waiting
      ? "waiting"
      : (props.liveActivity ?? (running ? "running" : task.state === "failed" ? "failed" : "idle"));
    const title = sanitizeTaskStatusText(
      task.title?.trim() || props.titles[task.thread] || "",
      120,
    );
    const stateReason = sanitizeTaskStatusText(task.state_reason ?? "");
    return {
      kind: "task",
      task: task.task,
      group: task.group,
      thread: task.thread,
      title,
      group_name: group?.name ?? "",
      group_bot_count: group ? assignableBots(group, props.bots).length : props.bots.length,
      state: task.state,
      activity,
      ...(stateReason ? { state_reason: stateReason } : {}),
      ...(assigneeId ? { assignee_id: assigneeId } : {}),
      ...(assigneeName ? { assignee_name: assigneeName } : {}),
    };
  });
  function taskStatusForMessage(message: Message): TaskStatusHydration | null | undefined {
    const card = message.card;
    if (!card || card.kind !== TASK_DETAIL_CARD_KIND) return undefined;
    const input = parseTaskDetailCardInput(card);
    const live = liveTaskStatusEntry();
    if (!input || !live || input.task !== props.task.task) return undefined;
    return { items: [live], hidden: false };
  }

  async function decideApproval(
    approval: Approval | ApprovalAudienceView,
    allow: boolean,
    lasting: boolean,
    outgoingDraft?: OutgoingDraftValues,
  ): Promise<boolean> {
    if (busyApproval() !== null) return false;
    const visit = visitGeneration;
    setBusyApproval(approval.approval);
    setCardError(null);
    try {
      const carriesDraft =
        approval.outgoing_draft !== undefined && approval.outgoing_draft !== null;
      // An outgoing draft is sent one time and never creates a lasting rule.
      const sentLasting =
        !carriesDraft &&
        (soloOwner() ||
          machineOwnerFirstUse(approval) ||
          ("can_last" in approval && approval.can_last === true)) &&
        lasting;
      const values =
        allow && carriesDraft && outgoingDraft !== undefined
          ? normalizeOutgoingDraftValues(outgoingDraft)
          : undefined;
      await props.commands.command("approval_decide", {
        approval: approval.approval,
        allow,
        // Only a solo container offers a lasting answer, plus the machine
        // owner's own first-use answer, which sets that machine's policy.
        lasting: sentLasting,
        ...(values !== undefined ? { outgoing_draft: values } : {}),
      });
      if (visit !== visitGeneration) return false;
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
      await loadCards(props.containerId, props.task.active_run, props.commands);
      if (visit === visitGeneration) props.onChanged();
      return visit === visitGeneration;
    } catch (reason) {
      if (visit === visitGeneration) setCardError(commandError(reason));
      return false;
    } finally {
      if (visit === visitGeneration) setBusyApproval(null);
    }
  }

  // Answers every waiting Approval a solo, unarchived Board may bulk-answer,
  // one at a time. A card already decided meanwhile (including one the User
  // denied) is never answered again by the loop.
  async function allowAllApprovals(): Promise<void> {
    if (bulkApproving() || busyApproval() !== null) return;
    const cards = waitingApprovals().filter(
      (card): card is Approval => !isAudienceApproval(card) && canBulkApproveCard(card),
    );
    if (cards.length <= 1) return;
    const visit = visitGeneration;
    setBulkApproving(true);
    setCardError(null);
    try {
      for (const card of cards) {
        if (visit !== visitGeneration) return;
        const current = approvals().find((known) => known.approval === card.approval);
        if (
          current === undefined ||
          isAudienceApproval(current) ||
          current.decided === true ||
          current.decided === false ||
          current.expired === true
        ) {
          continue;
        }
        if (!(await decideApproval(current, true, false))) break;
      }
    } finally {
      if (visit === visitGeneration) setBulkApproving(false);
    }
  }

  async function decideQuestion(question: QuestionView, decision: QuestionDecision): Promise<void> {
    if (busyQuestion() !== null) return;
    const visit = visitGeneration;
    setBusyQuestion(question.question);
    setCardError(null);
    try {
      await props.commands.command("question_decide", {
        question: question.question,
        decision,
      });
      if (visit !== visitGeneration) return;
      await loadCards(props.containerId, props.task.active_run, props.commands);
      if (visit === visitGeneration) props.onChanged();
    } catch (reason) {
      if (visit === visitGeneration) setCardError(commandError(reason));
    } finally {
      if (visit === visitGeneration) setBusyQuestion(null);
    }
  }

  async function saveCredential(
    request: VaultRequest,
    submission: CredentialSubmission,
  ): Promise<string | null> {
    if (busyCredential() !== null) return null;
    const visit = visitGeneration;
    setBusyCredential(request.request);
    setCardError(null);
    try {
      await submitCredentialAnswer(props.commands, request, submission);
      if (visit !== visitGeneration) return null;
      setAnsweredCredentials([...answeredCredentials(), request.request]);
      props.onVaultChanged();
      props.onChanged();
      return null;
    } catch (reason) {
      return visit === visitGeneration ? commandError(reason) : null;
    } finally {
      if (visit === visitGeneration) setBusyCredential(null);
    }
  }

  async function grantCredential(
    request: VaultRequest,
    entry: string,
    persistent: boolean,
  ): Promise<string | null> {
    if (busyCredential() !== null) return null;
    const visit = visitGeneration;
    setBusyCredential(request.request);
    setCardError(null);
    try {
      await props.commands.command("vault_submit_scoped", {
        request: request.request,
        grant: { entry, persistent },
        ephemeral: false,
      });
      if (visit !== visitGeneration) return null;
      setAnsweredCredentials([...answeredCredentials(), request.request]);
      props.onVaultChanged();
      props.onChanged();
      return null;
    } catch (reason) {
      return visit === visitGeneration ? commandError(reason) : null;
    } finally {
      if (visit === visitGeneration) setBusyCredential(null);
    }
  }

  async function declineCredential(request: VaultRequest): Promise<string | null> {
    if (busyCredential() !== null) return null;
    const visit = visitGeneration;
    setBusyCredential(request.request);
    setCardError(null);
    try {
      await props.commands.command("vault_decline", { request: request.request });
      if (visit !== visitGeneration) return null;
      setAnsweredCredentials([...answeredCredentials(), request.request]);
      props.onChanged();
      return null;
    } catch (reason) {
      return visit === visitGeneration ? commandError(reason) : null;
    } finally {
      if (visit === visitGeneration) setBusyCredential(null);
    }
  }

  async function decideControlRequest(
    takeControl: boolean,
    localAssistance = false,
  ): Promise<void> {
    const current = takeover();
    if (current === null || busyTakeover()) return;
    const visit = visitGeneration;
    setBusyControlRequest(true);
    setCardError(null);
    try {
      const decision = await props.commands.command("control_decide", {
        run: current.run,
        request: current.request,
        take_control: takeControl,
        ...(localAssistance && takeControl ? { handled: true } : {}),
      });
      if (localAssistance && takeControl && decision.status !== "declined") {
        const stale = decision.status === "stale_request" || decision.status === "already_resolved";
        throw new Error(t(stale ? "chat.controlRequest.stale" : "chat.controlRequest.unavailable"));
      }
      if (visit !== visitGeneration) return;
      await loadCards(props.containerId, props.task.active_run, props.commands);
      if (visit === visitGeneration) props.onChanged();
    } catch (reason) {
      if (visit === visitGeneration) setCardError(commandError(reason));
    } finally {
      if (visit === visitGeneration) setBusyControlRequest(false);
    }
  }

  // The draft edit gate follows the hello: an older Space keeps the draft
  // read-only, and a reconnect re-reads the negotiated protocol.
  const draftEditable = () => {
    props.commands.connectionRevision?.();
    return props.commands.supportsOutgoingDraftEdits?.() ?? false;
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

  // The dependency context reads the container's own Task list: the direct
  // prerequisites this Task still lists (including a canceled or completed
  // one, so nothing reads as done by mistake) and the readable Tasks that
  // still wait on it. An unreadable need stays unnamed.
  const byTask = createMemo(() => new Map(props.tasks.map((task) => [task.task, task])));
  const directNeeds = () =>
    props.task.needs.flatMap((need) => {
      const prerequisite = byTask().get(need);
      return prerequisite === undefined ? [] : [prerequisite];
    });
  const unresolvedNeeds = () => props.task.needs.filter((need) => !byTask().has(need)).length;
  const dependents = () =>
    props.tasks.filter(
      (task) =>
        task.task !== props.task.task &&
        task.needs.includes(props.task.task) &&
        task.state !== "canceled" &&
        task.state !== "completed",
    );
  const hasDependencies = () =>
    directNeeds().length > 0 ||
    unresolvedNeeds() > 0 ||
    dependents().length > 0 ||
    props.tasksError !== null;

  function stateIcon(
    state: TaskView["state"],
  ): "clock" | "play" | "pause" | "alert" | "check" | "x" {
    switch (state) {
      case "draft":
      case "ready":
      case "waiting":
        return "clock";
      case "claimed":
      case "in_progress":
        return "play";
      case "paused":
        return "pause";
      case "blocked":
      case "failed":
        return "alert";
      case "completed":
        return "check";
      case "canceled":
        return "x";
    }
  }

  function taskRow(task: TaskView) {
    const executor = taskExecutor(task);
    return (
      <button
        class="task-dialog__task-link"
        type="button"
        data-task-id={task.task}
        onClick={() => props.onOpenTask(task)}
      >
        <Icon name={stateIcon(task.state)} size="sm" class="task-dialog__task-link-icon" />
        <span class="task-dialog__task-link-copy">
          <b class="task-dialog__task-link-title">{taskLabel(task)}</b>
          <span class="task-dialog__task-link-meta">
            {executorName(executor)} · {t(`task.state.${task.state}` as MessageKey)}
          </span>
        </span>
        <Icon name="chevron-right" size="sm" class="task-dialog__task-link-arrow" />
      </button>
    );
  }

  // The reliable deliverables this Thread already read: Page Cards whose
  // Page this reader can open (page_show checks access) and Files the
  // container lists for this reader. Nothing is guessed for another Task.
  const pageRefs = createMemo(() => {
    const found = new Map<string, { page: string; version: number }>();
    for (const message of messages()) {
      if (message.card?.kind !== "page") continue;
      const reference = pageCardReference(message.card);
      if (reference === null) continue;
      const known = found.get(reference.page);
      if (known === undefined || reference.version > known.version)
        found.set(reference.page, reference);
    }
    return [...found.values()];
  });
  createEffect(
    () => ({
      refs: pageRefs(),
      commands: props.commands,
      // A Page rename or share change moves the Page Card; the deliverable row
      // reads the same metadata again.
      pageEvents: props.pageEvents,
    }),
    ({ refs, commands }) => {
      const gen = ++pageTitleGeneration;
      if (refs.length === 0) {
        setPageTitles({});
        return;
      }
      void Promise.all(
        refs.map(async (reference) => {
          try {
            const view = await commands.command("page_show", { page: reference.page });
            if (view === null || view.id !== reference.page) return [reference.page, null] as const;
            return [reference.page, view.title] as const;
          } catch {
            return [reference.page, null] as const;
          }
        }),
      ).then((rows) => {
        if (gen !== pageTitleGeneration) return;
        const next: Record<string, string> = {};
        for (const [page, title] of rows) {
          if (title !== null && title.trim() !== "") next[page] = title;
        }
        setPageTitles(next);
      });
    },
  );
  const deliverablePages = () =>
    pageRefs().flatMap((reference) => {
      const title = pageTitles()[reference.page];
      return title === undefined ? [] : [{ page: reference.page, title }];
    });
  const deliverableFiles = createMemo(() => {
    const seen = new Set<string>();
    const list: Array<{ id: string; file: FileSummary }> = [];
    for (const message of messages()) {
      for (const id of messageFiles(message)) {
        if (seen.has(id)) continue;
        const file = props.files[id];
        if (file === undefined || file.chat !== props.containerId) continue;
        seen.add(id);
        list.push({ id, file });
      }
    }
    return list;
  });
  const hasDeliverables = () => deliverablePages().length > 0 || deliverableFiles().length > 0;

  // The Thread's root message carries the Task's instructions. A Task that
  // has not run yet (ready, waiting, or canceled without Bot work) shows those
  // instructions as plain text rather than a Bot's execution record; a Task
  // that ran keeps the complete work log.
  const rootMessage = () => {
    const list = messages();
    return (
      list.find((message) => message.id === props.task.root_message) ??
      list.find((message) => message.id === props.task.thread) ??
      null
    );
  };
  const shownRootText = () => {
    const root = rootMessage();
    return root ? shownMessageText(root) : "";
  };
  const discussionMessages = () => {
    const root = rootMessage();
    return root === null ? messages() : messages().filter((message) => message.id !== root.id);
  };
  const hasExecution = () => {
    const root = rootMessage();
    return messages().some((message) => message.id !== root?.id && message.author.kind === "bot");
  };
  const instruction = () =>
    props.kind === "board" &&
    rootMessage() !== null &&
    (rootMessage()?.text ?? "").trim() !== "" &&
    (props.task.state === "ready" ||
      props.task.state === "waiting" ||
      props.task.state === "canceled") &&
    !hasExecution();
  const instructionText = () => (rootMessage()?.text ?? "").trim();
  const showsLog = () => !instruction() && messages().length > 0;
  const showsInstructions = () => instruction() && instructionText() !== "";
  const showsDiscussion = () =>
    instruction()
      ? discussionMessages().length > 0
      : props.kind === "group" && messages().length > 0;
  const logMessages = () => {
    if (props.kind === "group") return messages();
    if (instruction()) return discussionMessages();
    return messages();
  };
  createEffect(
    () => {
      const message = props.focusMessage ?? null;
      if (message === null || message === handledFocusMessage || !loaded()) return null;
      // A cached Thread may hot-refresh the target Message in after the first
      // render; keep tracking the log until the row exists.
      return { message, messages: logMessages() };
    },
    (request) => {
      if (request === null) return;
      const { message } = request;
      untrack(() => {
        queueMicrotask(() => {
          if (handledFocusMessage === message) return;
          const container = props.scrollContainer?.();
          const row = [
            ...(container?.querySelectorAll<HTMLElement>(".task-dialog__message") ?? []),
          ].find((item) => item.dataset.message === message);
          if (!row) return;
          handledFocusMessage = message;
          row.scrollIntoView?.({ block: "center", inline: "nearest" });
          row.focus({ preventScroll: true });
          props.onFocusMessageConsumed?.(message);
        });
      });
    },
  );
  const logHeading = () =>
    props.kind === "group"
      ? t("boards.dialog.groupDiscussion")
      : instruction()
        ? t("boards.dialog.discussion")
        : t("boards.thread.log");
  const showsLogBlock = () =>
    props.kind === "group" || instruction() ? showsDiscussion() : showsLog();
  const showsEmpty = () =>
    !showsInstructions() &&
    !showsLogBlock() &&
    !hasRequests() &&
    pendingNote() === null &&
    !hasDeliverables() &&
    !hasDependencies() &&
    props.nextRequest == null;

  return (
    <>
      <Show when={error()}>
        {(said) => (
          <Banner
            tone="error"
            class="task-dialog__error task-dialog__banner"
            action={
              <Button variant="quiet" class="task-dialog__retry" onClick={retryAll}>
                {t("boards.retry")}
              </Button>
            }
          >
            {said()}
          </Banner>
        )}
      </Show>
      <Show when={!error() && loading()}>
        <div class="task-dialog__loading">
          <LoadingState label={t("common.loading")} />
        </div>
      </Show>
      <Show when={!loading() && (error() === null || loaded())}>
        <div
          class="task-dialog__sections"
          ref={(element) => {
            sectionsEl = element;
          }}
        >
          <Show when={cardsError()}>
            {(said) => (
              <Banner
                tone="error"
                class="task-dialog__error"
                action={
                  <Button variant="quiet" class="task-dialog__retry" onClick={retryCards}>
                    {t("boards.retry")}
                  </Button>
                }
              >
                {said()}
              </Banner>
            )}
          </Show>
          <Show when={cardError()}>
            {(said) => (
              <Banner tone="error" class="task-dialog__error">
                {said()}
              </Banner>
            )}
          </Show>
          <Show when={queuedComputer()}>
            {(computer) => (
              <div class="task-dialog__queue" data-queued-computer={computer().id}>
                <p class="task-dialog__queue-state" aria-live="polite">
                  {queueSettled()
                    ? t("chat.activity.queued", { computer: queueComputerName(computer()) })
                    : t("chat.activity.waking", { computer: queueComputerName(computer()) })}
                </p>
                <Show when={queueHint()}>
                  {(kind) => (
                    <QueueHint
                      class="task-dialog__queue-hint"
                      data-queue-hint={kind()}
                      live
                      canContinueChat={false}
                      kind={kind()}
                      localComputer={localComputerName()}
                      onUseLocal={openBotComputer}
                      onAddLocal={() => props.onOpenComputers?.()}
                    />
                  )}
                </Show>
              </div>
            )}
          </Show>

          <Show when={runBusyElsewhere()}>
            <div class="task-dialog__queue" data-queued-concurrency>
              <p class="task-dialog__queue-state" role="status" aria-live="polite">
                {t("boards.thread.waitingConcurrency", {
                  bot: taskBot()?.name ?? t("bot.memory.author.bot"),
                })}
              </p>
            </div>
          </Show>

          <Show when={hasRequests()}>
            <section
              class="task-dialog__section task-dialog__requests"
              aria-label={t("boards.thread.requests")}
            >
              <h2 class="task-dialog__section-title">
                {waitingCards() ? t("boards.thread.requests") : t("boards.dialog.requests")}
              </h2>
              <Show when={!canPost() && waitingApprovals().length > 0}>
                <p class="task-dialog__note">
                  {props.soloLocal
                    ? t("boards.thread.waitingApprovalPersonal")
                    : t("boards.thread.waitingApproval")}
                </p>
              </Show>
              <div class="task-dialog__cards">
                <For each={displayedApprovals()}>
                  {(approval) => {
                    const active = () => approval === activeWaitingApproval();
                    const place = () => waitingApprovals().indexOf(approval);
                    const total = () => waitingApprovals().length;
                    const pending = () => busyApproval() !== null || bulkApproving();
                    return isAudienceApproval(approval) ? (
                      <GroupApprovalCard
                        approval={approval}
                        botName={botName(approval.bot)}
                        botPicture={props.bots.find((bot) => bot.id === approval.bot)?.picture}
                        viewer={props.account.id}
                        waitingName={userName(approval.waiting_on)}
                        position={active() ? place() : undefined}
                        total={active() ? total() : undefined}
                        onNavigate={active() && total() > 1 ? navigateWaitingApproval : undefined}
                        canAnswer={
                          approval.can_answer === true && (approval.direct === true || canPost())
                        }
                        pending={pending()}
                        draftEditable={draftEditable()}
                        computers={props.computers}
                        onPermissionGuide={(card, permission) =>
                          requestComputerPermissionGuide(props.commands, card, permission)
                        }
                        onDecide={(card, allow, outgoingDraft, lasting) =>
                          void decideApproval(card, allow, lasting === true, outgoingDraft)
                        }
                      />
                    ) : (
                      <ApprovalCard
                        approval={approval}
                        botName={botName(approval.bot)}
                        botPicture={props.bots.find((bot) => bot.id === approval.bot)?.picture}
                        pending={pending()}
                        group={!soloOwner()}
                        machineOwnerFirstUse={machineOwnerFirstUse(approval)}
                        allowAllOffered={allowAllOffered()}
                        canLasting={soloOwner()}
                        readOnly={archived()}
                        draftEditable={draftEditable()}
                        computers={props.computers}
                        stack={active() && total() > 1 ? waitingApprovals() : undefined}
                        position={active() ? place() : undefined}
                        onNavigate={active() && total() > 1 ? navigateWaitingApproval : undefined}
                        onAllowAll={allowAllOffered() ? () => void allowAllApprovals() : undefined}
                        onOpenApprovalsSettings={props.onOpenApprovalsSettings}
                        onPermissionGuide={(approval, permission) =>
                          requestComputerPermissionGuide(props.commands, approval, permission)
                        }
                        homeComputer={
                          props.bots.find((bot) => bot.id === approval.bot)?.computer ?? null
                        }
                        onDecide={(card, allow, lasting, outgoingDraft) =>
                          void decideApproval(card, allow, lasting, outgoingDraft)
                        }
                      />
                    );
                  }}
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
                      canAnswer={question.can_answer ?? canPost()}
                      waitDirect={question.direct ?? question.acting === props.account.id}
                      actingName={userName(question.acting)}
                      pending={busyQuestion() === question.question}
                      readOnly={archived()}
                      onDecide={(card, decision) => void decideQuestion(card, decision)}
                    />
                  )}
                </For>
                <For each={waitingCredentials()}>
                  {(request) => (
                    <CredentialCard
                      request={request}
                      botName={botName(request.bot)}
                      botPicture={props.bots.find((bot) => bot.id === request.bot)?.picture}
                      group={true}
                      entries={props.vaultEntries}
                      pending={busyCredential() === request.request}
                      readOnly={archived()}
                      onSave={saveCredential}
                      onGrant={grantCredential}
                      onDecline={declineCredential}
                    />
                  )}
                </For>
                <Show when={takeover()}>
                  {(current) => (
                    <>
                      <ControlRequestCard
                        botName={botName(taskBot()?.id ?? runBot())}
                        botPicture={taskBot()?.picture}
                        waitId={current().request || current().run}
                        text={current().text}
                        accepted={current().accepted}
                        pending={busyTakeover()}
                        canControl={canControl()}
                        localAssistance={localAssistance()}
                        readOnly={archived()}
                        onDecide={(takeControl, assistance) =>
                          void decideControlRequest(takeControl, assistance)
                        }
                      />
                      <Show when={!localAssistance()}>
                        <p class="task-dialog__note">{t("boards.thread.controlScreen")}</p>
                      </Show>
                      <Show when={taskBot()}>
                        {(bot) => (
                          <Button
                            variant="quiet"
                            class="task-dialog__open-bot-chat"
                            onClick={() => props.onOpenBotChat(bot().id)}
                          >
                            {t("boards.thread.openBotChat")}
                          </Button>
                        )}
                      </Show>
                    </>
                  )}
                </Show>
              </div>
            </section>
          </Show>

          <Show when={pendingNote()}>
            {(said) => (
              <p class="task-dialog__pending">
                <Icon name="clock" size="sm" />
                <span>{said()}</span>
              </p>
            )}
          </Show>

          <Show when={props.nextRequest && !waitingCards()}>
            <Button
              variant="quiet"
              class="task-dialog__next-request"
              onClick={() => props.nextRequest?.onOpen()}
            >
              {props.nextRequest?.label ?? t("boards.requests.next")}
            </Button>
          </Show>

          <Show when={hasDependencies()}>
            <section
              class="task-dialog__section task-dialog__dependencies"
              aria-label={t("boards.dialog.dependencies")}
            >
              <Show when={props.tasksError}>
                {(said) => (
                  <Banner
                    tone="error"
                    class="task-dialog__error"
                    action={
                      <Button
                        variant="quiet"
                        class="task-dialog__retry"
                        onClick={props.onRetryTasks}
                      >
                        {t("boards.retry")}
                      </Button>
                    }
                  >
                    {said()}
                  </Banner>
                )}
              </Show>
              <Show when={directNeeds().length > 0 || unresolvedNeeds() > 0}>
                <div class="task-dialog__deps-group" data-deps="needs">
                  <h3 class="task-dialog__group-title">{t("boards.dialog.needs")}</h3>
                  <div class="task-dialog__surface">
                    <Show when={directNeeds().length > 0}>
                      <div class="task-dialog__task-list">
                        <For each={directNeeds()}>{(task) => taskRow(task)}</For>
                      </div>
                    </Show>
                    <Show when={unresolvedNeeds() > 0}>
                      <p class="task-dialog__unresolved-needs">
                        {t("boards.dialog.unresolvedNeeds")}
                      </p>
                    </Show>
                  </div>
                </div>
              </Show>
              <Show when={dependents().length > 0}>
                <div class="task-dialog__deps-group" data-deps="dependents">
                  <h3 class="task-dialog__group-title">{t("boards.dialog.dependents")}</h3>
                  <div class="task-dialog__surface">
                    <div class="task-dialog__task-list">
                      <For each={dependents()}>{(task) => taskRow(task)}</For>
                    </div>
                  </div>
                </div>
              </Show>
            </section>
          </Show>

          <Show when={hasDeliverables()}>
            <section
              class="task-dialog__section task-dialog__deliverables"
              aria-label={t("boards.dialog.deliverables")}
            >
              <h2 class="task-dialog__section-title">{t("boards.dialog.deliverables")}</h2>
              <div class="task-dialog__surface task-dialog__surface--rows">
                <For each={deliverablePages()}>
                  {(page) => (
                    <button
                      class="task-dialog__page-row"
                      type="button"
                      data-page={page.page}
                      onClick={(event) => props.onOpenPage(page.page, event.currentTarget)}
                    >
                      <span class="task-dialog__row-icon">
                        <Icon name="presentation" size="sm" />
                      </span>
                      <span class="task-dialog__row-copy">
                        <b>{page.title}</b>
                        <span>{t("page.kind")}</span>
                      </span>
                      <Icon name="chevron-right" size="sm" class="task-dialog__row-arrow" />
                    </button>
                  )}
                </For>
                <For each={deliverableFiles()}>
                  {(entry) => (
                    <div class="task-dialog__file">
                      <FileCard variant="row" id={entry.id} file={entry.file} />
                    </div>
                  )}
                </For>
              </div>
            </section>
          </Show>

          <Show when={showsInstructions()}>
            <section
              class="task-dialog__section task-dialog__instructions"
              aria-label={t("boards.dialog.instructions")}
            >
              <h2 class="task-dialog__section-title">{t("boards.dialog.instructions")}</h2>
              <div class="task-dialog__surface task-dialog__surface--plain">
                <p class="task-dialog__plain">
                  <InlineEntityText text={shownRootText()} />
                </p>
              </div>
            </section>
          </Show>

          <Show when={showsLogBlock()}>
            <section
              class={
                props.kind === "group" || instruction()
                  ? "task-dialog__section task-dialog__discussion"
                  : "task-dialog__section task-dialog__log"
              }
              aria-label={logHeading()}
            >
              <h2 class="task-dialog__section-title">{logHeading()}</h2>
              <div class="task-dialog__surface task-dialog__surface--log">
                <Show when={hasEarlier()}>
                  <div class="task-dialog__load-earlier">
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
                <ol class="task-dialog__messages">
                  <For each={logMessages()}>
                    {(message) => (
                      <li class="task-dialog__message" data-message={message.id} tabindex={-1}>
                        <Show when={firstUnreadLogMessageId() === message.id}>
                          <div
                            class="task-dialog__unread-divider"
                            role="note"
                            data-unread-divider="true"
                          >
                            <span>{t("chat.unread.divider")}</span>
                          </div>
                        </Show>
                        <header class="task-dialog__message-head">
                          <span class="task-dialog__author">{authorName(message)}</span>
                          <span class="task-dialog__time">{dateTimeLabel(message.at)}</span>
                          <Show when={message.text.trim() !== ""}>
                            <TaskMessageCopy
                              text={shownMessageText(message)}
                              markdown={message.author.kind === "bot"}
                            />
                          </Show>
                        </header>
                        <Show
                          when={message.author.kind === "bot"}
                          fallback={
                            <Show when={message.text.trim() !== ""}>
                              <p class="task-dialog__text">
                                <InlineEntityText text={message.text} />
                              </p>
                            </Show>
                          }
                        >
                          <Show when={message.text.trim() !== ""}>
                            <div class="task-dialog__markdown">
                              <Markdown
                                text={shownMessageText(message)}
                                onExpandDiagram={diagramLightbox.open}
                              />
                            </div>
                          </Show>
                        </Show>
                        <Show when={message.card}>
                          {(card) => (
                            <Switch
                              fallback={
                                <MessageCardRenderer
                                  card={card()}
                                  messageId={message.id}
                                  files={props.files}
                                  groups={props.groups}
                                  boards={props.boards}
                                  onOpenTaskRef={props.onOpenTaskRef}
                                  onOpenTaskList={openTaskList}
                                  taskStatus={
                                    taskStatusForMessage(message) ?? message.task_status ?? null
                                  }
                                  messageAt={message.at}
                                  currentChatBotId={null}
                                  currentGroupId={props.task.group}
                                  currentThreadId={props.task.thread}
                                  onOpenTaskDetail={props.onOpenTaskRef}
                                  workPlanOf={workPlanOf}
                                  onOpenPage={props.onOpenPage}
                                  onOpenAction={props.onOpenAction}
                                  peopleEvents={props.peopleEvents}
                                  canPromote={canPost()}
                                  onSend={canPost() ? props.onSend : undefined}
                                  onPrompt={canPost() ? props.onUsePrompt : undefined}
                                />
                              }
                            >
                              <Match when={card().kind === "page"}>
                                <PageCard
                                  card={card()}
                                  commands={props.commands}
                                  pageEvents={props.pageEvents}
                                  onOpen={(page) => props.onOpenPage(page)}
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
              </div>
            </section>
          </Show>

          <Show when={showsEmpty()}>
            <section class="task-dialog__section task-dialog__empty">
              <EmptyState size="sm" align="start" title={t("boards.threadEmpty")} />
            </section>
          </Show>
        </div>
      </Show>
      {diagramLightbox.host()}
    </>
  );
}
