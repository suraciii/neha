// The library page's surface: the Integrations and Skills views, the package
// and preview pages they open, and the way back to the roster. The shell keeps
// it mounted for the session and hands it the section the route names, so its
// lists survive a visit to another surface.
import type { Accessor } from "solid-js";
import { Show } from "solid-js";
import type { Account, Bot, Commands } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { createLibrary, type LibrarySection } from "../model/library";
import IntegrationsView from "./IntegrationsView";
import PackageDetailView from "./PackageDetailView";
import PluginBrowseView from "./PluginBrowseView";
import SkillsView from "./SkillsView";

export interface LibraryPageProps {
  commands: Commands;
  // The section the route names, or null while another surface is on screen.
  section: Accessor<LibrarySection | null>;
  account: Accessor<Account>;
  isAdmin: Accessor<boolean>;
  bots: Accessor<Bot[]>;
  setBots: (bots: Bot[]) => void;
  events: Accessor<number>;
  // Changes every time the route opens a library view, including a repeat.
  openings: Accessor<number>;
  onNavigate: (next: "chats" | "integrations" | "skills") => void;
}

export default function LibraryPage(props: LibraryPageProps) {
  const { commands, section, account, isAdmin, bots, setBots, events, openings, onNavigate } =
    props;
  const library = createLibrary({ commands, section, isAdmin, setBots, events, openings });
  const {
    integrations,
    packages,
    packageDetail,
    integrationsTab,
    browseView,
    browseLoading,
    browseError,
    browsePreview,
    skills,
    libraryBusy,
    libraryError,
    signInFallback,
  } = library;
  const { actions } = library;
  // The account the views name: the shell's account, in the shape they read.
  const viewAccount = () => ({
    id: account().id,
    displayName: account().display_name,
    isAdmin: account().is_admin === true,
  });

  return (
    <Show when={section() !== null}>
      {/* A library view fills the main area, so it carries its own
          way back to the roster. */}
      <Show
        when={
          section() === "skills" ||
          !isAdmin() ||
          (packageDetail() === null && browsePreview() === null)
        }
      >
        <header class="library__head">
          <button
            class="btn btn--quiet"
            type="button"
            aria-label={t("chat.back")}
            title={t("chat.back")}
            onClick={() => onNavigate("chats")}
          >
            <Icon name="chevron-left" size="sm" />
          </button>
          <h1>{section() === "skills" ? t("skills.title") : t("integrations.title")}</h1>
          <button
            class="chip chip--button"
            type="button"
            onClick={() => onNavigate(section() === "skills" ? "integrations" : "skills")}
          >
            <Icon name={section() === "skills" ? "server" : "book"} size="sm" />
            {section() === "skills" ? t("integrations.title") : t("skills.title")}
          </button>
        </header>
      </Show>
      <Show when={section() === "integrations"}>
        <Show
          when={isAdmin() ? packageDetail() : null}
          fallback={
            <Show
              when={isAdmin() ? browsePreview() : null}
              fallback={
                <div class="library">
                  <Show when={isAdmin()}>
                    {/* The installed list and the packages the indexes
                        offer are two views of one page; the second is
                        the Admin's, because only the Admin browses and
                        installs. */}
                    {/* biome-ignore lint/a11y/useSemanticElements: the buttons are chips, not a form fieldset. */}
                    <div class="library__tabs" role="group" aria-label={t("integrations.tabs")}>
                      <button
                        class={`chip chip--button${integrationsTab() === "installed" ? " is-active" : ""}`}
                        type="button"
                        aria-pressed={integrationsTab() === "installed" ? "true" : "false"}
                        onClick={() => actions.selectIntegrationsTab("installed")}
                      >
                        {t("integrations.tab.installed")}
                      </button>
                      <button
                        class={`chip chip--button${integrationsTab() === "browse" ? " is-active" : ""}`}
                        type="button"
                        aria-pressed={integrationsTab() === "browse" ? "true" : "false"}
                        onClick={() => actions.selectIntegrationsTab("browse")}
                      >
                        {t("integrations.tab.browse")}
                      </button>
                    </div>
                  </Show>
                  <Show
                    when={isAdmin() && integrationsTab() === "browse"}
                    fallback={
                      <IntegrationsView
                        account={viewAccount()}
                        bots={bots()}
                        servers={integrations()}
                        packages={packages()}
                        busy={libraryBusy()}
                        error={libraryError()}
                        signInUrl={signInFallback()}
                        onScopeChange={() => actions.clearError()}
                        onAdd={actions.addIntegration}
                        onConnect={actions.connectIntegration}
                        onSignIn={actions.startSignIn}
                        onRemove={actions.removeIntegration}
                        onBot={actions.setBotIntegration}
                        onPackageEnabled={actions.setPackageEnabled}
                        onPackageOpen={actions.openPackageDetail}
                      />
                    }
                  >
                    <PluginBrowseView
                      data={browseView()}
                      loading={browseLoading()}
                      busy={libraryBusy()}
                      error={browseError()}
                      onRefresh={() => actions.loadBrowse(true)}
                      onDetails={actions.openBrowsePreview}
                    />
                  </Show>
                </div>
              }
            >
              {(preview) => (
                <PackageDetailView
                  package={preview().view}
                  busy={libraryBusy()}
                  error={browseError()}
                  onBack={actions.closeBrowsePreview}
                  backLabel={t("browse.back")}
                  onInstall={actions.installBrowsePreview}
                  installBusy={libraryBusy()}
                />
              )}
            </Show>
          }
        >
          {(detail) => (
            <PackageDetailView
              package={detail()}
              busy={libraryBusy()}
              error={libraryError()}
              onBack={actions.closePackageDetail}
              onEnabled={(enabled) => {
                const plugin = detail().plugin;
                return plugin === null
                  ? Promise.resolve()
                  : actions.setPackageEnabled(plugin, enabled);
              }}
            />
          )}
        </Show>
      </Show>
      <Show when={section() === "skills"}>
        <SkillsView
          account={viewAccount()}
          bots={bots()}
          skills={skills()}
          packages={packages()}
          busy={libraryBusy()}
          error={libraryError()}
          onAdd={actions.addSkill}
          onRemove={actions.removeSkill}
          onBot={actions.setBotSkill}
        />
      </Show>
    </Show>
  );
}
