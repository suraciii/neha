// The session lifecycle: booting the Space, entering the signed-in workspace,
// leaving it when the Space refuses the session, and the connection that feeds
// the page. The shell owns the stores and the route; the session clears them
// when the workspace ends and hands what it reads to the composition root.
import type { StoreSetter } from "solid-js";
import { createEffect, createSignal, onCleanup, untrack } from "solid-js";
import type { ShellState } from "@/app/model/store";
import { emptyShellState } from "@/app/model/store";
import type { ChatState } from "@/pages/chat";
import { emptyChatState } from "@/pages/chat";
import type { SettingsState } from "@/pages/settings";
import { emptySettingsState } from "@/pages/settings";
import type { Account, Commands } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import {
  clearPwaShellCache,
  clearQuotaDismissals,
  clearStoredDrafts,
  createClientUpdateController,
  pageRelease,
  refusedSession,
  resetPwaShellAfterSignedOut,
  syncPwaSpaceName,
} from "@/shared/lib/browser";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { currentVoiceSession, hasActiveDictation } from "@/shared/voice";
import { clearWidgetAssetCache, hasQuestionDraft } from "@/widgets/answer-cards";

// How the signed-in frame reads before it knows which face to show.
export type AuthStep = "login" | "setup" | "reset" | "space-invite" | "register";

// What the session needs from the shell: the stores it clears, the runtime it
// resets, the route it drops and the read that puts a restored screen back.
export interface SessionDeps {
  commands: Commands;
  chat: ChatState;
  setChat: StoreSetter<ChatState>;
  settings: SettingsState;
  setSettings: StoreSetter<SettingsState>;
  shell: ShellState;
  setShell: StoreSetter<ShellState>;
  chatRuntime: {
    resetSession(): void;
    startFollowing(): void;
    loadWorkspace(): Promise<void>;
    loadVendors(): Promise<void>;
    setWorkspaceReadyHandler(handler: () => Promise<void>): void;
    shouldRestoreScreen(): boolean;
    beginInitialOpen(callback: () => void): void;
    finishInitialOpen(): void;
  };
  isMobile: () => boolean;
  restoreScreen: () => Promise<void>;
  // The route the shell owns: forget the layers the surfaces registered and put
  // the route back on the Chats view when the workspace ends.
  resetRoute: () => void;
  // The device page asks for an Account alone; the workspace loads when the
  // User leaves it.
  deviceRouteOwnsScreen: () => boolean;
  // Forgets the previous account's Board lists when the workspace ends.
  resetBoards: () => void;
  // Invalidates any in-flight preference reads/writes when the session ends.
  resetPreferences: () => void;
}

