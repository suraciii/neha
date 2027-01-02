// The Plugins page's model: the directory, installed packages, custom MCP
// servers and Skills, the package and source previews, and the browser sign-ins
// their connection controls start. The shell owns the route; this model owns
// every read and write behind the page.
import type { Accessor } from "solid-js";
import { createEffect, createSignal, onCleanup, onSettled } from "solid-js";
import type {
  Bot,
  CommandArgs,
  CommandResultMap,
  DirectorySearchView,
  IndexEntryView,
  InstalledPlugin,
  McpServer,
  McpUrlPreviewRequest,
  McpUrlPreviewView,
  PluginBrowseView,
  PluginView,
  Skill,
  SkillUpdateInput,
  UrlPreviewRequest,
  UrlPreviewView,
} from "@/shared/api";
import { type Commands, ProtocolError } from "@/shared/api";
import { t } from "@/shared/i18n";
import { orderBots } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { createCapabilities } from "./capabilities";
import type { DirectoryMeta } from "./directory";
import {
  clearPendingPluginAddUrl,
  clearPendingPluginFocus,
  pendingPluginFocusSignal,
  setPendingPluginFocus,
} from "./focus";
import { browseBase } from "./selectors";
import { isNewerVersion } from "./version";

const SIGN_IN_POLL_MS = 1_000;
const SIGN_IN_WINDOW_MS = 5 * 60 * 1_000;
const SIGN_IN_START_TIMEOUT_MS = 60_000;
const BROWSE_TIMEOUT_MS = 90_000;
const INDEX_PACKAGE_TIMEOUT_MS = 120_000;

// What `mcp_oauth_info` answers: the client a sign-in would use and the
// redirect URI an Admin registers at its authorization server.
export type ServerOAuthInfo = CommandResultMap["mcp_oauth_info"];
// How a Space-configured OAuth client authenticates at the token endpoint.
export type OAuthAuthMethod = NonNullable<CommandArgs<"mcp_oauth_client_set">["auth_method"]>;

export interface InstallOptions {
  /**
   * Who displays an install refusal:
   * - `"browse"` (default): writes `browseError` for inline 1-click installs.
   * - `"dialog"`: returns the error to the dialog caller without touching
   *   `browseError` or `libraryError`, preventing duplicate banners.
   */
  surface?: "browse" | "dialog";
  /** Display name used when formatting a generic install failure fallback. */
  displayName?: string;
}

export interface InstallResult {
  plugin: PluginView | null;
  error: string | null;
}

function skillDocument(name: string, description: string, body: string): string {
  const instructions = body.trim();
  const suffix = instructions === "" ? "" : `\n${instructions}\n`;
  return `---\nname: ${JSON.stringify(name)}\ndescription: ${JSON.stringify(description)}\n---\n${suffix}`;
}

export type LibrarySection = "plugins";
export type PluginsTab = "discover" | "added";

export interface LibraryDeps {
  commands: Commands;
  section: Accessor<LibrarySection | null>;
  tab: Accessor<PluginsTab>;
  setTab: (tab: PluginsTab) => void;
  isAdmin: Accessor<boolean>;
  setBots: (bots: Bot[]) => void;
  events: Accessor<number>;
  openings: Accessor<number>;
}

