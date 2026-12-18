import type { Accessor } from "solid-js";
import { createEffect, createSignal } from "solid-js";
import type { Bot, IndexEntryView, McpServer, PackageView } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  botUsesWholePackage,
  ownedBots,
  type PackageContents,
  packageComponents,
  packageServerIds,
} from "./selectors";
import { displayPackageName } from "./text";

export type InstallStep = "idle" | "installing" | "connect" | "enable" | "failed";

function hasEnableableContents(contents: PackageContents): boolean {
  const { servers: serverIds, skills } = packageComponents(contents);
  return serverIds.length > 0 || skills.length > 0;
}

export interface InstallFlowDeps {
  isAdmin: Accessor<boolean>;
  accountId: Accessor<string>;
  bots: Accessor<Bot[]>;
  servers: Accessor<McpServer[]>;
  members: Accessor<number>;
  // Whether this is a one-person Local Deployment; its installs never offer a
  // Space credential scope. Absent keeps the multi-member Admin behavior.
  soloLocal?: Accessor<boolean>;
  libraryBusy: Accessor<boolean>;
  error: Accessor<string | null>;
  previewEntry: (entry: IndexEntryView) => Promise<PackageView | null>;
  installEntry: (entry: IndexEntryView, preview: PackageView) => Promise<PackageView | null>;
  readDetail: (plugin: string) => Promise<PackageView | null>;
  connect: (server: string, token: string, scope: "space" | "user") => Promise<boolean>;
  signIn: (server: string, scope: "space" | "user") => Promise<void>;
  retry: (server: string) => Promise<boolean>;
  setBot: (bot: string, servers: string[], skills: string[], enabled: boolean) => Promise<boolean>;
  setBots: (
    bots: string[],
    servers: string[],
    skills: string[],
    enabled: boolean,
  ) => Promise<boolean>;
}

