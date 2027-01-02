// The Chat page's ports. The app shell assembles ChatPageDeps from the stores,
// the route and the Bot panel it already owns; the page turns those into the
// ChatPageSurface its own views read. The shell ports stay outside the page:
// account, workspace, route viewport and cross-page JSX belong to the host.
//
// Every value that can change is an accessor, a store proxy, a setter or a
// stable function: the surface is created once, so a copied value would freeze.
import type { JSX } from "@solidjs/web";
import type { Accessor, Setter } from "solid-js";
import type {
  Account,
  AttentionEntry,
  BoardTaskOutcome,
  BoardView,
  Bot,
  BotTemplateStatusResult,
  ChatStatus,
  Commands,
  Group,
  InFlightMode,
  Model,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderScope,
  ProviderTestResult,
  QuotaStatusResult,
  RunActivity,
  RunContextResult,
  RunListItem,
  RunWait,
  SpaceSettings,
  ThinkingLevel,
  UnreadThreadSummary,
  User,
  VaultEntry,
} from "@/shared/api";
import {
  type AttentionGroups,
  type AttentionSheetTarget,
  EMPTY_ATTENTION_GROUPS,
  projectAttentionGroups,
} from "@/shared/lib/domain";
import type { ActionTarget } from "@/shared/lib/navigation";
import type { TaskOpenWaitFocus, TaskRefCardReference } from "@/widgets/answer-cards";
import type { ProviderPreviewInput } from "@/widgets/provider-connect";
import type { BotTemplateImportResult } from "./botTemplate";
import { digestBatchReplaced, digestCardShouldShow } from "./digest";
import type { GroupMembersRequest } from "./groupView";
import type { BotPanelEntry, BotPanelIntent } from "./panels";
import type { PlanPeekSource } from "./planPeek";
import type { ChatRuntime } from "./runtime";
import type { ScreenState } from "./screen";
import type { ChatSetter, ChatState, DigestCardState } from "./store";

// The digest card reads the one action projection the shell already built for
// the roster and the waiting sheet, carried beside the card state so the page
// keeps the same object and the same counts everywhere.
export interface DigestCardView extends DigestCardState {
  attention: AttentionGroups;
  // The unmuted waiting count the digest uses for its threshold, keep-last,
  // header, and preview cap; the Space's authoritative attention_list count
  // when it supplies one, else the same local muted/deduplicated projection.
  waitingRequests: number;
  // Safe, localized preview lines for at most min(2, waitingRequests) unmuted
  // waiting requests, never an Approval's command detail or path.
  waitingPreviews: string[];
}

// The thread a Search result or a Board opens inside its Group.
export interface ChatThreadRequest {
  group: string;
  thread: string;
  request: number;
  waitFocus?: { id: string; kind: AttentionEntry["kind"] };
}

// One direct inspection target opened from an activity row or its Usage
// shortcut: the non-modal sheet shows one action or the Run's usage without
// opening the full Run reader.
export type DirectInspectTarget = { kind: "usage" } | { kind: "action"; action: string };

export interface ChatPaneLayout {
  readonly viewport: number;
  readonly roster: number;
  readonly rosterCollapsed: boolean;
  readonly panel: number;
  readonly panelPlacement: "hidden" | "full" | "overlay" | "dock";
  readonly chat: number;
}

// What only the app shell can supply: the signed-in account, the workspace's
// own lifecycle, the route's viewport and overview, the surfaces another page
// composes, and the navigation calls that change the shell.
export interface ChatShellPorts {
  // Whether this is a one-person Local Deployment, so the Chat's views drop
  // the multi-human sharing shell while keeping Groups and Bots.
  soloLocal: Accessor<boolean>;
  // Whether the Space serves public Pages, so the Page viewer may offer an
  // owner a public read-only link. False until the Space's bootstrap says so.
  publicPagesEnabled: Accessor<boolean>;
  // The owner's public template link status, shared by the Chat cards, the
  // review drawer, and the Bot settings panel. Local, non-serving, non-owner,
  // and Primary Bot cases read nothing.
  templateLinks: {
    statusOf: (bot: string) => BotTemplateStatusResult | undefined;
    refresh: (bot: string) => Promise<void>;
  };
  // Evaluated feature flags for the signed-in Account (e.g. `voice_realtime`).
  featureFlags?: Accessor<Record<string, boolean>>;

