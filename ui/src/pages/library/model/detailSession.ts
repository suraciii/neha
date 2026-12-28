import type { Accessor } from "solid-js";
import { createEffect, createSignal } from "solid-js";
import type { Bot, McpServer, PluginView } from "@/shared/api";
import { packageHasEnableable, packageReady } from "./botAccess";
import { botUsesWholePackage, ownedBots, packageComponents } from "./selectors";

export interface DetailSessionDeps {
  accountId: Accessor<string>;
  bots: Accessor<Bot[]>;
  servers: Accessor<McpServer[]>;
  packageView: Accessor<PluginView | null>;
  libraryBusy: Accessor<boolean>;
  /** Optional Bot chosen before opening Plugins (for example from Bot settings). */
  targetBotId?: Accessor<string | null>;
  setBot: (
    bot: string,
    serverIds: string[],
    skillIds: string[],
    enabled: boolean,
  ) => Promise<boolean>;
  setBots: (
    bots: string[],
    serverIds: string[],
    skillIds: string[],
    enabled: boolean,
  ) => Promise<boolean>;
}

// One detail visit's Bot assignment state. A fresh install that becomes ready
// while the reader owns exactly one Bot enables that Bot once, and the Undo
// action can take it back. A later switch or reopening the details never
// turns the automatic choice back on: the automatic attempt is spent.
export function createDetailSession(deps: DetailSessionDeps) {
  const [pendingAuto, setPendingAuto] = createSignal<string | null>(null);
  const [automaticBot, setAutomaticBot] = createSignal<string | null>(null);
  let autoAttempted = false;
  let generation = 0;

  const owned = () => ownedBots(deps.bots(), deps.accountId());
  const automaticBotName = () => {
    const id = automaticBot();
    if (id === null) return null;
    return owned().find((bot) => bot.id === id)?.name ?? null;
  };

  function reset(): void {
    generation += 1;
    autoAttempted = false;
    setAutomaticBot(null);
    setPendingAuto(null);
  }

  // Called after an install succeeded: the next ready moment may auto-enable.
  function startInstalled(view: PluginView): void {
    reset();
    setPendingAuto(view.plugin);
  }

  // Opening an existing installed package never assigns it to a Bot by itself.
  function openDetail(): void {
    reset();
  }

  function finish(): void {
    reset();
  }

  function dispose(): void {
    generation += 1;
    autoAttempted = false;
  }

  async function attemptAutoEnable(botId: string, page: PluginView, token: number): Promise<void> {
    const { servers, skills } = packageComponents(page);
    const saved = await deps.setBot(botId, servers, skills, true);
    if (saved && token === generation) setAutomaticBot(botId);
  }

  createEffect(
    () => {
      const plugin = pendingAuto();
      const page = deps.packageView();
      const ownedNow = owned();
      const targetId = deps.targetBotId?.() ?? null;
      const servers = deps.servers();
      const busy = deps.libraryBusy();
      if (plugin === null || page === null || page.plugin !== plugin || busy) return null;
      const target =
        targetId !== null
          ? ownedNow.find((bot) => bot.id === targetId)
          : ownedNow.length === 1
            ? ownedNow[0]
            : undefined;
      if (target === undefined) return null;
      if (!packageHasEnableable(page) || !packageReady(servers, page)) return null;
      return { botId: target.id, page };
    },
    (pending) => {
      if (pending === null || autoAttempted) return;
      autoAttempted = true;
      const token = generation;
      const { botId, page } = pending;
      // The write starts outside the reactive read so its own signals do not
      // re-enter this effect.
      queueMicrotask(() => {
        if (token !== generation) return;
        void attemptAutoEnable(botId, page, token).catch(() => undefined);
      });
    },
  );

  async function undoAutomatic(): Promise<boolean> {
    const id = automaticBot();
    const page = deps.packageView();
    if (id === null || page === null || deps.libraryBusy()) return false;
    const { servers, skills } = packageComponents(page);
    const saved = await deps.setBot(id, servers, skills, false);
    if (saved) setAutomaticBot(null);
    return saved;
  }

  async function setBot(bot: string, enabled: boolean): Promise<boolean> {
    const page = deps.packageView();
    if (page === null || deps.libraryBusy()) return false;
    const { servers, skills } = packageComponents(page);
    const saved = await deps.setBot(bot, servers, skills, enabled);
    if (saved && !enabled && automaticBot() === bot) setAutomaticBot(null);
    return saved;
  }

  // Enable the package for every owned Bot that does not hold it yet, in one
  // batch; a Bot that already holds it is never written again.
  async function enableAll(): Promise<boolean> {
    const page = deps.packageView();
    if (page === null || deps.libraryBusy()) return false;
    if (!packageHasEnableable(page)) return true;
    const targets = owned().filter((bot) => !botUsesWholePackage(bot, page));
    if (targets.length === 0) return true;
    const { servers, skills } = packageComponents(page);
    return deps.setBots(
      targets.map((bot) => bot.id),
      servers,
      skills,
      true,
    );
  }

  return {
    automaticBot,
    automaticBotName,
    actions: { startInstalled, openDetail, finish, dispose, undoAutomatic, setBot, enableAll },
  };
}