// The one post-install path: install, connect only what needs an account, then
// enable the package for the Bots its reader owns. It reads the library's own
// lists and never keeps a second copy of servers, Skills, or Bots.
export function createInstallFlow(deps: InstallFlowDeps) {
  const [step, setStep] = createSignal<InstallStep>("idle");
  const [entry, setEntry] = createSignal<IndexEntryView | null>(null);
  const [packageView, setPackageView] = createSignal<PackageView | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [failure, setFailure] = createSignal<string | null>(null);
  const [scope, setScopeState] = createSignal<"space" | "user">("user");
  const [automaticBot, setAutomaticBot] = createSignal<string | null>(null);
  const [entrySource, setEntrySource] = createSignal<string | null>(null);
  let generation = 0;
  let autoAttempted = false;

  const active = () => step() !== "idle";
  const name = () => packageView()?.name ?? entry()?.name ?? "";
  const displayName = () => displayPackageName(name(), packageView()?.source ?? entrySource());
  const error = () => failure() ?? deps.error();
  const canChooseScope = () => !(deps.soloLocal?.() ?? false) && deps.isAdmin();
  const connectionScope = (): "space" | "user" => (canChooseScope() ? scope() : "user");
  const servers = () => {
    const ids = new Set(packageServerIds(packageView() ?? { servers: [], skills: [] }));
    return deps.servers().filter((server) => ids.has(server.server));
  };
  const contents = () => packageView() ?? { servers: [], skills: [] };
  const components = () => packageComponents(contents());
  const hasEnableable = () => hasEnableableContents(contents());
  const bots = () => ownedBots(deps.bots(), deps.accountId());
  const automaticBotName = () => {
    const id = automaticBot();
    return id === null ? null : (bots().find((bot) => bot.id === id)?.name ?? null);
  };

  function current(token: number): boolean {
    return token === generation;
  }

  function fail(token: number): void {
    if (!current(token)) return;
    setFailure(t("error.generic"));
    setStep("failed");
    setBusy(false);
  }

  async function beginInstalled(view: PackageView, token: number): Promise<void> {
    if (!current(token) || view.plugin === null) {
      fail(token);
      return;
    }
    setPackageView(view);
    autoAttempted = false;
    setBusy(true);
    const detail = await deps.readDetail(view.plugin);
    if (!current(token)) return;
    setPackageView(detail ?? view);
    setBusy(false);
    setFailure(null);
    if (servers().some((server) => !server.connected)) setStep("connect");
    else setStep("enable");
  }

  async function startEntry(next: IndexEntryView, source?: string): Promise<void> {
    if (!deps.isAdmin() || busy() || active()) return;
    const token = ++generation;
    setEntry(next);
    setEntrySource(source ?? null);
    setPackageView(null);
    setAutomaticBot(null);
    autoAttempted = false;
    setFailure(null);
    setScopeState(canChooseScope() ? "space" : "user");
    setStep("installing");
    setBusy(true);
    const preview = await deps.previewEntry(next);
    if (!current(token)) return;
    if (preview === null) {
      fail(token);
      return;
    }
    const installed = await deps.installEntry(next, preview);
    if (!current(token)) return;
    if (installed === null) {
      fail(token);
      return;
    }
    await beginInstalled(installed, token);
  }

  // A repository install reaches the same connection and Bot steps after its
  // own pinned install, without pretending it came from a directory entry.
  async function startInstalled(view: PackageView): Promise<void> {
    if (!deps.isAdmin() || busy() || active()) return;
    const token = ++generation;
    setEntry(null);
    setEntrySource(null);
    setPackageView(view);
    setAutomaticBot(null);
    autoAttempted = false;
    setFailure(null);
    setScopeState(canChooseScope() ? "space" : "user");
    setStep("installing");
    setBusy(true);
    await beginInstalled(view, token);
  }

  async function enableOne(botId: string, contents: PackageView, token: number): Promise<void> {
    setBusy(true);
    const { servers: serverIds, skills } = packageComponents(contents);
    const enabled = await deps.setBot(botId, serverIds, skills, true);
    setBusy(false);
    if (enabled && current(token)) setAutomaticBot(botId);
  }

  // A finished browser sign-in or token connection changes mcp_list. The flow
  // advances from that authoritative answer rather than from the button press.
  createEffect(
    () => {
      if (step() !== "connect") return false;
      const page = packageView();
      if (page === null) return false;
      const listed = deps.servers();
      const ids = packageServerIds(page);
      return ids.every((id) => listed.find((server) => server.server === id)?.connected === true);
    },
    (connected) => {
      if (connected) setStep("enable");
    },
  );

  createEffect(
    () => {
      const owned = bots();
      return [
        step(),
        busy(),
        deps.libraryBusy(),
        owned.length === 1 ? (owned[0]?.id ?? null) : null,
        packageView(),
      ] as const;
    },
    ([currentStep, currentBusy, libraryBusy, soleBotId, page]) => {
      if (
        currentStep !== "enable" ||
        currentBusy ||
        libraryBusy ||
        autoAttempted ||
        page === null ||
        soleBotId === null
      ) {
        return;
      }
      if (!hasEnableableContents(page)) return;
      autoAttempted = true;
      void enableOne(soleBotId, page, generation);
    },
  );

  async function setBot(bot: string, enabled: boolean): Promise<boolean> {
    if (busy() || packageView() === null) return false;
    setBusy(true);
    const { servers: serverIds, skills } = components();
    const saved = await deps.setBot(bot, serverIds, skills, enabled);
    setBusy(false);
    if (saved && !enabled) setAutomaticBot(null);
    return saved;
  }

  async function enableAll(): Promise<void> {
    const page = packageView();
    if (busy() || page === null) return;
    setBusy(true);
    const { servers: serverIds, skills } = packageComponents(page);
    const targets = bots().filter((bot) => !botUsesWholePackage(bot, page));
    if (targets.length > 0) {
      await deps.setBots(
        targets.map((bot) => bot.id),
        serverIds,
        skills,
        true,
      );
    }
    setBusy(false);
  }

  async function undoAutomatic(): Promise<void> {
    const id = automaticBot();
    if (id === null || busy()) return;
    await setBot(id, false);
  }

  async function connect(server: string, token: string, scope: "space" | "user"): Promise<void> {
    if (busy()) return;
    setBusy(true);
    await deps.connect(server, token, scope);
    setBusy(false);
  }

  async function retry(server: string): Promise<void> {
    if (busy()) return;
    setBusy(true);
    await deps.retry(server);
    setBusy(false);
  }

  function signIn(server: string): void {
    if (busy()) return;
    void deps.signIn(server, connectionScope());
  }

  function setScope(next: "space" | "user"): void {
    if (canChooseScope()) setScopeState(next);
  }

  function finish(): void {
    generation += 1;
    setStep("idle");
    setEntry(null);
    setEntrySource(null);
    setPackageView(null);
    setAutomaticBot(null);
    setFailure(null);
    setBusy(false);
  }

  return {
    active,
    step,
    entry,
    packageView,
    name,
    displayName,
    busy,
    error,
    servers,
    components,
    hasEnableable,
    bots,
    automaticBot,
    automaticBotName,
    canChooseScope,
    connectionScope,
    actions: {
      startEntry,
      startInstalled,
      setBot,
      enableAll,
      undoAutomatic,
      connect,
      retry,
      signIn,
      setScope,
      finish,
    },
  };
}