  session: {
    account: Accessor<Account>;
  };

  workspace: {
    state: Accessor<"opening" | "ready" | "failed">;
    readFailed: Accessor<boolean>;
    syncError?: Accessor<boolean>;
    error: Accessor<string | null>;
    retry: () => void;
    /** Re-reads the Bots, Chats, Providers, and Models in place. */
    recheck: () => Promise<void>;
    models: Accessor<Model[]>;
    providers: Accessor<Provider[]>;
    quotaStatus?: Accessor<QuotaStatusResult | null>;
    refreshQuotaStatus?: () => Promise<void>;
    spaceSettings?: Accessor<SpaceSettings | null>;
  };

  frame: {
    chatView: Accessor<boolean>;
    showChat: Accessor<boolean>;
    chatSurface: Accessor<boolean>;
    // Another shell surface (an overlay, dialog, or the independent inbox)
    // covers the main stream, so the digest card cannot report itself shown.
    chatCovered?: Accessor<boolean>;
  };

  viewport: {
    isMobile: Accessor<boolean>;
    isWide: Accessor<boolean>;
  };

  /** The shell's one computed roster/chat/detail layout. */
  pane: {
    layout: Accessor<ChatPaneLayout>;
    setPanelVisible: (visible: boolean) => void;
    setRosterCollapsed: (collapsed: boolean, width?: number) => void;
  };

  overview: {
    open: Accessor<boolean>;
    onOpen: () => void;
    onClose: (focus?: "title" | "composer") => void;
  };

  surfaces: {
    // The panel resizer belongs to app/shell: the Chat page may not import it,
    // so the host composes it.
    failure: JSX.Element;
    resizer: (onClose: () => void, options?: { controls?: string; label?: string }) => JSX.Element;
  };

  navigate: {
    // `intent` is a one-time request from the Bot's profile: the settings home
    // opens on the identity editor or the picture chooser once it is ready.
    openBotPanel: (bot: Bot, tab?: BotPanelEntry, intent?: BotPanelIntent) => void;
    onCreatedBot: (bot: Bot, destination: "chat" | "settings") => void;
    onCreateBoard: (onFinished: (created: string | null) => void) => void;
    onOpenBoardTask: (board: string, task: string) => void;
    onOpenTaskRef?: (
      reference: TaskRefCardReference,
      waitFocus?: TaskOpenWaitFocus,
    ) => Promise<string | null> | string | null;
    onOpenAllTasks?: () => void;
    // Opens a Group's Board tab from a Task Status Card footer.
    onOpenGroupBoard?: (group: string) => Promise<string | null> | string | null;
    onOpenRun: (run: string, trigger: HTMLElement) => void;
    onInspect?: (run: string, target: DirectInspectTarget, trigger: HTMLElement) => void;
    // Opens the Conversation, Thread, or Board Task an active work row names.
    onOpenActiveRun?: (run: RunListItem) => void;
    // Opens Settings → Preferences at the Bot concurrency limit.
    onOpenConcurrencySettings?: () => void;
    // Opens the current Run's plan quick look. The page hands it the live
    // plan and Stop permission for that same Run.
    onOpenPlan: (run: string, trigger: HTMLElement, source: PlanPeekSource) => void;
    onOpenPlugins: () => void;
    onOpenModelsSettings: (model?: string, scope?: ProviderScope) => void;
    onOpenPersonalModelsSettings: () => void;
    onOpenApprovalsSettings: () => void;
    // Opens Settings → Channels from the Primary Bot's empty Chat.
    onOpenChannels?: () => void;
    // Opens the Automations management page in Settings.
    onAutomations: () => void;
    // Opens Settings → Computers and asks it for the pairing-add flow.
    onOpenComputers: () => void;
    // Opens Settings → Computers at one Computer's detail page.
    onOpenComputerSettings?: (computer: string) => void;
    // Opens the Space's on-demand waiting sheet from the Primary Bot's one
    // digest card, optionally bringing one target group forward for that
    // opening only.
    onOpenAttentionSheet: (target?: AttentionSheetTarget) => void;
    // Opens one completed or failed Task result from the digest card.
    onOpenOutcome?: (outcome: BoardTaskOutcome) => void;
    // Moves when the record reports an invitation or member change.
    peopleEvents: Accessor<number>;
    // Opens one action Card's navigation target.
    onOpenAction: (target: ActionTarget) => Promise<string | null> | string | null;
    // Opens a Group's settings sheet from the Group header.
    onGroupSettings: (group: Group) => void;
    // A Group's Members sheet opened from outside the Chat.
    groupMembersRequest: Accessor<GroupMembersRequest | null>;
    clearGroupMembersRequest: () => void;
    // An explicit request to prepare a copy navigates to the Bot's Chat and leaves one
    // request here; the page sends the curation prompt only when the composer,
    // Run, and draft state allow it, then clears the request.
    templateSharePrompt: Accessor<{ bot: string; chat: string } | null>;
    clearTemplateSharePrompt: () => void;
    // Opens the Chat of a Bot created from a template in a Card's drawer.
    onTemplateImported: (result: BotTemplateImportResult) => Promise<void> | void;
    // Records recommended plugin names skipped when importing a Bot from a template.
    onTemplateSkippedPlugins?: (bot: string, plugins: readonly string[]) => void;
    // Recommended plugin names skipped when a Bot was imported from a template.
    skippedTemplatePluginsOf?: (bot: string) => readonly string[] | undefined;
  };
}

