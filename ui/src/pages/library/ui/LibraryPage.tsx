import type { Accessor } from "solid-js";
import { createEffect, createSignal, onCleanup, Show, untrack } from "solid-js";
import type {
  Account,
  Bot,
  Commands,
  DirectoryEntryView,
  IndexEntryView,
  PackageView,
  UrlPreviewRequest,
  UrlPreviewView,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import { hasAddedResults } from "../model/addedFilter";
import { type BrowseFilter, browseFilterStart, isBuiltinBrowseEntry } from "../model/browseFilter";
import type { DirectoryMeta } from "../model/directory";
import { createInstallFlow } from "../model/installFlow";
import { createLibrary, type LibrarySection, type PluginsTab } from "../model/library";
import { packageServerIds, updateEntry } from "../model/selectors";
import { displayPackageName, packageName } from "../model/text";
import AddedView from "./AddedView";
import AddFlowView from "./AddFlowView";
import LibraryFrame from "./LibraryFrame";
import ManualAdd, { type ManualKind } from "./ManualAdd";
import PackageDetailView from "./PackageDetailView";
import PluginBrowseView from "./PluginBrowseView";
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
  onNavigate: (next: "chats" | "plugins") => void;
}

export default function LibraryPage(props: LibraryPageProps) {
  const { commands, section, account, isAdmin, bots, setBots, events, openings, onNavigate } =
    props;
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
  const flow = createInstallFlow({
    isAdmin,
    accountId: () => account().id,
    bots,
    servers: library.servers,
    members: () => props.members,
    soloLocal: () => props.soloLocal === true,
    libraryBusy: library.libraryBusy,
    error: () => library.browseError() ?? library.libraryError(),
    previewEntry: actions.previewEntry,
    installEntry: actions.installEntry,
    readDetail: actions.readPackage,
    connect: actions.connectServer,
    signIn: actions.startServerSignIn,
    retry: actions.retryServer,
    setBot: (...args) => untrack(() => actions.setPackageForBot(...args)),
    setBots: (...args) => untrack(() => actions.setPackageForBots(...args)),
  });
  const [manualOpen, setManualOpen] = createSignal(false);
  const [manualKind, setManualKind] = createSignal<ManualKind>("mcp");
  const [manualSource, setManualSource] = createSignal("");
  const [browseFilter, setBrowseFilter] = createSignal<BrowseFilter>(browseFilterStart);
  // The package read that the list-level error belongs to. Try again repeats
  // that read instead of only rereading the lists around it.
  const [retryRead, setRetryRead] = createSignal<(() => Promise<void>) | null>(null);
  const [scope, setScope] = createSignal<"space" | "user">("user");
  const allowCustomMcpUrls = () => library.browseView()?.allow_custom_mcp_urls !== false;
  const noop = async () => {};
  const noopOAuthInfo = async () => null;
  const noopScript = async () => "";
  const noopWrite = async () => true;
  let disposed = false;
  let navigationGeneration = 0;
  // A detail or preview replaces the list, so the control that opened it is
  // gone from the DOM until Back. Remember its stable selector and put focus
  // back there instead of dropping the reader on the document body.
  let returnFocus: string | null = null;
  const attribute = (value: string) =>
    typeof CSS !== "undefined" && typeof CSS.escape === "function"
      ? CSS.escape(value)
      : value.replace(/["\\]/g, "\\$&");
  const remember = (selector: string) => {
    returnFocus = selector;
  };
  const restoreFocus = () => {
    const selector = returnFocus;
    returnFocus = null;
    queueMicrotask(() => {
      const target =
        (selector === null ? null : document.querySelector<HTMLElement>(selector)) ??
        document.querySelector<HTMLElement>("[data-plugins-back]");
      target?.focus();
    });
  };

  createEffect(
    () => [section(), props.tab(), manualOpen(), flow.active()] as const,
    () => {
      navigationGeneration += 1;
    },
  );
  onCleanup(() => {
    disposed = true;
    navigationGeneration += 1;
  });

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
      untrack(() => flow.actions.finish());
      setManualOpen(false);
    },
  );

  // One surface at a time. A detail, preview, add flow, or Manual add replaces
  // the list, so the page-level Back leaves that surface before it leaves the
  // page and the list's tabs do not compete with it.
  const nested = () =>
    library.sourcePreview() !== null ||
    library.browsePreview() !== null ||
    library.urlPreview() !== null ||
    library.packageDetail() !== null ||
    flow.active() ||
    manualOpen();
  const closeNested = () => {
    const source = library.sourcePreview();
    if (source !== null) {
      actions.closeSourcePreview();
      setManualOpen(true);
      restoreFocus();
      return;
    }
    if (library.browsePreview() !== null) {
      actions.closeBrowsePreview();
      restoreFocus();
      return;
    }
    if (library.urlPreview() !== null) {
      actions.closeUrlPreview();
      restoreFocus();
      return;
    }
    if (library.packageDetail() !== null) {
      actions.closePackageDetail();
      restoreFocus();
      return;
    }
    if (flow.active()) {
      flow.actions.finish();
      restoreFocus();
      return;
    }
    if (manualOpen()) {
      setManualOpen(false);
      restoreFocus();
    }
  };
  const detailServers = (page: PackageView) => {
    const ids = new Set(packageServerIds(page));
    return library.servers().filter((server) => ids.has(server.server));
  };
  const detailUpdateAvailable = (page: PackageView) => {
    const installed = library.packages().find((pkg) => pkg.plugin === page.plugin);
    return installed === undefined
      ? false
      : (updateEntry(installed, library.browseView())?.update_available ?? false);
  };

  function selectTab(next: PluginsTab) {
    flow.actions.finish();
    setManualOpen(false);
    actions.selectTab(next);
  }

  function back() {
    if (nested()) closeNested();
    else if (props.tab() === "added") {
      selectTab("discover");
      remember('[data-plugins-tab-button="added"]');
      restoreFocus();
    } else onNavigate("chats");
  }

  function manualAdded() {
    setManualOpen(false);
    selectTab("added");
    remember("[data-plugins-back]");
    restoreFocus();
  }

  function openManual() {
    if (manualOpen()) {
      setManualOpen(false);
      return;
    }
    remember("[data-plugins-manual-add]");
    flow.actions.finish();
    actions.closePackageDetail();
    actions.closeBrowsePreview();
    actions.closeSourcePreview();
    actions.closeUrlPreview();
    setManualOpen(true);
  }

  function installDirectoryEntry(entry: IndexEntryView): Promise<void> {
    remember(`[data-browse-open="${attribute(entry.name)}"]`);
    const index = library.browseView()?.indexes[entry.index];
    // The built-in official directory and an Operator-trusted index install in
    // one press; any other index previews and confirms first.
    if (index !== undefined && (index.url === "builtin://official" || index.trusted === true)) {
      return flow.actions.startEntry(entry, index.url);
    }
    return actions.openBrowsePreview(entry);
  }

  async function installBrowsePreview() {
    const token = navigationGeneration;
    const preview = library.browsePreview();
    const installed = await actions.installBrowsePreview();
    if (installed === null) return;
    if (disposed || token !== navigationGeneration || library.browsePreview() !== preview) {
      return;
    }
    actions.closeBrowsePreview();
    await flow.actions.startInstalled(installed);
  }

  async function openPackage(plugin: string) {
    remember(`[data-package="${attribute(plugin)}"] .plugin-row__action`);
    const retry = async () => {
      await actions.openPackageDetail(plugin);
      if (library.libraryError() === null) setRetryRead(null);
    };
    setRetryRead(() => retry);
    await retry();
  }

  async function installSourcePreview() {
    const token = navigationGeneration;
    const preview = library.sourcePreview();
    const installed = await actions.installSourcePreview();
    if (installed === null) return;
    if (disposed || token !== navigationGeneration || library.sourcePreview() !== preview) {
      return;
    }
    actions.closeSourcePreview();
    await flow.actions.startInstalled(installed);
  }

  async function previewSource(source: string) {
    const opened = await actions.openSourcePreview(source);
    if (opened) setManualOpen(false);
    return opened;
  }

  async function openUrlPreview(
    request: UrlPreviewRequest,
    directory: DirectoryMeta | null = null,
  ): Promise<boolean> {
    const opened = await actions.openUrlPreview(request, directory);
    if (opened) setManualOpen(false);
    return opened;
  }

  function previewManualUrl(input: { url: string; name?: string }): Promise<boolean> {
    return openUrlPreview({
      url: input.url,
      ...(input.name === undefined ? {} : { name: input.name }),
      from_public_directory: false,
    });
  }

  // A directory result previews with the directory's published facts as hints;
  // the Space still probes the live server and states what it would install.
  function previewDirectoryEntry(entry: DirectoryEntryView): Promise<boolean> {
    remember(`[data-directory-open="${attribute(entry.mcp_url)}"]`);
    const headers = entry.headers ?? {};
    const directoryQuery = library.directorySearch()?.query.trim() ?? "";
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
    );
  }

  async function installUrlPreview() {
    const token = navigationGeneration;
    const preview = library.urlPreview();
    const installed = await actions.installUrlPreview();
    if (installed === null) return;
    if (disposed || token !== navigationGeneration || library.urlPreview() !== preview) {
      return;
    }
    actions.closeUrlPreview();
    await flow.actions.startInstalled(installed);
  }

  function viewFlowDetails(plugin: string) {
    flow.actions.finish();
    void actions.openPackageDetail(plugin);
  }

  async function updateDetail(plugin: string): Promise<boolean> {
    const installed = library.packages().find((pkg) => pkg.plugin === plugin);
    if (installed === undefined) return false;
    const entry = updateEntry(installed, library.browseView());
    if (entry === null || !entry.installed || !entry.update_available) return false;
    return (await actions.updateEntry(entry)) !== null;
  }

  function detailView(page: PackageView) {
    return (
      <PackageDetailView
        package={page}
        servers={detailServers(page)}
        bots={bots()}
        accountId={account().id}
        isAdmin={isAdmin()}
        members={props.members}
        soloLocal={props.soloLocal === true}
        busy={library.libraryBusy()}
        error={library.libraryError()}
        updateAvailable={detailUpdateAvailable(page)}
        scope={scope()}
        onScopeChange={setScope}
        onEnabled={(enabled) =>
          page.plugin === null
            ? Promise.resolve(false)
            : actions.setPackageEnabled(page.plugin, enabled)
        }
        onRemove={actions.removePackage}
        onUpdate={updateDetail}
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
        onBot={async (bot, enabled) => {
          const skills = page.skills.flatMap((skill) =>
            skill.skill === null ? [] : [skill.skill],
          );
          return actions.setPackageForBot(bot, packageServerIds(page), skills, enabled);
        }}
        serverTools={library.serverTools()}
        skillDetails={library.skillDetails()}
        capabilityRevision={library.capabilityRevision()}
        onLoadTools={actions.loadServerTools}
        onLoadSkill={actions.loadSkillDetail}
        onLoadScript={actions.loadSkillScript}
      />
    );
  }

  function previewView(preview: { source?: string; view: PackageView }, source: boolean) {
    const installed = library.packages().find((pkg) => pkg.name === preview.view.name);
    const updateAvailable = installed
      ? (updateEntry(installed, library.browseView())?.update_available ?? false)
      : false;
    const installNote = !library.packagesLoaded()
      ? t("plugins.install.unconfirmed")
      : installed
        ? source
          ? updateAvailable
            ? t("plugins.manual.source.exists")
            : t("plugins.manual.source.installed")
          : updateAvailable
            ? t("plugins.updateAvailable")
            : t("browse.installed")
        : undefined;
    return (
      <PackageDetailView
        package={preview.view}
        servers={[]}
        bots={bots()}
        accountId={account().id}
        isAdmin={isAdmin()}
        members={props.members}
        soloLocal={props.soloLocal === true}
        busy={library.libraryBusy()}
        error={library.browseError()}
        updateAvailable={updateAvailable}
        scope={scope()}
        onScopeChange={setScope}
        onConnect={noop}
        onSignIn={noop}
        onRetry={noop}
        onOAuthInfo={noopOAuthInfo}
        onOAuthClientSet={noopWrite}
        onOAuthClientClear={noopWrite}
        onBot={noopWrite}
        onInstall={
          isAdmin() && library.packagesLoaded() && installed === undefined
            ? source
              ? installSourcePreview
              : installBrowsePreview
            : undefined
        }
        installBusy={library.libraryBusy()}
        installNote={installNote}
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
  function urlPreviewView(preview: {
    request: UrlPreviewRequest;
    view: UrlPreviewView;
    directory: DirectoryMeta | null;
  }) {
    const view = preview.view;
    const installed = library.packages().find((pkg) => pkg.name === view.package.name);
    const installNote = !library.packagesLoaded()
      ? t("plugins.install.unconfirmed")
      : installed !== undefined
        ? t("plugins.manual.source.installed")
        : undefined;
    return (
      <PackageDetailView
        package={view.package}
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
        onBot={noopWrite}
        onInstall={
          isAdmin() && library.packagesLoaded() && installed === undefined
            ? installUrlPreview
            : undefined
        }
        installBusy={library.libraryBusy()}
        installNote={installNote}
        urlTools={{ tools: view.tools, total: view.tool_count }}
        signInRequired={view.plugin.auth_required}
        resourceName={view.resource_name}
        resourceDocumentation={view.resource_documentation}
        directoryMeta={preview.directory}
        serverTools={{}}
        skillDetails={{}}
        capabilityRevision={library.capabilityRevision()}
        onLoadTools={noop}
        onLoadSkill={noop}
        onLoadScript={noopScript}
      />
    );
  }

  function content() {
    const source = library.sourcePreview();
    if (source !== null) return previewView(source, true);
    const browse = library.browsePreview();
    if (browse !== null) return previewView(browse, false);
    const urlPreview = library.urlPreview();
    if (urlPreview !== null) return urlPreviewView(urlPreview);
    const page = library.packageDetail();
    if (page !== null) return detailView(page);
    if (flow.active()) {
      return (
        <AddFlowView
          flow={flow}
          accountId={account().id}
          isAdmin={isAdmin()}
          members={props.members}
          soloLocal={props.soloLocal === true}
          busy={flow.busy() || library.libraryBusy()}
          onOAuthInfo={actions.serverOAuthInfo}
          onOAuthClientSet={actions.setServerOAuthClient}
          onOAuthClientClear={actions.clearServerOAuthClient}
          onViewDetails={viewFlowDetails}
        />
      );
    }
    if (manualOpen()) {
      return (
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
              if (added) manualAdded();
              return added;
            }}
            onSignIn={actions.startSignIn}
            onAddSkill={async (input) => {
              const added = await actions.addSkill(input);
              if (added) manualAdded();
              return added;
            }}
            onPreviewSource={previewSource}
            onPreviewUrl={previewManualUrl}
            kind={manualKind()}
            onKind={setManualKind}
            source={manualSource()}
            onSource={setManualSource}
          />
        </>
      );
    }
    const discover = () => props.tab() === "discover";
    return (
      <>
        <Show when={discover() && !nested() ? library.libraryError() : null}>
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
        <Show when={discover()}>{directory()}</Show>
        <AddedView
          overview={discover() ? browseFilter() : undefined}
          onManage={() => selectTab("added")}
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
          onPackageOpen={openPackage}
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
        />
      </>
    );
  }

  function directory() {
    return (
      <PluginBrowseView
        installed={library.packages()}
        hasAddedResults={hasAddedResults(
          library.packages(),
          library.servers(),
          library.skills(),
          library.browseView(),
          browseFilter(),
        )}
        onManualAdd={openManual}
        data={library.browseView()}
        loading={library.browseLoading()}
        busy={library.libraryBusy()}
        error={library.browseError()}
        isAdmin={isAdmin()}
        packagesLoaded={library.packagesLoaded()}
        onRefresh={() => actions.loadBrowse(true)}
        onDetails={async (entry) => {
          remember(`[data-browse-open="${attribute(entry.name)}"]`);
          await actions.openBrowsePreview(entry);
        }}
        onInstall={installDirectoryEntry}
        directory={library.directorySearch()}
        directoryBusy={library.directorySearchBusy()}
        directoryError={library.directorySearchError()}
        onDirectorySearch={actions.searchDirectory}
        onDirectoryOpen={async (entry) => {
          await previewDirectoryEntry(entry);
        }}
        onUpdate={async (entry) => {
          await actions.updateEntry(entry);
        }}
        filter={browseFilter()}
        onFilter={setBrowseFilter}
      />
    );
  }

  // The page head names the surface that is actually on screen: the list keeps
  // Plugins, while a detail, Manual add, or install flow names its own subject.
  function title(): string {
    const source = library.sourcePreview();
    if (source !== null) return source.view.name;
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
    if (flow.active()) {
      return flow.displayName() || t("plugins.title");
    }
    if (manualOpen()) return t("plugins.manual.title");
    return props.tab() === "added" ? t("plugins.tab.added") : t("plugins.title");
  }

  return (
    <Show when={section() !== null}>
      <LibraryFrame
        title={title()}
        nested={nested()}
        added={props.tab() === "added"}
        mobile={props.mobile}
        onManualAdd={openManual}
        onBack={back}
        onClose={() => onNavigate("chats")}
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

        {content()}
      </LibraryFrame>
    </Show>
  );
}