export function createSession(deps: SessionDeps) {
  const { commands, setChat, setSettings, shell: shellState, setShell } = deps;
  const [ready, setReady] = createSignal(false);
  const [offline, setOffline] = createSignal(false);
  const [authMode, setAuthMode] = createSignal<AuthStep>("login");
  const [authSecret, setAuthSecret] = createSignal("");
  // The Space refused this page's protocol. The page cannot talk to it again
  // until it reloads, and no later connection error replaces this state.
  const [outdated, setOutdated] = createSignal<{ release: string | null } | null>(null);
  // The Space greeted with a newer compatible client release; the page keeps
  // working, offers a quiet reload control in the roster, and moves onto the
  // newer shell at the first safe moment (hidden, navigating, or idle).
  const [updateAvailable, setUpdateAvailable] = createSignal<string | null>(null);
  let workspaceEntryDone = false;

  const clientUpdates = createClientUpdateController({
    holdsWorkInFlight: () =>
      untrack(
        () =>
          deps.chat.submitting ||
          deps.chat.stopping ||
          deps.chat.deciding !== null ||
          deps.chat.answering !== null ||
          deps.chat.decidingQuestion !== null ||
          deps.chat.takeover !== null ||
          currentVoiceSession() !== null ||
          hasActiveDictation(),
      ),
    hasUnsentDraft: () =>
      untrack(
        () =>
          Object.values(deps.chat.drafts).some((text) => text.trim().length > 0) ||
          Object.values(deps.chat.threadDrafts).some((text) => text.trim().length > 0) ||
          Object.values(deps.chat.draftQuotes).some((entry) => entry.quote !== null) ||
          Object.values(deps.chat.questionDrafts).some((draft) => hasQuestionDraft(draft)),
      ),
    onRequiredDeferred: (release) => setUpdateAvailable(release ?? ""),
    onShowExpired: (release) => setOutdated({ release }),
  });
  onCleanup(clientUpdates.install());
  // The cache belongs to this signed-in Space, including requests in flight.
  createEffect(
    () => shellState.account?.id,
    () => clearWidgetAssetCache,
  );

  async function boot() {
    setOffline(false);
    setReady(false);
    setOutdated(null);
    setUpdateAvailable(null);
    clientUpdates.reset();
    try {
      const account = await api.me();
      if (deps.deviceRouteOwnsScreen()) {
        enterDevice(account);
        return;
      }
      await enter(account);
    } catch (reason) {
      if (reason instanceof ApiError && reason.status === 401) {
        // The Space is there and this browser is signed out.
        // A worker cached shell may still name a Space whose session ended
        // elsewhere; drop it, and load the signed-out page again when this
        // document itself came from that stale shell.
        void resetPwaShellAfterSignedOut();
        setReady(true);
        return;
      }
      // The installed client keeps its shell and lets the User retry; an
      // unreachable Space is not the same as a signed-out browser.
      setOffline(true);
      setReady(true);
    }
  }

  async function enterDevice(account: Account): Promise<void> {
    setShell((draft) => Object.assign(draft, { account }));
    setReady(true);
  }

  async function enter(account: Account) {
    // A 401 sign-in page is already ready. Entering the workspace again must
    // return to Boot until its initial lists and Conversation are known.
    setReady(false);
    workspaceEntryDone = false;
    const previousAccount = untrack(() => shellState.account?.id ?? null);
    if (previousAccount !== null && previousAccount !== account.id) {
      clearStoredDrafts();
      clearQuotaDismissals();
      setChat((draft) => {
        draft.drafts = {};
        draft.draftEdits = {};
        draft.draftQuotes = {};
        draft.threadDrafts = {};
        draft.threadDraftEdits = {};
      });
    }
    setShell((draft) => Object.assign(draft, { account }));
    deps.chatRuntime.beginInitialOpen(() => setReady(true));
    // The first successful read, wherever it comes from, runs the entry work;
    // the initial read releasing the opening surface does not consume it.
    deps.chatRuntime.setWorkspaceReadyHandler(completeWorkspaceEntry);
    void deps.chatRuntime.startFollowing();
    await deps.chatRuntime.loadWorkspace();
    await completeWorkspaceEntry();
    deps.chatRuntime.finishInitialOpen();
  }

  // The steps that follow a successful workspace read, once per session. A
  // failed read releases the opening surface too, but it must not load vendors
  // or restore a phone route from lists it never read; the first successful
  // read, even a queued one, runs them.
  async function completeWorkspaceEntry(): Promise<void> {
    if (workspaceEntryDone || shellState.workspace !== "ready") return;
    workspaceEntryDone = true;
    if (shellState.providers.length === 0 || !shellState.models.some((model) => model.is_default)) {
      void deps.chatRuntime.loadVendors();
    }
    if (deps.isMobile() && deps.chatRuntime.shouldRestoreScreen()) await deps.restoreScreen();
  }

  /** Reads the workspace again after a failed read. */
  async function retryWorkspace(): Promise<void> {
    await deps.chatRuntime.loadWorkspace();
    await completeWorkspaceEntry();
    deps.chatRuntime.finishInitialOpen();
  }

  // The route's own reset the shell hands in: leaving the workspace puts the
  // Chats view back and closes what was over it.
  function leave(): void {
    if (untrack(() => shellState.account) === null) return;
    // The open document may have been rendered with the Space's name; keep
    // its Home Screen entry from offering that name after the session ends.
    syncPwaSpaceName("Neha");
    // The cached shell and manifest may carry the Space name of the session
    // that just ended; the next visit reads the signed-out fallback instead.
    void clearPwaShellCache();
    forgetShortcutLayers();
    clearWidgetAssetCache();
    deps.chatRuntime.resetSession();
    workspaceEntryDone = false;
    setChat(() => emptyChatState());
    deps.resetPreferences();
    setSettings(() => emptySettingsState());
    setShell(() => emptyShellState());
    deps.resetBoards();
    deps.resetRoute();
    setAuthMode("login");
    setUpdateAvailable(null);
    clientUpdates.reset();
    void commands.close();
  }

  // A live frame that says the session is gone leaves the workspace at once;
  // the connection stops reconnecting once it hears it.
  commands.onUnauthorized = () => leave();

  // The Space refused this build's protocol: silently reload when safe and
  // `/api/shell` already serves the matching newer build, otherwise show the
  // recovery state and keep re-checking across a rolling deploy window.
  commands.onOutdated = (release) => {
    if (pageRelease() === null) {
      setOutdated({ release });
      return;
    }
    void clientUpdates.noteRequired(release);
  };

  // The Space greeted with a different compatible release than the open page.
  commands.onUpdateAvailable = (release) => {
    setUpdateAvailable(release);
    clientUpdates.noteAvailable(release);
  };

  // A command or subscription error that says the session is gone lands the
  // page on sign-in, whichever surface asked.
  createEffect(
    () => refusedSession(deps.settings.manageError) || refusedSession(deps.shell.error),
    (refused) => {
      if (refused) leave();
    },
  );

  return {
    ready,
    offline,
    setReady,
    setOffline,
    authMode,
    authSecret,
    setAuthMode,
    setAuthSecret,
    boot,
    enterDevice,
    enter,
    leave,
    leaveSession: leave,
    outdated,
    updateAvailable,
    noteNavigated: () => clientUpdates.noteNavigated(),
    retryWorkspace,
  };
}
