import type { Accessor } from "solid-js";
import { createEffect, createSignal, onCleanup, Show, untrack } from "solid-js";
import type { Account, Bot, Commands, IndexEntryView, PackageView } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { type BrowseFilter, browseFilterStart } from "../model/browseFilter";
import { createInstallFlow } from "../model/installFlow";
import { createLibrary, type LibrarySection, type PluginsTab } from "../model/library";
import { packageServerIds, updateEntry } from "../model/selectors";
import AddedView from "./AddedView";
import AddFlowView from "./AddFlowView";
import ManualAdd, { type ManualKind } from "./ManualAdd";
import PackageDetailView from "./PackageDetailView";
import PluginBrowseView from "./PluginBrowseView";
import "./LibraryPage.css";

export interface LibraryPageProps {
  commands: Commands;
  section: Accessor<LibrarySection | null>;
  tab: Accessor<PluginsTab>;
  setTab: (tab: PluginsTab) => void;
  account: Accessor<Account>;
  isAdmin: Accessor<boolean>;
  bots: Accessor<Bot[]>;
  setBots: (bots: Bot[]) => void;
  // The Space's member count is explicit; Bot count says nothing about it.
  members: number;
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
  const [scope, setScope] = createSignal<"space" | "user">("user");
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
    () => [isAdmin(), props.members] as const,
    ([admin, members]) => {
      setScope(admin && members > 1 ? "space" : "user");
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

  const addedCount = () =>
    library.packages().length +
    library.servers().filter((server) => server.plugin == null).length +
    library.skills().filter((skill) => skill.plugin == null).length;
  // One surface at a time. A detail, preview, add flow, or Manual add replaces
  // the list, so the page-level Back leaves that surface before it leaves the
  // page and the list's tabs do not compete with it.
  const nested = () =>
    library.sourcePreview() !== null ||
    library.browsePreview() !== null ||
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
    setManualOpen(true);
  }

  function installDirectoryEntry(entry: IndexEntryView): Promise<void> {
    const base = library.browseView()?.indexes[entry.index]?.url;
    if (base === "builtin://official") return flow.actions.startEntry(entry);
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

  function content() {
    const source = library.sourcePreview();
    if (source !== null) return previewView(source, true);
    const browse = library.browsePreview();
    if (browse !== null) return previewView(browse, false);
    const page = library.packageDetail();
    if (page !== null) return detailView(page);
    if (flow.active()) {
      return (
        <AddFlowView
          flow={flow}
          accountId={account().id}
          isAdmin={isAdmin()}
          members={props.members}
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
              <p class="banner banner--error" role="alert">
                <Icon name="alert" size="sm" />
                {error()}
              </p>
            )}
          </Show>
          <ManualAdd
            accountId={account().id}
            isAdmin={isAdmin()}
            members={props.members}
            bots={bots()}
            busy={library.libraryBusy()}
            onAddIntegration={async (input) => {
              const added = await actions.addIntegration(input);
              if (added) {
                setManualOpen(false);
                props.setTab("added");
                queueMicrotask(() =>
                  document.querySelector<HTMLElement>('[data-plugins-tab-button="added"]')?.focus(),
                );
              }
              return added;
            }}
            onSignIn={actions.startSignIn}
            onAddSkill={async (input) => {
              const added = await actions.addSkill(input);
              if (added) {
                setManualOpen(false);
                props.setTab("added");
                queueMicrotask(() =>
                  document.querySelector<HTMLElement>('[data-plugins-tab-button="added"]')?.focus(),
                );
              }
              return added;
            }}
            onPreviewSource={previewSource}
            kind={manualKind()}
            onKind={setManualKind}
            source={manualSource()}
            onSource={setManualSource}
          />
        </>
      );
    }
    if (props.tab() === "added") {
      return (
        <AddedView
          accountId={account().id}
          isAdmin={isAdmin()}
          members={props.members}
          bots={bots()}
          packages={library.packages()}
          servers={library.servers()}
          skills={library.skills()}
          browse={library.browseView()}
          busy={library.libraryBusy()}
          error={library.libraryError()}
          scope={scope()}
          onScopeChange={setScope}
          onPackageOpen={async (plugin) => {
            remember(`[data-package="${attribute(plugin)}"] .plugin-row__action`);
            await actions.openPackageDetail(plugin);
          }}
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
      );
    }
    return (
      <PluginBrowseView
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
    if (browse !== null) return browse.entry.name;
    const page = library.packageDetail();
    if (page !== null) return page.name;
    if (flow.active()) return flow.name() || t("plugins.title");
    if (manualOpen()) return t("plugins.manual.title");
    return t("plugins.title");
  }

  return (
    <Show when={section() !== null}>
      <header class="library__head">
        <div class={`library__head-inner${nested() ? " library__head-inner--read" : ""}`}>
          <button
            class="icon-btn page__back library__back-button"
            type="button"
            title={t("common.back")}
            onClick={() => (nested() ? closeNested() : onNavigate("chats"))}
            aria-label={t("common.back")}
            data-plugins-back
          >
            <Icon name="chevron-left" size="sm" />
          </button>
          <h1>{title()}</h1>
          <Show when={!nested()}>
            {/* biome-ignore lint/a11y/useSemanticElements: these are tab pills, not a form fieldset. */}
            <div class="library__tabs" role="group" aria-label={t("plugins.tabs")}>
              <button
                class={`tab-pill${props.tab() === "discover" ? " is-active" : ""}`}
                type="button"
                data-plugins-tab-button="discover"
                aria-pressed={props.tab() === "discover" ? "true" : "false"}
                onClick={() => selectTab("discover")}
              >
                {t("plugins.tab.discover")}
              </button>
              <button
                class={`tab-pill${props.tab() === "added" ? " is-active" : ""}`}
                type="button"
                data-plugins-tab-button="added"
                aria-pressed={props.tab() === "added" ? "true" : "false"}
                onClick={() => selectTab("added")}
              >
                {t("plugins.tab.added")}
                <span class="chip__count">{addedCount()}</span>
              </button>
            </div>
            <button
              class="btn plugin-manual-add"
              type="button"
              data-plugins-manual-add
              aria-expanded={manualOpen() ? "true" : "false"}
              onClick={openManual}
            >
              <Icon name="plus" size="sm" />
              {t("plugins.manual.add")}
            </button>
          </Show>
        </div>
      </header>

      <div class="library-scroll">
        <div class={`library-scroll__column${nested() ? " library-scroll__column--read" : ""}`}>
          <Show when={library.signInFallback()}>
            {(address) => (
              <p class="banner library__signin" role="status" data-sign-in-fallback>
                <Icon name="link" size="sm" />
                <span>
                  {t("integrations.signInBlocked")}{" "}
                  <a href={address()} target="_blank" rel="noopener noreferrer">
                    {address()}
                  </a>
                </span>
              </p>
            )}
          </Show>

          {content()}
        </div>
      </div>
    </Show>
  );
}
