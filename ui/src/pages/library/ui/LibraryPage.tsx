import type { JSX } from "@solidjs/web";
import type { Accessor } from "solid-js";
import { createEffect, createSignal, onCleanup, Show, untrack } from "solid-js";
import type {
  Account,
  Bot,
  Commands,
  Computer,
  DirectoryEntryView,
  IndexEntryView,
  PluginView,
  UrlPreviewRequest,
  UrlPreviewView,
  VaultEntry,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computers";
import { openShortcutLayer } from "@/shared/lib/interaction";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import Banner from "@/shared/ui/Banner";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { hasAddedResults } from "../model/addedFilter";
import { type BrowseFilter, browseFilterStart, isBuiltinBrowseEntry } from "../model/browseFilter";
import { createDetailSession } from "../model/detailSession";
import type { DirectoryMeta } from "../model/directory";
import { clearPendingPluginAddUrl, pendingPluginAddUrl } from "../model/focus";
import { createLibrary, type LibrarySection, type PluginsTab } from "../model/library";
import { ownedBots, packageServerIds, updateEntry } from "../model/selectors";
import { categoryLabel, displayPackageName, packageName } from "../model/text";
import AddedView from "./AddedView";
import LibraryFrame from "./LibraryFrame";
import ManualAdd, { type ManualKind } from "./ManualAdd";
import PackageDetailView from "./PackageDetailView";
import PluginBotAccessView from "./PluginBotAccessView";
import PluginBrowseView from "./PluginBrowseView";
import PluginCatalogBar, { type CatalogFilterOption } from "./PluginCatalogBar";
import "./LibraryPage.css";

export interface LibraryPageProps {
  commands: Commands;
  section: Accessor<LibrarySection | null>;
  tab: Accessor<PluginsTab>;
  setTab: (tab: PluginsTab) => void;
  mobile: boolean;
  account: Accessor<Account>;
  isAdmin: Accessor<boolean>;
  bots: Accessor<Bot[]>;
  setBots: (bots: Bot[]) => void;
  // The Space's member count is explicit; Bot count says nothing about it.
  members: number;
  // A one-person Local Deployment hides the Space/User scope choice on every
  // plugin and MCP surface. Absent keeps the collaboration behavior.
  soloLocal?: boolean;
  events: Accessor<number>;
  openings: Accessor<number>;
  /** Declares the open page's head to the Settings dialog that embeds it. */
  onHead?: (head: LibraryHead | null) => void;
  /** The signed-in User's Vault entries, read only by a package's setup. */
  vaultEntries?: VaultEntry[];
  /** The Vault listing is still loading or has not been read yet. */
  vaultLoading?: boolean;
  /** Read the Vault again for a package that declares setup. */
  onRefreshVault?: () => void;
  /** Open the Vault settings pane. */
  onOpenVaultSettings?: () => void;
  /** Start a package's setup in a Chat with the Primary Bot. */
  onStartBotPrompt?: (prompt: string) => void;
  /** Open one Bot's Chat with a starter draft to try a newly connected tool. */
  onTryWithBot?: (bot: Bot, prompt: string) => void;
  /** Optional Bot chosen before opening Plugins (for example from Bot settings). */
  targetBotId?: Accessor<string | null>;
  /** Originating 1:1 Chat Bot when Plugins was opened from an in-chat action. */
  returnToChatBotId?: Accessor<string | null>;
  /** Close Plugins back to the originating Bot's Chat without injecting a prompt. */
  onReturnToChat?: (bot: Bot) => void;
  /** Owned Computers, used to route pasted local commands to Computer MCP. */
  computers?: Accessor<Computer[]>;
  /** Whether Hosted Computers in this Space run in worker containers with a daemon. */
  computeSupported?: Accessor<boolean>;
  /** Opens a Personal Computer's MCP editor with an optional pasted snippet. */
  onOpenComputerMcp?: (computerId: string, snippet?: string) => void;
  /** Opens the Settings pairing flow when no eligible Computer is available. */
  onOpenComputerPairing?: () => void;
}

/** What Settings' fixed header shows while the Plugins section owns the pane. */
export interface LibraryHead {
  title?: string;
  action?: JSX.Element;
  backLabel?: string;
  onBack?: () => void;
  backDisabled?: boolean;
  subpageDepth?: 1 | 2;
}

type InstallTarget =
  | { kind: "directory"; entry: IndexEntryView; name: string }
  | { kind: "browsePreview"; name: string }
  | { kind: "sourcePreview"; name: string }
  | { kind: "urlPreview"; name: string };

type DetailOrigin = "discover" | "added" | "manual";
type PreviewOrigin = "catalog" | "manual";

interface RemoveTarget {
  plugin: string;
  name: string;
  hasServers: boolean;
}

const MCP_PREVIEW_NAME_MAX = 32;
// Space Plugins reserve room for the server name's `-mcp` suffix.
const ADMIN_PLUGIN_PREVIEW_NAME_MAX = MCP_PREVIEW_NAME_MAX - "-mcp".length;

// A Card carries a display name. Let discovery name the server when no
// usable ASCII slug remains.
function mcpPreviewName(
  name: string | undefined,
  maxBytes = MCP_PREVIEW_NAME_MAX,
): string | undefined {
  if (name === undefined) return undefined;
  const slug = name
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  const capped = slug.slice(0, maxBytes).replace(/-+$/g, "");
  return capped === "" ? undefined : capped;
}

export default function LibraryPage(props: LibraryPageProps) {
  const { commands, section, account, isAdmin, bots, setBots, events, openings } = props;
  const library = createLibrary({
    commands,
    section,
    tab: props.tab,
    setTab: props.setTab,
    isAdmin,
    setBots,
    events,
    openings,
  });
  const { actions } = library;
  // A package that declares setup reads the Vault when its installed page
  // opens, so the page can state whether its credential is ready. The key
  // keeps rerenders of the same page from reading again.
  createEffect(
    () => {
      const page = library.packageDetail();
      if (page === null || page.enabled === null) return null;
      const declared = page.setup;
      if (declared === undefined || page.servers.length > 0) return null;
      return `${page.plugin ?? page.name}:${declared.credential}`;
    },
    (key, previous) => {
      if (key === null || key === previous) return;
      props.onRefreshVault?.();
    },
  );
  const session = createDetailSession({
    accountId: () => account().id,
    bots,
    servers: library.servers,
    packageView: library.packageDetail,
    libraryBusy: library.libraryBusy,
    targetBotId: props.targetBotId,
    setBot: (...args) => actions.setPackageForBot(...args),
    setBots: (...args) => actions.setPackageForBots(...args),
  });
  const [manualOpen, setManualOpen] = createSignal(false);
  const [focusServer, setFocusServer] = createSignal<string | null>(null);
  const [manualKind, setManualKind] = createSignal<ManualKind>("mcp");
  const [manualSource, setManualSource] = createSignal("");
  const [browseFilter, setBrowseFilter] = createSignal<BrowseFilter>(browseFilterStart);
  const [addedQuery, setAddedQuery] = createSignal("");
  const [addedBot, setAddedBot] = createSignal("all");
  const [detailOrigin, setDetailOrigin] = createSignal<DetailOrigin | null>(null);
  const [previewOrigin, setPreviewOrigin] = createSignal<PreviewOrigin>("catalog");
  const [botsOpen, setBotsOpen] = createSignal(false);
  const [installConfirm, setInstallConfirm] = createSignal<InstallTarget | null>(null);
  const [installing, setInstalling] = createSignal(false);
  const [installingEntry, setInstallingEntry] = createSignal<string | null>(null);
  const [installError, setInstallError] = createSignal<string | null>(null);
  const [retryBrowseInstall, setRetryBrowseInstall] = createSignal<(() => void) | null>(null);
  const [removeConfirm, setRemoveConfirm] = createSignal<RemoveTarget | null>(null);
  const [removing, setRemoving] = createSignal(false);
  const [removeError, setRemoveError] = createSignal<string | null>(null);
  // The package read that the list-level error belongs to. Try again repeats
  // that read instead of only rereading the lists around it.
  const [retryRead, setRetryRead] = createSignal<(() => Promise<void>) | null>(null);
  const [scope, setScope] = createSignal<"space" | "user">("user");
  const allowCustomMcpUrls = () => library.browseView()?.allow_custom_mcp_urls !== false;
  const noop = async () => {};
  const noopOAuthInfo = async () => null;
  const noopScript = async () => "";
  const noopWrite = async () => true;
  let scrollEl: HTMLDivElement | undefined;
  const scrollMemory = new Map<string, number>();
  // A detail or subpage replaces the list, so the control that opened it is
  // gone from the DOM until Back. Remember its stable selector and put focus
  // back there instead of dropping the reader on the document body.
  const focusStack: (string | null)[] = [];
  // Synchronous guards: two presses in one frame both read the reactive busy
  // flag before its render lands, and only one may start the write.
  let installSubmitting = false;
  let removeSubmitting = false;
  // A write keeps running when the reader leaves the page, changes tab, or
  // opens another surface. Its answer may refresh the library, but only the
  // navigation that started it may continue into the UI.
  let disposed = false;
  let navigationGeneration = 0;
  const attribute = (value: string) =>
    typeof CSS !== "undefined" && typeof CSS.escape === "function"
      ? CSS.escape(value)
      : value.replace(/["\\]/g, "\\$&");
  // The control that opened a surface can be missing while its list rerenders
  // or disabled while the library settles a refresh. A pending focus waits for
  // the next render and for the library to become writable before it lands.
  let pendingFocus: string | null | undefined;
  const fallbackFocusTarget = (): HTMLElement | null =>
    document.querySelector<HTMLElement>('.catalog__tab-bar [role="tab"][aria-selected="true"]') ??
    document.querySelector<HTMLElement>('.library-frame input[type="search"]') ??
    document.querySelector<HTMLElement>("[data-plugins-back]");
  const scheduleFocus = (attempt: number) => {
    queueMicrotask(() => {
      if (pendingFocus === undefined) return;
      const selector = pendingFocus;
      const exact = selector === null ? null : document.querySelector<HTMLElement>(selector);
      if (exact !== null) {
        if ((exact as HTMLButtonElement).disabled) return;
        exact.focus();
        if (document.activeElement === exact) pendingFocus = undefined;
        return;
      }
      if (selector !== null && attempt < 2) {
        scheduleFocus(attempt + 1);
        return;
      }
      const fallback = fallbackFocusTarget();
      if (fallback === null) {
        if (attempt < 4) scheduleFocus(attempt + 1);
        return;
      }
      if ((fallback as HTMLButtonElement).disabled) return;
      fallback.focus();
      if (document.activeElement === fallback) pendingFocus = undefined;
    });
  };
  const remember = (selector: string | null) => {
    pendingFocus = undefined;
    focusStack.push(selector);
  };
  const resetFocus = (selector: string | null) => {
    pendingFocus = undefined;
    focusStack.length = 0;
    focusStack.push(selector);
  };
  const restoreFocus = () => {
    pendingFocus = focusStack.pop() ?? null;
    scheduleFocus(0);
  };
  createEffect(
    () => library.libraryBusy(),
    (busy) => {
      if (busy) return;
      queueMicrotask(() => {
        if (pendingFocus !== undefined) scheduleFocus(0);
      });
    },
  );
  const focusHeaderBack = () => {
    queueMicrotask(() => {
      document.querySelector<HTMLElement>("[data-plugins-back]")?.focus();
    });
  };

  const nested = () =>
    manualOpen() ||
    library.sourcePreview() !== null ||
    library.browsePreview() !== null ||
    library.urlPreview() !== null ||
    library.packageDetail() !== null;
  const viewKey = () => {
    if (manualOpen()) return "manual";
    const source = library.sourcePreview();
    if (source !== null) return `source:${source.source}`;
    const browse = library.browsePreview();
    if (browse !== null) return `browse:${browse.entry.index}:${browse.entry.name}`;
    const url = library.urlPreview();
    if (url !== null) return `url:${url.request.url}`;
    const page = library.packageDetail();
    if (page !== null) {
      return botsOpen() ? `bots:${page.plugin ?? page.name}` : `detail:${page.plugin ?? page.name}`;
    }
    return `list:${props.tab()}`;
  };
  const saveScroll = () => {
    if (scrollEl !== undefined) scrollMemory.set(viewKey(), scrollEl.scrollTop);
  };

  createEffect(
    () => viewKey(),
    (key) => {
      const top = scrollMemory.get(key) ?? 0;
      if (scrollEl !== undefined) scrollEl.scrollTop = top;
      queueMicrotask(() => {
        if (scrollEl !== undefined) scrollEl.scrollTop = top;
      });
    },
  );

  onCleanup(() => {
    disposed = true;
    navigationGeneration += 1;
    session.actions.dispose();
  });

  createEffect(
    () => [section(), props.tab()] as const,
    () => {
      navigationGeneration += 1;
    },
  );
  createEffect(
    () =>
      [
        manualOpen(),
        botsOpen(),
        library.browsePreview(),
        library.sourcePreview(),
        library.urlPreview(),
        library.packageDetail(),
      ] as const,
    () => {
      navigationGeneration += 1;
    },
  );
  createEffect(
    () => props.tab(),
    (tab, previous) => {
      if (previous === undefined || previous === tab) return;
      setInstallConfirm(null);
      setRemoveConfirm(null);
      setInstallError(null);
      setRemoveError(null);
      setRetryBrowseInstall(null);
      if (tab !== "discover") clearPendingPluginAddUrl();
    },
  );

  // The surfaces a pending confirmation belongs to. Comparing the snapshot
  // after an await tells a late callback whether the reader is still where
  // the confirmation was opened.
  const surfaceOrigin = () => ({
    section: section(),
    tab: props.tab(),
    manual: manualOpen(),
    bots: botsOpen(),
    browse: library.browsePreview(),
    source: library.sourcePreview(),
    url: library.urlPreview(),
  });
  type SurfaceOrigin = ReturnType<typeof surfaceOrigin>;
  const surfaceStill = (origin: SurfaceOrigin) =>
    origin.section === section() &&
    origin.tab === props.tab() &&
    origin.manual === manualOpen() &&
    origin.bots === botsOpen() &&
    origin.browse === library.browsePreview() &&
    origin.source === library.sourcePreview() &&
    origin.url === library.urlPreview();

  createEffect(
    () => [isAdmin(), props.soloLocal === true] as const,
    ([admin, solo]) => {
      setScope(admin && !solo ? "space" : "user");
    },
  );
  createEffect(
    () => section() === null,
    (away) => {
      if (!away) return;
      session.actions.finish();
      setManualOpen(false);
      setFocusServer(null);
      setBotsOpen(false);
      setInstallConfirm(null);
      setRemoveConfirm(null);
      setDetailOrigin(null);
      setRetryBrowseInstall(null);
    },
  );
  createEffect(
    () => library.browseError(),
    (error) => {
      if (error === null) setRetryBrowseInstall(null);
    },
  );
  createEffect(
    () => library.packageDetail() === null,
    (closed) => {
      if (!closed) return;
      setBotsOpen(false);
      session.actions.finish();
    },
  );

  const detailServers = (page: PluginView) => {
    const ids = new Set(packageServerIds(page));
    return library.servers().filter((server) => ids.has(server.server));
  };
  const detailUpdateAvailable = (page: PluginView) => {
    const installed = library.packages().find((pkg) => pkg.plugin === page.plugin);
    return installed === undefined
      ? false
      : (updateEntry(installed, library.browseView())?.update_available ?? false);
  };

  function selectTab(next: PluginsTab) {
    if (next === props.tab()) return;
    navigationGeneration += 1;
    saveScroll();
    setManualOpen(false);
    setBotsOpen(false);
    setInstallConfirm(null);
    setRemoveConfirm(null);
    setRetryBrowseInstall(null);
    focusStack.length = 0;
    actions.selectTab(next);
    scrollMemory.delete(`list:${next}`);
  }

  function back() {
    navigationGeneration += 1;
    // A confirmation belongs to the surface that opened it. Leaving that
    // surface (a phone Back, the header Back, or Escape) closes the dialog
    // with it instead of stranding the alert over the list underneath.
    setInstallConfirm(null);
    setInstallError(null);
    setRemoveConfirm(null);
    setRemoveError(null);
    if (botsOpen()) {
      saveScroll();
      setBotsOpen(false);
      restoreFocus();
      return;
    }
    const source = library.sourcePreview();
    if (source !== null) {
      saveScroll();
      actions.closeSourcePreview();
      setPreviewOrigin("manual");
      setManualOpen(true);
      focusHeaderBack();
      return;
    }
    const browse = library.browsePreview();
    if (browse !== null) {
      saveScroll();
      actions.closeBrowsePreview();
      setDetailOrigin(null);
      restoreFocus();
      return;
    }
    const url = library.urlPreview();
    if (url !== null) {
      saveScroll();
      actions.closeUrlPreview();
      if (previewOrigin() === "manual") {
        setManualOpen(true);
        focusHeaderBack();
      } else {
        setDetailOrigin(null);
        restoreFocus();
      }
      return;
    }
    const page = library.packageDetail();
    if (page !== null) {
      saveScroll();
      session.actions.finish();
      actions.closePackageDetail();
      setBotsOpen(false);
      setDetailOrigin(null);
      restoreFocus();
      return;
    }
    if (manualOpen()) {
      if (library.personalUrlPreview() !== null && manualKind() === "mcp") {
        if (previewOrigin() === "catalog" || !allowCustomMcpUrls()) {
          saveScroll();
          actions.closePersonalUrlPreview();
          setManualOpen(false);
          setPreviewOrigin("catalog");
          restoreFocus();
        } else {
          actions.closePersonalUrlPreview();
        }
        return;
      }
      saveScroll();
      actions.closePersonalUrlPreview();
      setManualOpen(false);
      restoreFocus();
      return;
    }
    if (props.tab() === "added") {
      saveScroll();
      selectTab("discover");
      restoreFocus();
    }
  }

  function manualAdded() {
    navigationGeneration += 1;
    setManualOpen(false);
    selectTab("added");
    resetFocus(null);
    restoreFocus();
  }

  function handlePersonalServerAdded(added: { server: string; connected: boolean }) {
    actions.closePersonalUrlPreview();
    setFocusServer(added.server);
    manualAdded();
    if (!added.connected) return;
    const owned = ownedBots(bots(), account().id);
    const targetId = props.targetBotId?.() ?? null;
    const autoBot =
      targetId !== null
        ? owned.find((bot) => bot.id === targetId)
        : owned.length === 1
          ? owned[0]
          : undefined;
    if (autoBot !== undefined) {
      void actions.setBotIntegration(autoBot.id, added.server, true);
    }
  }

  function openManual() {
    if (manualOpen()) {
      actions.closePersonalUrlPreview();
      setManualOpen(false);
      return;
    }
    navigationGeneration += 1;
    saveScroll();
    remember(null);
    actions.closePackageDetail();
    actions.closeBrowsePreview();
    actions.closeSourcePreview();
    actions.closeUrlPreview();
    actions.closePersonalUrlPreview();
    session.actions.finish();
    setDetailOrigin(null);
    setPreviewOrigin("manual");
    setBotsOpen(false);
    setRetryBrowseInstall(null);
    setManualOpen(true);
    focusHeaderBack();
  }

  function openInstalledDetail(plugin: string, selector: string, origin: DetailOrigin) {
    navigationGeneration += 1;
    remember(selector);
    saveScroll();
    setBotsOpen(false);
    setDetailOrigin(origin);
    session.actions.openDetail();
    const retry = async () => {
      await actions.openPackageDetail(plugin);
      if (library.libraryError() === null) setRetryRead(null);
    };
    setRetryRead(() => retry);
    return retry().then(() => {
      if (library.packageDetail() !== null) focusHeaderBack();
    });
  }

  async function openEntry(entry: IndexEntryView) {
    setRetryBrowseInstall(null);
    const selector = `[data-browse-open="${attribute(entry.name)}"]`;
    const installed = library.packages().find((pkg) => pkg.name === entry.name);
    if (installed !== undefined) {
      await openInstalledDetail(installed.plugin, selector, "discover");
      return;
    }
    navigationGeneration += 1;
    remember(selector);
    setPreviewOrigin("catalog");
    setDetailOrigin("discover");
    saveScroll();
    await actions.openBrowsePreview(entry);
    if (library.browsePreview() !== null) focusHeaderBack();
  }

  function finishInstalled(installed: PluginView, kind: InstallTarget["kind"]) {
    if (kind === "browsePreview") actions.closeBrowsePreview();
    else if (kind === "sourcePreview") actions.closeSourcePreview();
    else if (kind === "urlPreview") actions.closeUrlPreview();
    setManualOpen(false);
    setPreviewOrigin("catalog");
    setBotsOpen(false);
    setRetryBrowseInstall(null);
    const origin: DetailOrigin = props.tab() === "added" ? "added" : "discover";
    setDetailOrigin(origin);
    actions.showPackageDetail(installed);
    session.actions.startInstalled(installed);
    resetFocus(null);
    focusHeaderBack();
  }

  async function installBuiltinInline(
    target:
      | { kind: "directory"; entry: IndexEntryView; name: string }
      | { kind: "browsePreview"; name: string },
  ) {
    if (installSubmitting) return;
    const token = navigationGeneration;
    const surfaces = surfaceOrigin();
    const detail = library.packageDetail();
    installSubmitting = true;
    setInstalling(true);
    setRetryBrowseInstall(null);
    if (target.kind === "directory") {
      setInstallingEntry(`${target.entry.index}:${target.entry.name}`);
    }
    let installed: PluginView | null = null;
    try {
      const result =
        target.kind === "directory"
          ? await actions.installDirectoryEntry(target.entry, {
              surface: "browse",
              displayName: target.name,
            })
          : library.browsePreview() !== null
            ? await actions.installBrowsePreview({ surface: "browse", displayName: target.name })
            : { plugin: null, error: null };
      installed = result.plugin;
    } finally {
      installSubmitting = false;
      setInstalling(false);
      setInstallingEntry(null);
    }
    if (
      disposed ||
      token !== navigationGeneration ||
      !surfaceStill(surfaces) ||
      library.packageDetail() !== detail
    ) {
      return;
    }
    if (installed === null) {
      if (target.kind === "directory") {
        setRetryBrowseInstall(() => () => void installBuiltinInline(target));
      }
      return;
    }
    finishInstalled(installed, target.kind);
  }

  async function installDirectoryEntry(entry: IndexEntryView) {
    if (isBuiltinBrowseEntry(entry, library.browseView())) {
      await installBuiltinInline({
        kind: "directory",
        entry,
        name: packageName(entry.name),
      });
      return;
    }
    const index = library.browseView()?.indexes[entry.index];
    const trusted = index !== undefined && index.trusted === true;
    if (trusted) {
      setInstallError(null);
      setInstallConfirm({
        kind: "directory",
        entry,
        name: entry.name,
      });
      return;
    }
    navigationGeneration += 1;
    remember(`[data-browse-open="${attribute(entry.name)}"]`);
    setPreviewOrigin("catalog");
    setDetailOrigin("discover");
    setRetryBrowseInstall(null);
    saveScroll();
    await actions.openBrowsePreview(entry);
    if (library.browsePreview() !== null) focusHeaderBack();
  }

  function openPreviewInstall(
    kind: "browsePreview" | "sourcePreview" | "urlPreview",
    name: string,
  ) {
    if (kind === "browsePreview") {
      const browse = library.browsePreview();
      if (browse !== null && isBuiltinBrowseEntry(browse.entry, library.browseView())) {
        void installBuiltinInline({ kind: "browsePreview", name });
        return;
      }
    }
    setInstallError(null);
    setInstallConfirm({ kind, name });
  }

  async function confirmInstall() {
    const target = installConfirm();
    if (target === null || installSubmitting) return;
    const token = navigationGeneration;
    const surfaces = surfaceOrigin();
    const detail = library.packageDetail();
    installSubmitting = true;
    setInstalling(true);
    setInstallError(null);
    let result: { plugin: PluginView | null; error: string | null } = {
      plugin: null,
      error: null,
    };
    try {
      const options = { surface: "dialog" as const, displayName: target.name };
      if (target.kind === "directory") {
        result = await actions.installDirectoryEntry(target.entry, options);
      } else if (target.kind === "browsePreview") {
        if (library.browsePreview() !== null) {
          result = await actions.installBrowsePreview(options);
        }
      } else if (target.kind === "sourcePreview") {
        if (library.sourcePreview() !== null) {
          result = await actions.installSourcePreview(options);
        }
      } else if (library.urlPreview() !== null) {
        result = await actions.installUrlPreview(options);
      }
    } finally {
      installSubmitting = false;
      setInstalling(false);
    }
    // The install itself already refreshed the library. If the reader moved
    // while it ran, keep that result but do not close a newer preview, replace
    // its page, or enable the package for a Bot.
    if (
      disposed ||
      token !== navigationGeneration ||
      !surfaceStill(surfaces) ||
      library.packageDetail() !== detail
    ) {
      return;
    }
    if (result.plugin === null) {
      setInstallError(result.error ?? t("plugins.install.failed", { name: target.name }));
      return;
    }
    setInstallConfirm(null);
    finishInstalled(result.plugin, target.kind);
  }

  function cancelInstall() {
    if (installing()) return;
    setInstallConfirm(null);
    setInstallError(null);
  }

  function openBots() {
    navigationGeneration += 1;
    saveScroll();
    remember("[data-bots-summary]");
    setBotsOpen(true);
    focusHeaderBack();
  }

  function openRemove(page: PluginView) {
    if (page.plugin === null) return;
    setRemoveError(null);
    setRemoveConfirm({
      plugin: page.plugin,
      name: displayPackageName(page.name, page.source),
      hasServers: page.servers.length > 0,
    });
  }

  async function confirmRemove() {
    const target = removeConfirm();
    if (target === null || removeSubmitting) return;
    const token = navigationGeneration;
    const origin = surfaceOrigin();
    const page = library.packageDetail();
    removeSubmitting = true;
    setRemoving(true);
    setRemoveError(null);
    let removed = false;
    try {
      removed = await actions.removePackage(target.plugin);
    } finally {
      removeSubmitting = false;
      setRemoving(false);
    }
    if (!removed) {
      if (disposed || token !== navigationGeneration || !surfaceStill(origin)) return;
      setRemoveError(library.libraryError() ?? t("error.generic"));
      return;
    }
    // Removing the open Plugin closes its detail, which is this action's own
    // result rather than a navigation away. Any other surface change still
    // discards the continuation.
    if (disposed || !surfaceStill(origin)) return;
    const current = library.packageDetail();
    if (current !== null && current !== page) return;
    setRemoveConfirm(null);
    setBotsOpen(false);
    setDetailOrigin(null);
    session.actions.finish();
    restoreFocus();
  }

  function cancelRemove() {
    if (removing()) return;
    setRemoveConfirm(null);
    setRemoveError(null);
  }

  async function updateDetail(plugin: string): Promise<boolean> {
    const installed = library.packages().find((pkg) => pkg.plugin === plugin);
    if (installed === undefined) return false;
    const entry = updateEntry(installed, library.browseView());
    if (entry === null || !entry.installed || !entry.update_available) return false;
    return (await actions.updateEntry(entry)) !== null;
  }

  async function previewSource(source: string) {
    navigationGeneration += 1;
    saveScroll();
    setPreviewOrigin("manual");
    setDetailOrigin("manual");
    const opened = await actions.openSourcePreview(source);
    if (opened) {
      setManualOpen(false);
      focusHeaderBack();
    }
    return opened;
  }

  async function openUrlPreview(
    request: UrlPreviewRequest,
    directory: DirectoryMeta | null,
    origin: PreviewOrigin,
  ): Promise<boolean> {
    navigationGeneration += 1;
    saveScroll();
    setPreviewOrigin(origin);
    setDetailOrigin(origin === "manual" ? "manual" : "discover");
    const opened = await actions.openUrlPreview(request, directory);
    if (opened) {
      setManualOpen(false);
      focusHeaderBack();
    }
    return opened;
  }

  function previewManualUrl(input: { url: string; name?: string }): Promise<boolean> {
    return openUrlPreview(
      {
        url: input.url,
        ...(input.name === undefined ? {} : { name: input.name }),
        from_public_directory: false,
      },
      null,
      "manual",
    );
  }

  // A directory result previews with the directory's published facts as hints;
  // the Space still probes the live server and states what it would install.
  // An Admin previews as a Space package; a Member previews via `mcp_preview_url`
  // so they can inspect the server and add it personally when deployment policy allows.
  async function previewDirectoryEntry(entry: DirectoryEntryView): Promise<boolean> {
    setRetryBrowseInstall(null);
    const selector = `[data-directory-open="${attribute(entry.mcp_url)}"]`;
    const directoryQuery = library.directorySearch()?.query.trim() ?? "";
    if (!isAdmin()) {
      const token = ++navigationGeneration;
      saveScroll();
      const headers = entry.headers ?? {};
      const opened = await actions.openPersonalUrlPreview(
        {
          url: entry.mcp_url,
          ...(Object.keys(headers).length === 0 ? {} : { headers }),
          from_public_directory: true,
          ...(directoryQuery === "" ? {} : { directory_query: directoryQuery }),
        },
        {
          description: entry.description,
          homepage: entry.homepage,
          version: entry.version,
        },
        "directory",
      );
      if (disposed || token !== navigationGeneration) {
        actions.closePersonalUrlPreview();
        return false;
      }
      if (opened) {
        remember(selector);
        setPreviewOrigin("catalog");
        setManualKind("mcp");
        setManualOpen(true);
        focusHeaderBack();
      }
      return opened;
    }
    remember(selector);
    const headers = entry.headers ?? {};
    return openUrlPreview(
      {
        url: entry.mcp_url,
        ...(entry.version === null ? {} : { version: entry.version }),
        ...(entry.description === null ? {} : { description: entry.description }),
        ...(entry.homepage === null ? {} : { homepage: entry.homepage }),
        ...(Object.keys(headers).length === 0 ? {} : { headers }),
        auth_required: entry.auth_required,
        from_public_directory: true,
        ...(directoryQuery === "" ? {} : { directory_query: directoryQuery }),
      },
      { first_party: entry.first_party, official: entry.official },
      "catalog",
    );
  }

  // A one-shot Add URL action Card opens its preview directly: an Admin
  // previews the Space package, and a Member previews a personal connection.
  // Both are reads. A deployment that forbids custom URLs reports it through
  // the library's existing inline banner, never by installing anything.
  createEffect(
    () => ({
      request: pendingPluginAddUrl(),
      ready:
        section() === "plugins" &&
        props.tab() === "discover" &&
        !library.libraryBusy() &&
        (library.browseView() !== null || library.browseError() !== null),
    }),
    ({ request, ready }) => {
      if (!ready || request === null) return;
      clearPendingPluginAddUrl();
      queueMicrotask(() => {
        if (
          disposed ||
          section() !== "plugins" ||
          props.tab() !== "discover" ||
          library.libraryBusy()
        ) {
          return;
        }
        const admin = isAdmin();
        const name = mcpPreviewName(
          request.name,
          admin ? ADMIN_PLUGIN_PREVIEW_NAME_MAX : undefined,
        );
        const preview = { url: request.url, ...(name === undefined ? {} : { name }) };
        if (admin) {
          void previewManualUrl(preview);
          return;
        }
        const token = ++navigationGeneration;
        saveScroll();
        void (async () => {
          const opened = await actions.openPersonalUrlPreview(
            { ...preview, from_public_directory: false },
            undefined,
            "library",
          );
          if (disposed || token !== navigationGeneration) {
            actions.closePersonalUrlPreview();
            return;
          }
          if (!opened) return;
          setPreviewOrigin("catalog");
          setManualKind("mcp");
          setManualOpen(true);
          focusHeaderBack();
        })();
      });
    },
  );

  function detailView(page: Accessor<PluginView>) {
    return (
      <PackageDetailView
        package={page()}
        servers={detailServers(page())}
        bots={bots()}
        accountId={account().id}
        isAdmin={isAdmin()}
        members={props.members}
        soloLocal={props.soloLocal === true}
        busy={library.libraryBusy()}
        error={library.libraryError()}
        updateAvailable={detailUpdateAvailable(page())}
        scope={scope()}
        onScopeChange={setScope}
        onUpdate={updateDetail}
        onBots={openBots}
        autoBotName={session.automaticBotName()}
        onUndoAutomatic={session.actions.undoAutomatic}
        onConnect={async (server, token, scope) => {
          await actions.connectServer(server, token, scope);
        }}
        onSignIn={actions.startServerSignIn}
        onRetry={async (server) => {
          await actions.retryServer(server);
        }}
        onOAuthInfo={actions.serverOAuthInfo}
        onOAuthClientSet={actions.setServerOAuthClient}
        onOAuthClientClear={actions.clearServerOAuthClient}
        serverTools={library.serverTools()}
        skillDetails={library.skillDetails()}
        capabilityRevision={library.capabilityRevision()}
        onLoadTools={actions.loadServerTools}
        onLoadSkill={actions.loadSkillDetail}
        onLoadScript={actions.loadSkillScript}
        vaultEntries={props.vaultEntries ?? []}
        vaultLoading={props.vaultLoading === true}
        onOpenVaultSettings={props.onOpenVaultSettings}
        onStartBotPrompt={props.onStartBotPrompt}
        onTryWithBot={props.onTryWithBot}
        preferredBotId={session.automaticBot() ?? props.targetBotId?.() ?? null}
        returnToChatBotId={props.returnToChatBotId?.() ?? null}
        onReturnToChat={props.onReturnToChat}
      />
    );
  }

  function botsView(page: Accessor<PluginView>) {
    const owned = () => ownedBots(bots(), account().id);
    return (
      <PluginBotAccessView
        package={page()}
        bots={owned()}
        allBots={bots()}
        busy={library.libraryBusy()}
        error={library.libraryError()}
        onSet={session.actions.setBot}
        onEnableAll={session.actions.enableAll}
      />
    );
  }

  function previewView(page: Accessor<PluginView>, source: boolean) {
    const installed = () => library.packages().find((pkg) => pkg.name === page().name);
    const updateAvailable = () => {
      const held = installed();
      return held === undefined
        ? false
        : (updateEntry(held, library.browseView())?.update_available ?? false);
    };
    const name = () => displayPackageName(page().name, page().source);
    const installNote = () => {
      if (!library.packagesLoaded()) return t("plugins.install.unconfirmed");
      const held = installed();
      if (held === undefined) return undefined;
      if (source) {
        return updateAvailable()
          ? t("plugins.manual.source.exists")
          : t("plugins.manual.source.installed");
      }
      return updateAvailable() ? t("plugins.updateAvailable") : t("browse.installed");
    };
    return (
      <PackageDetailView
        package={page()}
        servers={[]}
        bots={bots()}
        accountId={account().id}
        isAdmin={isAdmin()}
        members={props.members}
        soloLocal={props.soloLocal === true}
        busy={library.libraryBusy()}
        error={library.browseError()}
        updateAvailable={updateAvailable()}
        scope={scope()}
        onScopeChange={setScope}
        onConnect={noop}
        onSignIn={noop}
        onRetry={noop}
        onOAuthInfo={noopOAuthInfo}
        onOAuthClientSet={noopWrite}
        onOAuthClientClear={noopWrite}
        onInstall={
          isAdmin() && library.packagesLoaded() && installed() === undefined
            ? () => openPreviewInstall(source ? "sourcePreview" : "browsePreview", name())
            : undefined
        }
        installBusy={installing() || library.libraryBusy()}
        installNote={installNote()}
        serverTools={{}}
        skillDetails={{}}
        capabilityRevision={library.capabilityRevision()}
        onLoadTools={noop}
        onLoadSkill={noop}
        onLoadScript={noopScript}
      />
    );
  }

  // A URL confirmation page reuses the package page and adds what the live
  // probe read: whether the server needs a sign-in and its public tools.
  function urlPreviewView(
    preview: Accessor<{
      request: UrlPreviewRequest;
      view: UrlPreviewView;
      directory: DirectoryMeta | null;
    }>,
  ) {
    const view = () => preview().view;
    const installed = () => library.packages().find((pkg) => pkg.name === view().package.name);
    const name = () => displayPackageName(view().package.name, view().package.source);
    const installNote = () => {
      if (!library.packagesLoaded()) return t("plugins.install.unconfirmed");
      return installed() === undefined ? undefined : t("plugins.manual.source.installed");
    };
    const urlTools = () => ({ tools: view().tools, total: view().tool_count });
    return (
      <PackageDetailView
        package={view().package}
        servers={[]}
        bots={bots()}
        accountId={account().id}
        isAdmin={isAdmin()}
        members={props.members}
        soloLocal={props.soloLocal === true}
        busy={library.libraryBusy()}
        error={library.browseError()}
        updateAvailable={false}
        scope={scope()}
        onScopeChange={setScope}
        onConnect={noop}
        onSignIn={noop}
        onRetry={noop}
        onOAuthInfo={noopOAuthInfo}
        onOAuthClientSet={noopWrite}
        onOAuthClientClear={noopWrite}
        onInstall={
          isAdmin() && library.packagesLoaded() && installed() === undefined
            ? () => openPreviewInstall("urlPreview", name())
            : undefined
        }
        installBusy={installing() || library.libraryBusy()}
        installNote={installNote()}
        urlTools={urlTools()}
        signInRequired={view().plugin.auth_required}
        resourceName={view().resource_name}
        resourceDocumentation={view().resource_documentation}
        directoryMeta={preview().directory}
        serverTools={{}}
        skillDetails={{}}
        capabilityRevision={library.capabilityRevision()}
        onLoadTools={noop}
        onLoadSkill={noop}
        onLoadScript={noopScript}
      />
    );
  }

  const categoryOptions = (): CatalogFilterOption[] => {
    const seen = new Map<string, string>();
    for (const entry of library.browseView()?.packages ?? []) {
      const value = entry.category?.trim() ?? "";
      if (value !== "" && !seen.has(value)) seen.set(value, categoryLabel(value));
    }
    return [
      { value: "all", label: t("plugins.category.all") },
      ...[...seen].map(([value, label]) => ({ value, label })),
    ];
  };

  const botOptions = (): CatalogFilterOption[] => [
    { value: "all", label: t("plugins.added.filter.all") },
    ...bots().map((bot) => ({ value: bot.id, label: botDisplayName(bot, bots(), []) })),
    { value: "none", label: t("plugins.added.filter.none") },
  ];

  const catalogQuery = () => (props.tab() === "added" ? addedQuery() : browseFilter().query);
  const setCatalogQuery = (query: string) => {
    if (props.tab() === "added") setAddedQuery(query);
    else setBrowseFilter({ ...browseFilter(), query });
  };
  const filterLabel = () =>
    props.tab() === "added" ? t("plugins.added.filterBot") : t("plugins.filters.category");
  const filterValue = () => (props.tab() === "added" ? addedBot() : browseFilter().category);
  const filterOptions = () => (props.tab() === "added" ? botOptions() : categoryOptions());
  const filterButtonLabel = () => {
    if (props.tab() === "added") {
      const value = addedBot();
      if (value === "all") return t("plugins.added.filter.all");
      if (value === "none") return t("plugins.added.filter.none");
      const bot = bots().find((candidate) => candidate.id === value);
      return bot === undefined ? t("plugins.added.filter.all") : botDisplayName(bot, bots(), []);
    }
    const category = browseFilter().category;
    return category === "all" ? t("plugins.category.all") : categoryLabel(category);
  };
  const setFilterValue = (value: string) => {
    if (props.tab() === "added") setAddedBot(value);
    else setBrowseFilter({ ...browseFilter(), category: value });
  };
  const clearFilters = () => {
    if (props.tab() === "added") {
      setAddedQuery("");
      setAddedBot("all");
    } else {
      setBrowseFilter({ ...browseFilterStart });
    }
    queueMicrotask(() => {
      document.querySelector<HTMLInputElement>(".library-frame .catalog__search input")?.focus();
    });
  };

  function surfaceTitle(): string {
    const source = library.sourcePreview();
    if (source !== null) return displayPackageName(source.view.name, source.view.source);
    const browse = library.browsePreview();
    if (browse !== null) {
      return isBuiltinBrowseEntry(browse.entry, library.browseView())
        ? packageName(browse.entry.name)
        : browse.entry.name;
    }
    const urlPreview = library.urlPreview();
    if (urlPreview !== null) {
      return displayPackageName(urlPreview.view.package.name, urlPreview.view.package.source);
    }
    const page = library.packageDetail();
    if (page !== null) return displayPackageName(page.name, page.source);
    if (manualOpen()) {
      const personal = library.personalUrlPreview();
      if (personal !== null && previewOrigin() === "catalog") {
        return personal.view.title ?? personal.view.name;
      }
      return t("plugins.manual.title");
    }
    return t("plugins.title");
  }

  function heading(): string | undefined {
    if (manualOpen()) {
      if (library.personalUrlPreview() !== null && previewOrigin() === "catalog") {
        return undefined;
      }
      return t("plugins.manual.title");
    }
    if (nested()) return undefined;
    return t("plugins.title");
  }

  function backLabel(): string | undefined {
    if (manualOpen()) {
      if (library.personalUrlPreview() !== null && manualKind() === "mcp") {
        if (previewOrigin() === "manual" && allowCustomMcpUrls()) {
          return t("plugins.manual.title");
        }
        return t("plugins.title");
      }
      return props.tab() === "added" ? t("plugins.tab.added") : t("plugins.title");
    }
    if (library.sourcePreview() !== null) {
      return previewOrigin() === "manual" ? t("plugins.manual.title") : t("plugins.title");
    }
    if (library.browsePreview() !== null) return t("plugins.title");
    if (library.urlPreview() !== null) {
      return previewOrigin() === "manual" ? t("plugins.manual.title") : t("plugins.title");
    }
    const page = library.packageDetail();
    if (page !== null) {
      if (botsOpen()) return displayPackageName(page.name, page.source);
      if (detailOrigin() === "added") return t("plugins.tab.added");
      if (detailOrigin() === "manual") return t("plugins.manual.title");
      return t("plugins.title");
    }
    return undefined;
  }

  function headerMenu(): { label: string; items: ActionMenuItem[] } | undefined {
    if (!nested()) {
      return {
        label: t("plugins.more"),
        items: [
          { label: t("plugins.manual.add"), icon: "plus", onSelect: openManual },
          {
            label: t("plugins.refreshList"),
            icon: "repeat",
            disabled: library.libraryBusy(),
            onSelect: () => void actions.reloadLibraries(),
          },
        ],
      };
    }
    const page = library.packageDetail();
    if (page === null || botsOpen() || !isAdmin() || page.plugin === null) return undefined;
    const items: ActionMenuItem[] = [];
    if (page.enabled !== null) {
      items.push({
        label: page.enabled ? t("integrations.disable") : t("integrations.enable"),
        icon: page.enabled ? "pause" : "play",
        disabled: library.libraryBusy(),
        onSelect: () => void actions.setPackageEnabled(page.plugin as string, !page.enabled),
      });
    }
    items.push({
      label: t("plugins.remove.menu"),
      icon: "trash",
      danger: true,
      disabled: library.libraryBusy(),
      onSelect: () => openRemove(page),
    });
    return { label: t("plugins.more"), items };
  }

  function headActions() {
    return (
      <>
        <Show when={!nested()}>
          <IconButton
            icon="plus"
            class="library__add"
            label={t("plugins.manual.add")}
            data-plugins-add=""
            onClick={openManual}
          />
        </Show>
        <Show when={headerMenu()}>
          {(menu) => (
            <ActionMenu
              label={menu().label}
              actionClass="library__more"
              items={menu().items}
              onTrigger={(element) => element.setAttribute("data-plugins-more", "")}
            />
          )}
        </Show>
      </>
    );
  }

  function settingsHead(): LibraryHead {
    return {
      ...(nested()
        ? {
            title: surfaceTitle(),
            backLabel: backLabel(),
            onBack: back,
            subpageDepth: 1 as const,
          }
        : {}),
      action: headActions(),
    };
  }

  createEffect(
    () => (props.onHead === undefined ? null : settingsHead()),
    (head) => {
      if (head !== null) props.onHead?.(head);
    },
  );
  createEffect(
    () => props.onHead,
    (onHead) => (onHead ? () => onHead(null) : undefined),
  );
  createEffect(
    () => (nested() ? viewKey() : null),
    (key) => {
      if (key === null) return;
      const layer = {
        id: "plugins-page",
        close: () => {
          back();
        },
      };
      return openShortcutLayer(layer);
    },
  );

  return (
    <Show when={section() !== null}>
      <LibraryFrame
        nested={nested()}
        header={
          props.onHead === undefined ? (
            <>
              <div class="library__head">
                <Show when={backLabel()}>
                  {(label) => (
                    <button
                      type="button"
                      class="library__return"
                      data-plugins-back=""
                      aria-label={label()}
                      onClick={() => back()}
                    >
                      <Icon name="chevron-left" size="md" />
                      <span>{label()}</span>
                    </button>
                  )}
                </Show>
                <Show when={heading()}>{(text) => <h1>{text()}</h1>}</Show>
              </div>
              <div class="library-frame__actions">{headActions()}</div>
            </>
          ) : undefined
        }
        scrollRef={(element) => {
          scrollEl = element;
        }}
      >
        <Show when={library.signInFallback()}>
          {(address) => (
            <Banner tone="info" role="status" class="library__signin" data-sign-in-fallback>
              <span>
                {t("integrations.signInBlocked")}{" "}
                <a href={address()} target="_blank" rel="noopener noreferrer">
                  {address()}
                </a>
              </span>
            </Banner>
          )}
        </Show>

        <Show when={library.sourcePreview()}>
          {(preview) => previewView(() => preview().view, true)}
        </Show>

        <Show when={library.browsePreview()}>
          {(browse) => previewView(() => browse().view, false)}
        </Show>

        <Show when={library.urlPreview()}>{(url) => urlPreviewView(url)}</Show>

        <Show when={botsOpen() ? null : library.packageDetail()}>{(page) => detailView(page)}</Show>

        <Show when={botsOpen() ? library.packageDetail() : null}>{(page) => botsView(page)}</Show>

        <Show when={manualOpen()}>
          {(_open) => (
            <>
              <Show when={library.libraryError() ?? library.browseError()}>
                {(error) => (
                  <Banner tone="error" role="alert">
                    {error()}
                  </Banner>
                )}
              </Show>
              <ManualAdd
                accountId={account().id}
                isAdmin={isAdmin()}
                members={props.members}
                soloLocal={props.soloLocal === true}
                allowCustomMcpUrls={allowCustomMcpUrls()}
                bots={bots()}
                busy={library.libraryBusy()}
                onAddIntegration={async (input) => {
                  const added = await actions.addIntegration(input);
                  if (added !== null) {
                    handlePersonalServerAdded(added);
                    return true;
                  }
                  return false;
                }}
                onSignIn={(input) =>
                  actions.startSignIn(input, (completed) => {
                    if (!disposed && section() === "plugins") {
                      handlePersonalServerAdded(completed);
                    }
                  })
                }
                onAddSkill={async (input) => {
                  const added = await actions.addSkill(input);
                  if (added) manualAdded();
                  return added;
                }}
                onPreviewSource={previewSource}
                onPreviewUrl={previewManualUrl}
                onPreviewPersonalUrl={(input) => {
                  setPreviewOrigin("manual");
                  return actions.openPersonalUrlPreview({
                    url: input.url,
                    ...(input.name === undefined ? {} : { name: input.name }),
                    from_public_directory: false,
                  });
                }}
                personalPreview={library.personalUrlPreview()?.view ?? null}
                catalogPreviewOnly={
                  previewOrigin() === "catalog" && library.personalUrlPreview() !== null
                }
                onClearPersonalPreview={() => {
                  untrack(() => {
                    actions.closePersonalUrlPreview();
                    if (previewOrigin() === "catalog" || !allowCustomMcpUrls()) {
                      saveScroll();
                      setManualOpen(false);
                      setPreviewOrigin("catalog");
                      restoreFocus();
                    }
                  });
                }}
                computers={props.computers?.() ?? []}
                computeSupported={props.computeSupported?.() === true}
                onOpenComputerMcp={
                  props.onOpenComputerMcp === undefined
                    ? undefined
                    : (computerId, snippet) => {
                        actions.closePersonalUrlPreview();
                        setManualOpen(false);
                        props.onOpenComputerMcp?.(computerId, snippet);
                      }
                }
                onOpenComputerPairing={
                  props.onOpenComputerPairing === undefined
                    ? undefined
                    : () => {
                        actions.closePersonalUrlPreview();
                        setManualOpen(false);
                        props.onOpenComputerPairing?.();
                      }
                }
                kind={manualKind()}
                onKind={(next) => {
                  if (next !== "mcp") actions.closePersonalUrlPreview();
                  setManualKind(next);
                }}
                source={manualSource()}
                onSource={setManualSource}
              />
            </>
          )}
        </Show>

        <Show when={!nested()}>
          {(_open) => (
            <>
              <Show when={library.libraryError()}>
                {(error) => (
                  <Banner
                    tone="error"
                    role="alert"
                    class="library__error"
                    retryLabel={t("common.retry")}
                    retryDisabled={library.libraryBusy()}
                    onRetry={() => {
                      const retry = retryRead();
                      actions.clearError();
                      if (retry !== null) void retry();
                      else void actions.reloadLibraries();
                    }}
                  >
                    {error()}
                  </Banner>
                )}
              </Show>
              <PluginCatalogBar
                tab={props.tab()}
                onTab={selectTab}
                query={catalogQuery()}
                onQuery={setCatalogQuery}
                searchName={props.tab() === "added" ? "added_search" : "browse_search"}
                searchPlaceholder={
                  props.tab() === "added"
                    ? t("plugins.added.search")
                    : t("browse.search.placeholder")
                }
                filterLabel={filterLabel()}
                filterValue={filterValue()}
                filterOptions={filterOptions()}
                onFilterValue={setFilterValue}
                filterButtonLabel={filterButtonLabel()}
              />
              <Show
                when={props.tab() === "discover"}
                fallback={
                  <AddedView
                    accountId={account().id}
                    isAdmin={isAdmin()}
                    members={props.members}
                    soloLocal={props.soloLocal === true}
                    bots={bots()}
                    packages={library.packages()}
                    servers={library.servers()}
                    skills={library.skills()}
                    browse={library.browseView()}
                    busy={library.libraryBusy()}
                    error={library.libraryError()}
                    scope={scope()}
                    onScopeChange={setScope}
                    onPackageOpen={(plugin) =>
                      openInstalledDetail(
                        plugin,
                        `[data-package="${attribute(plugin)}"] .plugin-row__action`,
                        "added",
                      )
                    }
                    onServerConnect={async (server, token, scope) => {
                      await actions.connectServer(server, token, scope);
                    }}
                    onServerSignIn={actions.startServerSignIn}
                    onServerRetry={async (server) => {
                      await actions.retryServer(server);
                    }}
                    onServerRemove={actions.removeIntegration}
                    onServerOAuthInfo={actions.serverOAuthInfo}
                    onServerOAuthClientSet={actions.setServerOAuthClient}
                    onServerOAuthClientClear={actions.clearServerOAuthClient}
                    onBotServer={async (bot, server, enabled) => {
                      return actions.setBotIntegration(bot, server, enabled);
                    }}
                    onSkillRemove={actions.removeSkill}
                    onBotSkill={async (bot, skill, enabled) => {
                      return actions.setBotSkill(bot, skill, enabled);
                    }}
                    skillDetails={library.skillDetails()}
                    skillUpdates={library.skillUpdates()}
                    capabilityRevision={library.capabilityRevision()}
                    onLoadSkill={actions.loadSkillDetail}
                    onLoadScript={actions.loadSkillScript}
                    onUpdateSkill={actions.updateSkill}
                    query={addedQuery()}
                    botFilter={addedBot()}
                    focusServer={focusServer()}
                    onFocusServerHandled={() => setFocusServer(null)}
                    onTryWithBot={props.onTryWithBot}
                    preferredBotId={props.targetBotId?.() ?? null}
                    onClearFilters={clearFilters}
                    onDiscover={() => selectTab("discover")}
                  />
                }
              >
                <PluginBrowseView
                  data={library.browseView()}
                  loading={library.browseLoading()}
                  busy={library.libraryBusy()}
                  installingEntry={installingEntry()}
                  error={library.browseError()}
                  onRetryError={retryBrowseInstall() ?? undefined}
                  isAdmin={isAdmin()}
                  packagesLoaded={library.packagesLoaded()}
                  installed={library.packages()}
                  hasAddedResults={hasAddedResults(
                    library.packages(),
                    library.servers(),
                    library.skills(),
                    library.browseView(),
                    browseFilter(),
                  )}
                  onDetails={openEntry}
                  onInstall={installDirectoryEntry}
                  onUpdate={async (entry) => {
                    setRetryBrowseInstall(null);
                    await actions.updateEntry(entry);
                  }}
                  directory={library.directorySearch()}
                  directoryBusy={library.directorySearchBusy()}
                  directoryError={library.directorySearchError()}
                  onDirectorySearch={actions.searchDirectory}
                  onDirectoryOpen={async (entry) => {
                    await previewDirectoryEntry(entry);
                  }}
                  filter={browseFilter()}
                  onSource={(source) => setBrowseFilter({ ...browseFilter(), source })}
                  onClearFilters={clearFilters}
                />
              </Show>
            </>
          )}
        </Show>
      </LibraryFrame>

      <Show when={installConfirm()}>
        {(target) => (
          <ConfirmDialog
            title={t(
              props.soloLocal === true
                ? "plugins.install.confirmTitleSolo"
                : "plugins.install.confirmTitle",
              { name: target().name },
            )}
            message={t(
              props.soloLocal === true
                ? "plugins.install.confirmMessageSolo"
                : "plugins.install.confirmMessage",
            )}
            confirmLabel={installing() ? t("plugin.installing") : t("plugin.install.confirm")}
            cancelLabel={t("common.cancel")}
            busy={installing()}
            error={installError() ?? undefined}
            onConfirm={() => void confirmInstall()}
            onCancel={cancelInstall}
          />
        )}
      </Show>

      <Show when={removeConfirm()}>
        {(target) => (
          <ConfirmDialog
            title={t("plugins.remove.confirmTitle", { name: target().name })}
            message={
              target().hasServers
                ? t("plugins.remove.confirmMessageServers")
                : t("plugins.remove.confirmMessage")
            }
            confirmLabel={t("plugins.remove.confirmAction")}
            cancelLabel={t("common.cancel")}
            tone="danger"
            busy={removing()}
            error={removeError() ?? undefined}
            onConfirm={() => void confirmRemove()}
            onCancel={cancelRemove}
          />
        )}
      </Show>
    </Show>
  );
}
