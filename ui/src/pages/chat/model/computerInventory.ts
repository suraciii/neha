// The Computers this Space can use: the list read, the authorized BotShow path
// for a Computer another User owns, and the refresh after a resume or an SSH
// action. An open Bot page always reloads through its own read generation.
import type { Commands, Computer } from "@/shared/api";
import type { ChatState } from "./store";

export interface ComputerDeps {
  commands: Commands;
  chat: ChatState;
  updateChat(patch: Partial<ChatState>): void;
  accountId(): string | null;
  readComputers(): Promise<Computer[] | null>;
  pageBotId(): string | null;
  invalidateBotReads(): void;
  reloadPageBot(bot: string): Promise<void>;
  computerChangeGeneration(): number;
  // Whether the Local Space's first-run onboarding dialog is waiting on this
  // computer's notice.
  localOnboardingOpen?: () => boolean;
}

export function createComputerInventory(deps: ComputerDeps) {
  let computersRefreshGeneration = 0;
  let computerViewGeneration = 0;
  // A burst of ephemeral Computer notices asks for one list read.
  let computerRefreshTimer: number | null = null;
  // The actions this page saw run on an SSH Computer: their status is read
  // again when they settle, because the connection changes in the pool.
  const sshActions = new Set<string>();

  async function refreshComputers() {
    const generation = ++computersRefreshGeneration;
    try {
      const computers = await deps.readComputers();
      if (generation !== computersRefreshGeneration || computers === null) return;
      const activeComputerId =
        deps.chat.activeComputer?.id ?? deps.chat.activeBot?.computer ?? null;
      const pageComputerId = deps.chat.pageComputer?.id ?? deps.chat.pageBot?.computer ?? null;
      deps.updateChat({
        activeComputer:
          activeComputerId === null
            ? null
            : (computers.find((known) => known.id === activeComputerId) ??
              deps.chat.activeComputer),
        pageComputer:
          pageComputerId === null
            ? null
            : (computers.find((known) => known.id === pageComputerId) ?? deps.chat.pageComputer),
      });
    } catch {
      // A failed read keeps the Computers the page already shows.
    }
  }

  async function refreshBotComputer(id: string) {
    const generation = ++computerViewGeneration;
    try {
      const shown = await deps.commands.command("bot_show", { bot: id });
      if (generation !== computerViewGeneration || deps.chat.activeBot?.id !== id) return;
      deps.updateChat({ activeBot: shown.bot, activeComputer: shown.computer });
    } catch {
      // A failed refresh leaves the last authorized view in place.
    }
  }

  async function refreshOpenComputers() {
    const refreshes = [refreshComputers()];
    if (deps.chat.activeBot && deps.chat.activeComputer?.owner !== deps.accountId()) {
      refreshes.push(refreshBotComputer(deps.chat.activeBot.id));
    }
    const opened = deps.pageBotId();
    if (opened !== null) {
      // A page read that started before this refresh is older than the live
      // Computer projection, even when its BotShow answer arrives later.
      deps.invalidateBotReads();
      refreshes.push(deps.reloadPageBot(opened));
    }
    await Promise.all(refreshes);
  }

  async function refreshAfterResume() {
    let generation: number;
    do {
      generation = deps.computerChangeGeneration();
      await refreshOpenComputers();
    } while (generation !== deps.computerChangeGeneration());
  }

  async function refreshComputer(computer: string) {
    const active =
      deps.chat.activeComputer?.id === computer || deps.chat.activeBot?.computer === computer;
    const page =
      deps.chat.pageComputer?.id === computer || deps.chat.pageBot?.computer === computer;
    if (!active && !page && !deps.chat.computers.some((known) => known.id === computer)) {
      // The first pairing can land before the list does, and the Local Space's
      // onboarding waits on a Computer the list has not caught up with. Do not
      // drop the notice: read the list once the burst settles.
      if (deps.chat.computers.length === 0 || deps.localOnboardingOpen?.() === true) {
        queueComputerRefresh();
      }
      return;
    }
    await refreshOpenComputers();
  }

  function queueComputerRefresh(): void {
    if (computerRefreshTimer !== null) return;
    computerRefreshTimer = window.setTimeout(() => {
      computerRefreshTimer = null;
      void refreshComputers();
    }, 50);
  }

  function showsSshComputer(): boolean {
    const shown = [deps.chat.activeComputer, deps.chat.pageComputer];
    return shown.some((computer) => computer?.kind === "ssh");
  }
  function noteSshAction(action: string): void {
    sshActions.add(action);
  }

  function takeSshAction(action: string): boolean {
    return sshActions.delete(action);
  }

  return {
    refreshComputers,
    refreshBotComputer,
    refreshOpenComputers,
    refreshAfterResume,
    refreshComputer,
    showsSshComputer,
    noteSshAction,
    takeSshAction,
    dispose: () => {
      computersRefreshGeneration += 1;
      computerViewGeneration += 1;
      if (computerRefreshTimer !== null) {
        window.clearTimeout(computerRefreshTimer);
        computerRefreshTimer = null;
      }
    },
  };
}

export type ComputerInventory = ReturnType<typeof createComputerInventory>;
