// App navigation and opening actions: the navigation guard for async targets,
// opening Boards/Groups/Tasks/Computers/Bot panels from Cards, deep links, and
// Settings, and the small derived facts those surfaces read (delete copy,
// primary replacement, management error, creation eligibility, Plugins).
import { createSignal } from "solid-js";
import type { BotPanelEntry, BotPanelIntent, ChatState, createChatRuntime } from "@/pages/chat";
import { canCreateBotWith, personalBotModel, requestGroupView } from "@/pages/chat";
import { requestPluginAddUrl, requestPluginFocus } from "@/pages/library";
import type { SettingsState } from "@/pages/settings";
import { requestComputerAdd, requestComputerDetail } from "@/pages/settings";
import type {
  AttentionEntry,
  BoardView,
  Bot,
  DeploymentConfig,
  Group,
  TaskView,
} from "@/shared/api";
import { type Commands, computerOffersScreen, consoleUrl } from "@/shared/api";
import { spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { computerDisplayName } from "@/shared/lib/computers";
import {
  attentionId,
  type TaskOpenOptions,
  type TaskTarget,
  taskTargetFor,
} from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import {
  type ActionTarget,
  browserLocation,
  currentHistoryOverlay,
  resolveHistoryOrigin,
} from "@/shared/lib/navigation";
import type { TaskRefCardReference } from "@/widgets/answer-cards";
import type { createRoute, HistoryNavOrigin, Screen } from "./route";
import type { ShellState } from "./store";
import type { TaskCardController } from "./taskCard";

export interface AppNavigationInputs {
  commands: Commands;
  chatState: ChatState;
  shellState: ShellState;
  settingsState: SettingsState;
  route: ReturnType<typeof createRoute>;
  chatRuntime: ReturnType<typeof createChatRuntime>;
  attentionEntries: () => readonly AttentionEntry[];
  openBoardInbox: (focusAttentionId?: string | null) => void;
  boardInboxOpen: () => boolean;
  allBoards: () => BoardView[];
  taskCard: TaskCardController;
  runDetails: { reset: () => void };
  deployment: () => DeploymentConfig | null;
  setScreenOpen: (open: boolean) => void;
  setPendingDeleteBot: (bot: Bot | null) => void;
}
export function createAppNavigation(inputs: AppNavigationInputs) {
  const {
    commands,
    chatState,
    shellState,
    settingsState,
    route,
    chatRuntime,
    allBoards,
    taskCard,
    runDetails,
    deployment,
    setScreenOpen,
    setPendingDeleteBot,
  } = inputs;
  // A navigation token and the route snapshot it was taken at let an async
  // target drop its result once the reader has moved on. Every action and
  // session reset advances the generation; any route, surface, dialog, or
  // active conversation change also changes the snapshot.
  let navigationGeneration = 0;
  let appDisposed = false;
  let remoteAccessCall: Promise<string | null> | null = null;
  function navigationSnapshot(): string {
    const current = route.screen();
    return [
      String(route.navigationRevision()),
      current.chat ?? "",
      current.view,
      current.pluginsTab ?? "",
      current.settings ? "1" : "0",
      current.search ? "1" : "0",
      current.section ?? "",
      current.bot ?? "",
      current.board ?? "",
    ].join("\u0000");
  }
  function beginNavigation(): number {
    navigationGeneration += 1;
    route.clearGroupMembersRequest();
    return navigationGeneration;
  }
  function navigationChrome(): string {
    const current = route.screen();
    return [
      String(route.navigationRevision()),
      current.pluginsTab ?? "",
      current.settings ? "1" : "0",
      current.search ? "1" : "0",
      current.section ?? "",
      current.bot ?? "",
      current.board ?? "",
    ].join("\u0000");
  }
  function navigationStillCurrent(token: number, baseline: string): boolean {
    return (
      !appDisposed &&
      token === navigationGeneration &&
      navigationSnapshot() === baseline &&
      shellState.account !== null &&
      shellState.workspace === "ready"
    );
  }
  // The place the reader is leaving, named the way a Thread's return control
  // and its accessible label read it.
  function currentOrigin(): HistoryNavOrigin {
    return resolveHistoryOrigin({
      current: route.screen(),
      boardName: (board) => allBoards().find((known) => known.board === board)?.name,
      overlay: (chat) => currentHistoryOverlay(chat),
      groupName: (group) => chatState.groups.find((known) => known.id === group)?.name ?? null,
      chatName: (chatId) => {
        const chat = chatState.chats.find((known) => known.id === chatId);
        if (!chat) return null;
        const bot = chatState.bots.find((known) => known.id === chat.bot);
        return bot?.name ?? chat.bot_name ?? "";
      },
    });
  }
  // Opens one Bot's Desktop from Settings: its Chat first, then the Screen the
  // Computer offers. The Chat runtime closes the Screen when the Chat changes,
  // so the Screen opens after that read lands.
  async function openDesktop(botId: string): Promise<void> {
    const bot = chatState.bots.find((known) => known.id === botId);
    if (!bot) return;
    await chatRuntime.openBotChat(bot, {
      leaveSettingsTo: (chat) =>
        route.leaveSettingsTo({
          chat: chat.id,
          view: "chats",
          settings: false,
          search: false,
          section: null,
          bot: null,
        }),
    });
    if (chatState.activeChat?.bot === bot.id && computerOffersScreen(chatState.activeComputer)) {
      setScreenOpen(true);
    }
  }

  const [botEntry, setBotEntry] = createSignal<BotPanelEntry>("info");
  // A profile's picture or pencil asks the settings home for one thing when it
  // opens. The request names its Bot, so the panel may apply it only to that
  // Bot's page, and it is spent once: a refresh, a closed panel, or another
  // Bot never reopens an editor the User did not ask for.
  const [botIntent, setBotIntent] = createSignal<{
    bot: string;
    kind: BotPanelIntent;
  } | null>(null);
  function openBotPanel(bot: Bot, tab: BotPanelEntry = "info", intent?: BotPanelIntent) {
    route.rememberBotOrigin();
    setBotEntry(tab);
    setBotIntent(intent === undefined ? null : { bot: bot.id, kind: intent });
    chatRuntime.openBotPanel(bot);
  }
  function clearBotIntent() {
    setBotIntent(null);
  }

  // Explicit management entry points open the Bot's Chat before its settings.
  async function openBotDetails(
    bot: Bot,
    tab: BotPanelEntry = "info",
    intent?: BotPanelIntent,
  ): Promise<void> {
    route.setView("chats");
    await chatRuntime.openBotChat(
      bot,
      route.settingsOpen()
        ? {
            leaveSettingsTo: (chat) =>
              route.leaveSettingsTo({
                chat: chat.id,
                view: "chats",
                settings: false,
                search: false,
                section: null,
                bot: null,
                board: null,
              }),
          }
        : {},
    );
    if (chatState.activeChat?.bot === bot.id) openBotPanel(chatState.activeBot ?? bot, tab, intent);
  }

  function requestDelete(bot: Bot): void {
    setPendingDeleteBot(bot);
  }

  // A failed surface must not strand the reader: Close clears the surface that
  // threw and returns to the neutral main area, where another Chat can open.
  function closeMainSurface(): void {
    // The reader is a surface over the main area, so it has to leave before the
    // boundary rerenders the Chat; a persistent failure in it would otherwise
    // reopen the same alert.
    runDetails.reset();
    route.closeSearch();
    route.closeSettings();
    route.selectView("chats");
    chatRuntime.backToList();
  }

  function deleteComputerName(bot: Bot): string | null {
    const known =
      chatState.computers.find((computer) => computer.id === bot.computer) ??
      (chatState.pageComputer?.id === bot.computer ? chatState.pageComputer : null) ??
      (chatState.activeComputer?.id === bot.computer ? chatState.activeComputer : null);
    if (!known) return null;
    return computerDisplayName(known, chatState.computers);
  }

  // What a failed management command says, in the User's words.
  const manageErrorText = () =>
    settingsState.manageError ? messageFor(settingsState.manageError) : null;
  // A Space creates a Bot when its default Model can run it, or when a Member
  // may use a usable Personal Model. A Bot created without a Space default
  // binds to that Personal Model so it runs at once.
  const canCreateBot = () =>
    canCreateBotWith(shellState.models, shellState.providers, settingsState.allowPersonalProviders);
  const newBotModel = () =>
    personalBotModel(shellState.models, shellState.providers, settingsState.allowPersonalProviders);
  // Opens one Task's card above whatever surface the reader is on. It never
  // switches the view, Board, or active Chat; related Tasks stay inside the
  // card's own trail. `snapshot` seeds the card's first paint from the clicked
  // row.
  function openTaskCard(
    target: TaskTarget,
    options: TaskOpenOptions = {},
    snapshot: TaskView | null = null,
    containerBoard: BoardView | null = null,
  ) {
    taskCard.open(target, options, {
      task: snapshot,
      board: containerBoard,
    });
  }

  // The list card's own entry: the clicked Task names its source. A card
  // clicked inside an open Board stays a Board Task even when the Board list
  // read failed, because the open Board itself is the source.
  function openTaskCardForTask(
    task: TaskView,
    options: TaskOpenOptions = {},
    source: BoardView | string | null = null,
  ) {
    const sourceBoard = typeof source === "string" ? null : source;
    const boardId = typeof source === "string" ? source : (source?.board ?? null);
    const target: TaskTarget =
      boardId !== null
        ? { container: boardId, kind: "board", task: task.task, thread: task.thread }
        : taskTargetFor(task, allBoards());
    openTaskCard(target, options, task, sourceBoard);
  }

  // The explicit source jump from a Task card: close the card, then land on
  // its source. Choosing a Board shows the Board's Tasks and locates the card;
  // choosing a Group changes the active Chat and opens its Thread. This is the
  // only Task path that changes the current Chat.
  function revealTaskSource(target: TaskTarget) {
    const land = () => {
      if (target.kind === "board") {
        route.openBoard(target.container, { focus: { tab: "tasks" }, jump: true });
        route.requestBoardReveal(target.container, target.task);
        return;
      }
      void openGroupThreadTarget(target.container, target.thread);
    };
    if (taskCard.state() === null) {
      land();
      return;
    }
    void taskCard.closeThen(land);
  }

  // A contextual jump into one Group's Thread: write the single atomic step
  // first, then switch the Conversation without writing history again. The
  // caller decides whether a transient surface's own step is consumed.
  async function openGroupThreadTarget(
    groupId: string,
    thread: string,
    options: {
      replace?: boolean;
      focus?: string | null;
      message?: string | null;
      origin?: HistoryNavOrigin;
      waitFocus?: { id: string; kind: AttentionEntry["kind"] };
    } = {},
  ) {
    let group = chatState.groups.find((known) => known.id === groupId);
    if (!group) {
      // A cold link to a Group outside the in-memory list (an archived or not
      // yet loaded Group) is confirmed through group_show, then the workspace
      // Group list refreshes before the Thread opens.
      const token = beginNavigation();
      const baseline = navigationSnapshot();
      let shownGroup: Group | null = null;
      try {
        const shown = await commands.command("group_show", { group: groupId });
        if (!navigationStillCurrent(token, baseline)) return;
        if (shown && typeof shown === "object" && "id" in shown) {
          shownGroup = shown;
        } else {
          return;
        }
      } catch {
        return;
      }
      try {
        await chatRuntime.refreshGroups();
      } catch {
        // The confirmed Group still opens even when the list refresh fails.
      }
      if (!navigationStillCurrent(token, baseline)) return;
      group = chatState.groups.find((known) => known.id === groupId) ?? shownGroup ?? undefined;
    }
    if (!group) return;
    const current = route.screen();
    const liveOverlay = currentHistoryOverlay(current.chat);
    if (
      current.chat === group.id &&
      current.view === "chats" &&
      !current.settings &&
      !current.search &&
      liveOverlay?.kind === "thread" &&
      liveOverlay.thread === thread
    ) {
      if (options.message || options.focus) {
        void chatRuntime.selectGroup(group, options.focus ?? null, options.message, {
          recordHistory: false,
          overlayHistoryMode: "replace",
        });
      }
      if (options.waitFocus) route.openGroupThread(group.id, thread, options.waitFocus);
      return;
    }
    const origin = options.origin ?? currentOrigin();
    const next: Screen = {
      chat: group.id,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
      board: null,
    };
    const overlay = { kind: "thread" as const, thread };
    if (options.replace === true) {
      route.navigateReplacingTransient(next, { ownsStep: true, overlay, origin });
    } else {
      route.navigateJump(next, { overlay, origin });
    }
    const sameGroup = chatState.activeGroup?.id === groupId && route.view() === "chats";
    route.setView("chats");
    const selected = chatRuntime.selectGroup(
      group,
      options.focus ?? null,
      options.message ?? null,
      {
        recordHistory: false,
        overlayHistoryMode: "replace",
      },
    );
    // A ChatView already mounted on this Group keeps its overlay effect; ask
    // it to open the new Thread. A freshly mounted Group restores the Thread
    // from the atomic history entry above; a wait-focus request is delivered
    // once the selected Group is still current.
    const token = options.waitFocus ? beginNavigation() : 0;
    const chrome = options.waitFocus ? navigationChrome() : "";
    if (sameGroup) route.openGroupThread(group.id, thread, options.waitFocus);
    await selected;
    if (!options.waitFocus || sameGroup) return;
    if (
      appDisposed ||
      token !== navigationGeneration ||
      chrome !== navigationChrome() ||
      shellState.account === null ||
      shellState.workspace !== "ready" ||
      route.view() !== "chats" ||
      chatState.activeGroup?.id !== group.id
    ) {
      return;
    }
    route.openGroupThread(group.id, thread, options.waitFocus);
  }

  // Opens a Board named by an action Card or an invite landing. A Board the
  // loaded list does not name yet is confirmed through `board_show` first, so
  // an unreadable or missing target leaves the page where it was.
  async function openBoardTarget(
    boardId: string,
    options: { share?: boolean; quiet?: boolean } = {},
  ): Promise<string | null> {
    const token = beginNavigation();
    const baseline = navigationSnapshot();
    const focus = options.share === true ? { openShare: true } : {};
    const hasFocus = Object.keys(focus).length > 0;
    if (allBoards().some((known) => known.board === boardId)) {
      route.openBoard(boardId, { ...(hasFocus ? { focus } : {}), jump: true });
      return null;
    }
    try {
      const shown = await commands.command("board_show", { board: boardId });
      if (!navigationStillCurrent(token, baseline)) return null;
      if (shown && shown.standalone !== false) {
        route.openBoard(shown.board ?? boardId, { ...(hasFocus ? { focus } : {}), jump: true });
        return null;
      }
    } catch {
      // A move made while the read was in flight owns the screen now.
      if (!navigationStillCurrent(token, baseline)) return null;
    }
    return options.quiet === true ? null : t("action.targetUnavailable");
  }

  // Opens a Group named by an action Card or an invite landing. Opening the
  // Members sheet requests it from the route after the Group is active, so an
  // already-open Group still responds.
  async function openGroupTarget(
    groupId: string,
    options: {
      members?: boolean;
      quiet?: boolean;
      origin?: HistoryNavOrigin;
    } = {},
  ): Promise<string | null> {
    const group = chatState.groups.find((known) => known.id === groupId);
    if (!group) {
      return options.quiet === true ? null : t("action.targetUnavailable");
    }
    route.clearGroupMembersRequest();
    const next: Screen = {
      chat: group.id,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
      board: null,
    };
    route.navigateJump(next, { origin: options.origin ?? currentOrigin() });
    route.setView("chats");
    const selected = chatRuntime.selectGroup(group, null, null, {
      recordHistory: false,
      overlayHistoryMode: "replace",
    });
    // The Chat store applies its active-Group switch in the same batch, so the
    // baseline here records the surrounding route chrome and the check after
    // the read asks that the Group on screen is still the one this target
    // named. A later move to another Chat, Group, view, or dialog cancels it.
    const token = beginNavigation();
    const chrome = navigationChrome();
    await selected;
    if (
      appDisposed ||
      token !== navigationGeneration ||
      chrome !== navigationChrome() ||
      shellState.account === null ||
      shellState.workspace !== "ready" ||
      route.view() !== "chats" ||
      chatState.activeGroup?.id !== group.id
    ) {
      return null;
    }
    if (options.members === true) route.openGroupMembersRequest(group.id);
    return null;
  }

  // A Bot link from a Chat, Thread, Page, or Board: push the Bot's Chat as one
  // contextual step, then open the Bot's Conversation without another write.
  async function openBotTarget(
    bot: Bot,
    options: { origin?: HistoryNavOrigin } = {},
  ): Promise<void> {
    const known = chatState.chats.find((chat) => chat.bot === bot.id);
    const chatId = known?.id ?? bot.chat ?? bot.viewer_chat ?? null;
    if (chatId === null) {
      await chatRuntime.openBotChat(bot);
      return;
    }
    const next: Screen = {
      chat: chatId,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
      board: null,
    };
    route.navigateJump(next, { origin: options.origin ?? currentOrigin() });
    route.setView("chats");
    await chatRuntime.openBotChat(bot, { recordHistory: false });
  }

  // Opens one Chat or Group at an optional Message/focus as a contextual step,
  // used by Desktop notifications and companion opens.
  async function openConversationTarget(
    target: { id: string },
    options: { focus?: string | null; message?: string | null; origin?: HistoryNavOrigin } = {},
  ): Promise<void> {
    const next: Screen = {
      chat: target.id,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
      board: null,
    };
    route.navigateJump(next, { origin: options.origin ?? currentOrigin() });
    route.setView("chats");
    const group = chatState.groups.find((known) => known.id === target.id);
    if (group) {
      await chatRuntime.selectGroup(group, options.focus ?? null, options.message ?? null, {
        recordHistory: false,
        overlayHistoryMode: "replace",
      });
      return;
    }
    const chat = chatState.chats.find((known) => known.id === target.id);
    if (chat) {
      await chatRuntime.selectChat(chat, options.focus ?? null, options.message ?? null, {
        recordHistory: false,
        overlayHistoryMode: "replace",
      });
    }
  }

  // The desktop shell opens Local Remote Access in its own secure window. A
  // refusal, rejection, or missing shell all answer with the same honest
  // desktop-only reminder; a second click shares the pending call.
  function openRemoteAccess(): Promise<string | null> {
    if (remoteAccessCall !== null) return remoteAccessCall;
    const bridge = spacePageBridge();
    const open = bridge?.spaceOpenRemoteAccess;
    if (bridge === null || typeof open !== "function") {
      return Promise.resolve(t("action.remoteAccess.desktopOnly"));
    }
    let call!: Promise<string | null>;
    call = (async () => {
      try {
        const answer = await Promise.resolve(open.call(bridge));
        return answer?.ok === true ? null : t("action.remoteAccess.desktopOnly");
      } catch {
        return t("action.remoteAccess.desktopOnly");
      } finally {
        if (remoteAccessCall === call) remoteAccessCall = null;
      }
    })();
    remoteAccessCall = call;
    return call;
  }

  // Navigates one action Card or startup deep link. Every target only opens a
  // surface or dialog; nothing here submits a write.
  function openActionTarget(target: ActionTarget): Promise<string | null> | string | null {
    beginNavigation();
    switch (target.kind) {
      case "settings": {
        if (target.section === "account") {
          const accountUrl = consoleUrl(deployment(), "account");
          if (accountUrl !== null) {
            browserLocation.assign(accountUrl);
            return null;
          }
        }
        if (target.add === true) requestComputerAdd();
        if (target.computer_id !== undefined) requestComputerDetail(target.computer_id);
        // A historical General action target lands on the Members pane that
        // now owns its content.
        route.openSettingsLink(target.section === "general" ? "members" : target.section);
        return null;
      }
      case "remote_access":
        return openRemoteAccess();
      case "plugins": {
        if ("add_url" in target) {
          requestPluginAddUrl({
            url: target.add_url,
            ...(target.name === undefined ? {} : { name: target.name }),
          });
          route.openPluginsTab("discover");
          return null;
        }
        const chatBotId =
          route.view() === "chats" && chatState.activeGroup === null
            ? (chatState.activeChat?.bot ?? null)
            : null;
        const options = chatBotId !== null ? { returnToChat: true } : undefined;
        if ("plugin" in target && target.plugin !== undefined) {
          requestPluginFocus(target.plugin);
          route.openPluginsTab("added", chatBotId, options);
          return null;
        }
        route.openPluginsTab(
          "tab" in target && target.tab !== undefined ? target.tab : "discover",
          chatBotId,
          options,
        );
        return null;
      }
      case "automations":
        route.chooseSettingsSection("automations");
        return null;
      case "board":
        return openBoardTarget(target.board_id, { share: target.open === "share" });
      case "group":
        return openGroupTarget(target.group_id, { members: target.open === "members" });
    }
  }

  async function openLandingTarget(landing: {
    kind: "board" | "group" | "bot";
    id: string;
  }): Promise<boolean> {
    if (landing.kind === "board") {
      await openBoardTarget(landing.id, { quiet: true });
      return route.view() === "board";
    }
    if (landing.kind === "bot") {
      const bot = chatState.bots.find((known) => known.id === landing.id);
      if (!bot) return false;
      await chatRuntime.openBotChat(bot);
      return chatState.activeChat !== null && chatState.activeChat.bot === landing.id;
    }
    const group = chatState.groups.find((known) => known.id === landing.id);
    if (!group) return false;
    await openGroupTarget(landing.id, { quiet: true });
    return true;
  }
  // The shell's route carries the unified Plugins section inside Settings.
  const librarySection = (): "plugins" | null =>
    route.settingsOpen() && route.settingsSection() === "plugins" ? "plugins" : null;

  // A new Bot opens where the reader asked for it; a Board Task opens the
  // Board and then its Task.
  function openCreatedBot(bot: Bot, destination: "chat" | "settings") {
    // The recovery entry exists to set the working instructions, so it opens
    // the settings home with that editor ready rather than on a folded row.
    if (destination === "settings") void openBotDetails(bot, "info", "instructions");
    else void chatRuntime.openBotChat(bot);
  }

  // A Group message promoted to a Board opens that Board, then the new Task's
  // card once the Task's Thread is known. The Board read shows at once; a
  // moved reader or a failed Task read stays on the Board instead of opening a
  // card over another surface.
  function openBoardTaskFromChat(
    board: string,
    task: string,
    waitFocus?: { id: string; kind: "approval" | "credential" | "question" | "control" },
  ) {
    route.openBoard(board, { jump: true });
    const token = beginNavigation();
    const revision = route.navigationRevision();
    void commands
      .command("task_show", { task })
      .then((shown) => {
        if (
          appDisposed ||
          token !== navigationGeneration ||
          revision !== route.navigationRevision() ||
          shellState.account === null ||
          shellState.workspace !== "ready"
        ) {
          return;
        }
        if (route.screen().view !== "board" || route.board() !== board) return;
        openTaskCard(
          { container: board, kind: "board", task, thread: shown.thread },
          { origin: "board", ...(waitFocus ? { waitFocus } : {}) },
          shown,
          allBoards().find((known) => known.board === board) ?? null,
        );
      })
      .catch(() => {
        // The Board opened; a failed Task read leaves the reader on its list.
      });
  }

  // Opens a 1:1 `task_ref` Card's Thread directly in its Group, or its
  // standalone Board Task when the container is a Board.
  async function openTaskRef(
    reference: TaskRefCardReference,
    waitFocus?: { id: string; kind: "approval" | "credential" | "question" | "control" },
  ): Promise<string | null> {
    if (
      waitFocus &&
      chatState.activeChat !== null &&
      chatState.activeGroup === null &&
      route.view() === "chats" &&
      !inputs.boardInboxOpen()
    ) {
      const expectedKind = waitFocus.kind === "control" ? "control_request" : waitFocus.kind;
      const answerable = inputs
        .attentionEntries()
        .some((entry) => attentionId(entry) === waitFocus.id && entry.kind === expectedKind);
      if (answerable) {
        inputs.openBoardInbox(waitFocus.id);
        return null;
      }
    }
    const focused = waitFocus
      ? {
          id: waitFocus.id,
          kind: (waitFocus.kind === "control"
            ? "control_request"
            : waitFocus.kind) as AttentionEntry["kind"],
        }
      : undefined;
    if (chatState.groups.some((known) => known.id === reference.group)) {
      await openGroupThreadTarget(reference.group, reference.thread, {
        waitFocus: focused,
      });
      return null;
    }
    if (allBoards().some((known) => known.board === reference.group)) {
      beginNavigation();
      openBoardTaskFromChat(reference.group, reference.task, waitFocus);
      return null;
    }
    const token = beginNavigation();
    const baseline = navigationSnapshot();
    let foundGroup = false;
    try {
      const shown = await commands.command("group_show", { group: reference.group });
      if (!navigationStillCurrent(token, baseline)) return null;
      if (shown) {
        foundGroup = true;
      }
    } catch {
      if (!navigationStillCurrent(token, baseline)) return null;
      // Fall through to Board lookup if this ID belongs to a standalone Board.
    }
    if (foundGroup) {
      try {
        await chatRuntime.refreshGroups();
      } catch {
        if (!navigationStillCurrent(token, baseline)) return null;
        return t("action.targetUnavailable");
      }
      if (!navigationStillCurrent(token, baseline)) return null;
      if (!chatState.groups.some((known) => known.id === reference.group)) {
        return t("action.targetUnavailable");
      }
      await openGroupThreadTarget(reference.group, reference.thread, {
        waitFocus: focused,
      });
      return null;
    }
    const boardErr = await openBoardTarget(reference.group);
    if (boardErr !== null) return boardErr;
    if (route.board() === reference.group) {
      openBoardTaskFromChat(reference.group, reference.task, waitFocus);
    }
    return null;
  }

  // Opens one Group's Board tab from a Task Status Card footer.
  async function openGroupBoard(groupId: string): Promise<string | null> {
    const group = chatState.groups.find((known) => known.id === groupId);
    if (!group) return t("action.targetUnavailable");
    const next: Screen = {
      chat: group.id,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
      board: null,
    };
    route.navigateJump(next, { origin: currentOrigin() });
    route.setView("chats");
    requestGroupView(group.id, "board");
    await chatRuntime.selectGroup(group, null, null, {
      recordHistory: false,
      overlayHistoryMode: "replace",
    });
    return null;
  }

  function openBoardRequest(
    boardId: string,
    request?: string | null,
    options: { replace?: boolean } = {},
  ) {
    route.openBoard(boardId, {
      replace: options.replace,
      focus: { tab: "tasks", requests: true, requestId: request ?? null },
    });
  }

  function invalidateNavigation(): void {
    navigationGeneration += 1;
    remoteAccessCall = null;
  }

  function disposeNavigation(): void {
    appDisposed = true;
    navigationGeneration += 1;
    remoteAccessCall = null;
  }

  return {
    invalidate: invalidateNavigation,
    dispose: disposeNavigation,
    openDesktop,
    botEntry,
    botIntent,
    clearBotIntent,
    openBotPanel,
    openBotDetails,
    requestDelete,
    closeMainSurface,
    deleteComputerName,
    manageErrorText,
    canCreateBot,
    newBotModel,
    openTaskCard,
    openTaskCardForTask,
    revealTaskSource,
    openGroupThreadTarget,
    openBoardTarget,
    openGroupTarget,
    openBotTarget,
    openConversationTarget,
    currentOrigin,
    openRemoteAccess,
    openActionTarget,
    openLandingTarget,
    librarySection,
    openCreatedBot,
    openBoardTaskFromChat,
    openTaskRef,
    openGroupBoard,
    openBoardRequest,
  };
}
