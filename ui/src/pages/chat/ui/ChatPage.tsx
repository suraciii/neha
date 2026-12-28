import { createEffect, createSignal, For, Loading, lazy, Show, untrack } from "solid-js";
import type { PlanEntry, RunActivity } from "@/shared/api";
import { localComputerId as readLocalComputerId } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { isFeatureEnabled } from "@/shared/lib/flags";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import IconButton from "@/shared/ui/IconButton";
import {
  type BotTemplateCardReference,
  type BotTemplateCardStatus,
  botTemplateCardReference,
  canShareTemplateNow,
  latestDraftTemplateIsPublished,
  latestDraftTemplateIsRevoked,
} from "../model/botTemplate";
import { computerCanControl } from "../model/computer";
import { primaryBotChatId } from "../model/digest";
import { createHostedComputerCapability } from "../model/hostedComputerCapability";
import type { ChatLocateRequest, LibraryOrigin } from "../model/libraryOrigin";
import type { BotPanelEntry, BotPanelIntent } from "../model/panels";
import type { FrozenChat } from "../model/panes";
import type { PlanPeekSource } from "../model/planPeek";
import { canReadRun } from "../model/runAccess";
import type { SubagentItem, SubagentListItem } from "../model/runtime";
import { setDraft, setDraftQuote, setQuestionDraft, setThreadDraft } from "../model/store";
import { type ChatPageDeps, type ChatShellPorts, createChatPageSurface } from "../model/surface";
import ChatView from "./ChatView";
import { SubagentList } from "./chat/ChatHeader";

const BotTemplateDrawer = lazy(() => import("./BotTemplateDrawer"));
const ChatSidebar = lazy(() => import("./ChatSidebar"));
const ComputerPanel = lazy(() => import("./ComputerPanel"));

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
  // The runtime and stores the shell hands the page.
  deps: ChatPageDeps;
  // What only the shell owns: account, workspace, route, other pages' surfaces.
  shell: ChatShellPorts;
}

