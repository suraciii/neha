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
import { refusedSession } from "@/shared/lib/session";
import { forgetShortcutLayers } from "@/shared/lib/shortcuts";

// How the signed-in frame reads before it knows which face to show.
export type AuthMode = "join" | "login" | "missing-invite";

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
    beginInitialOpen(callback: () => void): void;
    finishInitialOpen(): void;
  };
  isMobile: () => boolean;
  restoreScreen: () => Promise<void>;
  // The route the shell owns: forget the layers the surfaces registered and put
  // the route back on the Chats view when the workspace ends.
  resetRoute: () => void;
}

export function createSession(deps: SessionDeps) {
  const { commands, chat: chatState, setChat, setSettings, shell: shellState, setShell } = deps;
  const [ready, setReady] = createSignal(false);
  const [offline, setOffline] = createSignal(false);
  const [authMode, setAuthMode] = createSignal<AuthMode>("login");
  const [authSecret, setAuthSecret] = createSignal("");

  async function boot() {
    setOffline(false);
    setReady(false);
    try {
      const account = await api.me();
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

  async function enter(account: Account) {
    // A 401 sign-in page is already ready. Entering the workspace again must
    // return to Boot until its initial lists and Conversation are known.
    setReady(false);
    setShell((draft) => Object.assign(draft, { account }));
    deps.chatRuntime.beginInitialOpen(() => setReady(true));
    void deps.chatRuntime.startFollowing();
    await deps.chatRuntime.loadWorkspace();
    if (shellState.providers.length === 0) void deps.chatRuntime.loadVendors();
    if (deps.isMobile()) await deps.restoreScreen();
    // An empty Space or a phone with no restored Chat has no Conversation to
    // signal the initial paint.
    deps.chatRuntime.finishInitialOpen();
  }

  // The route's own reset the shell hands in: leaving the workspace puts the
  // Chats view back and closes what was over it.
  function leave(): void {
    if (shellState.account === null) return;
    forgetShortcutLayers();
    deps.chatRuntime.resetSession();
    setChat(() => emptyChatState());
    setSettings(() => emptySettingsState());
    setShell(() => emptyShellState());
    deps.resetRoute();
    setAuthMode("login");
    void commands.close();
  }

  // A live frame that says the session is gone leaves the workspace at once;
  // the connection stops reconnecting once it hears it.
  commands.onUnauthorized = () => leave();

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
    authMode,
    authSecret,
    setAuthMode,
    setAuthSecret,
    boot,
    enter,
    leave,
    leaveSession: leave,
  };
}
