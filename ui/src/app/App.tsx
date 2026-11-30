import {
  createEffect,
  createMemo,
  createSignal,
  createStore,
  createTrackedEffect,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import { readCursor, refusedSession, saveCursor } from "@/app/model/connection";
import { createRoute } from "@/app/model/route";
import { type AuthMode, createSession } from "@/app/model/session";
import { emptyShellState, type ShellState } from "@/app/model/store";
import Boot from "@/app/ui/Boot";
import Offline from "@/app/ui/Offline";
import Roster, { type ShellView } from "@/app/ui/Roster";
import AuthView from "@/pages/auth";
import {
  APPROVAL_EXPIRY_MS,
  actionOf,
  actionStatusOf,
  adoptChatCredentials,
  answerApproval,
  approvalRequested,
  attentionId,
  BotPanel,
  CHAT_HANDOFF_MS,
  ChatPage,
  type ChatPane,
  type ChatState,
  COMPUTER_PANEL_MEDIA,
  createChatRuntime,
  EXPIRY_TICK_MS,
  emptyChatState,
  emptyMemories,
  ended,
  type FrozenChat,
  failActivity,
  forgetAttention,
  forgetRunAttention,
  holdRun,
  isRequestAnswered,
  isWaitingApproval,
  LIVE_CARD_LIMIT,
  LIVE_CHAT_LIMIT,
  LIVE_MESSAGE_LIMIT,
  liveRetained,
  markUnread,
  mergeApprovals,
  mergeFiles,
  outcomeFrom,
  outcomeOf,
  planEntriesOf,
  planProgress,
  preserveMessages,
  previewOf,
  type RunOutcome,
  type RunStep,
  rank,
  readCard,
  releaseRuns,
  rememberAttention,
  rememberRequest,
  seedRun,
  setPreview,
  setWait,
  showApproval,
  showCredential,
  stepOf,
  stopActivity,
  toolOf,
  uploadFailure,
  vaultRequested,
} from "@/pages/chat";
import { LibraryPage } from "@/pages/library";
import { SearchPage } from "@/pages/search";
import {
  emptySettingsState,
  mergeEntries,
  SettingsPage,
  type SettingsSection,
  type SettingsState,
  sameVaultBots,
} from "@/pages/settings";
import { SetupPage } from "@/pages/setup";
import { ApiError, api } from "@/shared/api/client";
import { MAX_FILE_BYTES, MAX_FILE_LABEL, mediaTypeFor } from "@/shared/api/files";
import type {
  Account,
  Approval,
  AttentionEntry,
  Bot,
  BotCreateResult,
  BotResult,
  Card,
  CatalogRefreshResult,
  CatalogStatus,
  CatalogVendor,
  Chat,
  ChatStatus,
  Computer,
  CreatedInvitation,
  Decision,
  FileSummary,
  Invitation,
  McpServer,
  MemoryList,
  Message,
  Model,
  PlanEntry,
  PlanProgress,
  PlanRead,
  Preview,
  Provider,
  RecordEvent,
  Rule,
  RunActivity,
  RunStopResult,
  RunView,
  RunWait,
  SearchKind,
  SearchResult,
  SearchResults,
  SendOutcome,
  SendResult,
  Session,
  Skill,
  TakeoverDecision,
  ThinkingLevel,
  ToolAction,
  User,
  VaultDeclineResult,
  VaultEntry,
  VaultList,
  VaultReplaceResult,
  VaultRequest,
  VaultSubmitResult,
  VaultUpdate,
  VaultUpdateResult,
} from "@/shared/api/wire";
import { Commands, ProtocolError } from "@/shared/api/ws";
import { spacePageBridge } from "@/shared/desktop";

import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import {
  closeShortcutLayer,
  forgetShortcutLayers,
  openShortcutLayer,
  type ShortcutMatch,
  shortcutFor,
} from "@/shared/lib/shortcuts";
import { watchSystemTheme } from "@/shared/lib/theme";
import { watchViewportHeight } from "@/shared/lib/viewport";

// What one step of a phone's history says the screen showed. A phone shows one
// surface at a time, so its system Back walks the same steps the page's own Back
// does: out of a detail, out of a surface, out of a Chat. An entry names the
// screen rather than only that something is open, so Back and Forward both land
// on a screen instead of on a guess.
interface Screen {
  // The Chat on screen, or null when no Chat is.
  chat: string | null;
  // The surface the main area shows beside the roster.
  view: ShellView;
  // Whether the Settings dialog is open over the client.
  settings: boolean;
  // Whether the search surface is open over the client.
  search: boolean;
  // The Settings section open in the dialog, or null for its list.
  section: SettingsSection | null;
  // The Bot whose details panel is open, or null for the Chat behind it.
  bot: string | null;
}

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
    setSettingsOpen,
    searchOpen,
    setSearchOpen,
    settingsSection,
    setSettingsSection,
    newBotRequest,
    libraryEvents,
    libraryOpenings,
    peopleEvents,
    providerEvents,
    selectView,
    showView,
    isAdmin,
    restoreScreen,
    remember,
    screenOf,
    openSettings,
    closeSettings,
    openSearch,
    closeSearch,
    openSearchResult,
    runShortcut,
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
    closeBotPage,
    closeChat,
    connectProvider,
    createBot,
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
    handleRecordEvent,
    invalidateBotReads,
    leavingChat,
    loadWorkspace,
    moveBotTo,
    openBotChat,
    openBotPanel,
    pageBotId,
    panes,
    refreshComputers,
    refreshVault,
    removeMemory,
    removeRule,
    renameBot,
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
    setScreenOpen,
    setTakeoverClaim,
    shownActivity,
    startFollowing,
    stopRun,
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

  // The title reads the waiting Bots, so it starts after the runtime exists.
  route.start();

  onSettled(() => {
    const secret = location.hash.replace(/^#/, "");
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

  // Changes the password, which the Space applies to every future sign-in and
  // answers with the other sessions it ended, so the Account list reads again.
  // The Chat header's name asks for the focus back once the Bot panel closes.
  // The Chat remounts as the panel leaves, so the focus is placed after the
  // render that puts the Chat back rather than while it is still gone.
  const chatNameWanted = false;

  // Opens the Settings dialog, reading what it lists before it appears. The
  // dialog remembers the section the User chose last, so reopening it lands
  // where they left it. A narrow sheet opens on its list instead: the list is
  // the way into every section, and a pane's Back expects the list behind it.

  // What a failed management command says, in the User's words.
  const manageErrorText = () =>
    settingsState.manageError ? messageFor(settingsState.manageError) : null;
  const needsSetup = () => shellState.providers.length === 0 || chatState.chats.length === 0;
  // A Space with no Provider has no Model to work with, and the client creates
  // no Bot before one exists.
  const canCreateBot = () => shellState.providers.length > 0;
  const showChat = () =>
    chatState.activeChat !== null && !needsSetup() && chatState.bots.length > 0;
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
                chats={chatState.chats}
                activeChat={chatState.activeChat}
                previews={chatState.previews}
                statuses={chatStates()}
                progress={chatProgress()}
                unread={chatState.unread}
                attention={attentionEntries()}
                libraryOpen={libraryView()}
                computers={chatState.computers}
                canCreateBot={canCreateBot()}
                onCreateBot={(name, computer) => createBot(name, computer)}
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
                    bot={chatState.pageBot}
                    computer={chatState.pageComputer}
                    computers={chatState.computers}
                    models={shellState.models}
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
                  showManage={showManage}
                  libraryView={libraryView}
                  panes={panes}
                  leavingChat={leavingChat}
                  chat={chatState}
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
                      bots={chatState.bots}
                      busy={shellState.busy}
                      error={errorText()}
                      onProvider={(input) => void connectProvider(input)}
                      onBot={(name) => void createBot(name)}
                    />
                  }
                  sendMessage={sendMessage}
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
                open={settingsOpen}
                section={settingsSection}
                mobile={isMobile}
                onSection={(next) => chooseSettingsSection(next)}
                onClose={closeSettings}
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