// What the page owns: the record it shows, the Run projections it follows, the
// writes it offers, and the notifications and Provider setup it shares with the
// shell. All leaves are live references.
export interface ChatPageSurface {
  commands: Commands;

  record: {
    // The store proxy and its setter: never copy or wrap them, or the page
    // loses fine-grained updates and the path-setter overload.
    chat: ChatState;
    setChat: ChatSetter;
    users: Accessor<User[]>;
    groups: Accessor<Group[]>;
    inFlightMode: Accessor<InFlightMode>;
    vaultEntries: Accessor<VaultEntry[]>;
  };

  catalog: {
    vendors: ChatRuntime["vendors"];
    vendorsLoaded: ChatRuntime["vendorsLoaded"];
    boards: Accessor<BoardView[]>;
  };
  billingUrl?: Accessor<string | null>;

  events: {
    page: ChatRuntime["pageEvents"];
    file: ChatRuntime["fileEvents"];
    run: ChatRuntime["runEvents"];
    task: Accessor<number>;
    threadRequest: Accessor<ChatThreadRequest | null>;
    clearThreadRequest?: () => void;
  };
  attentionGroups?: Accessor<AttentionGroups>;

  run: {
    status: Accessor<ChatStatus>;
    // Offline or disconnected long enough that live work must not be claimed.
    connectionUncertain: Accessor<boolean>;
    canStop: ChatRuntime["canStop"];
    queuedCancelTarget: ChatRuntime["queuedCancelTarget"];
    busy: Accessor<boolean>;
    activity: Accessor<RunActivity | null>;
    stopped: Accessor<RunActivity | null>;
    threadStopped: ChatRuntime["threadStopped"];
    retireThreadStoppedForBot: ChatRuntime["retireThreadStoppedForBot"];
    shown: Accessor<RunActivity | null>;
    activities: ChatRuntime["shownActivities"];
    waiting: Accessor<RunWait | null>;
    waitingRun: Accessor<string | null>;
    // The Space predates attention_list, so Question eligibility falls back to
    // the page's older role-based reads.
    attentionUnsupported: () => boolean;
    focus: Accessor<string | null>;
    focusMessage: Accessor<string | null>;
    setFocus: Setter<string | null>;
    setFocusMessage: Setter<string | null>;
    composerFocus: Accessor<{ chat: string; request: number } | null>;
    consumeComposerFocus: (request: number) => void;
    screenOpen: Accessor<boolean>;
    screenState: Accessor<ScreenState | null>;
    reportScreenState: (state: ScreenState) => void;
    clearScreenState: () => void;
    controlRequestClaim: Accessor<boolean>;
    setScreenOpen: Setter<boolean>;
    setControlRequestClaim: Setter<boolean>;
    controlRequestIntent: Accessor<{ run: string; request: string } | null>;
    clearControlRequestIntent: () => void;
    noteThreads: ChatRuntime["noteThreads"];
    threadOf: ChatRuntime["runThreadOf"];
    runOriginOf: ChatRuntime["runOriginOf"];
    isSubagentRun: ChatRuntime["isSubagentRun"];
    workStopping: ChatRuntime["workStop"]["stopping"];
    workStopError: ChatRuntime["workStop"]["error"];
    retryWorkStop: ChatRuntime["workStop"]["retry"];
  };

