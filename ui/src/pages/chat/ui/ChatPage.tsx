// The chat page's surface: the ChatViews the page keeps mounted, the Bot
// sidebar a wide viewport offers, and the setup surface a Space without a Bot
// shows. The app shell renders it inside the signed-in frame and keeps the
// connection, the route and the effects that decide what it shows.
import type { JSX } from "@solidjs/web";
import type { Accessor, Setter } from "solid-js";
import { createEffect, createSignal, For, Show } from "solid-js";
import type {
  Account,
  Approval,
  ApprovalAudienceView,
  BoardView,
  Bot,
  CatalogVendor,
  ChatStatus,
  Commands,
  Group,
  GroupApproval,
  GroupPrincipal,
  GroupRole,
  InFlightMode,
  MessageRoute,
  Model,
  NotificationScope,
  Provider,
  QuestionDecision,
  QuestionView,
  RunActivity,
  RunWait,
  SendOutcome,
  ThinkingLevel,
  User,
  VaultEntry,
  VaultRequest,
} from "@/shared/api";
import { localComputerId as readLocalComputerId } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import type { CredentialSubmission } from "@/shared/lib/vault";
import type {
  CustomProviderInput,
  ProviderConnectFormProps,
  ProviderConnectInput,
} from "@/shared/ui/ProviderConnectForm";
import { computerCanControl } from "../model/computer";
import type { ChatPane, FrozenChat } from "../model/panes";
import type { SubagentItem, SubagentListItem } from "../model/runtime";
import { type ChatSetter, type ChatState, setDraft } from "../model/store";
import type { BotPanelEntry } from "./BotPanel";
import ChatSidebar from "./ChatSidebar";
import ChatView from "./ChatView";
import ComputerPanel from "./ComputerPanel";
import { SubagentList } from "./chat/ChatHeader";

// The reader's explicit choice to show the Bot overview beside a wide Chat.
// The third column is closed by default, so a Chat opens as two columns; an
// explicit open or close is remembered in this browser and restored after a
// reload. A browser that refuses storage still keeps the choice this visit.
const OVERVIEW_STORAGE_KEY = "neha.chat.overview.v1";

function storedOverviewOpen(): boolean {
  try {
    return localStorage.getItem(OVERVIEW_STORAGE_KEY) === "open";
  } catch {
    return false;
  }
}

function storeOverviewOpen(open: boolean): void {
  try {
    localStorage.setItem(OVERVIEW_STORAGE_KEY, open ? "open" : "closed");
  } catch {
    // The current page still honors the reader's choice.
  }
}