export function createLibrary(deps: LibraryDeps) {
  const { commands, section, tab, setTab, isAdmin, setBots } = deps;
  const capabilities = createCapabilities(commands);
  const [capabilityRevision, setCapabilityRevision] = createSignal(0);
  const [servers, setServers] = createSignal<McpServer[]>([]);
  const [packages, setPackages] = createSignal<InstalledPlugin[]>([]);
  const [packagesLoaded, setPackagesLoaded] = createSignal(false);
  const [skills, setSkills] = createSignal<Skill[]>([]);
  const [packageDetail, setPackageDetail] = createSignal<PluginView | null>(null);
  const [browseView, setBrowseView] = createSignal<PluginBrowseView | null>(null);
  const [browsePreview, setBrowsePreview] = createSignal<{
    entry: IndexEntryView;
    view: PluginView;
  } | null>(null);
  const [sourcePreview, setSourcePreview] = createSignal<{
    source: string;
    view: PluginView;
  } | null>(null);
  const [urlPreview, setUrlPreview] = createSignal<{
    request: UrlPreviewRequest;
    view: UrlPreviewView;
    directory: DirectoryMeta | null;
  } | null>(null);
  const [personalUrlPreview, setPersonalUrlPreview] = createSignal<{
    request: McpUrlPreviewRequest;
    view: McpUrlPreviewView;
  } | null>(null);
  const [directorySearch, setDirectorySearch] = createSignal<DirectorySearchView | null>(null);
  const [directorySearchBusy, setDirectorySearchBusy] = createSignal(false);
  const [directorySearchError, setDirectorySearchError] = createSignal<string | null>(null);
  const [browseLoading, setBrowseLoading] = createSignal(false);
  const [browseError, setBrowseError] = createSignal<string | null>(null);
  const [libraryBusy, setLibraryBusy] = createSignal(false);
  const [libraryError, setLibraryError] = createSignal<string | null>(null);
  const [signInFallback, setSignInFallback] = createSignal<string | null>(null);
  const [signingInServer, setSigningInServer] = createSignal<string | null>(null);
  const [signingInUrl, setSigningInUrl] = createSignal<string | null>(null);
  const [activeSignIn, setActiveSignIn] = createSignal<string | null>(null);
  const [serverOAuthInfos, setServerOAuthInfos] = createSignal<Record<string, ServerOAuthInfo>>({});

  let packageDetailToken = 0;
  let packageDetailList: InstalledPlugin[] | null = null;
  let browsePreviewToken = 0;
  let sourcePreviewToken = 0;
  let urlPreviewToken = 0;
  let personalUrlPreviewToken = 0;
  let browseLoaded = false;
  let browseReadInFlight = false;
  let browseRefreshPending = false;
  let installSubmitInFlight = false;
  let libraryWork = 0;
  let libraryRefreshTimer: number | null = null;
  let libraryRefreshInFlight = false;
  let libraryRefreshAgain = false;
  let disposed = false;
  const loaded = { servers: false, packages: false, skills: false, bots: false };
  let librariesLoading = false;
  let initialRefreshPending = false;

  interface SignInWatch {
    timer: number;
    url: string;
    popup: Window | null;
    server: string | null;
  }
  const signInWatches = new Map<string, SignInWatch>();
  const signInAsking = new Set<string>();
  let signInAttempt = 0;
  const libraryRefreshWaiters: (() => void)[] = [];

  createEffect(
    () => ({ section: section(), opening: deps.openings() }),
    ({ section: next }) => {
      if (next === null) return;
      setLibraryError(null);
      void loadLibraries();
      void loadBrowse(false);
    },
  );

  createEffect(
    () => deps.events(),
    (count, previous) => {
      if (previous !== undefined && count !== previous) queueLibraryRefresh();
    },
  );

  createEffect(
    () => ({
      active: section(),
      busy: libraryBusy(),
      loaded: packagesLoaded(),
      browseBusy: browseLoading(),
      queue: pendingPluginFocusSignal(),
      installed: packages(),
      browse: browseView(),
      activeTab: tab(),
    }),
    (state) => {
      if (state.active !== "plugins" || state.busy) return;
      const plugin = state.queue[0];
      if (plugin === undefined) return;
      // The installed list tells an id or name apart from a built-in entry.
      if (!state.loaded) return;
      const installed = state.installed.find(
        (candidate) => candidate.plugin === plugin || candidate.name === plugin,
      );
      if (installed !== undefined) {
        const id = installed.plugin;
        setPendingPluginFocus((current) => current.filter((_, index) => index !== 0));
        // The open functions read the live library signals; run them outside
        // the effect callback so those reads stay untracked diagnostics-free.
        queueMicrotask(() => {
          if (disposed) return;
          void openPackageDetail(id);
        });
        return;
      }
      if (state.browseBusy) return;
      const entry = state.browse?.packages.find((candidate) => candidate.name === plugin);
      setPendingPluginFocus((current) => current.filter((_, index) => index !== 0));
      if (entry !== undefined) {
        const discover = state.activeTab !== "discover";
        queueMicrotask(() => {
          if (disposed) return;
          if (discover) setTab("discover");
          void openBrowsePreview(entry);
        });
        return;
      }
      // A failed or absent directory read must not hold the queue forever.
      // The card may name an installed id the list did not carry, or a target
      // the detail read refuses on its own; either way the detail read is the
      // final authority.
      queueMicrotask(() => {
        if (disposed) return;
        void openPackageDetail(plugin);
      });
    },
  );

  createEffect(
    () => section() !== "plugins",
    (away) => {
      if (!away) return;
      clearPendingPluginAddUrl();
      clearPendingPluginFocus();
      closePackageDetail();
      closeBrowsePreview();
      closeSourcePreview();
      closeUrlPreview();
      closePersonalUrlPreview();
      clearDirectorySearch();
    },
  );

  createEffect(
    () => tab() !== "discover",
    (away) => {
      if (!away) return;
      closeBrowsePreview();
      closeSourcePreview();
    },
  );

  onSettled(() => () => {
    clearPendingPluginAddUrl();
    clearPendingPluginFocus();
  });

  onCleanup(() => {
    disposed = true;
    signInAttempt += 1;
    browseRefreshPending = false;
    initialRefreshPending = false;
    libraryRefreshInFlight = false;
    libraryRefreshAgain = false;
    if (libraryRefreshTimer !== null) window.clearTimeout(libraryRefreshTimer);
    libraryRefreshTimer = null;
    for (const watch of signInWatches.values()) window.clearInterval(watch.timer);
    signInWatches.clear();
    signInAsking.clear();
    libraryRefreshWaiters.length = 0;
  });

  function beginLibraryWork() {
    libraryWork += 1;
    setLibraryBusy(true);
  }

  function endLibraryWork() {
    libraryWork = Math.max(0, libraryWork - 1);
    if (libraryWork === 0) setLibraryBusy(false);
  }

  async function loadLibraries(): Promise<void> {
    if (librariesLoading) return;
    if (loaded.servers && loaded.packages && loaded.skills && loaded.bots) return;
    librariesLoading = true;
    beginLibraryWork();
    setLibraryError(null);
    try {
      const reads: Promise<void>[] = [];
      if (!loaded.servers) {
        reads.push(
          commands.command("mcp_list").then((listed) => {
            setServers(listed);
            loaded.servers = true;
          }),
        );
      }
      if (!loaded.packages) {
        reads.push(
          commands.command("plugin_list").then((listed) => {
            setPackages(listed);
            loaded.packages = true;
            setPackagesLoaded(true);
          }),
        );
      }
      if (!loaded.skills) {
        reads.push(
          commands.command("skill_list", {}).then((listed) => {
            setSkills(listed);
            loaded.skills = true;
          }),
        );
      }
      if (!loaded.bots) {
        reads.push(
          commands.command("bot_list").then((listed) => {
            setBots(orderBots(listed.map((bot) => ({ ...bot }))));
            loaded.bots = true;
          }),
        );
      }
      await Promise.all(reads);
    } catch (reason) {
      setLibraryError(messageFor(reason));
    } finally {
      librariesLoading = false;
      endLibraryWork();
      if (initialRefreshPending) {
        initialRefreshPending = false;
        void refreshLibraries(true).finally(flushLibraryRefreshWaiters);
      } else {
        flushLibraryRefreshWaiters();
      }
    }
  }

  async function loadBrowse(refresh: boolean): Promise<void> {
    if (!refresh && browseLoaded) return;
    if (browseReadInFlight) {
      if (refresh) browseRefreshPending = true;
      return;
    }
    browseReadInFlight = true;
    setBrowseLoading(true);
    setBrowseError(null);
    beginLibraryWork();
    try {
      const view = await commands.command("plugin_browse", { refresh }, BROWSE_TIMEOUT_MS);
      setBrowseView(view);
      browseLoaded = true;
    } catch (reason) {
      setBrowseError(messageFor(reason));
    } finally {
      browseReadInFlight = false;
      setBrowseLoading(false);
      endLibraryWork();
      if (!disposed && browseRefreshPending) {
        browseRefreshPending = false;
        void loadBrowse(true);
      }
    }
  }

  async function refreshLibraries(force = false): Promise<void> {
    if (librariesLoading) {
      initialRefreshPending = true;
      return;
    }
    if (!force && !loaded.servers && !loaded.packages && !loaded.skills && !loaded.bots) return;
    beginLibraryWork();
    try {
      await Promise.all([
        loaded.servers || force
          ? commands.command("mcp_list").then((listed) => {
              setServers(listed);
              loaded.servers = true;
            })
          : Promise.resolve(),
        loaded.packages || force
          ? commands.command("plugin_list").then((listed) => {
              setPackages(listed);
              loaded.packages = true;
              setPackagesLoaded(true);
            })
          : Promise.resolve(),
        loaded.skills || force
          ? commands.command("skill_list", {}).then((listed) => {
              setSkills(listed);
              loaded.skills = true;
            })
          : Promise.resolve(),
        loaded.bots || force
          ? commands.command("bot_list").then((listed) => {
              setBots(orderBots(listed.map((bot) => ({ ...bot }))));
              loaded.bots = true;
            })
          : Promise.resolve(),
      ]);
      if (browseLoaded || browseReadInFlight || force) await loadBrowse(true);
      const openedPlugin = packageDetail()?.plugin;
      if (openedPlugin !== null && openedPlugin !== undefined && section() === "plugins") {
        const detail = await readPackage(openedPlugin);
        if (detail !== null && packageDetail()?.plugin === openedPlugin) setPackageDetail(detail);
      }
    } catch (reason) {
      setLibraryError(messageFor(reason));
    } finally {
      endLibraryWork();
    }
  }

  function flushLibraryRefreshWaiters(): void {
    const waiters = libraryRefreshWaiters.splice(0);
    for (const waiter of waiters) waiter();
  }

  function queueLibraryRefresh(after?: () => void): void {
    if (disposed) return;
    if (after) libraryRefreshWaiters.push(after);
    invalidateCapabilities();
    if (librariesLoading) {
      initialRefreshPending = true;
      return;
    }
    if (libraryRefreshInFlight) {
      libraryRefreshAgain = true;
      return;
    }
    if (libraryRefreshTimer !== null) window.clearTimeout(libraryRefreshTimer);
    libraryRefreshTimer = window.setTimeout(() => {
      libraryRefreshTimer = null;
      libraryRefreshInFlight = true;
      void refreshLibraries().finally(() => {
        libraryRefreshInFlight = false;
        if (libraryRefreshAgain) {
          libraryRefreshAgain = false;
          queueLibraryRefresh();
          return;
        }
        flushLibraryRefreshWaiters();
      });
    }, 50);
  }

  function invalidateCapabilities(): void {
    capabilities.invalidate();
    setCapabilityRevision((revision) => revision + 1);
  }

  async function libraryCommand(run: () => Promise<unknown>): Promise<boolean> {
    if (libraryBusy()) return false;
    beginLibraryWork();
    setLibraryError(null);
    let accepted = false;
    try {
      const result = await run();
      accepted = true;
      const warning = cleanupWarning(result);
      if (warning !== null) setLibraryError(warning);
    } catch (reason) {
      setLibraryError(messageFor(reason));
    } finally {
      endLibraryWork();
    }
    if (accepted) queueLibraryRefresh();
    return accepted;
  }

  function selectTab(next: PluginsTab): void {
    if (next === tab()) return;
    closePackageDetail();
    closeBrowsePreview();
    closeSourcePreview();
    closeUrlPreview();
    closePersonalUrlPreview();
    setTab(next);
  }

  async function addIntegration(input: {
    name: string;
    url: string;
    scope: "space" | "user";
    token: string;
  }): Promise<{ server: string; connected: boolean } | null> {
    if (libraryBusy()) return null;
    const args: CommandArgs<"mcp_add"> = {
      name: input.name,
      url: input.url,
      scope: input.scope,
    };
    if (input.token !== "") args.credential = input.token;
    beginLibraryWork();
    setLibraryError(null);
    let added: { server: string; connected: boolean } | null = null;
    try {
      const result = await commands.command("mcp_add", args);
      if ("server" in result) {
        added = { server: result.server, connected: result.connected };
      }
    } catch (reason) {
      setLibraryError(messageFor(reason));
    } finally {
      endLibraryWork();
    }
    if (added !== null) await refreshLibraries();
    return added;
  }

  function connectServer(server: string, token: string): Promise<boolean> {
    if (token === "") return Promise.resolve(false);
    return libraryCommand(() => commands.command("mcp_connect", { server, credential: token }));
  }

  function disconnectServer(server: string, clearLegacySpace = false): Promise<boolean> {
    return libraryCommand(() =>
      commands.command("mcp_disconnect", {
        server,
        ...(clearLegacySpace ? { clear_legacy_space: true } : {}),
      }),
    );
  }

  async function retryServer(_server: string): Promise<boolean> {
    if (libraryBusy()) return false;
    beginLibraryWork();
    setLibraryError(null);
    try {
      // Retry is a fresh read: the Space re-handshakes while projecting MCP
      // state. mcp_connect requires a credential and is not a retry command.
      setServers(await commands.command("mcp_list"));
      invalidateCapabilities();
      return true;
    } catch (reason) {
      setLibraryError(messageFor(reason));
      return false;
    } finally {
      endLibraryWork();
    }
  }

  function forgetServerOAuthInfo(server: string): void {
    setServerOAuthInfos((current) => {
      if (!(server in current)) return current;
      const next = { ...current };
      delete next[server];
      return next;
    });
  }

  // The client a server would sign in with is read only when an Admin opens
  // its settings (or silently probed for an unconnected auth_required server),
  // then cached until a write makes it stale.
  async function serverOAuthInfo(
    server: string,
    refresh = false,
    silent = false,
  ): Promise<ServerOAuthInfo | null> {
    const cached = serverOAuthInfos()[server];
    if (!refresh && cached !== undefined) return cached;
    if (!silent) setLibraryError(null);
    try {
      const info = await commands.command("mcp_oauth_info", { server });
      setServerOAuthInfos((current) => ({ ...current, [server]: info }));
      return info;
    } catch (reason) {
      forgetServerOAuthInfo(server);
      if (!silent) setLibraryError(messageFor(reason));
      return null;
    }
  }

  function setServerOAuthClient(
    server: string,
    scope: "user" | "space",
    clientId: string,
    clientSecret: string | null,
    scopes: string | null,
    authMethod?: OAuthAuthMethod,
    sendResource?: boolean,
  ): Promise<boolean> {
    const args: CommandArgs<"mcp_oauth_client_set"> = {
      server,
      scope,
      client_id: clientId,
      client_secret: clientSecret,
      scopes,
      ...(authMethod === undefined ? {} : { auth_method: authMethod }),
      ...(sendResource === undefined ? {} : { send_resource: sendResource }),
    };
    return libraryCommand(() => commands.command("mcp_oauth_client_set", args)).then((accepted) => {
      if (accepted) forgetServerOAuthInfo(server);
      return accepted;
    });
  }

  function clearServerOAuthClient(server: string, scope: "user" | "space"): Promise<boolean> {
    return libraryCommand(() => commands.command("mcp_oauth_client_clear", { server, scope })).then(
      (accepted) => {
        if (accepted) forgetServerOAuthInfo(server);
        return accepted;
      },
    );
  }

  function removeIntegration(server: string): Promise<boolean> {
    return libraryCommand(() => commands.command("mcp_remove", { server }));
  }

  function setBotIntegration(bot: string, server: string, enabled: boolean): Promise<boolean> {
    return libraryCommand(() =>
      commands.command(enabled ? "bot_mcp_enable" : "bot_mcp_disable", { bot, server }),
    );
  }

  function addSkill(input: {
    name: string;
    description: string;
    body: string;
    bot: string | null;
    scripts: { name: string; content: string }[];
  }): Promise<boolean> {
    const document = skillDocument(input.name, input.description, input.body);
    const args: CommandArgs<"skill_add"> =
      input.bot === null
        ? { library: "space", document, scripts: input.scripts }
        : { library: "bot", bot: input.bot, document, scripts: input.scripts };
    return libraryCommand(() => commands.command("skill_add", args));
  }

  function removeSkill(skill: string): Promise<boolean> {
    return libraryCommand(() => commands.command("skill_remove", { skill }));
  }

  async function updateSkill(input: SkillUpdateInput): Promise<boolean> {
    if (libraryBusy()) return false;
    beginLibraryWork();
    setLibraryError(null);
    let saved = false;
    try {
      const summary = await capabilities.updateSkill(input);
      if (summary !== null) {
        capabilities.invalidateSkill(summary.skill);
        await capabilities.loadSkillDetail(summary.skill, true);
        const detail = capabilities.skillDetails()[summary.skill]?.detail;
        setSkills((known) =>
          known.map((skill) =>
            skill.id === summary.skill
              ? {
                  ...skill,
                  name: summary.name,
                  description: summary.description,
                  body: detail?.body ?? input.body,
                  scripts:
                    detail?.scripts.map((script) => ({
                      name: script.name,
                      sha256: script.sha256,
                    })) ?? skill.scripts,
                }
              : skill,
          ),
        );
        saved = true;
      }
    } finally {
      endLibraryWork();
    }
    if (saved) queueLibraryRefresh();
    return saved;
  }

  function setBotSkill(bot: string, skill: string, enabled: boolean): Promise<boolean> {
    return libraryCommand(() =>
      commands.command(enabled ? "bot_skill_enable" : "bot_skill_disable", { bot, skill }),
    );
  }

  // One package-level Bot switch writes every component in a single busy cycle.
  // A refused component leaves the switch on the Space's last authoritative
  // answer; the caller refreshes that answer through the normal event path.
  async function setPackageForBot(
    bot: string,
    serverIds: string[],
    skillIds: string[],
    enabled: boolean,
  ): Promise<boolean> {
    return writePackageBots([bot], serverIds, skillIds, enabled);
  }

  async function writePackageBots(
    bots: string[],
    serverIds: string[],
    skillIds: string[],
    enabled: boolean,
  ): Promise<boolean> {
    if (libraryBusy()) return false;
    beginLibraryWork();
    setLibraryError(null);
    let accepted = true;
    try {
      for (const bot of bots) {
        for (const server of serverIds) {
          await commands.command(enabled ? "bot_mcp_enable" : "bot_mcp_disable", { bot, server });
        }
        for (const skill of skillIds) {
          await commands.command(enabled ? "bot_skill_enable" : "bot_skill_disable", {
            bot,
            skill,
          });
        }
      }
    } catch (reason) {
      accepted = false;
      setLibraryError(messageFor(reason));
    } finally {
      endLibraryWork();
    }
    if (accepted) {
      queueLibraryRefresh();
      return true;
    }
    // A refused or partial write leaves the Space in a state only the Space
    // can state: reread the lists so a succeeded component stays on and the
    // failed one can be retried from the authoritative answer.
    const failure = libraryError();
    await refreshLibraries();
    if (failure !== null) setLibraryError(failure);
    return false;
  }

  async function readPackage(plugin: string, silentError = false): Promise<PluginView | null> {
    try {
      return await commands.command("plugin_detail", { plugin });
    } catch (reason) {
      if (!silentError) setLibraryError(messageFor(reason));
      return null;
    }
  }

  function packagePageCurrent(token: number): boolean {
    return token === packageDetailToken && section() === "plugins";
  }

  async function openPackageDetail(plugin: string): Promise<void> {
    if (libraryBusy()) return;
    const token = ++packageDetailToken;
    const listed = packages();
    beginLibraryWork();
    setLibraryError(null);
    try {
      const detail = await commands.command("plugin_detail", { plugin });
      if (!packagePageCurrent(token)) return;
      packageDetailList = listed;
      setPackageDetail(detail);
    } catch (reason) {
      if (packagePageCurrent(token)) setLibraryError(messageFor(reason));
    } finally {
      endLibraryWork();
    }
  }

  function closePackageDetail(): void {
    packageDetailToken += 1;
    setPackageDetail(null);
    packageDetailList = null;
    setLibraryError(null);
  }

  // An install already answered with the package's own page. Show that page
  // without another read, keeping the same "a listed package opened it" guard
  // that closes the page when its record leaves the list.
  function showPackageDetail(view: PluginView): void {
    packageDetailToken += 1;
    packageDetailList = packages();
    setLibraryError(null);
    setPackageDetail(view);
  }

  createEffect(
    () => {
      const page = packageDetail();
      if (page === null) return null;
      const listed = packages();
      return {
        page,
        listed: listed.find((known) => known.plugin === page.plugin) ?? null,
        fresh: listed === packageDetailList,
      };
    },
    (followed) => {
      if (followed === null) return;
      if (followed.listed === null) {
        closePackageDetail();
        return;
      }
      if (followed.fresh) return;
      if (followed.listed.enabled !== followed.page.enabled) {
        setPackageDetail({ ...followed.page, enabled: followed.listed.enabled });
      }
    },
  );

  function browsePreviewCurrent(token: number): boolean {
    return token === browsePreviewToken && section() === "plugins" && tab() === "discover";
  }

  async function previewEntry(entry: IndexEntryView): Promise<PluginView | null> {
    const base = browseBase(entry, browseView());
    if (base === null) return null;
    beginLibraryWork();
    setBrowseError(null);
    try {
      return await commands.command(
        "plugin_preview_index",
        { index: base, name: entry.name },
        INDEX_PACKAGE_TIMEOUT_MS,
      );
    } catch (reason) {
      setBrowseError(messageFor(reason));
      return null;
    } finally {
      endLibraryWork();
    }
  }

  async function openBrowsePreview(entry: IndexEntryView): Promise<void> {
    const token = ++browsePreviewToken;
    const view = await previewEntry(entry);
    if (!browsePreviewCurrent(token) || view === null) return;
    setBrowsePreview({ entry, view });
  }

  function closeBrowsePreview(): void {
    browsePreviewToken += 1;
    setBrowsePreview(null);
    setBrowseError(null);
  }

  function installRefusal(reason: unknown, displayName?: string): string {
    if (
      reason instanceof ProtocolError &&
      reason.code === "invalid_argument" &&
      reason.message.includes("changed since it was previewed")
    ) {
      return t("plugin.install.changed");
    }
    const message = messageFor(reason);
    if (displayName && message === t("error.generic")) {
      return t("plugins.install.failed", { name: displayName });
    }
    return message;
  }

  function updateRefusal(reason: unknown): string {
    if (
      reason instanceof ProtocolError &&
      reason.code === "invalid_argument" &&
      reason.message.includes("installed package changed")
    ) {
      return t("plugins.update.stale");
    }
    if (
      reason instanceof ProtocolError &&
      reason.code === "invalid_argument" &&
      reason.message.includes("changed since it was previewed")
    ) {
      return t("plugins.update.changed");
    }
    return messageFor(reason);
  }

  function cleanupWarning(result: unknown): string | null {
    if (result === null || typeof result !== "object") return null;
    const cleanup = (result as { cleanup?: unknown }).cleanup;
    if (typeof cleanup !== "string" || !cleanup.startsWith("incomplete")) return null;
    return t("plugins.cleanup.incomplete", {
      detail: cleanup.replace(/^incomplete:\s*/, ""),
    });
  }

  // Executes the pinned index install inside a caller-owned `beginLibraryWork`
  // scope and `installSubmitInFlight` guard so preview + install never split
  // across a `libraryBusy()` window.
  async function runIndexInstall(
    entry: IndexEntryView,
    preview: PluginView,
    base: string,
    options: InstallOptions = {},
  ): Promise<InstallResult> {
    const surface = options.surface ?? "browse";
    const before = packages().find((known) => known.name === entry.name) ?? null;
    let failure: unknown = null;
    let installed: { plugin: string } | null = null;
    try {
      installed = await commands.command(
        "plugin_install_index",
        {
          index: base,
          name: entry.name,
          expected_digest: preview.digest,
          expected_source: preview.source,
        },
        INDEX_PACKAGE_TIMEOUT_MS,
      );
    } catch (reason) {
      failure = reason;
    }
    if (failure === null && installed !== null) {
      const warning = cleanupWarning(installed);
      if (warning !== null) setLibraryError(warning);
      invalidateCapabilities();
      await refreshLibraries();
      const detail = await readPackage(installed.plugin, true);
      if (detail === null) {
        const message = options.displayName
          ? t("plugins.install.failed", { name: options.displayName })
          : t("error.generic");
        if (surface !== "dialog") setBrowseError(message);
        return { plugin: null, error: message };
      }
      return { plugin: detail, error: null };
    }
    const uncertain = failure instanceof ProtocolError && failure.certain === false;
    if (!uncertain) {
      const message = installRefusal(failure, options.displayName);
      if (surface !== "dialog") setBrowseError(message);
      return { plugin: null, error: message };
    }
    await refreshLibraries();
    const known = packages().find(
      (candidate) =>
        candidate.name === entry.name &&
        candidate.digest === preview.digest &&
        candidate.source === preview.source,
    );
    if (
      known !== undefined &&
      (before === null || before.digest !== preview.digest || before.source !== preview.source)
    ) {
      invalidateCapabilities();
      const detail = await readPackage(known.plugin, true);
      if (detail !== null) return { plugin: detail, error: null };
    }
    const message = installRefusal(failure, options.displayName);
    if (surface !== "dialog") setBrowseError(message);
    return { plugin: null, error: message };
  }

  // Previews and installs one directory entry inside a single contiguous
  // `beginLibraryWork()` scope so a concurrent Space event refresh between
  // preview and install cannot cause the install step to bail out silently.
  async function installDirectoryEntry(
    entry: IndexEntryView,
    options: InstallOptions = {},
  ): Promise<InstallResult> {
    const surface = options.surface ?? "browse";
    if (!isAdmin() || libraryBusy() || installSubmitInFlight) {
      return { plugin: null, error: null };
    }
    if (!loaded.packages || entry.installed) {
      const message = t("plugins.install.unconfirmed");
      if (surface !== "dialog") setLibraryError(message);
      return { plugin: null, error: message };
    }
    const existing = packages().find((known) => known.name === entry.name);
    if (existing !== undefined) {
      installSubmitInFlight = true;
      beginLibraryWork();
      if (surface !== "dialog") setBrowseError(null);
      try {
        const detail = await readPackage(existing.plugin, true);
        if (detail === null) {
          const message = options.displayName
            ? t("plugins.install.failed", { name: options.displayName })
            : t("error.generic");
          if (surface !== "dialog") setBrowseError(message);
          return { plugin: null, error: message };
        }
        return { plugin: detail, error: null };
      } finally {
        installSubmitInFlight = false;
        endLibraryWork();
      }
    }
    const base = browseBase(entry, browseView());
    if (base === null) return { plugin: null, error: null };
    installSubmitInFlight = true;
    beginLibraryWork();
    if (surface !== "dialog") setBrowseError(null);
    try {
      let preview: PluginView;
      try {
        preview = await commands.command(
          "plugin_preview_index",
          { index: base, name: entry.name },
          INDEX_PACKAGE_TIMEOUT_MS,
        );
      } catch (reason) {
        const message = installRefusal(reason, options.displayName);
        if (surface !== "dialog") setBrowseError(message);
        return { plugin: null, error: message };
      }
      return await runIndexInstall(entry, preview, base, options);
    } finally {
      installSubmitInFlight = false;
      endLibraryWork();
    }
  }

  // Installs exactly the digest and source the preview stated. A lost answer is
  // reconciled against the package list: a different digest that was already
  // installed before the command is not proof that this install finished.
  async function installEntry(
    entry: IndexEntryView,
    preview: PluginView,
    options: InstallOptions = {},
  ): Promise<InstallResult> {
    const surface = options.surface ?? "browse";
    if (!isAdmin() || libraryBusy() || installSubmitInFlight) {
      return { plugin: null, error: null };
    }
    if (!loaded.packages || entry.installed) {
      const message = t("plugins.install.unconfirmed");
      if (surface !== "dialog") setLibraryError(message);
      return { plugin: null, error: message };
    }
    if (packages().some((known) => known.name === entry.name)) {
      return { plugin: null, error: null };
    }
    const base = browseBase(entry, browseView());
    if (base === null) return { plugin: null, error: null };
    installSubmitInFlight = true;
    beginLibraryWork();
    if (surface !== "dialog") setBrowseError(null);
    try {
      return await runIndexInstall(entry, preview, base, options);
    } finally {
      installSubmitInFlight = false;
      endLibraryWork();
    }
  }

  async function installBrowsePreview(options: InstallOptions = {}): Promise<InstallResult> {
    const preview = browsePreview();
    if (preview === null || !isAdmin()) return { plugin: null, error: null };
    if (packages().some((known) => known.name === preview.entry.name)) {
      return { plugin: null, error: null };
    }
    return installEntry(preview.entry, preview.view, options);
  }

  // Installing a same-name package updates it losslessly. The directory entry
  // supplies the index and name; a fresh preview pins the new digest and source.
  async function updateEntry(entry: IndexEntryView): Promise<PluginView | null> {
    if (!isAdmin() || libraryBusy() || !loaded.packages) return null;
    if (!entry.installed || !entry.update_available) return null;
    const installed = packages().find((known) => known.name === entry.name);
    if (installed === undefined) return null;
    const base = browseBase(entry, browseView());
    if (base === null || installSubmitInFlight) return null;
    const origin = {
      section: section(),
      tab: tab(),
      detailToken: packageDetailToken,
      browseToken: browsePreviewToken,
      sourceToken: sourcePreviewToken,
    };
    const stillCurrent = () =>
      origin.section === section() &&
      origin.tab === tab() &&
      origin.detailToken === packageDetailToken &&
      origin.browseToken === browsePreviewToken &&
      origin.sourceToken === sourcePreviewToken;
    const showError = (message: string) => {
      if (!stillCurrent()) return;
      setBrowseError(message);
      setLibraryError(message);
    };
    installSubmitInFlight = true;
    beginLibraryWork();
    setBrowseError(null);
    setLibraryError(null);
    try {
      const preview = await commands.command(
        "plugin_preview_index",
        { index: base, name: entry.name },
        INDEX_PACKAGE_TIMEOUT_MS,
      );
      // A built-in package ships in the binary and stamps the Neha release
      // version, so changed content updates it unless the installed copy is
      // from a newer release. An external index updates on a newer version.
      const allowed =
        base === "builtin://official"
          ? preview.digest !== installed.digest &&
            !isNewerVersion(installed.version, preview.version)
          : isNewerVersion(preview.version, installed.version);
      if (!allowed) {
        showError(t("plugins.update.notNewer"));
        return null;
      }
      const result = await commands.command(
        "plugin_install_index",
        {
          index: base,
          name: entry.name,
          expected_digest: preview.digest,
          expected_source: preview.source,
          expected_installed_digest: installed.digest,
        },
        INDEX_PACKAGE_TIMEOUT_MS,
      );
      const warning = cleanupWarning(result);
      if (warning !== null) setLibraryError(warning);
      invalidateCapabilities();
      await refreshLibraries();
      const detail = await readPackage(result.plugin);
      if (detail !== null && packageDetail()?.plugin === result.plugin) setPackageDetail(detail);
      return detail;
    } catch (reason) {
      showError(updateRefusal(reason));
      return null;
    } finally {
      installSubmitInFlight = false;
      endLibraryWork();
    }
  }

  function sourcePreviewCurrent(token: number): boolean {
    return token === sourcePreviewToken && section() === "plugins";
  }

  async function openSourcePreview(source: string): Promise<boolean> {
    if (!isAdmin() || libraryBusy() || source.trim() === "") return false;
    const token = ++sourcePreviewToken;
    beginLibraryWork();
    setBrowseError(null);
    try {
      const view = await commands.command(
        "plugin_preview",
        { source: source.trim() },
        INDEX_PACKAGE_TIMEOUT_MS,
      );
      if (!sourcePreviewCurrent(token)) return false;
      setSourcePreview({ source: source.trim(), view });
      return true;
    } catch (reason) {
      if (sourcePreviewCurrent(token)) setBrowseError(messageFor(reason));
      return false;
    } finally {
      endLibraryWork();
    }
  }

  function closeSourcePreview(): void {
    sourcePreviewToken += 1;
    setSourcePreview(null);
    setBrowseError(null);
  }

  async function installSourcePreview(options: InstallOptions = {}): Promise<InstallResult> {
    const surface = options.surface ?? "browse";
    const preview = sourcePreview();
    if (preview === null || !isAdmin() || libraryBusy() || installSubmitInFlight) {
      return { plugin: null, error: null };
    }
    if (!loaded.packages) {
      const message = t("plugins.install.unconfirmed");
      if (surface !== "dialog") setLibraryError(message);
      return { plugin: null, error: message };
    }
    if (packages().some((known) => known.name === preview.view.name)) {
      return { plugin: null, error: null };
    }
    installSubmitInFlight = true;
    beginLibraryWork();
    if (surface !== "dialog") setBrowseError(null);
    try {
      let failure: unknown = null;
      let installed: { plugin: string } | null = null;
      try {
        installed = await commands.command(
          "plugin_install_pinned",
          { source: preview.source, digest: preview.view.digest },
          INDEX_PACKAGE_TIMEOUT_MS,
        );
      } catch (reason) {
        failure = reason;
      }
      if (failure === null && installed !== null) {
        const warning = cleanupWarning(installed);
        if (warning !== null) setLibraryError(warning);
        invalidateCapabilities();
        await refreshLibraries();
        const detail = await readPackage(installed.plugin, true);
        if (detail === null) {
          const message = options.displayName
            ? t("plugins.install.failed", { name: options.displayName })
            : t("error.generic");
          if (surface !== "dialog") setBrowseError(message);
          return { plugin: null, error: message };
        }
        return { plugin: detail, error: null };
      }
      const message = installRefusal(failure, options.displayName);
      if (surface !== "dialog") setBrowseError(message);
      return { plugin: null, error: message };
    } finally {
      installSubmitInFlight = false;
      endLibraryWork();
    }
  }

  function urlPreviewCurrent(token: number): boolean {
    return token === urlPreviewToken && section() === "plugins";
  }

  // Reads one MCP URL's preview: the Space probes the server and synthesizes
  // the exact package the install would record. Nothing is installed here.
  async function openUrlPreview(
    request: UrlPreviewRequest,
    directory: DirectoryMeta | null = null,
  ): Promise<boolean> {
    if (!isAdmin() || libraryBusy() || request.url.trim() === "") return false;
    if (!request.from_public_directory && browseView()?.allow_custom_mcp_urls === false) {
      setBrowseError(t("plugins.manual.url.disabled"));
      return false;
    }
    const token = ++urlPreviewToken;
    beginLibraryWork();
    setBrowseError(null);
    try {
      const view = await commands.command("plugin_preview_url", request, INDEX_PACKAGE_TIMEOUT_MS);
      if (!urlPreviewCurrent(token)) return false;
      setUrlPreview({ request, view, directory });
      return true;
    } catch (reason) {
      if (urlPreviewCurrent(token)) setBrowseError(messageFor(reason));
      return false;
    } finally {
      endLibraryWork();
    }
  }

  function closeUrlPreview(): void {
    urlPreviewToken += 1;
    setUrlPreview(null);
    setBrowseError(null);
  }

  function personalUrlPreviewCurrent(token: number): boolean {
    return token === personalUrlPreviewToken && section() === "plugins";
  }

  // Probes one remote MCP URL for a personal connection without recording
  // anything. Available to any signed-in member subject to Deployment URL policy.
  async function openPersonalUrlPreview(
    request: McpUrlPreviewRequest,
    fallback?: {
      description?: string | null;
      homepage?: string | null;
      version?: string | null;
    },
    errorTarget: "library" | "directory" = "library",
  ): Promise<boolean> {
    if (libraryBusy() || request.url.trim() === "") return false;
    if (!request.from_public_directory && browseView()?.allow_custom_mcp_urls === false) {
      setLibraryError(t("plugins.manual.url.disabled"));
      return false;
    }
    const token = ++personalUrlPreviewToken;
    beginLibraryWork();
    if (errorTarget === "directory") {
      setDirectorySearchError(null);
    } else {
      setLibraryError(null);
    }
    try {
      const probed = await commands.command("mcp_preview_url", request, INDEX_PACKAGE_TIMEOUT_MS);
      if (!personalUrlPreviewCurrent(token)) return false;
      const view: McpUrlPreviewView = {
        ...probed,
        description: probed.description ?? fallback?.description ?? null,
        homepage: probed.homepage ?? fallback?.homepage ?? null,
        version: probed.version ?? fallback?.version ?? null,
      };
      setPersonalUrlPreview({ request, view });
      return true;
    } catch (reason) {
      if (personalUrlPreviewCurrent(token)) {
        if (errorTarget === "directory") {
          setDirectorySearchError(messageFor(reason));
        } else {
          setLibraryError(messageFor(reason));
        }
      }
      return false;
    } finally {
      endLibraryWork();
    }
  }

  function closePersonalUrlPreview(): void {
    personalUrlPreviewToken += 1;
    setPersonalUrlPreview(null);
    setLibraryError(null);
  }

  // Installs exactly the confirmation page's synthesized inputs and digest. A
  // URL whose metadata changed between preview and install answers another
  // digest and is refused by the Space.
  async function installUrlPreview(options: InstallOptions = {}): Promise<InstallResult> {
    const surface = options.surface ?? "browse";
    const preview = urlPreview();
    if (preview === null || !isAdmin() || libraryBusy() || installSubmitInFlight) {
      return { plugin: null, error: null };
    }
    if (!loaded.packages) {
      const message = t("plugins.install.unconfirmed");
      if (surface !== "dialog") setLibraryError(message);
      return { plugin: null, error: message };
    }
    if (packages().some((known) => known.name === preview.view.package.name)) {
      return { plugin: null, error: null };
    }
    installSubmitInFlight = true;
    beginLibraryWork();
    if (surface !== "dialog") setBrowseError(null);
    try {
      let failure: unknown = null;
      let installed: { plugin: string } | null = null;
      try {
        installed = await commands.command(
          "plugin_install_url",
          {
            plugin: preview.view.plugin,
            expected_digest: preview.view.package.digest,
          },
          INDEX_PACKAGE_TIMEOUT_MS,
        );
      } catch (reason) {
        failure = reason;
      }
      if (failure === null && installed !== null) {
        const warning = cleanupWarning(installed);
        if (warning !== null) setLibraryError(warning);
        invalidateCapabilities();
        await refreshLibraries();
        const detail = await readPackage(installed.plugin, true);
        if (detail === null) {
          const message = options.displayName
            ? t("plugins.install.failed", { name: options.displayName })
            : t("error.generic");
          if (surface !== "dialog") setBrowseError(message);
          return { plugin: null, error: message };
        }
        return { plugin: detail, error: null };
      }
      const message = installRefusal(failure, options.displayName);
      if (surface !== "dialog") setBrowseError(message);
      return { plugin: null, error: message };
    } finally {
      installSubmitInFlight = false;
      endLibraryWork();
    }
  }

  // Searches the Deployment's public directory only when a reader asks. The
  // query length rule is the Space's own minimum, checked before the call.
  async function searchDirectory(query: string): Promise<void> {
    if (directorySearchBusy()) return;
    const trimmed = query.trim();
    if ([...trimmed].length < 3) {
      setDirectorySearchError(t("plugins.directory.min"));
      return;
    }
    setDirectorySearchBusy(true);
    setDirectorySearchError(null);
    setDirectorySearch(null);
    try {
      const answer = await commands.command(
        "public_directory_search",
        { query: trimmed },
        INDEX_PACKAGE_TIMEOUT_MS,
      );
      setDirectorySearch(answer);
    } catch (reason) {
      setDirectorySearchError(messageFor(reason));
    } finally {
      setDirectorySearchBusy(false);
    }
  }

  function clearDirectorySearch(): void {
    setDirectorySearch(null);
    setDirectorySearchError(null);
  }

  async function setPackageEnabled(plugin: string, enabled: boolean): Promise<boolean> {
    const saved = await libraryCommand(() =>
      commands.command(enabled ? "plugin_enable" : "plugin_disable", { plugin }),
    );
    if (saved && packageDetail()?.plugin === plugin) {
      const detail = await readPackage(plugin);
      if (detail !== null) setPackageDetail(detail);
    }
    return saved;
  }

  async function removePackage(plugin: string): Promise<boolean> {
    const removed = await libraryCommand(() => commands.command("plugin_remove", { plugin }));
    if (removed && packageDetail()?.plugin === plugin) {
      const warning = libraryError();
      closePackageDetail();
      if (warning !== null) setLibraryError(warning);
    }
    return removed;
  }

  function openSignInWindow(): Window | null {
    try {
      const opened = window.open("about:blank", "_blank");
      if (opened) {
        try {
          opened.opener = null;
        } catch {
          // A window that already navigated keeps its opener; nothing here can.
        }
      }
      return opened ?? null;
    } catch {
      return null;
    }
  }

  function closeSignInWindow(popup: Window | null): void {
    try {
      if (popup && !popup.closed) popup.close();
    } catch {
      // A window the browser already closed needs no second close.
    }
  }

  function deliverSignInUrl(url: string, popup: Window | null): void {
    if (popup && !popup.closed) {
      try {
        popup.location.href = url;
        return;
      } catch {
        // A window this page cannot steer is one the view has to offer.
      }
    }
    setSignInFallback(url);
  }

  function startSignIn(
    input: {
      name: string;
      url: string;
      scope: "space" | "user";
    },
    onCompleted?: (result: { server: string; connected: boolean }) => void,
  ): Promise<void> {
    if (libraryBusy()) return Promise.resolve();
    stopActiveSignIn();
    const popup = openSignInWindow();
    setSignInFallback(null);
    setSigningInServer(null);
    setSigningInUrl(null);
    setActiveSignIn(null);
    const existing = servers().find(
      (server) => server.name === input.name && server.url === input.url,
    );
    const args = existing
      ? { server: existing.server }
      : { name: input.name, url: input.url, scope: input.scope };
    return runSignIn(args, popup, onCompleted);
  }

  function startServerSignIn(server: string): Promise<void> {
    if (libraryBusy()) return Promise.resolve();
    stopActiveSignIn();
    const popup = openSignInWindow();
    setSignInFallback(null);
    setSigningInServer(server);
    setSigningInUrl(null);
    setActiveSignIn(null);
    return runSignIn({ server }, popup, undefined, server);
  }

  async function runSignIn(
    args: { server: string } | { name: string; url: string; scope: "space" | "user" },
    popup: Window | null,
    onCompleted?: (result: { server: string; connected: boolean }) => void,
    server: string | null = null,
  ): Promise<void> {
    const attempt = ++signInAttempt;
    beginLibraryWork();
    setLibraryError(null);
    try {
      const started = await commands.command(
        "mcp_sign_in_start",
        args,
        SIGN_IN_START_TIMEOUT_MS,
        undefined,
        // The sign-in lives in the answering process's memory, so it is not
        // safe to repeat against another node after a handoff.
        { idempotent: false },
      );
      if (disposed || attempt !== signInAttempt) {
        closeSignInWindow(popup);
        return;
      }
      setActiveSignIn(started.sign_in);
      if (server !== null && signingInServer() === server) setSigningInUrl(started.url);
      deliverSignInUrl(started.url, popup);
      watchSignIn(started.sign_in, started.url, popup, onCompleted, server, attempt);
    } catch (reason) {
      closeSignInWindow(popup);
      if (disposed || attempt !== signInAttempt) return;
      setLibraryError(messageFor(reason));
      if (server !== null && signingInServer() === server) {
        setSigningInServer(null);
        setSigningInUrl(null);
        setActiveSignIn(null);
      }
    } finally {
      endLibraryWork();
    }
  }

  function watchSignIn(
    signIn: string,
    url: string,
    popup: Window | null,
    onCompleted?: (result: { server: string; connected: boolean }) => void,
    server: string | null = null,
    attempt = signInAttempt,
  ): void {
    stopSignIn(signIn);
    const deadline = Date.now() + SIGN_IN_WINDOW_MS;
    const timer = window.setInterval(() => {
      if (disposed || attempt !== signInAttempt) return;
      if (activeSignIn() === signIn && popup?.closed && signInFallback() !== url) {
        setSignInFallback(url);
      }
      if (signInAsking.has(signIn)) return;
      signInAsking.add(signIn);
      void (async () => {
        try {
          const status = await commands.command("mcp_sign_in_status", { sign_in: signIn }, 10_000);
          if (disposed || !signInWatches.has(signIn) || attempt !== signInAttempt) return;
          const active = activeSignIn() === signIn;
          if (status.state === "pending") {
            if (Date.now() >= deadline) {
              settleSignIn(signIn, url, server);
              if (active) setLibraryError(t("error.generic"));
            }
            return;
          }
          if (status.state === "failed") {
            settleSignIn(signIn, url, server);
            if (active) {
              setLibraryError(status.reason ?? t("error.generic"));
              queueLibraryRefresh();
            }
            return;
          }
          if (onCompleted) {
            settleSignIn(signIn, url, server);
            await refreshLibraries();
            if (disposed || attempt !== signInAttempt) return;
            if (status.server) {
              onCompleted({ server: status.server, connected: status.connected });
            }
            return;
          }
          if (server !== null) {
            // Keep the waiting row until the refresh reflects the new
            // connection, so the action does not flash back to Sign in.
            pauseSignIn(signIn);
            queueLibraryRefresh(() => {
              if (disposed || attempt !== signInAttempt) return;
              settleSignIn(signIn, url, server);
            });
            return;
          }
          settleSignIn(signIn, url, server);
          if (active) queueLibraryRefresh();
        } catch (reason) {
          if (disposed || !signInWatches.has(signIn) || attempt !== signInAttempt) return;
          const active = activeSignIn() === signIn;
          settleSignIn(signIn, url, server);
          if (active) setLibraryError(messageFor(reason));
        } finally {
          signInAsking.delete(signIn);
        }
      })();
    }, SIGN_IN_POLL_MS);
    signInWatches.set(signIn, { timer, url, popup, server });
  }

  function settleSignIn(signIn: string, url: string, server: string | null): void {
    stopSignIn(signIn);
    if (activeSignIn() !== signIn) return;
    setActiveSignIn(null);
    if (signInFallback() === url) setSignInFallback(null);
    if (server !== null && signingInServer() === server) {
      setSigningInServer(null);
      setSigningInUrl(null);
    }
  }

  function cancelServerSignIn(server: string): void {
    let cancelled = false;
    for (const [signIn, watch] of signInWatches) {
      if (watch.server !== server) continue;
      cancelled = true;
      stopSignIn(signIn);
      closeSignInWindow(watch.popup);
      if (activeSignIn() === signIn) setActiveSignIn(null);
    }
    if (signingInServer() === server) {
      cancelled = true;
      setSigningInServer(null);
      setSigningInUrl(null);
      setSignInFallback(null);
    }
    if (cancelled) signInAttempt += 1;
  }

  function stopActiveSignIn(): void {
    for (const [signIn, watch] of signInWatches) {
      stopSignIn(signIn);
      closeSignInWindow(watch.popup);
    }
    if (activeSignIn() !== null) setActiveSignIn(null);
  }

  function pauseSignIn(signIn: string): void {
    const watch = signInWatches.get(signIn);
    if (watch) window.clearInterval(watch.timer);
  }

  function stopSignIn(signIn: string): void {
    const watch = signInWatches.get(signIn);
    if (!watch) return;
    window.clearInterval(watch.timer);
    signInWatches.delete(signIn);
  }

  return {
    servers,
    packages,
    packagesLoaded,
    skills,
    packageDetail,
    browseView,
    browseLoading,
    browseError,
    browsePreview,
    sourcePreview,
    urlPreview,
    personalUrlPreview,
    directorySearch,
    directorySearchBusy,
    directorySearchError,
    libraryBusy,
    libraryError,
    signInFallback,
    signingInServer,
    signingInUrl,
    serverTools: capabilities.serverTools,
    skillDetails: capabilities.skillDetails,
    skillUpdates: capabilities.skillUpdates,
    capabilityRevision,
    actions: {
      addIntegration,
      connectServer,
      disconnectServer,
      retryServer,
      serverOAuthInfo,
      setServerOAuthClient,
      clearServerOAuthClient,
      removeIntegration,
      setBotIntegration,
      setPackageForBot,
      setPackageForBots: writePackageBots,
      setPackageEnabled,
      removePackage,
      openPackageDetail,
      closePackageDetail,
      showPackageDetail,
      readPackage,
      selectTab,
      openBrowsePreview,
      closeBrowsePreview,
      previewEntry,
      installDirectoryEntry,
      installEntry,
      updateEntry,
      installBrowsePreview,
      loadBrowse,
      openSourcePreview,
      closeSourcePreview,
      installSourcePreview,
      openUrlPreview,
      closeUrlPreview,
      installUrlPreview,
      openPersonalUrlPreview,
      closePersonalUrlPreview,
      searchDirectory,
      clearDirectorySearch,
      addSkill,
      removeSkill,
      updateSkill,
      loadServerTools: capabilities.loadServerTools,
      loadSkillDetail: capabilities.loadSkillDetail,
      loadSkillScript: capabilities.loadSkillScript,
      setBotSkill,
      startSignIn,
      startServerSignIn,
      cancelServerSignIn,
      clearError: () => setLibraryError(null),
      clearBrowseError: () => setBrowseError(null),
      reloadLibraries: () => refreshLibraries(true),
    },
  };
}
