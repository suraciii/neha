// App navigation and opening actions: the navigation guard for async targets,
// opening Boards/Groups/Tasks/Computers/Bot panels from Cards, deep links, and
// Settings, and the small derived facts those surfaces read (delete copy,
// primary replacement, management error, creation eligibility, Plugins).
import { createSignal } from "solid-js";
import type { BotPanelEntry, ChatState, createChatRuntime } from "@/pages/chat";
import { canCreateBotWith, personalBotModel } from "@/pages/chat";
import { requestPluginFocus } from "@/pages/library";
import type { SettingsState } from "@/pages/settings";
import { requestComputerAdd } from "@/pages/settings";
import type { Bot, DeploymentConfig, TaskView } from "@/shared/api";
import { type Commands, computerOffersScreen, consoleUrl } from "@/shared/api";
import { spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { computerDisplayName } from "@/shared/lib/computers";
import { messageFor } from "@/shared/lib/errors";
import { type ActionTarget, browserLocation } from "@/shared/lib/navigation";
import type { createRoute } from "./route";
import type { ShellState } from "./store";

export interface AppNavigationInputs {
  commands: Commands;
  chatState: ChatState;
  shellState: ShellState;
  settingsState: SettingsState;
  route: ReturnType<typeof createRoute>;
  chatRuntime: ReturnType<typeof createChatRuntime>;
  allBoards: () => Array<{ board: string; [key: string]: unknown }>;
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
      current.boardTask ?? "",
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
      current.boardTask ?? "",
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
  function openBotPanel(bot: Bot, tab: BotPanelEntry = "info") {
    route.rememberBotOrigin();
    setBotEntry(tab);
    chatRuntime.openBotPanel(bot);
  }

  // Explicit management entry points open the Bot's Chat before its settings.
  async function openBotDetails(bot: Bot, tab: BotPanelEntry = "info"): Promise<void> {
    route.setView("chats");
    await chatRuntime.openBotChat(bot);
    if (chatState.activeChat?.bot === bot.id) openBotPanel(chatState.activeBot ?? bot, tab);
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
  // A Task opened from anywhere: a Group Task opens its Group and Thread; a
  // standalone Board Task opens its Board and then the Task's Thread.
  async function openTaskTarget(
    groupId: string,
    taskId: string,
    thread: string,
    options: { replace?: boolean } = {},
  ) {
    const group = chatState.groups.find((known) => known.id === groupId);
    if (!group) {
      // A standalone Board's Task opens in its Board first, then the Task's
      // Thread as a second phone step. Back returns to the Board's Tasks, not
      // all the way to the All Tasks list.
      route.openBoard(groupId, { replace: options.replace });
      route.openBoardTask(taskId, { replace: options.replace });
      return;
    }
    route.setView("chats");
    const next: Parameters<typeof route.remember>[0] = {
      chat: group.id,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
      board: null,
    };
    if (options.replace === true && route.isMobile()) {
      // A surface change replaces the dialog's entry instead of stacking a
      // step over the marker Back would reopen.
      history.replaceState(next, "");
    } else {
      route.remember(next);
    }
    await chatRuntime.selectGroup(group);
    route.openGroupThread(group.id, thread);
  }
  async function openTask(task: TaskView) {
    await openTaskTarget(task.group, task.task, task.thread);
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
    // An already-open Board keeps its Thread when a share or view target lands
    // on it, so the Card that opened the sheet stays reachable.
    const opened = route.board() === boardId ? route.boardTask() : null;
    const focus = {
      ...(options.share === true ? { openShare: true } : {}),
      ...(opened === null ? {} : { task: opened }),
    };
    const hasFocus = Object.keys(focus).length > 0;
    if (allBoards().some((known) => known.board === boardId)) {
      route.openBoard(boardId, hasFocus ? { focus } : undefined);
      return null;
    }
    try {
      const shown = await commands.command("board_show", { board: boardId });
      if (!navigationStillCurrent(token, baseline)) return null;
      if (shown && shown.standalone !== false) {
        route.openBoard(shown.board ?? boardId, hasFocus ? { focus } : undefined);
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
    options: { members?: boolean; quiet?: boolean } = {},
  ): Promise<string | null> {
    const group = chatState.groups.find((known) => known.id === groupId);
    if (!group) {
      return options.quiet === true ? null : t("action.targetUnavailable");
    }
    route.clearGroupMembersRequest();
    route.setView("chats");
    route.remember({
      chat: group.id,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
    });
    const selected = chatRuntime.selectGroup(group, null, null);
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
        route.openSettingsLink(target.section);
        return null;
      }
      case "remote_access":
        return openRemoteAccess();
      case "plugins": {
        if ("plugin" in target && target.plugin !== undefined) {
          requestPluginFocus(target.plugin);
          route.openPluginsTab("added");
          return null;
        }
        route.openPluginsTab("tab" in target && target.tab !== undefined ? target.tab : "discover");
        return null;
      }
      case "automations":
        route.selectView("automations");
        return null;
      case "board":
        return openBoardTarget(target.board_id, { share: target.open === "share" });
      case "group":
        return openGroupTarget(target.group_id, { members: target.open === "members" });
    }
  }

  async function openLandingTarget(landing: {
    kind: "board" | "group";
    id: string;
  }): Promise<void> {
    if (landing.kind === "board") {
      await openBoardTarget(landing.id, { quiet: true });
    } else {
      await openGroupTarget(landing.id, { quiet: true });
    }
  }
  // The shell's route carries the unified Plugins page.
  const librarySection = (): "plugins" | null => (route.view() === "plugins" ? "plugins" : null);

  // A new Bot opens where the reader asked for it; a Board Task opens the
  // Board and then its Task.
  function openCreatedBot(bot: Bot, destination: "chat" | "settings") {
    if (destination === "settings") void openBotDetails(bot);
    else void chatRuntime.openBotChat(bot);
  }

  function openBoardTaskFromChat(board: string, task: string) {
    route.openBoard(board);
    route.openBoardTask(task);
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
    openBotPanel,
    openBotDetails,
    requestDelete,
    closeMainSurface,
    deleteComputerName,
    manageErrorText,
    canCreateBot,
    newBotModel,
    openTaskTarget,
    openTask,
    openBoardTarget,
    openGroupTarget,
    openRemoteAccess,
    openActionTarget,
    openLandingTarget,
    librarySection,
    openCreatedBot,
    openBoardTaskFromChat,
    openBoardRequest,
  };
}
