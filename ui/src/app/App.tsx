import { createEffect, createStore, onCleanup, onSettled, Show, untrack } from "solid-js";
import { createRoute } from "@/app/model/route";
import { createSession } from "@/app/model/session";
import { emptyShellState, type ShellState } from "@/app/model/store";
import Boot from "@/app/shell/Boot";
import Offline from "@/app/shell/Offline";
import Roster from "@/app/shell/Roster";
import AuthView from "@/pages/auth";
import {
  BotPanel,
  ChatPage,
  type ChatState,
  createChatRuntime,
  emptyChatState,
} from "@/pages/chat";
import { LibraryPage } from "@/pages/library";
import { SearchPage } from "@/pages/search";
import {
  emptySettingsState,
  mergeEntries,
  SettingsPage,
  type SettingsState,
} from "@/pages/settings";
import { SetupPage } from "@/pages/setup";
import { ApiError, api, Commands } from "@/shared/api";
import { messageFor } from "@/shared/lib/errors";

export default function App() {
  const [chatState, setChatState] = createStore<ChatState>(emptyChatState());
  const [settingsState, setSettingsState] = createStore<SettingsState>(emptySettingsState());
  const [shellState, setShellState] = createStore<ShellState>(emptyShellState());
  // Writes one slice's fields. Solid 2's store setter takes an updater, so a
  // patch is assigned into the draft; the page slice owns the shape.
  function updateChat(patch: Partial<ChatState>) {
    setChatState((draft) => {
      Object.assign(draft, patch);
    });
  }
  function updateSettings(patch: Partial<SettingsState>) {
    setSettingsState((draft) => {
      Object.assign(draft, patch);
    });
  }
  function updateShell(patch: Partial<ShellState>) {
    setShellState((draft) => {
      Object.assign(draft, patch);
    });
  }

  // What a failed read or command says, in the User's words.
  const errorText = () => (shellState.error ? messageFor(shellState.error) : null);

  const commands = new Commands();
  let chatRuntime!: ReturnType<typeof createChatRuntime>;
  let session!: ReturnType<typeof createSession>;
  // The one-step device link belongs to the page until a session can show it.
  // Keeping it outside the settings store lets a signed-out browser sign in
  // without losing the code, while leaving a URL keeps nothing behind.
  let pendingDeviceCode: string | null = null;

  // The route first: it owns the signals and history the chat runtime reads,
  // and the chat it asks for is the runtime created just below.
  const route = createRoute({
    chat: () => chatRuntime,
    chatState,
    shell: shellState,
    updateChat,
    updateSettings,
    ready: () => session?.ready() ?? false,
  });
  const {
    isMobile,
    isWide,
    view,
    setView,
    settingsOpen,
    searchOpen,
    settingsSection,
    newBotRequest,
    libraryEvents,
    libraryOpenings,
    peopleEvents,
    providerEvents,
    computerEvents,
    selectView,
    isAdmin,
    restoreScreen,
    remember,
    screenOf,
    openSettings,
    closeSettings,
    leaveSettingsTo,
    openSearch,
    closeSearch,
    openSearchResult,
    chooseSettingsSection,
    closeBotPanel,
  } = route;

  // The chat runtime: the stores, the route it records into and the shell's
  // settings-management patch it writes through.
  chatRuntime = createChatRuntime({
    commands,
    chatState,
    setChatState,
    updateChat,
    updateSettings,
    updateShell,
    view,
    setView,
    settingsOpen,
    isMobile,
    remember,
    screenOf,
    errorText,
    setLibraryEvents: route.setLibraryEvents,
    setPeopleEvents: route.setPeopleEvents,
    setProviderEvents: route.setProviderEvents,
    setComputerEvents: route.setComputerEvents,
    account: () => shellState.account,
    providers: () => shellState.providers,
    adoptVaultEntries: (entries) => {
      setSettingsState((draft) => {
        draft.vault = mergeEntries(entries, draft.vault);
      });
    },
  });
  const {
    activity,
    addRule,
    allowAllApprovals,
    attentionEntries,
    backToList,
    busyChat,
    canStop,
    chatProgress,
    chatStates,
    chatStatus,
    changeGroupMember,
    closeBotPage,
    closeChat,
    connectVendor,
    connectProvider,
    createBot,
    deleteBot,
    createGroup,
    deleteGroup,
    decideApproval,
    decideTakeover,
    declineCredential,
    dispose,
    dropGrant,
    expiredApprovals,
    finishChatRetire,
    focus,
    focusMessage,
    grantFolder,
    groupProgress,
    groupStates,
    groupWaitingOn,
    handleRecordEvent,
    invalidateBotReads,
    leaveGroup,
    vendors,
    leavingChat,
    loadWorkspace,
    moveBotTo,
    openBotChat,
    openBotPanel,
    pageBotId,
    pageEvents,
    fileEvents,
    panes,
    refreshComputers,
    refreshVault,
    removeMemory,
    removeRule,
    renameBot,
    updateBotAccess,
    resetSession,
    resetWorkspace,
    saveBotModel,
    saveCredential,
    screenOpen,
    selectChat,
    selectPageBot,
    sendMessage,
    setFocus,
    setFocusMessage,
    setFullAccess,
    setPageBotId,
    setResponseMode,
    setScreenOpen,
    setTakeoverClaim,
    shownActivity,
    shownActivities,
    startFollowing,
    stopRun,
    selectGroup,
    stoppedActivity,
    takeoverClaim,
    waitingBots,
    waitingOf,
    waitingRunOf,
  } = chatRuntime;

  // The session: the boot, the signed-in workspace and the leave path. It
  // clears the stores, the route and the runtime when the workspace ends.
  session = createSession({
    commands,
    chat: chatState,
    setChat: setChatState,
    settings: settingsState,
    setSettings: setSettingsState,
    shell: shellState,
    setShell: setShellState,
    chatRuntime,
    isMobile,
    restoreScreen,
    resetRoute: () => route.reset(),
  });
  const {
    ready,
    offline,
    setReady,
    authMode,
    authSecret,
    setAuthMode,
    setAuthSecret,
    boot,
    enter,
    leaveSession,
  } = session;

  createEffect(
    () => !offline() && shellState.account !== null,
    (signedIn) => {
      if (!signedIn || pendingDeviceCode === null) return;
      updateSettings({ deviceCode: pendingDeviceCode });
      pendingDeviceCode = null;
      // The route is opened once for the consumed link, not followed while it
      // changes. Opening first lets the phone's section choice replace the
      // Settings history step rather than being cleared by the sheet's open.
      untrack(() => {
        openSettings();
        chooseSettingsSection("devices");
      });
    },
  );

  // The title reads the waiting Bots, so it starts after the runtime exists.
  route.start();

  onSettled(() => {
    const secret = location.hash.replace(/^#/, "");
    if (location.pathname === "/device") {
      pendingDeviceCode = new URLSearchParams(location.search).get("code");
      // The code lives in the page now; a refresh starts at the client root.
      history.replaceState({}, "", "/");
    }
    if (location.pathname === "/invite") {
      // The invitation page joins a new User, so it wins over the account this
      // browser already has: opening a link never hides it behind the
      // signed-in workspace.
      setAuthSecret(secret);
      setAuthMode(secret ? "join" : "missing-invite");
      setReady(true);

      return;
    }
    setAuthMode("login");

    void boot();
  });

  onCleanup(() => {
    chatRuntime.dispose();
    void commands.close();
  });

  async function signOutEverywhere(): Promise<boolean> {
    updateSettings({ managing: true, manageError: null });
    try {
      await api.logout(true);
    } catch (reason) {
      if (!(reason instanceof ApiError) || reason.status !== 401) {
        updateSettings({ manageError: reason, managing: false });
        return false;
      }
    }
    leaveSession();
    return true;
  }

  // Leaves this client signed out, keeping the account's other sessions.
  function signOut(): void {
    if (shellState.account === null) return;
    updateSettings({ managing: true, manageError: null });
    void (async () => {
      try {
        await api.logout(false);
      } catch (reason) {
        if (!(reason instanceof ApiError) || reason.status !== 401) {
          updateSettings({ manageError: reason, managing: false });
          return;
        }
      }
      leaveSession();
    })();
  }

  // Opens one Bot's Desktop from Settings: its Chat first, then the Screen the
  // Computer offers. The Chat runtime closes the Screen when the Chat changes,
  // so the Screen opens after that read lands.
  async function openDesktop(botId: string): Promise<void> {
    const bot = chatState.bots.find((known) => known.id === botId);
    if (!bot) return;
    await openBotChat(bot, {
      leaveSettingsTo: (chat) =>
        leaveSettingsTo({
          chat: chat.id,
          view: "chats",
          settings: false,
          search: false,
          section: null,
          bot: null,
        }),
    });
    if (chatState.activeChat?.bot === bot.id && chatState.activeComputer?.screen === true) {
      setScreenOpen(true);
    }
  }

  // What a failed management command says, in the User's words.
  const manageErrorText = () =>
    settingsState.manageError ? messageFor(settingsState.manageError) : null;
  const needsSetup = () =>
    shellState.providers.length === 0 ||
    (chatState.chats.length === 0 && chatState.groups.length === 0);
  // A Space with no Provider has no Model to work with, and the client creates
  // no Bot before one exists.
  const canCreateBot = () => shellState.providers.length > 0;
  const showChat = () =>
    !needsSetup() &&
    (chatState.activeGroup !== null ||
      (chatState.activeChat !== null && chatState.bots.length > 0));
  // A Bot's details panel fills the main area once it has something to show, so
  // a narrow viewport shows one surface at a time with a Back action.
  const showManage = () => view() === "bots";
  // The Bot details panel is a surface of its own; the Chat behind it is the
  // screen it was opened from.
  // The panel is the surface while the view is the Bot's, its own read or not:
  // a phone shows it alone, loading state included.
  const showPage = () => view() === "bots";
  // The main area holds a surface of its own rather than the roster: on a narrow
  // viewport that is the one surface on screen and the roster is the one hidden.
  // Which of the two is on screen follows the view, not what is open behind it:
  // a Chat left open must not hide the surface the User just opened.
  const showDetail = () => (showManage() ? showPage() : showChat());
  // The setup view fills the main area too, so the roster is the one hidden.
  const showSetup = () => needsSetup() && !showManage();
  // The two library views the Plugins row reaches, and the account they render
  // with.
  const libraryView = () => view() === "integrations" || view() === "skills";
  // The shell's route carries the library section the page renders.
  const librarySection = (): "integrations" | "skills" | null =>
    view() === "integrations" ? "integrations" : view() === "skills" ? "skills" : null;
  // The Chat surface on screen: the conversation, and on a wide viewport its
  // Computer panel beside it. A Bot's details panel and the libraries take the
  // main area instead, so the Chat is not the surface there.
  const chatSurface = () => showChat() && !showManage() && !libraryView();
  // The shell's classes: the detail and setup surfaces main's layout gives the
  // main area, plus the library shell a narrow viewport fills with the view and
  // the Chat's own row the Computer panel joins.
  const shellClass = () => {
    const library = libraryView();
    const detail = showDetail() ? " app--detail" : "";
    const setup = showSetup() && !library ? " app--setup" : "";
    const chat = chatSurface() ? " app--chat" : "";
    return `app${detail}${setup}${library ? " app--library" : ""}${chat}`;
  };

  // What the Chat on screen is doing, from the merged projection of its Runs.
  // Every mark the Chat shows, and its composer, read this one word: a Run the
  // page does not follow still shows in the Chat.
  return (
    <Show when={ready()} fallback={<Boot />}>
      <Show when={!offline()} fallback={<Offline onRetry={() => void boot()} />}>
        <Show
          when={shellState.account}
          fallback={
            <AuthView
              mode={authMode()}
              secret={authSecret()}
              onAuthed={(account) => void enter(account)}
            />
          }
        >
          {(account) => (
            <div class={shellClass()}>
              <Roster
                account={account()}
                bots={chatState.bots}
                users={chatState.users}
                chats={chatState.chats}
                groups={chatState.groups}
                activeChat={chatState.activeChat}
                activeGroup={chatState.activeGroup}
                previews={chatState.previews}
                statuses={chatStates()}
                progress={chatProgress()}
                groupStatuses={groupStates()}
                groupProgress={groupProgress()}
                groupWaitingOn={groupWaitingOn}
                unread={chatState.unread}
                attention={attentionEntries()}
                libraryOpen={libraryView()}
                computers={chatState.computers}
                canCreateBot={canCreateBot()}
                onCreateBot={(name, computer, picture) => createBot(name, computer, picture)}
                onChat={(chat) => {
                  setView("chats");
                  // Choosing a Chat is a step of its own: the phone's history gets
                  // an entry, so its system Back closes the Chat the way the
                  // page's own Back does.
                  remember({
                    chat: chat.id,
                    view: "chats",
                    settings: false,
                    search: false,
                    section: null,
                    bot: null,
                  });
                  void selectChat(chat);
                }}
                onGroup={(group) => {
                  setView("chats");
                  remember({
                    chat: group.id,
                    view: "chats",
                    settings: false,
                    search: false,
                    section: null,
                    bot: null,
                  });
                  void selectGroup(group);
                }}
                onCreateGroup={(name, users, bots) => createGroup(name, users, bots)}
                onStart={(bot) => void openBotChat(bot)}
                onNameBot={() => void refreshComputers()}
                onSearch={() => openSearch()}
                searchOpen={searchOpen()}
                newBotRequest={newBotRequest()}
                onPlugins={() => selectView("integrations")}
                onSettings={() => openSettings()}
                onSignOut={() => signOut()}
              />
              <main class="main">
                <LibraryPage
                  commands={commands}
                  section={librarySection}
                  account={account}
                  isAdmin={isAdmin}
                  bots={() => chatState.bots}
                  setBots={(listed) => updateChat({ bots: listed })}
                  events={libraryEvents}
                  openings={libraryOpenings}
                  onNavigate={(next) => selectView(next)}
                />
                <Show when={showManage()}>
                  <BotPanel
                    account={account()}
                    commands={commands}
                    pageEvents={pageEvents()}
                    fileEvents={fileEvents()}
                    bot={chatState.pageBot}
                    computer={chatState.pageComputer}
                    computers={chatState.computers}
                    models={shellState.models}
                    providers={shellState.providers}
                    rules={chatState.rules}
                    memories={chatState.memories}
                    users={chatState.pageUsers}
                    skills={chatState.pageSkills}
                    mcps={chatState.pageMcps}
                    status={
                      chatState.activeChat?.bot === chatState.pageBot?.id ? chatStatus() : "idle"
                    }
                    activity={
                      chatState.activeChat?.bot === chatState.pageBot?.id
                        ? (activity() ?? null)
                        : null
                    }
                    busy={settingsState.managing}
                    error={manageErrorText()}
                    onClose={closeBotPanel}
                    onRename={(name) => renameBot(name)}
                    onAccess={(access) => updateBotAccess(access)}
                    onResponseMode={(mode) => setResponseMode(mode)}
                    onDelete={() => deleteBot()}
                    onModel={(model, thinking) => saveBotModel(model, thinking)}
                    onGrantAdd={(path) => grantFolder(path)}
                    onGrantRemove={(path) => dropGrant(path)}
                    onFullAccess={(on) => setFullAccess(on)}
                    onMove={(computer) => moveBotTo(computer)}
                    onReset={() => resetWorkspace()}
                    onRuleAdd={(rule) => addRule(rule)}
                    onRuleRemove={(rule) => removeRule(rule)}
                    onMemoryRemove={(memory) => removeMemory(memory)}
                  />
                </Show>
                <ChatPage
                  account={account}
                  users={chatState.users}
                  commands={commands}
                  pageEvents={pageEvents()}
                  showManage={showManage}
                  libraryView={libraryView}
                  panes={panes}
                  leavingChat={leavingChat}
                  chat={chatState}
                  group={chatState.activeGroup}
                  groupApprovals={
                    chatState.activeGroup
                      ? (chatState.groupApprovals[chatState.activeGroup.id] ?? [])
                      : []
                  }
                  activities={shownActivities()}
                  groupWaitingOn={
                    chatState.activeGroup ? groupWaitingOn(chatState.activeGroup) : undefined
                  }
                  setChat={setChatState}
                  chatStatus={chatStatus}
                  canStop={canStop}
                  busyChat={busyChat}
                  activity={activity}
                  stoppedActivity={stoppedActivity}
                  shownActivity={shownActivity}
                  expiredApprovals={expiredApprovals}
                  waitingOf={waitingOf}
                  waitingRunOf={waitingRunOf}
                  errorText={errorText}
                  focus={focus}
                  focusMessage={focusMessage}
                  setFocus={setFocus}
                  setFocusMessage={setFocusMessage}
                  screenOpen={screenOpen}
                  takeoverClaim={takeoverClaim}
                  setScreenOpen={setScreenOpen}
                  setTakeoverClaim={setTakeoverClaim}
                  isMobile={isMobile}
                  isWide={isWide}
                  chatSurface={chatSurface}
                  showChat={showChat}
                  needsSetup={needsSetup}
                  setup={
                    <SetupPage
                      account={account()}
                      providers={shellState.providers}
                      models={shellState.models}
                      vendors={vendors()}
                      bots={chatState.bots}
                      busy={shellState.busy}
                      error={errorText()}
                      onConnectVendor={(input) => connectVendor(input)}
                      onProvider={(input) => connectProvider(input)}
                      onBot={(name, picture) => void createBot(name, undefined, picture)}
                    />
                  }
                  sendMessage={sendMessage}
                  changeGroupMember={changeGroupMember}
                  leaveGroup={leaveGroup}
                  deleteGroup={deleteGroup}
                  stopRun={stopRun}
                  decideApproval={decideApproval}
                  saveCredential={saveCredential}
                  declineCredential={declineCredential}
                  allowAllApprovals={allowAllApprovals}
                  decideTakeover={decideTakeover}
                  closeChat={closeChat}
                  openBotPanel={openBotPanel}
                  finishChatRetire={finishChatRetire}
                />
              </main>
              <SearchPage
                commands={commands}
                account={account}
                bots={() => chatState.bots}
                groups={() => chatState.groups}
                users={() => chatState.users}
                open={searchOpen}
                onOpen={(kind, result) => openSearchResult(kind, result)}
                onClose={() => closeSearch()}
              />
              <SettingsPage
                commands={commands}
                state={settingsState}
                setState={setSettingsState}
                account={account}
                setAccount={(next) => updateShell({ account: next })}
                chat={{ computers: chatState.computers, bots: chatState.bots }}
                shell={{ providers: shellState.providers, models: shellState.models }}
                setComputers={(list) => updateChat({ computers: list })}
                setProvidersModels={(providers, models) => updateShell({ providers, models })}
                refreshComputers={refreshComputers}
                refreshVault={refreshVault}
                peopleEvents={peopleEvents}
                providerEvents={providerEvents}
                computerEvents={computerEvents}
                open={settingsOpen}
                section={settingsSection}
                mobile={isMobile}
                onSection={(next) => chooseSettingsSection(next)}
                onClose={closeSettings}
                onOpenDesktop={(bot) => void openDesktop(bot)}
                signOut={signOut}
                signOutEverywhere={signOutEverywhere}
              />
            </div>
          )}
        </Show>
      </Show>
    </Show>
  );
}