export interface ChatPageProps {
  // The signed-in account.
  account: Accessor<Account>;
  // How this User's Messages behave while a Bot works when a send names no
  // one-shot choice of its own.
  inFlightMode: InFlightMode;
  // The Space's Users, and the command transport the Page viewer and Page
  // Cards read through.
  users: User[];
  models?: Model[];
  providers?: Provider[];
  vendors?: CatalogVendor[];
  groups?: Group[];
  // The Boards the reader can see, so a Page shared through a Board names it.
  boards?: BoardView[];
  commands: Commands;
  // Moves when the record reports a Page change, so Page Cards and an open
  // Page viewer read their Page again.
  pageEvents: number;
  fileEvents: number;
  taskEvents: number;
  threadRequest: { group: string; thread: string; request: number } | null;
  // The chat page's own state and setter; the page writes through them.
  chat: ChatState;
  // The User's saved Vault entries, for the Cards that may reuse one.
  vaultEntries: VaultEntry[];
  group: Group | null;
  groupApprovals: GroupApproval[];
  activities: RunActivity[];
  groupWaitingOn: string | null | undefined;
  setChat: ChatSetter;
  // What the app shell's route says about the surface on screen.
  chatView: Accessor<boolean>;
  showChat: Accessor<boolean>;
  chatSurface: Accessor<boolean>;
  needsSetup: Accessor<boolean>;
  /** How the workspace's first read ended. */
  workspace: "opening" | "ready" | "failed";
  /** Whether the last workspace read failed but kept its lists. */
  readFailed: boolean;
  onRetryWorkspace: () => void;
  /** The read failure's own surface, with its retry. */
  failure: JSX.Element;
  // The setup surface the shell composes while no Chat is open and the Space
  // needs a Provider or a Bot; the page renders it where the Chat would be.
  setup: JSX.Element;
  // The mounted ChatViews and the values a leaving view keeps.
  panes: Accessor<ChatPane[]>;
  leavingChat: Accessor<{ id: string; frozen: FrozenChat } | null>;
  chatStatus: Accessor<ChatStatus>;
  canStop: Accessor<boolean>;
  busyChat: Accessor<boolean>;
  activity: Accessor<RunActivity | null>;
  stoppedActivity: Accessor<RunActivity | null>;
  shownActivity: Accessor<RunActivity | null>;
  waitingOf: Accessor<RunWait | null>;
  waitingRunOf: Accessor<string | null>;
  errorText: Accessor<string | null>;
  // The keyboard and the screen surface.
  focus: Accessor<string | null>;
  focusMessage: Accessor<string | null>;
  setFocus: Setter<string | null>;
  setFocusMessage: Setter<string | null>;
  screenOpen: Accessor<boolean>;
  takeoverClaim: Accessor<boolean>;
  setScreenOpen: Setter<boolean>;
  setTakeoverClaim: Setter<boolean>;
  // The viewport the shell reads for the phone and the third column.
  isMobile: Accessor<boolean>;
  isWide: Accessor<boolean>;
  // The user actions the surface starts.
  sendMessage: (
    text: string,
    file: File | null,
    route?: MessageRoute,
    inFlightMode?: InFlightMode,
    onSent?: (message: string) => void,
  ) => Promise<SendOutcome>;
  // Saves the Model and thinking level of the Chat's Bot in place.
  onBotModel: (
    bot: string,
    model: string | null,
    thinking: ThinkingLevel | null,
  ) => Promise<boolean>;
  changeGroupMember: (
    group: Group,
    member: Group["members"][number]["member"],
    add: boolean,
  ) => Promise<string | null>;
  changeGroupGrant: (
    group: Group,
    principal: GroupPrincipal,
    role: GroupRole | null,
  ) => Promise<string | null>;
  changeGroupSubscription: (
    group: Group,
    bot: string,
    subscription: "mentions" | "new_threads",
  ) => Promise<string | null>;
  leaveGroup: (group: Group) => Promise<string | null>;
  deleteGroup: (group: Group) => Promise<string | null>;
  stopRun: () => Promise<void>;
  decideApproval: (
    approval: Approval | ApprovalAudienceView,
    allow: boolean,
    lasting: boolean,
  ) => Promise<void>;
  decideQuestion: (question: QuestionView, decision: QuestionDecision) => Promise<void>;
  saveCredential: (request: VaultRequest, submission: CredentialSubmission) => Promise<void>;
  grantCredential: (request: VaultRequest, entry: string, persistent: boolean) => Promise<void>;
  declineCredential: (request: VaultRequest) => Promise<void>;
  allowAllApprovals: (cards: Approval[]) => Promise<void>;
  decideTakeover: (
    run: string,
    takeControl: boolean,
    localComputerId?: string | null,
    unavailable?: boolean,
  ) => Promise<void>;
  cancelTakeover: (run: string, request: string, localComputerId?: string | null) => Promise<void>;
  takeoverIntent: Accessor<{ run: string; request: string } | null>;
  clearTakeoverIntent: () => void;
  closeChat: () => void;
  openBotPanel: (bot: Bot, tab?: BotPanelEntry) => void;
  // A Card's New Bot action hands the Bot it made back to the shell, which
  // decides where the reader goes next.
  onCreatedBot: (bot: Bot, destination: "chat" | "settings") => void;
  overview: boolean;
  onOpenOverview: () => void;
  onCloseOverview: (focus?: "title" | "composer") => void;
  renderPanelResizer: () => JSX.Element;
  previewStandingWork: (bot: string | null) => void;
  onStandingLoad: (bot: string) => void;
  onStandingPause: (work: string, paused: boolean) => void;
  finishChatRetire: (id: string) => void;
  notificationBusy: (scope: NotificationScope) => boolean;
  notificationMuted: (scope: NotificationScope) => boolean;
  onNotificationMute: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  onCreateBoard?: () => void;
  onOpenBoardTask?: (board: string, task: string) => void;
  onOpenRun?: (run: string, trigger: HTMLElement) => void;
  /** Opens the Plugins page where an app Card's server signs in. */
  onOpenPlugins?: () => void;
  /** Opens Settings → Models from a Run that failed on its Model or Provider. */
  onOpenModelsSettings?: () => void;
  /** In-chat Provider onboarding actions when the open Bot has no usable Model. */
  providerBusy?: boolean;
  onConnectVendor?: (
    input: ProviderConnectInput,
    options?: { assignBot?: string },
  ) => Promise<boolean>;
  onConnectProvider?: (
    input: CustomProviderInput,
    options?: { assignBot?: string },
  ) => Promise<boolean>;
  onPreviewCatalog?: ProviderConnectFormProps["onPreviewCatalog"];
  onPreviewProvider?: ProviderConnectFormProps["onPreviewProvider"];
  onTestProvider?: ProviderConnectFormProps["onTestProvider"];
}