  panes: {
    mounted: ChatRuntime["panes"];
    leaving: ChatRuntime["leavingChat"];
    finishRetire: ChatRuntime["finishChatRetire"];
  };

  digest: {
    card: Accessor<DigestCardView | null>;
    outcomes: Accessor<BoardTaskOutcome[]>;
    toggle: () => void;
    dismiss: () => void;
    reportShown: (fingerprint: string) => void;
  };

  actions: {
    send: ChatRuntime["sendMessage"];
    saveChatBotModel: ChatPageDeps["saveChatBotModel"];
    stopRun: ChatRuntime["stopRun"];
    stopWork: ChatRuntime["workStop"]["stop"];
    cancelQueuedRun: ChatRuntime["cancelQueuedRun"];
    closeChat: ChatRuntime["closeChat"];
    changeGroupMember: ChatRuntime["changeGroupMember"];
    changeGroupGrant: ChatRuntime["changeGroupGrant"];
    changeGroupSubscription: ChatRuntime["changeGroupSubscription"];
    leaveGroup: ChatRuntime["leaveGroup"];
    deleteGroup: ChatRuntime["deleteGroup"];
    archiveGroup: ChatRuntime["archiveGroup"];
    decideApproval: ChatRuntime["decideApproval"];
    decideQuestion: ChatRuntime["decideQuestion"];
    saveCredential: ChatRuntime["saveCredential"];
    grantCredential: ChatRuntime["grantCredential"];
    declineCredential: ChatRuntime["declineCredential"];
    allowAllApprovals: ChatRuntime["allowAllApprovals"];
    decideControlRequest: ChatRuntime["decideControlRequest"];
    cancelControlRequest: ChatRuntime["cancelControlRequest"];
    refreshQuestions: () => void;
    refreshComputers: ChatRuntime["refreshComputers"];
    refreshConversation: ChatRuntime["refreshConversation"];
    retryConversation: ChatRuntime["retryConversation"];
    retryConversationRefresh: ChatRuntime["retryConversationRefresh"];
    loadEarlierMessages: ChatRuntime["loadEarlierMessages"];
    readQuoteSource: ChatRuntime["readQuoteSource"];
  };

  notifications: {
    busy: ChatRuntime["notificationBusy"];
    muted: ChatRuntime["notificationMuted"];
    setMuted: ChatRuntime["setNotificationMuted"];
  };

  readState: {
    unreadThreads: Accessor<Record<string, Record<string, UnreadThreadSummary>>>;
    participatedThreadIds: ChatRuntime["participatedThreadIds"];
    readSeqs: Accessor<Record<string, string>>;
    readBaselineSeq: Accessor<string | null>;
    openReadSeq: ChatRuntime["openReadSeq"];
    setActiveThreadId: ChatRuntime["setActiveThreadId"];
    onGroupStreamVisibleChange: ChatRuntime["onGroupStreamVisibleChange"];
    onGroupThreadsLoaded: ChatRuntime["noteGroupThreadsLoaded"];
    markThreadRead: ChatRuntime["markThreadRead"];
    markAllThreadsRead: ChatRuntime["markAllThreadsRead"];
  };

  standing: {
    preview: ChatRuntime["previewAutomation"];
    // The page asks for the live schedule, so the read always forces a refresh.
    load: (bot: string) => void;
    pause: (work: string, paused: boolean) => void;
  };

  providerConnect: {
    busy: Accessor<boolean>;
    connectVendor: ChatRuntime["connectVendor"];
    connectProvider: ChatRuntime["connectProvider"];
    previewProvider: (input: ProviderPreviewInput) => Promise<ProviderPreviewResult>;
    testProvider: (input: {
      baseUrl: string;
      apiKey: string;
      protocol: ProviderProtocol;
      model?: string;
    }) => Promise<ProviderTestResult>;
  };
}

/** Reads one Run's current context composition for the usage sheet. */
export function runContext(commands: Commands, run: string): Promise<RunContextResult> {
  return commands.command("run_context", { run });
}