export default function ChatPage(props: ChatPageProps) {
  const page = createChatPageSurface(props.deps);
  const { commands } = page;
  const { chat, setChat, users, groups, inFlightMode, vaultEntries } = page.record;
  const { digest } = page;
  const { boards, vendors, vendorsLoaded } = page.catalog;
  const billingUrl = () => page.billingUrl?.() ?? null;
  const {
    page: pageEvents,
    file: fileEvents,
    task: taskEvents,
    threadRequest,
    clearThreadRequest,
  } = page.events;
  const attentionEntries = () => page.attentionGroups?.()?.waiting ?? [];
  const {
    status: chatStatus,
    canStop,
    busy: busyChat,
    activity,
    stopped: stoppedActivity,
    shown: shownActivity,
    waiting: waitingOf,
    waitingRun: waitingRunOf,
    attentionUnsupported,
    focus,
    focusMessage,
    setFocus,
    setFocusMessage,
    screenOpen,
    controlRequestClaim,
    setScreenOpen,
    setControlRequestClaim,
    controlRequestIntent,
    clearControlRequestIntent,
    noteThreads,
    threadOf: runThreadOf,
  } = page.run;
  const { mounted: panes, leaving: leavingChat, finishRetire: finishChatRetire } = page.panes;
  const {
    send: sendMessage,
    saveChatBotModel: onBotModel,
    stopRun,
    closeChat,
    changeGroupMember,
    changeGroupGrant,
    changeGroupSubscription,
    leaveGroup,
    deleteGroup,
    archiveGroup,
    decideApproval,
    decideQuestion,
    saveCredential,
    grantCredential,
    declineCredential,
    allowAllApprovals,
    decideControlRequest,
    cancelControlRequest,
    refreshQuestions,
    refreshComputers,
    refreshConversation,
    loadEarlierMessages,
    readQuoteSource,
  } = page.actions;
  const {
    busy: notificationBusy,
    muted: notificationMuted,
    setMuted: onNotificationMute,
  } = page.notifications;
  const {
    unreadThreads: allUnreadThreads,
    readSeqs,
    readBaselineSeq,
    openReadSeq,
    setActiveThreadId,
    onGroupStreamVisibleChange,
    onGroupThreadsLoaded,
    markThreadRead,
    markAllThreadsRead,
  } = page.readState;
  const { preview: previewAutomation, load: onAutomationLoad } = page.standing;
  const {
    busy: providerBusy,
    connectVendor: onConnectVendor,
    connectProvider: onConnectProvider,
    previewProvider: onPreviewProvider,
    testProvider: onTestProvider,
  } = page.providerConnect;

  const { account } = props.shell.session;
  const primaryChat = () => primaryBotChatId(chat, account().id);
  const soloLocal = () => props.shell.soloLocal();
  const {
    state: workspace,
    readFailed,
    syncError,
    error: errorText,
    retry: onRetryWorkspace,
    recheck: onRecheckWorkspace,
    models,
    providers,
  } = props.shell.workspace;
  const { chatView, showChat, chatSurface } = props.shell.frame;
  const { isMobile, isWide } = props.shell.viewport;
  const pane = props.shell.pane;
  const paneLayout = () => pane.layout();
  const { open: overview, onOpen: onOpenOverview, onClose: onCloseOverview } = props.shell.overview;
  const { failure, resizer } = props.shell.surfaces;
  const {
    openBotPanel,
    onCreatedBot,
    onCreateBoard,
    onOpenBoardTask,
    onOpenTaskRef,
    onOpenRun,
    onOpenPlan,
    onOpenPlugins,
    onOpenModelsSettings,
    onOpenPersonalModelsSettings,
    onOpenApprovalsSettings,
    onOpenChannels,
    onAutomations,
    onOpenComputers,
    peopleEvents,
    onOpenAction,
    onGroupSettings,
    groupMembersRequest,
    clearGroupMembersRequest,
  } = props.shell.navigate;
  const [templateDrawer, setTemplateDrawer] = createSignal<{
    reference: BotTemplateCardReference;
    bot: string;
    status?: BotTemplateCardStatus;
  } | null>(null);
  const [templateHintChat, setTemplateHintChat] = createSignal<string | null>(null);

  // Only the explicit prepare action may send a prompt. Check the destination
  // again at dispatch, not just when the settings panel starts to close.
  createEffect(
    () => {
      const request = props.shell.navigate.templateSharePrompt();
      if (request === null) return null;
      const active = chat.activeChat;
      return {
        request,
        matches: !chat.activeGroup && active?.id === request.chat && active.bot === request.bot,
        loaded: chat.conversationLoaded,
      };
    },
    (state) => {
      if (state === null || (state.matches && !state.loaded)) return;
      props.shell.navigate.clearTemplateSharePrompt();
      if (!state.matches) return;
      const { request } = state;
      queueMicrotask(() => {
        const active = chat.activeChat;
        if (
          chat.activeGroup ||
          active?.id !== request.chat ||
          active.bot !== request.bot ||
          !chat.conversationLoaded
        )
          return;
        const messages = chat.messages;
        // A newest draft that is already published or belongs to a revoked
        // link does not block a fresh curation: the owner is updating or
        // preparing a fresh copy. An unpublished draft still keeps the guard.
        const link = props.shell.templateLinks.statusOf(request.bot);
        const draftSettled =
          latestDraftTemplateIsPublished({
            messages,
            publicPagesEnabled: props.shell.publicPagesEnabled(),
            link,
          }) ||
          latestDraftTemplateIsRevoked({
            messages,
            publicPagesEnabled: props.shell.publicPagesEnabled(),
            link,
          });
        if (
          chat.draftQuotes[request.chat]?.quote ||
          !canShareTemplateNow({
            draft: chat.drafts[request.chat] ?? "",
            busy: busyChat(),
            hasDraftCard:
              messages.some(
                (message) => botTemplateCardReference(message.card)?.mode === "draft",
              ) && !draftSettled,
          })
        ) {
          setTemplateHintChat(request.chat);
          return;
        }
        setTemplateHintChat(null);
        void sendMessage(t("bot.template.sharePrompt"), [], undefined, undefined);
      });
    },
  );

  createEffect(
    () => chat.activeChat?.id ?? null,
    (id, previous) => {
      if (previous !== undefined && previous !== id) setTemplateHintChat(null);
    },
  );

  const [pairing, setPairing] = createSignal<{ computer: string; localId: string | null }>();
  const localComputerId = () => {
    const answer = pairing();
    return answer && answer.computer === chat.activeComputer?.id ? answer.localId : undefined;
  };
  // Opens one of a Bot's settings pages from a notice or a queued Run's hint.
  const openBotSettings = (botId: string, tab: BotPanelEntry) => {
    const known = chat.bots.find((entry) => entry.id === botId);
    if (known) openBotPanel(known, tab);
  };
  // The plan quick look belongs to one Run of the current single Chat. The
  // source follows that Run's live projection; Stop is offered only while the
  // Chat's own stoppable target is this same Run, so another Run taking over
  // the row can never be stopped through a stale plan.
  const planPeekSource = (run: string, initial: RunActivity): PlanPeekSource => {
    const origin = chat.activeChat?.id;
    const readable = () =>
      chat.activeChat?.id === origin && canReadRun(chat.messages, account().id, run);
    const active = () => chatStatus() === "working" && shownActivity()?.run === run;
    const allowed = () => active() && canStop(run) && readable();
    let lastPlan: readonly PlanEntry[] = initial.plan;
    return {
      plan: () => {
        if (!readable()) return [];
        const current = shownActivity();
        if (current?.run === run) lastPlan = current.plan;
        return lastPlan;
      },
      active,
      canStop: allowed,
      stop: () => {
        if (allowed()) void stopRun();
      },
      stopping: () => chat.stopping,
    };
  };
  const currentPlan = () => {
    if (chat.activeGroup !== null || chatStatus() !== "working") return null;
    const current = shownActivity();
    return current?.plan.length && canReadRun(chat.messages, account().id, current.run)
      ? current
      : null;
  };
  const openPlanPeek = (run: string, trigger: HTMLElement) => {
    const current = currentPlan();
    if (current?.run === run) onOpenPlan(run, trigger, planPeekSource(run, current));
  };
  let localComputerRead = 0;
  // Pairing can finish after this page opens. Re-read the shell's narrow answer
  // when the Computer arrives or changes state, and keep a known answer if a
  // later read fails rather than mistaking this machine for a remote browser.
  createEffect(
    () =>
      `${chat.activeComputer?.id ?? ""}\0${chat.activeComputer?.kind ?? ""}\0${chat.activeComputer?.screen === true}\0${chat.activeComputer?.online === true}`,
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
  // The one Library locate request this page is waiting to hand the mounted
  // Chat. It names its Chat; a switch clears it, so a late request can never
  // act on the Conversation now on screen.
  const [locate, setLocate] = createSignal<ChatLocateRequest | null>(null);
  let locateSerial = 0;
  const wideDetail = () => paneLayout().viewport > 900;
  const detailOpen = () => (wideDetail() ? overview() || !collapsed() : overview());
  const sidebarBot = () => {
    const { activeChat, activeBot, activeGroup } = chat;
    if (
      activeGroup ||
      !activeChat ||
      activeChat.bot_usable === false ||
      activeChat.bot !== activeBot?.id
    )
      return null;
    return detailOpen() ? activeBot : null;
  };
  const sharedComputerCapability = createHostedComputerCapability({
    commands,
    hostedComputerId: () =>
      chat.activeComputer?.kind === "hosted" ? chat.activeComputer.id : null,
    peopleEvents,
    sidebarOpen: () => chatSurface() && Boolean(sidebarBot()),
  });
  const fullDetail = () => paneLayout().panelPlacement === "full";
  const overlayDetail = () => paneLayout().panelPlacement === "overlay";
  let focusAfterClose = false;
  // Crossing into the phone/tablet shell keeps a detail the reader already
  // chose open as a navigation step. The desktop preference is not rewritten.
  let previousWideDetail: boolean | undefined;
  createEffect(
    () => ({ wide: wideDetail(), wants: !collapsed(), route: overview() }),
    (next) => {
      if (previousWideDetail === true && !next.wide && next.wants && !next.route) {
        queueMicrotask(onOpenOverview);
      }
      previousWideDetail = next.wide;
    },
  );
  const [chatDockedPane, setChatDockedPane] = createSignal(false);
  createEffect(
    () => chat.activeChat?.id ?? chat.activeGroup?.id ?? null,
    () => {
      setChatDockedPane(false);
    },
  );
  const [groupSubagentsDismissedFor, setGroupSubagentsDismissedFor] = createSignal<string | null>(
    null,
  );
  function dismissGroupSubagents() {
    focusAfterClose = true;
    setGroupSubagentsDismissedFor(chat.activeGroup?.id ?? null);
  }
  const groupSubagentsPanelOpen = () =>
    chatSurface() &&
    chat.activeGroup !== null &&
    isWide() &&
    !chatDockedPane() &&
    groupSubagents().length > 0 &&
    groupSubagentsDismissedFor() !== chat.activeGroup.id;

  let previousGroupId: string | null = null;
  let previousActiveSubagentIds = new Set<string>();
  createEffect(
    () => ({
      groupId: chat.activeGroup?.id ?? null,
      activeIds: (chat.activeGroup?.background ?? []).map((item) => item.subagent),
    }),
    ({ groupId, activeIds }) => {
      if (groupId !== previousGroupId) {
        if (untrack(groupSubagentsDismissedFor) !== null) {
          setGroupSubagentsDismissedFor(null);
        }
        previousGroupId = groupId;
        previousActiveSubagentIds = new Set(activeIds);
        return;
      }
      if (groupId === null) {
        previousActiveSubagentIds = new Set();
        return;
      }
      const hasNewSubagent = activeIds.some((id) => !previousActiveSubagentIds.has(id));
      if (hasNewSubagent && untrack(groupSubagentsDismissedFor) === groupId) {
        setGroupSubagentsDismissedFor(null);
      }
      previousActiveSubagentIds = new Set(activeIds);
    },
  );

  createEffect(
    () => chatSurface() && (Boolean(sidebarBot()) || groupSubagentsPanelOpen()),
    (visible) => {
      pane.setPanelVisible(visible);
      if (!visible && focusAfterClose) {
        focusAfterClose = false;
        focusChat(".chat__name");
      }
    },
  );
  const sidebarTab = () => (libraryBot() === sidebarBot()?.id ? "library" : "activity");
  createEffect(
    () =>
      chatSurface() &&
      workspace() === "ready" &&
      chat.standing.supported &&
      sidebarTab() === "activity"
        ? (sidebarBot()?.id ?? null)
        : null,
    (bot) => previewAutomation(bot),
  );

  function focusChat(selector: string) {
    document
      .querySelector<HTMLElement>(`.chat-pane:not(.chat-pane--retiring) ${selector}`)
      ?.focus({ preventScroll: true });
  }

  function closeSidebarWith(restoreFocus: boolean) {
    if (wideDetail()) {
      focusAfterClose = restoreFocus;
      setCollapsed(true);
      storeOverviewOpen(false);
    }
    // Drop the drawer before returning focus: an inert Chat cannot receive it.
    pane.setPanelVisible(false);
    if (overview()) onCloseOverview();
  }

  function closeSidebar() {
    closeSidebarWith(true);
  }

  // The phone's overview (or a docked panel) closes through its existing
  // mechanism: the overlay's own history step pops, or the panel folds, and
  // no new step is pushed for the locate itself. Focus is not sent back to the
  // Chat title here; the located row takes it once the Chat is uncovered.
  function locateFromLibrary(origin: LibraryOrigin) {
    const active = chat.activeChat;
    if (!active || chat.activeGroup || active.id !== origin.chatId || active.bot_usable === false)
      return;
    locateSerial += 1;
    const request: ChatLocateRequest =
      origin.kind === "file"
        ? {
            request: locateSerial,
            chatId: origin.chatId,
            kind: "file",
            messageId: origin.messageId,
            fileId: origin.fileId,
          }
        : {
            request: locateSerial,
            chatId: origin.chatId,
            kind: "page",
            messageId: origin.messageId,
            pageId: origin.pageId,
          };
    setLocate(request);
    closeSidebarWith(false);
  }

  createEffect(
    () => chat.activeChat?.id ?? null,
    (id, previous) => {
      if (previous !== undefined && previous !== id) setLocate(null);
    },
  );

  function toggleSidebar() {
    if (sidebarBot()) return closeSidebar();
    if (wideDetail()) {
      setCollapsed(false);
      storeOverviewOpen(true);
    } else onOpenOverview();
    queueMicrotask(() =>
      document.querySelector<HTMLElement>(".computer__close, .computer__back")?.focus(),
    );
  }

  // Choosing another contact is one navigation, not a click on the scrim. An
  // overlay yields the stage after the new Chat is selected; a docked detail
  // can stay open for the new Bot.
  let previousChatKey: string | null | undefined;
  createEffect(
    () => ({
      id: chat.activeChat?.id ?? chat.activeGroup?.id ?? null,
      placement: paneLayout().panelPlacement,
      wide: wideDetail(),
      overview: overview(),
    }),
    (next) => {
      if (previousChatKey === undefined) {
        previousChatKey = next.id;
        return;
      }
      if (next.id === previousChatKey) return;
      previousChatKey = next.id;
      if (next.placement !== "overlay") return;
      if (next.wide) {
        setCollapsed(true);
        storeOverviewOpen(false);
      } else if (next.overview) onCloseOverview();
    },
  );

  // On phones the overview must finish popping before the screen opens its
  // own history step. Otherwise the same pop would immediately close it.
  let watchAfterBack: string | null = null;
  function watchScreen() {
    if (overview()) {
      watchAfterBack = chat.activeChat?.id ?? null;
      onCloseOverview();
      return;
    }
    setScreenOpen(true);
    setControlRequestClaim(false);
  }
  createEffect(
    () => overview(),
    (open) => {
      if (open || !watchAfterBack) return;
      const requested = watchAfterBack;
      watchAfterBack = null;
      queueMicrotask(() => {
        if (!overview() && chatSurface() && chat.activeChat?.id === requested) watchScreen();
      });
    },
  );

  // Automations are created in conversation. Never send on the reader's behalf
  // or replace an unfinished message when they use the shortcut.
  function createSchedule() {
    const id = chat.activeChat?.id;
    if (!id) return;
    const draft = chat.drafts[id] ?? "";
    const prefix = t("chat.sidebar.scheduleDraft");
    if (!draft.endsWith(prefix))
      setDraft(setChat, id, draft ? `${draft}\n${prefix}` : prefix, true);
    if (overview()) onCloseOverview("composer");
    else queueMicrotask(() => focusChat(".composer__input"));
  }
  let groupGeneration = 0;
  let groupIdentity: string | undefined;
  createEffect(
    () =>
      [
        chat.activeGroup?.id,
        groupRevision(),
        (chat.activeGroup?.background ?? [])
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
      void commands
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
    const active = chat.activeGroup?.background ?? [];
    const activeIds = new Set(active.map((item) => item.subagent));
    return [...active, ...groupRecent().filter((item) => !activeIds.has(item.subagent))];
  };
  // Accepting a takeover is only useful while this client can reach a
  // controllable Screen. A same-machine identity, an older daemon, an offline
  // Computer, or a grant withdrawn while the answer is in flight cancels the
  // acceptance and resumes the Run through Not now.
  createEffect(
    () => {
      const run = waitingRunOf();
      const waiting = waitingOf();
      const pending = chat.takeover;
      const request = waiting?.request ?? pending?.request ?? null;
      const intent = controlRequestIntent();
      if (!run || !request || intent?.run !== run || intent.request !== request) return null;
      const computer = chat.activeComputer;
      if (!computer || !chat.activeBot) return null;
      const localId = localComputerId();
      // The shell's one-shot identity read is still pending. Do not mistake a
      // remote Local client for a same-machine one, or an unloaded Hosted
      // Computer for a lost screen, while the Chat's first snapshot arrives.
      if (computer.kind === "local" && localId === undefined) return null;
      if (computerCanControl(computer, chat.activeBot, account().id, localId)) {
        return null;
      }
      return { run, request, localId, cancel: cancelControlRequest };
    },
    (request) => {
      if (request) void request.cancel(request.run, request.request, request.localId);
    },
  );
  // A failed status means the workspace was never read in this session: a
  // later failed reread keeps the last successful status. Partial lists another
  // read published do not make the main area's data trustworthy.
  const workspaceFailed = () => workspace() === "failed";
  // The one legal Space without a Bot: a Member joined a Local Space whose
  // Owner has no Hosted Computer and has not paired this machine yet. The
  // pairing step creates the built-in Primary Bot, so the main area asks for
  // that one action instead of naming a Chat that does not exist.
  const pairingNeeded = () =>
    workspace() === "ready" && chat.bots.length === 0 && chat.chats.length === 0;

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
          // A Group's open Threads keep their drafts beside the Group draft;
          // the map is scoped to this pane so a ThreadView names its own id.
          const threadDrafts = () => {
            const prefix = `${pane.id}/`;
            return Object.fromEntries(
              Object.entries(chat.threadDrafts)
                .filter(([key]) => key.startsWith(prefix))
                .map(([key, text]) => [key.slice(prefix.length), text]),
            );
          };
          const threadDraftEdits = () => {
            const prefix = `${pane.id}/`;
            return Object.fromEntries(
              Object.entries(chat.threadDraftEdits)
                .filter(([key]) => key.startsWith(prefix))
                .map(([key, count]) => [key.slice(prefix.length), count]),
            );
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
            () => page.run.activities(),
            (values) => values.activities.filter((entry): entry is RunActivity => entry !== null),
          );
          const groupWaitingOn = shown(
            () => page.run.groupWaitingOn(),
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
          const controlRequestPending = shown(
            () => chat.takeover !== null,
            (values) => values.controlRequestPending,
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
              class={`chat-pane${retiring() ? " chat-pane--retiring" : fullDetail() ? " chat-pane--covered" : ""}`}
              aria-hidden={retiring() || fullDetail() || overlayDetail() ? "true" : undefined}
              inert={retiring() || fullDetail() || overlayDetail()}
            >
              <ChatView
                conversationId={pane.id}
                soloLocal={soloLocal()}
                publicPagesEnabled={props.shell.publicPagesEnabled()}
                featureFlags={props.shell.featureFlags?.()}
                conversationLoaded={retiring() || chat.conversationLoaded}
                hasEarlierMessages={!retiring() && chat.hasEarlierMessages}
                detachedMessageIds={
                  shown(
                    () => chat.detachedMessageIds,
                    (values) => values.detachedMessageIds,
                  )() ?? []
                }
                loadingEarlierMessages={!retiring() && chat.loadingEarlierMessages}
                onLoadEarlierMessages={retiring() ? undefined : loadEarlierMessages}
                onReadQuoteSource={
                  retiring() || group() ? undefined : (message) => readQuoteSource(pane.id, message)
                }
                groupMessageVersion={retiring() ? 0 : chat.groupMessageVersion}
                onNoteThreads={retiring() ? undefined : noteThreads}
                runThreadOf={runThreadOf}
                account={account()}
                users={users()}
                models={workspace() === "ready" ? models() : undefined}
                providers={providers()}
                quotaStatus={props.shell.workspace.quotaStatus?.()}
                onRefreshQuotaStatus={props.shell.workspace.refreshQuotaStatus}
                answerableQuestions={attentionUnsupported() ? undefined : chat.attention.questions}
                onRetryQuestions={refreshQuestions}
                vendors={vendors()}
                vendorsLoading={!vendorsLoaded()}
                billingUrl={billingUrl()}
                groups={groups()}
                boards={boards()}
                commands={commands}
                pageEvents={pageEvents()}
                taskEvents={taskEvents()}
                threadRequest={retiring() ? null : threadRequest()}
                onClearThreadRequest={clearThreadRequest}
                attentionEntries={attentionEntries()}
                onCreateBoard={onCreateBoard}
                onCreatedBot={onCreatedBot}
                onOpenTemplateCard={(reference, botId, status) =>
                  setTemplateDrawer({ reference, bot: botId, status })
                }
                templateLinkOf={props.shell.templateLinks.statusOf}
                templateShareHint={
                  templateHintChat() === pane.id ? t("bot.template.shareBlocked") : null
                }
                onDismissTemplateShareHint={() => setTemplateHintChat(null)}
                onOpenBoardTask={onOpenBoardTask}
                onOpenRun={onOpenRun}
                onOpenPlan={!retiring() && currentPlan() ? openPlanPeek : undefined}
                onOpenPlugins={onOpenPlugins}
                onOpenModelsSettings={onOpenModelsSettings}
                onOpenBotComputerSettings={(botId) => openBotSettings(botId, "computer")}
                onOpenComputers={onOpenComputers}
                onOpenPersonalModelsSettings={onOpenPersonalModelsSettings}
                onOpenApprovalsSettings={onOpenApprovalsSettings}
                onOpenChannels={onOpenChannels}
                peopleEvents={peopleEvents()}
                allowPersonalProviders={chat.spacePolicy.allowPersonalProviders ?? undefined}
                spaceSettings={props.shell.workspace.spaceSettings?.()}
                computerCapability={
                  computer()?.kind === "hosted" && computer()?.id === chat.activeComputer?.id
                    ? sharedComputerCapability()
                    : null
                }
                onOpenAction={onOpenAction}
                onGroupSettings={onGroupSettings}
                onOpenBotMemory={(botId) => openBotSettings(botId, "memory")}
                onOpenBotModel={(botId) => openBotSettings(botId, "info")}
                groupMembersRequest={groupMembersRequest()}
                onClearGroupMembersRequest={clearGroupMembersRequest}
                digest={!group() && pane.id === primaryChat() ? digest.card() : null}
                onDigestToggle={digest.toggle}
                onDigestDismiss={digest.dismiss}
                onDigestOpenSheet={() => props.shell.navigate.onOpenAttentionSheet()}
                providerBusy={providerBusy()}
                onConnectVendor={
                  onConnectVendor
                    ? (input) =>
                        onConnectVendor?.(input, { assignBot: bot()?.id }) ?? Promise.resolve(false)
                    : undefined
                }
                onConnectProvider={
                  onConnectProvider
                    ? (input) =>
                        onConnectProvider?.(input, { assignBot: bot()?.id }) ??
                        Promise.resolve(false)
                    : undefined
                }
                onPreviewProvider={onPreviewProvider}
                onTestProvider={onTestProvider}
                bot={bot()}
                skippedTemplatePlugins={(() => {
                  const current = bot();
                  return current
                    ? props.shell.navigate.skippedTemplatePluginsOf?.(current.id)
                    : undefined;
                })()}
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
                vaultEntries={vaultEntries()}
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
                  return onBotModel(known.id, model, thinking);
                }}
                activity={activity()}
                stopped={stopped()}
                focus={paneFocus()}
                focusMessage={paneMessage()}
                locate={pane.id === chat.activeChat?.id ? locate() : null}
                onLocateHandled={(request) => {
                  setLocate((current) => (current?.request === request ? null : current));
                }}
                onFocused={() => {
                  if (retiring()) return;
                  setFocus(null);
                  setFocusMessage(null);
                }}
                deciding={deciding()}
                answering={answering()}
                decidingQuestion={decidingQuestion()}
                error={error()}
                readFailed={readFailed()}
                syncError={syncError?.() ?? false}
                onRetryWorkspace={onRetryWorkspace}
                onRecheckWorkspace={onRecheckWorkspace}
                onRefreshComputers={refreshComputers}
                onRefreshConversation={refreshConversation}
                draft={chat.drafts[pane.id] ?? ""}
                edits={chat.draftEdits[pane.id] ?? 0}
                onDraft={(text) => setDraft(setChat, pane.id, text)}
                onEdit={(text) => setDraft(setChat, pane.id, text, true)}
                quote={chat.draftQuotes[pane.id]?.quote}
                quoteRevision={chat.draftQuotes[pane.id]?.revision ?? 0}
                onQuote={(quote) => setDraftQuote(setChat, pane.id, quote)}
                threadDrafts={threadDrafts()}
                threadDraftEdits={threadDraftEdits()}
                onThreadDraft={(thread, text) => setThreadDraft(setChat, pane.id, thread, text)}
                onThreadEdit={(thread, text) =>
                  setThreadDraft(setChat, pane.id, thread, text, true)
                }
                questionDrafts={chat.questionDrafts}
                onQuestionDraft={(question, draft) => setQuestionDraft(setChat, question, draft)}
                inFlightMode={inFlightMode()}
                onSend={(text, files, route, inFlightMode, onSent, options) =>
                  retiring()
                    ? Promise.resolve("failed")
                    : sendMessage(text, files, route, inFlightMode, onSent, options)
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
                  if (action === "leave") return leaveGroup(shownGroup);
                  if (action === "archive") return archiveGroup(shownGroup, true);
                  return deleteGroup(shownGroup);
                }}
                onRestoreGroup={() => {
                  const shownGroup = group();
                  if (retiring() || shownGroup === null) return Promise.resolve(null);
                  return archiveGroup(shownGroup, false);
                }}
                onOpenTaskRef={onOpenTaskRef}
                notificationBusy={notificationBusy}
                notificationMuted={notificationMuted}
                onNotificationMute={onNotificationMute}
                unreadThreads={allUnreadThreads()[pane.id]}
                readSeqs={readSeqs()}
                readBaselineSeq={readBaselineSeq()}
                openReadSeq={
                  !retiring() && openReadSeq()?.conversation === pane.id
                    ? (openReadSeq()?.readSeq ?? null)
                    : null
                }
                onActiveThreadChange={retiring() ? undefined : setActiveThreadId}
                onGroupStreamVisibleChange={retiring() ? undefined : onGroupStreamVisibleChange}
                onGroupThreadsLoaded={retiring() ? undefined : onGroupThreadsLoaded}
                onMarkThreadRead={retiring() ? undefined : markThreadRead}
                onMarkAllThreadsRead={retiring() ? undefined : markAllThreadsRead}
                onDecide={(approval, allow, lasting, outgoingDraft) => {
                  if (!retiring()) decideApproval(approval, allow, lasting, outgoingDraft);
                }}
                onDecideQuestion={(question, decision) => {
                  if (!retiring()) void decideQuestion(question, decision);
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
                controlRequestPending={controlRequestPending()}
                onControlRequest={(run, takeControl) => {
                  if (!retiring()) void decideControlRequest(run, takeControl, localComputerId());
                }}
                screenOpen={!leavingChat() && screenOpen()}
                claim={controlRequestClaim()}
                onClaimed={() => {
                  clearControlRequestIntent();
                  setControlRequestClaim(false);
                }}
                onScreenToggle={() => {
                  if (leavingChat()) return;
                  setScreenOpen(!screenOpen());
                  setControlRequestClaim(false);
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
                onDockedPaneChange={(docked) => {
                  if (!untrack(retiring)) setChatDockedPane(docked);
                }}
                retiring={retiring()}
                onRetired={() => finishChatRetire(pane.id)}
                mobile={isMobile()}
              />
            </div>
          );
        }}
      </For>
      <Show
        when={
          chatSurface() &&
          sidebarBot() &&
          paneLayout().panelPlacement === "dock" &&
          paneLayout().viewport > 900
        }
      >
        {resizer(closeSidebar)}
      </Show>
      <Show when={chatSurface() && sidebarBot() && overlayDetail()}>
        <button
          class="chat-shell-scrim"
          type="button"
          tabindex={-1}
          aria-label={t("chat.sidebar.close")}
          onClick={closeSidebar}
        />
      </Show>
      <Show when={chatSurface() && sidebarBot()}>
        {(bot) => (
          <Loading fallback={null}>
            <ChatSidebar
              bot={bot()}
              soloLocal={soloLocal()}
              publicPagesEnabled={props.shell.publicPagesEnabled()}
              account={account()}
              users={users()}
              groups={groups()}
              boards={boards()}
              commands={commands}
              pageEvents={pageEvents()}
              fileEvents={fileEvents()}
              tab={sidebarTab()}
              onTab={(tab) => setLibraryBot(tab === "library" ? bot().id : null)}
              onBot={(tab, intent?: BotPanelIntent) => openBotPanel(bot(), tab, intent)}
              onClose={closeSidebar}
              fullPage={fullDetail()}
              chatId={chat.activeGroup ? null : (chat.activeChat?.id ?? null)}
              messages={chat.messages}
              onLocate={locateFromLibrary}
            >
              <ComputerPanel
                bot={bot()}
                schedule={{
                  get soloLocal() {
                    return soloLocal();
                  },
                  get standing() {
                    return chat.standing;
                  },
                  onManage: onAutomations,
                  onLoad: () => onAutomationLoad(bot().id),
                  onCreate: createSchedule,
                  onBot: (tab) => openBotPanel(bot(), tab),
                }}
                computer={chat.activeComputer}
                computerCapability={sharedComputerCapability()}
                computers={chat.computers}
                accountId={account().id}
                commands={commands}
                conversationId={chat.activeChat?.id ?? null}
                messages={chat.messages}
                background={chat.activeChat?.background}
                localComputerId={localComputerId()}
                localAppControlEnabled={isFeatureEnabled(
                  props.shell.featureFlags?.() ?? {},
                  "local_app_control",
                )}
                status={chatStatus()}
                activity={shownActivity() ?? (chatStatus() === "waiting" ? activity() : null)}
                screenOpen={!leavingChat() && screenOpen()}
                onWatch={watchScreen}
                onOpenRun={onOpenRun}
                onOpenPlan={currentPlan() ? openPlanPeek : undefined}
                groupIds={groups().map((group) => group.id)}
              />
            </ChatSidebar>
          </Loading>
        )}
      </Show>
      {/* A Group has no single Computer column, but its background Runs are
          still one conversation's work; a wide viewport gets the same
          read-only detail/Stop surface beside the Group. */}
      <Show
        when={
          groupSubagentsPanelOpen() &&
          paneLayout().panelPlacement === "dock" &&
          paneLayout().viewport > 900
        }
      >
        {resizer(dismissGroupSubagents, {
          controls: "group-subagents",
          label: t("pane.subagents"),
        })}
      </Show>
      <Show when={groupSubagentsPanelOpen()}>
        <aside
          id="group-subagents"
          class="computer computer--group"
          aria-labelledby="group-subagents-title"
        >
          <div class="computer__head">
            <h2 class="computer__title" id="group-subagents-title">
              {t("chat.subagent.title")}
            </h2>
            <IconButton
              class="computer__close"
              icon="x"
              size="sm"
              label={t("common.close")}
              onClick={dismissGroupSubagents}
            />
          </div>
          <Show when={groupSubagents().length > 0}>
            <section class="computer__subagents">
              <SubagentList
                items={groupSubagents()}
                commands={commands}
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
              when={pairingNeeded()}
              fallback={
                <div class="select-chat">
                  <h2>{t("select.title")}</h2>
                </div>
              }
            >
              <div class="chat-pairing" data-chat-pairing>
                <EmptyState
                  icon="monitor"
                  title={t("chat.pairing.title")}
                  description={t("chat.pairing.note")}
                  action={
                    <Button variant="primary" onClick={() => onOpenComputers()}>
                      {t("chat.pairing.action")}
                    </Button>
                  }
                />
              </div>
            </Show>
          }
        >
          {failure}
        </Show>
      </Show>
      <Show when={templateDrawer()}>
        {(open) => (
          <Loading fallback={null}>
            <BotTemplateDrawer
              reference={open().reference}
              bot={open().bot}
              commands={commands}
              computers={chat.computers}
              publicPagesEnabled={props.shell.publicPagesEnabled()}
              templateLink={props.shell.templateLinks.statusOf(open().bot) ?? null}
              cardStatus={open().status}
              onPublished={() => props.shell.templateLinks.refresh(open().bot)}
              onClose={() => setTemplateDrawer(null)}
              onSkippedPlugins={(botId, skipped) =>
                props.shell.navigate.onTemplateSkippedPlugins?.(botId, skipped)
              }
              onImported={(result) => {
                setTemplateDrawer(null);
                void props.shell.navigate.onTemplateImported(result);
              }}
            />
          </Loading>
        )}
      </Show>
    </Show>
  );
}