export default function ChatPage(props: ChatPageProps) {
  const [pairing, setPairing] = createSignal<{ computer: string; localId: string | null }>();
  const localComputerId = () => {
    const answer = pairing();
    return answer && answer.computer === props.chat.activeComputer?.id ? answer.localId : undefined;
  };
  let localComputerRead = 0;
  // Pairing can finish after this page opens. Re-read the shell's narrow answer
  // when the Computer arrives or changes state, and keep a known answer if a
  // later read fails rather than mistaking this machine for a remote browser.
  createEffect(
    () =>
      `${props.chat.activeComputer?.id ?? ""}\0${props.chat.activeComputer?.kind ?? ""}\0${props.chat.activeComputer?.screen === true}\0${props.chat.activeComputer?.online === true}`,
    (key) => {
      const read = ++localComputerRead;
      const computer = key.slice(0, key.indexOf("\0"));
      if (!computer) return;
      void readLocalComputerId(computer).then((id) => {
        if (read === localComputerRead && id !== undefined) setPairing({ computer, localId: id });
      });
    },
  );
  // A Group's wide panel mirrors the Chat Computer panel's Subagent section:
  // active background first, then the recent list, without reviving a terminal
  // row as active.
  const [groupRecent, setGroupRecent] = createSignal<SubagentListItem[]>([]);
  const [groupRevision, setGroupRevision] = createSignal(0);
  // Wide Chats share the reader's choice to use a third column: two columns
  // until the reader explicitly opens the overview, and the remembered choice
  // after that. A compact overview is a navigation step instead, so Back can
  // unwind it on phones.
  const [collapsed, setCollapsed] = createSignal(!storedOverviewOpen());
  const [libraryBot, setLibraryBot] = createSignal<string | null>(null);
  const sidebarBot = () => {
    const { activeChat, activeBot, activeGroup } = props.chat;
    if (
      activeGroup ||
      !activeChat ||
      activeChat.bot_usable === false ||
      activeChat.bot !== activeBot?.id
    )
      return null;
    return props.overview || (props.isWide() && !collapsed()) ? activeBot : null;
  };
  const compactOverview = () => props.overview && !props.isWide() && !!sidebarBot();
  const sidebarTab = () => (libraryBot() === sidebarBot()?.id ? "library" : "activity");
  createEffect(
    () =>
      props.chatSurface() &&
      props.workspace === "ready" &&
      props.chat.standing.supported &&
      sidebarTab() === "activity"
        ? (sidebarBot()?.id ?? null)
        : null,
    (bot) => props.previewStandingWork(bot),
  );

  function focusChat(selector: string) {
    document
      .querySelector<HTMLElement>(`.chat-pane:not(.chat-pane--retiring) ${selector}`)
      ?.focus({ preventScroll: true });
  }

  function closeSidebar() {
    if (props.isWide()) {
      setCollapsed(true);
      storeOverviewOpen(false);
    }
    if (props.overview) props.onCloseOverview();
    else queueMicrotask(() => focusChat(".chat__name"));
  }

  function toggleSidebar() {
    if (sidebarBot()) return closeSidebar();
    if (props.isWide()) {
      setCollapsed(false);
      storeOverviewOpen(true);
    } else props.onOpenOverview();
    queueMicrotask(() => document.querySelector<HTMLElement>(".computer__close")?.focus());
  }

  // On phones the overview must finish popping before the screen opens its
  // own history step. Otherwise the same pop would immediately close it.
  let watchAfterBack: string | null = null;
  function watchScreen() {
    if (props.overview) {
      watchAfterBack = props.chat.activeChat?.id ?? null;
      props.onCloseOverview();
      return;
    }
    props.setScreenOpen(true);
    props.setTakeoverClaim(false);
  }
  createEffect(
    () => props.overview,
    (overview) => {
      if (overview || !watchAfterBack) return;
      const requested = watchAfterBack;
      watchAfterBack = null;
      queueMicrotask(() => {
        if (!props.overview && props.chatSurface() && props.chat.activeChat?.id === requested)
          watchScreen();
      });
    },
  );

  // Automations are created in conversation. Never send on the reader's behalf
  // or replace an unfinished message when they use the shortcut.
  function createSchedule() {
    const id = props.chat.activeChat?.id;
    if (!id) return;
    const draft = props.chat.drafts[id] ?? "";
    const prefix = t("chat.sidebar.scheduleDraft");
    if (!draft.endsWith(prefix))
      setDraft(props.setChat, id, draft ? `${draft}\n${prefix}` : prefix, true);
    if (props.overview) props.onCloseOverview("composer");
    else queueMicrotask(() => focusChat(".composer__input"));
  }
  let groupGeneration = 0;
  let groupIdentity: string | undefined;
  createEffect(
    () =>
      [
        props.chat.activeGroup?.id,
        groupRevision(),
        (props.chat.activeGroup?.background ?? [])
          .map((item) => `${item.subagent}:${item.status}`)
          .join("|"),
      ] as const,
    ([group]) => {
      const current = ++groupGeneration;
      if (group !== groupIdentity) {
        groupIdentity = group;
        setGroupRecent([]);
      }
      if (!group) {
        return;
      }
      void props.commands
        .command("subagent_list", { chat: group })
        .then((answer) => {
          if (current === groupGeneration) setGroupRecent(answer.subagents.slice(0, 20));
        })
        .catch(() => {
          // The active background projection is still useful.
        });
    },
  );
  const groupSubagents = (): SubagentItem[] => {
    const active = props.chat.activeGroup?.background ?? [];
    const activeIds = new Set(active.map((item) => item.subagent));
    return [...active, ...groupRecent().filter((item) => !activeIds.has(item.subagent))];
  };
  // Accepting a takeover is only useful while this client can reach a
  // controllable Screen. A same-machine identity, an older daemon, an offline
  // Computer, or a grant withdrawn while the answer is in flight cancels the
  // acceptance and resumes the Run through Not now.
  createEffect(
    () => {
      const run = props.waitingRunOf();
      const waiting = props.waitingOf();
      const pending = props.chat.takeover;
      const request = waiting?.request ?? pending?.request ?? null;
      const intent = props.takeoverIntent();
      if (!run || !request || intent?.run !== run || intent.request !== request) return null;
      const computer = props.chat.activeComputer;
      if (!computer || !props.chat.activeBot) return null;
      const localId = localComputerId();
      // The shell's one-shot identity read is still pending. Do not mistake a
      // remote Local client for a same-machine one, or an unloaded Hosted
      // Computer for a lost screen, while the Chat's first snapshot arrives.
      if (computer.kind === "local" && localId === undefined) return null;
      if (computerCanControl(computer, props.chat.activeBot, props.account().id, localId)) {
        return null;
      }
      return { run, request, localId, cancel: props.cancelTakeover };
    },
    (request) => {
      if (request) void request.cancel(request.run, request.request, request.localId);
    },
  );
  // A failed status means the workspace was never read in this session: a
  // later failed reread keeps the last successful status. Partial lists another
  // read published do not make the main area's data trustworthy.
  const workspaceFailed = () => props.workspace === "failed";

  const {
    account,
    commands,
    chat,
    setChat,
    chatView,
    showChat,
    chatSurface,
    needsSetup,
    failure,
    setup,
    panes,
    leavingChat,
    chatStatus,
    canStop,
    busyChat,
    activity,
    stoppedActivity,
    shownActivity,
    waitingOf,
    waitingRunOf,
    errorText,
    focus,
    focusMessage,
    setFocus,
    setFocusMessage,
    screenOpen,
    takeoverClaim,
    clearTakeoverIntent,
    setScreenOpen,
    setTakeoverClaim,
    isMobile,
    isWide,
    sendMessage,
    changeGroupMember,
    changeGroupGrant,
    changeGroupSubscription,
    leaveGroup,
    deleteGroup,
    stopRun,
    decideApproval,
    saveCredential,
    grantCredential,
    declineCredential,
    allowAllApprovals,
    decideTakeover,
    closeChat,
    openBotPanel,
    finishChatRetire,
    notificationBusy,
    notificationMuted,
    onNotificationMute,
  } = props;

  return (
    <Show when={chatView()}>
      <For each={panes()}>
        {(pane) => {
          // The values a view renders while it is leaving. The page's
          // own fields have already moved to the Chat on screen, so
          // the leaving view must read only what it showed before.
          const frozen = () => {
            const leaving = leavingChat();
            return leaving !== null && leaving.id === pane.id ? leaving.frozen : null;
          };
          const retiring = () => frozen() !== null;
          // One value the view renders: the page's live state while
          // the Chat is on screen, the frozen copy once it leaves.
          const shown = <T,>(live: () => T, fromFrozen: (values: FrozenChat) => T): (() => T) => {
            return () => {
              const values = frozen();
              return values === null ? live() : fromFrozen(values);
            };
          };
          const bot = shown(
            () => chat.activeBot,
            (values) => values.bot,
          );
          const openChat = shown(
            () => chat.activeChat,
            (values) => values.chat,
          );
          const group = shown(
            () => chat.activeGroup,
            (values) => values.group,
          );
          const groupApprovals = shown(
            () => (chat.activeGroup ? (chat.groupApprovals[chat.activeGroup.id] ?? []) : []),
            (values) => values.groupApprovals,
          );
          const activities = shown(
            () => props.activities,
            (values) => values.activities.filter((entry): entry is RunActivity => entry !== null),
          );
          const groupWaitingOn = shown(
            () => props.groupWaitingOn,
            (values) => values.groupWaitingOn,
          );
          const computer = shown(
            () => chat.activeComputer,
            (values) => values.computer,
          );
          const messages = shown(
            () => chat.messages,
            (values) => values.messages,
          );
          const files = shown(
            () => chat.files,
            (values) => values.files,
          );
          const approvals = shown(
            () => chat.approvals,
            (values) => values.approvals,
          );
          const credentials = shown(
            () => chat.credentials,
            (values) => values.credentials,
          );
          const submitting = shown(
            () => chat.submitting,
            (values) => values.submitting,
          );
          const stopping = shown(
            () => chat.stopping,
            (values) => values.stopping,
          );
          const stoppable = shown(
            () => canStop(),
            (values) => values.canStop,
          );
          const status = shown(
            () => chatStatus(),
            (values) => values.status,
          );
          const queue = shown(
            () => chat.queue,
            (values) => values.queue,
          );
          const busy = shown(
            () => busyChat(),
            (values) => values.busy,
          );
          const activity = shown(
            () => shownActivity(),
            (values) => values.activity,
          );
          const stopped = shown(
            () => stoppedActivity(),
            (values) => values.stopped,
          );
          const deciding = shown(
            () => chat.deciding,
            (values) => values.deciding,
          );
          const answering = shown(
            () => chat.answering,
            (values) => values.answering,
          );
          const decidingQuestion = shown(
            () => chat.decidingQuestion,
            (values) => values.decidingQuestion,
          );
          const questions = shown(
            () =>
              Object.fromEntries(
                Object.entries(chat.questions).filter(([, question]) => question.chat === pane.id),
              ),
            (values) =>
              Object.fromEntries(
                Object.entries(values.questions).filter(
                  ([, question]) => question.chat === pane.id,
                ),
              ),
          );
          const waiting = shown(
            () => waitingOf(),
            (values) => values.waiting,
          );
          const waitingRun = shown(
            () => waitingRunOf(),
            (values) => values.waitingRun,
          );
          const takeoverPending = shown(
            () => chat.takeover !== null,
            (values) => values.takeoverPending,
          );
          const error = shown(
            () => errorText(),
            (values) => values.error,
          );
          const paneFocus = shown(
            () => focus(),
            () => null,
          );
          const paneMessage = shown(
            () => focusMessage(),
            () => null,
          );
          return (
            <div
              class={`chat-pane${retiring() ? " chat-pane--retiring" : compactOverview() ? " chat-pane--covered" : ""}`}
              aria-hidden={retiring() || compactOverview() ? "true" : undefined}
              inert={compactOverview()}
            >
              <ChatView
                conversationId={pane.id}
                conversationLoaded={retiring() || chat.conversationLoaded}
                account={account()}
                users={props.users}
                models={props.workspace === "ready" ? props.models : undefined}
                providers={props.providers}
                vendors={props.vendors}
                groups={props.groups}
                boards={props.boards}
                commands={commands}
                pageEvents={props.pageEvents}
                taskEvents={props.taskEvents}
                threadRequest={props.threadRequest}
                onCreateBoard={props.onCreateBoard}
                onCreatedBot={props.onCreatedBot}
                onOpenBoardTask={props.onOpenBoardTask}
                onOpenRun={props.onOpenRun}
                onOpenPlugins={props.onOpenPlugins}
                onOpenModelsSettings={props.onOpenModelsSettings}
                providerBusy={props.providerBusy}
                onConnectVendor={
                  props.onConnectVendor
                    ? (input) =>
                        props.onConnectVendor?.(input, { assignBot: bot()?.id }) ??
                        Promise.resolve(false)
                    : undefined
                }
                onConnectProvider={
                  props.onConnectProvider
                    ? (input) =>
                        props.onConnectProvider?.(input, { assignBot: bot()?.id }) ??
                        Promise.resolve(false)
                    : undefined
                }
                onPreviewCatalog={props.onPreviewCatalog}
                onPreviewProvider={props.onPreviewProvider}
                onTestProvider={props.onTestProvider}
                bot={bot()}
                chat={openChat()}
                group={group()}
                bots={chat.bots}
                groupApprovals={groupApprovals()}
                activities={activities()}
                groupWaitingOn={groupWaitingOn()}
                computer={computer()}
                computers={chat.computers}
                localComputerId={localComputerId()}
                messages={messages()}
                files={files()}
                approvals={approvals()}
                approvalSeqs={chat.approvalSeqs}
                credentials={credentials()}
                credentialSeqs={chat.credentialSeqs}
                vaultEntries={props.vaultEntries}
                questions={questions()}
                submitting={submitting()}
                stopping={stopping()}
                status={status()}
                queue={queue()}
                busy={busy()}
                canStop={stoppable()}
                onStop={() => {
                  if (!retiring()) void stopRun();
                }}
                onBotModel={(model, thinking) => {
                  const known = bot();
                  if (known === null) return Promise.resolve(false);
                  return props.onBotModel(known.id, model, thinking);
                }}
                activity={activity()}
                stopped={stopped()}
                focus={paneFocus()}
                focusMessage={paneMessage()}
                onFocused={() => {
                  if (retiring()) return;
                  setFocus(null);
                  setFocusMessage(null);
                }}
                deciding={deciding()}
                answering={answering()}
                decidingQuestion={decidingQuestion()}
                error={error()}
                readFailed={props.readFailed}
                onRetryWorkspace={props.onRetryWorkspace}
                draft={chat.drafts[pane.id] ?? ""}
                edits={chat.draftEdits[pane.id] ?? 0}
                onDraft={(text) => setDraft(setChat, pane.id, text)}
                onEdit={(text) => setDraft(setChat, pane.id, text, true)}
                inFlightMode={props.inFlightMode}
                onSend={(text, file, route, inFlightMode, onSent) =>
                  retiring()
                    ? Promise.resolve("failed")
                    : sendMessage(text, file, route, inFlightMode, onSent)
                }
                onChangeMember={(member, add) => {
                  const shownGroup = group();
                  if (retiring() || shownGroup === null) return Promise.resolve(null);
                  return changeGroupMember(shownGroup, member, add);
                }}
                onChangeGrant={(principal, role) => {
                  const shownGroup = group();
                  if (retiring() || shownGroup === null) return Promise.resolve(null);
                  return changeGroupGrant(shownGroup, principal, role);
                }}
                onChangeSubscription={(bot, subscription) => {
                  const shownGroup = group();
                  if (retiring() || shownGroup === null) return Promise.resolve(null);
                  return changeGroupSubscription(shownGroup, bot, subscription);
                }}
                onGroupAction={(action) => {
                  const shownGroup = group();
                  if (retiring() || shownGroup === null) return Promise.resolve(null);
                  return action === "leave" ? leaveGroup(shownGroup) : deleteGroup(shownGroup);
                }}
                notificationBusy={notificationBusy}
                notificationMuted={notificationMuted}
                onNotificationMute={onNotificationMute}
                onDecide={(approval, allow, lasting) => {
                  if (!retiring()) decideApproval(approval, allow, lasting);
                }}
                onDecideQuestion={(question, decision) => {
                  if (!retiring()) void props.decideQuestion(question, decision);
                }}
                onSaveCredential={(request, submission) => {
                  if (!retiring()) void saveCredential(request, submission);
                }}
                onGrantCredential={(request, entry, persistent) => {
                  if (!retiring()) void grantCredential(request, entry, persistent);
                }}
                onDeclineCredential={(request) => {
                  if (!retiring()) void declineCredential(request);
                }}
                onAllowAll={(cards) => {
                  if (!retiring()) void allowAllApprovals(cards);
                }}
                waiting={waiting()}
                waitingRun={waitingRun()}
                takeoverPending={takeoverPending()}
                onTakeover={(run, takeControl) => {
                  if (!retiring()) void decideTakeover(run, takeControl, localComputerId());
                }}
                screenOpen={!leavingChat() && screenOpen()}
                claim={takeoverClaim()}
                onClaimed={() => {
                  clearTakeoverIntent();
                  setTakeoverClaim(false);
                }}
                onScreenToggle={() => {
                  if (leavingChat()) return;
                  setScreenOpen(!screenOpen());
                  setTakeoverClaim(false);
                }}
                sidebarOpen={!!sidebarBot()}
                onBotSettings={
                  bot() && !group() && openChat()?.bot_usable !== false
                    ? () => {
                        const shown = bot();
                        if (!retiring() && shown) openBotPanel(shown, "info");
                      }
                    : undefined
                }
                onBack={() => {
                  if (!retiring()) closeChat();
                }}
                onBot={() => {
                  if (!retiring() && bot()) toggleSidebar();
                }}
                retiring={retiring()}
                onRetired={() => finishChatRetire(pane.id)}
                mobile={isMobile()}
              />
            </div>
          );
        }}
      </For>
      <Show when={isWide() && chatSurface() && sidebarBot()}>{props.renderPanelResizer()}</Show>
      <Show when={chatSurface() && sidebarBot()}>
        {(bot) => (
          <ChatSidebar
            bot={bot()}
            account={account()}
            users={props.users}
            boards={props.boards}
            commands={props.commands}
            pageEvents={props.pageEvents}
            fileEvents={props.fileEvents}
            tab={sidebarTab()}
            onTab={(tab) => setLibraryBot(tab === "library" ? bot().id : null)}
            onBot={(tab) => openBotPanel(bot(), tab)}
            onClose={closeSidebar}
          >
            <ComputerPanel
              bot={bot()}
              schedule={{
                get standing() {
                  return chat.standing;
                },
                onPause: props.onStandingPause,
                onLoad: () => props.onStandingLoad(bot().id),
                onCreate: createSchedule,
                onBot: (tab) => openBotPanel(bot(), tab),
              }}
              computer={chat.activeComputer}
              computers={chat.computers}
              accountId={account().id}
              commands={props.commands}
              conversationId={chat.activeChat?.id ?? null}
              background={chat.activeChat?.background}
              localComputerId={localComputerId()}
              status={chatStatus()}
              activity={shownActivity() ?? (chatStatus() === "waiting" ? activity() : null)}
              screenOpen={!leavingChat() && screenOpen()}
              onWatch={watchScreen}
            />
          </ChatSidebar>
        )}
      </Show>
      {/* A Group has no single Computer column, but its background Runs are
          still one conversation's work; a wide viewport gets the same
          read-only detail/Stop surface beside the Group. */}
      <Show
        when={chatSurface() && chat.activeGroup !== null && isWide() && groupSubagents().length > 0}
      >
        <aside class="computer computer--group" aria-labelledby="group-subagents-title">
          <div class="computer__head">
            <h2 class="computer__title" id="group-subagents-title">
              {t("chat.subagent.title")}
            </h2>
          </div>
          <Show when={groupSubagents().length > 0}>
            <section class="computer__subagents">
              <SubagentList
                items={groupSubagents()}
                commands={props.commands}
                accountId={account().id}
                onChanged={() => setGroupRevision((value) => value + 1)}
              />
            </section>
          </Show>
        </aside>
      </Show>
      <Show when={!showChat()}>
        <Show
          when={workspaceFailed()}
          fallback={
            <Show
              when={needsSetup()}
              fallback={
                <div class="select-chat">
                  <h2>{t("select.title")}</h2>
                </div>
              }
            >
              {setup}
            </Show>
          }
        >
          {failure}
        </Show>
      </Show>
    </Show>
  );
}