// What the shell hands the page: the runtime and the stores, read live.
export interface ChatPageDeps {
  runtime: ChatRuntime;
  chat: ChatState;
  setChat: ChatSetter;
  commands: Commands;
  inFlightMode: Accessor<InFlightMode>;
  vaultEntries: Accessor<VaultEntry[]>;
  boards: Accessor<BoardView[]>;
  billingUrl?: Accessor<string | null>;
  // The signed-in Account, for the digest projection when the shell did not
  // hand its shared projection down.
  account?: Accessor<Account | null>;
  // The shell's one action projection for the roster, sheet, and digest.
  attentionGroups?: Accessor<AttentionGroups>;
  taskEvents: Accessor<number>;
  threadRequest: Accessor<ChatThreadRequest | null>;
  clearThreadRequest?: () => void;
  providerBusy: Accessor<boolean>;
  saveChatBotModel: (
    bot: string,
    model: string | null,
    thinking: ThinkingLevel | null,
  ) => Promise<boolean>;
  previewProvider: (input: ProviderPreviewInput) => Promise<ProviderPreviewResult>;
  testProvider: (input: {
    baseUrl: string;
    apiKey: string;
    protocol: ProviderProtocol;
    model?: string;
  }) => Promise<ProviderTestResult>;
}

// The page's own contract, built once when the page mounts. It holds references
// only: no effect, subscription or memo is created here.
export function createChatPageSurface(deps: ChatPageDeps): ChatPageSurface {
  const { runtime } = deps;
  return {
    commands: deps.commands,
    record: {
      chat: deps.chat,
      setChat: deps.setChat,
      users: () => deps.chat.users,
      groups: () => deps.chat.groups,
      inFlightMode: deps.inFlightMode,
      vaultEntries: deps.vaultEntries,
    },
    catalog: {
      vendors: runtime.vendors,
      vendorsLoaded: runtime.vendorsLoaded,
      boards: deps.boards,
    },
    billingUrl: deps.billingUrl,
    events: {
      page: runtime.pageEvents,
      file: runtime.fileEvents,
      run: runtime.runEvents,
      task: deps.taskEvents,
      threadRequest: deps.threadRequest,
      clearThreadRequest: deps.clearThreadRequest,
    },
    attentionGroups: deps.attentionGroups,
    run: {
      status: runtime.chatStatus,
      connectionUncertain: runtime.connectionUncertain,
      canStop: runtime.canStop,
      queuedCancelTarget: runtime.queuedCancelTarget,
      busy: runtime.busyChat,
      activity: runtime.activity,
      stopped: runtime.stoppedActivity,
      threadStopped: runtime.threadStopped,
      retireThreadStoppedForBot: runtime.retireThreadStoppedForBot,
      shown: runtime.shownActivity,
      activities: runtime.shownActivities,
      waiting: runtime.waitingOf,
      waitingRun: runtime.waitingRunOf,
      attentionUnsupported: runtime.attentionUnsupported,
      focus: runtime.focus,
      focusMessage: runtime.focusMessage,
      setFocus: runtime.setFocus,
      setFocusMessage: runtime.setFocusMessage,
      composerFocus: runtime.composerFocus,
      consumeComposerFocus: runtime.consumeComposerFocus,
      screenOpen: runtime.screenOpen,
      screenState: runtime.screenState,
      reportScreenState: runtime.reportScreenState,
      clearScreenState: runtime.clearScreenState,
      controlRequestClaim: runtime.controlRequestClaim,
      setScreenOpen: runtime.setScreenOpen,
      setControlRequestClaim: runtime.setControlRequestClaim,
      controlRequestIntent: runtime.controlRequestIntent,
      clearControlRequestIntent: runtime.clearControlRequestIntent,
      noteThreads: runtime.noteThreads,
      threadOf: runtime.runThreadOf,
      runOriginOf: runtime.runOriginOf,
      isSubagentRun: runtime.isSubagentRun,
      workStopping: runtime.workStop.stopping,
      workStopError: runtime.workStop.error,
      retryWorkStop: runtime.workStop.retry,
    },
    panes: {
      mounted: runtime.panes,
      leaving: runtime.leavingChat,
      finishRetire: runtime.finishChatRetire,
    },
    digest: {
      card: () => {
        const current = deps.chat.digest;
        if (current === null || !deps.chat.attentionLoaded) return null;
        // A batch whose recorded members have all left the projection is
        // parked or revoked: never paint its old fingerprint over the new
        // members while the model effect decides whether to clear it.
        if (digestBatchReplaced(current.members, runtime.digestBatchMembers())) return null;
        const account = deps.account?.() ?? null;
        const attention =
          deps.attentionGroups?.() ??
          (account === null
            ? EMPTY_ATTENTION_GROUPS
            : projectAttentionGroups({
                entries: runtime.attentionEntries(),
                summons: deps.chat.attentionSummons,
                taskRequests: deps.chat.attentionTaskRequests,
                outcomes: deps.chat.recentOutcomes,
                boards: deps.boards(),
                groups: deps.chat.groups,
                account,
              }));
        const waitingRequests = runtime.digestWaiting();
        // The view exit uses the same first-opening/keep-last gate as the
        // model effect, so a snapshot that does not qualify never inserts a
        // card node only to withdraw it on the next microtask.
        const backlog = waitingRequests + deps.chat.recentOutcomes.length;
        const keepLast = waitingRequests > 0 || attention.retryable.length > 0;
        const shown = runtime.digestShownFingerprint() === current.fingerprint;
        if (!digestCardShouldShow({ backlog, shown, keepLast })) return null;
        // An empty projection never paints a shell card; a blocking Computer
        // update is only a row on a card another group already opened.
        if (
          waitingRequests === 0 &&
          attention.retryable.length === 0 &&
          attention.progress.length === 0 &&
          attention.done.length === 0
        ) {
          return null;
        }
        return {
          ...current,
          attention,
          waitingRequests,
          waitingPreviews: runtime.digestWaitingPreviews(),
        };
      },
      outcomes: () => deps.chat.recentOutcomes,
      toggle: () => runtime.digestToggleCollapsed(),
      dismiss: () => runtime.digestDismiss(),
      reportShown: (fingerprint) => runtime.digestReportShown(fingerprint),
    },
    actions: {
      send: runtime.sendMessage,
      saveChatBotModel: deps.saveChatBotModel,
      stopRun: runtime.stopRun,
      stopWork: runtime.workStop.stop,
      cancelQueuedRun: runtime.cancelQueuedRun,
      closeChat: runtime.closeChat,
      changeGroupMember: runtime.changeGroupMember,
      changeGroupGrant: runtime.changeGroupGrant,
      changeGroupSubscription: runtime.changeGroupSubscription,
      leaveGroup: runtime.leaveGroup,
      deleteGroup: runtime.deleteGroup,
      archiveGroup: runtime.archiveGroup,
      decideApproval: runtime.decideApproval,
      decideQuestion: runtime.decideQuestion,
      saveCredential: runtime.saveCredential,
      grantCredential: runtime.grantCredential,
      declineCredential: runtime.declineCredential,
      allowAllApprovals: runtime.allowAllApprovals,
      decideControlRequest: runtime.decideControlRequest,
      cancelControlRequest: runtime.cancelControlRequest,
      refreshQuestions: runtime.refreshAttention,
      refreshComputers: runtime.refreshComputers,
      refreshConversation: runtime.refreshConversation,
      retryConversation: runtime.retryConversation,
      retryConversationRefresh: runtime.retryConversationRefresh,
      loadEarlierMessages: runtime.loadEarlierMessages,
      readQuoteSource: runtime.readQuoteSource,
    },
    notifications: {
      busy: runtime.notificationBusy,
      muted: runtime.notificationMuted,
      setMuted: runtime.setNotificationMuted,
    },
    readState: {
      unreadThreads: () => deps.chat.unreadThreads,
      participatedThreadIds: runtime.participatedThreadIds,
      readSeqs: () => deps.chat.readSeqs,
      readBaselineSeq: () => deps.chat.readBaselineSeq,
      openReadSeq: runtime.openReadSeq,
      setActiveThreadId: runtime.setActiveThreadId,
      onGroupStreamVisibleChange: runtime.onGroupStreamVisibleChange,
      onGroupThreadsLoaded: runtime.noteGroupThreadsLoaded,
      markThreadRead: runtime.markThreadRead,
      markAllThreadsRead: runtime.markAllThreadsRead,
    },
    standing: {
      preview: runtime.previewAutomation,
      load: (bot) => void runtime.loadAutomations(bot, true),
      pause: (work, paused) => void runtime.setAutomationsPaused(work, paused),
    },
    providerConnect: {
      busy: deps.providerBusy,
      connectVendor: runtime.connectVendor,
      connectProvider: runtime.connectProvider,
      previewProvider: deps.previewProvider,
      testProvider: deps.testProvider,
    },
  };
}
