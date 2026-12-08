// The session lifecycle: booting the Space, entering the signed-in workspace,
// leaving it when the Space refuses the session, and the connection that feeds
// the page. The shell owns the stores and the route; the session clears them
// when the workspace ends and hands what it reads to the composition root.
import type { StoreSetter } from "solid-js";
import { createEffect, createSignal } from "solid-js";
import type { ShellState } from "@/app/model/store";
import { emptyShellState } from "@/app/model/store";
import type { ChatState } from "@/pages/chat";
import { emptyChatState } from "@/pages/chat";
import type { SettingsState } from "@/pages/settings";
import { emptySettingsState } from "@/pages/settings";
import type { Account, Commands } from "@/shared/api";
import { ApiError, api } from "@/shared/api";
import { pageRelease } from "@/shared/lib/pwa";
import { refusedSession } from "@/shared/lib/session";
import { forgetShortcutLayers } from "@/shared/lib/shortcuts";

// How the signed-in frame reads before it knows which face to show.
export type AuthMode = "login" | "setup" | "reset" | "space-invite" | "register";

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
}

export function createSession(deps: SessionDeps) {
  const { commands, setChat, setSettings, shell: shellState, setShell } = deps;
  const [ready, setReady] = createSignal(false);
  const [offline, setOffline] = createSignal(false);
  const [authMode, setAuthMode] = createSignal<AuthMode>("login");
  const [authSecret, setAuthSecret] = createSignal("");
  // The Space serves another client build than this page runs. The page keeps
  // working; the prompt offers the reload and remembers a dismissal for that
  // build only.
  const [update, setUpdate] = createSignal<string | null>(null);
  // The Space refused this page's protocol. The page cannot talk to it again
  // until it reloads, and no later connection error replaces this state.
  const [outdated, setOutdated] = createSignal<{ release: string | null } | null>(null);
  let dismissedRelease: string | null = null;
  let workspaceEntryDone = false;

  async function boot() {
    setOffline(false);
    setReady(false);
    setUpdate(null);
    setOutdated(null);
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

  /** Keeps this page's build and stops prompting for this Space build. */
  function dismissUpdate(): void {
    const release = update();
    if (release === null) return;
    dismissedRelease = release;
    setUpdate(null);
  }

  // The route's own reset the shell hands in: leaving the workspace puts the
  // Chats view back and closes what was over it.
  function leave(): void {
    if (shellState.account === null) return;
    forgetShortcutLayers();
    deps.chatRuntime.resetSession();
    workspaceEntryDone = false;
    setChat(() => emptyChatState());
    setSettings(() => emptySettingsState());
    setShell(() => emptyShellState());
    deps.resetRoute();
    setAuthMode("login");
    setUpdate(null);
    void commands.close();
  }

  // A live frame that says the session is gone leaves the workspace at once;
  // the connection stops reconnecting once it hears it.
  commands.onUnauthorized = () => leave();

  // Every hello names the build the Space serves. Two known builds that differ
  // mean a reload would load another client; equal or unknown builds keep the
  // page quiet. The page never reloads on its own.
  commands.onHello = (release) => {
    const page = pageRelease();
    if (release === null || page === null || release === page) {
      setUpdate(null);
      return;
    }
    setUpdate(dismissedRelease === release ? null : release);
  };

  // The Space refused this build's protocol: settle the page once, and let the
  // reload the only way forward.
  commands.onOutdated = (release) => {
    setOutdated({ release });
    setUpdate(null);
  };

  // A command or subscription error that says the session is gone lands the
  // page on sign-in, whichever surface asked.
  createEffect(
    () => [deps.settings.manageError, deps.shell.error] as const,
    ([manageError, error]) => {
      if (refusedSession(manageError) || refusedSession(error)) leave();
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
    update,
    outdated,
    dismissUpdate,
    retryWorkspace,
  };
}
