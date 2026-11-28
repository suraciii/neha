import { For, Match, Show, Switch } from "solid-js";

import { t } from "../i18n";
import type { PackageView } from "../types";
import Icon from "./Icon";

export interface PackageDetailViewProps {
  package: PackageView;
  busy: boolean;
  error: string | null;
  // The way back to the list the package was opened from.
  onBack: () => void;
  onEnabled: (enabled: boolean) => Promise<void>;
}

// Reads the address a manifest names, keeping only the link the browser may
// open: a package's homepage is package data, and the page renders it as a
// link only when it is one.
function homepage(homepage: string | null): string | null {
  if (homepage === null) return null;
  const address = homepage.trim();
  if (!/^https?:\/\/[^\s]+$/i.test(address)) return null;

  return address;
}

// One installed package's own page: the facts a reader can check, the images it
// declares, and everything it brought. The account block A adds belongs under
// "What it brings", after the servers and skills; nothing here renders it yet.
export default function PackageDetailView(props: PackageDetailViewProps) {
  const view = (): PackageView => props.package;
  const enabled = (): boolean | null => view().enabled;
  const homepageAddress = (): string | null => homepage(view().homepage);
  const hasContents = (): boolean => view().servers.length > 0 || view().skills.length > 0;

  function toggle() {
    if (props.busy || enabled() === null) return;
    void props.onEnabled(!enabled()).catch(() => undefined);
  }

  return (
    <div class="library package-detail" data-package-detail={view().plugin ?? "preview"}>
      <div class="library__back">
        <button class="btn btn--quiet" type="button" onClick={props.onBack}>
          <Icon name="chevron-left" size="sm" />
          {t("package.back")}
        </button>
      </div>

      <Show when={props.error}>
        <p class="banner banner--error" role="alert">
          <Icon name="alert" size="sm" />
          {props.error}
        </p>
      </Show>

      <header class="package-detail__intro">
        <Show when={view().icon}>
          {(icon) => <img class="package-detail__icon" src={icon()} alt={t("package.iconAlt")} />}
        </Show>
        <div class="package-detail__title">
          <h1>
            {view().name}{" "}
            <Show when={view().version}>
              {(version) => <span class="muted package-detail__version">{version()}</span>}
            </Show>
          </h1>
          <Show when={view().description}>
            {(description) => <p class="library__description">{description()}</p>}
          </Show>
        </div>
        <Show when={enabled() !== null}>
          <div class="library__actions">
            <button class="btn btn--quiet" type="button" disabled={props.busy} onClick={toggle}>
              {enabled() ? t("integrations.disable") : t("integrations.enable")}
            </button>
          </div>
        </Show>
      </header>

      <div class="facts">
        <Show when={view().author}>
          {(author) => (
            <div class="fact">
              <span class="fact__label">{t("package.author")}</span>
              <span class="fact__value">{author()}</span>
            </div>
          )}
        </Show>
        <Show when={homepageAddress()}>
          {(address) => (
            <div class="fact">
              <span class="fact__label">{t("package.homepage")}</span>
              <span class="fact__value mono">
                <a href={address()} target="_blank" rel="noopener noreferrer">
                  {address()}
                </a>
              </span>
            </div>
          )}
        </Show>
        <Show when={enabled() !== null}>
          <div class="fact">
            <span class="fact__label">{t("package.state")}</span>
            <span class="fact__value">
              {enabled() ? t("package.enabled") : t("package.disabled")}
            </span>
          </div>
        </Show>
        <div class="fact">
          <span class="fact__label">{t("package.source")}</span>
          <span class="fact__value mono">{view().source}</span>
        </div>
        <Show when={view().commit}>
          {(commit) => (
            <div class="fact">
              <span class="fact__label">{t("integrations.commit")}</span>
              <span class="fact__value mono">{commit()}</span>
            </div>
          )}
        </Show>
        <div class="fact">
          <span class="fact__label">{t("package.digest")}</span>
          <span class="fact__value mono">{view().digest}</span>
        </div>
        <Show when={view().engines}>
          {(range) => (
            <div class="fact">
              <span class="fact__label">{t("package.requires")}</span>
              <span class="fact__value">
                <span class="mono">{range()}</span>{" "}
                <Switch
                  fallback={
                    <span class="state state--done">
                      <span class="dot" />
                      {t("package.compatible")}
                    </span>
                  }
                >
                  <Match when={!view().compatible}>
                    <span class="state state--attention">
                      <span class="dot" />
                      {t("package.incompatible")}
                    </span>
                  </Match>
                </Switch>
              </span>
            </div>
          )}
        </Show>
      </div>

      <Show when={view().preview}>
        {(preview) => (
          <img class="package-detail__preview" src={preview()} alt={t("package.previewAlt")} />
        )}
      </Show>

      <section class="library__group" data-group="contents" aria-label={t("package.contents")}>
        <div class="library__head">
          <h2>{t("package.contents")}</h2>
        </div>
        <Show when={hasContents()} fallback={<p class="muted">{t("package.empty")}</p>}>
          <For each={view().servers}>
            {(server) => (
              <div class="library__row" data-package-server={server.server ?? server.name}>
                <div class="library__server">
                  <div class="facts">
                    <div class="fact">
                      <span class="fact__label">{t("package.servers")}</span>
                      <span class="fact__value">{server.name}</span>
                    </div>
                    <Show
                      when={server.transport === "stdio"}
                      fallback={
                        <div class="fact">
                          <span class="fact__label">{t("integrations.address")}</span>
                          <span class="fact__value mono">{server.url}</span>
                        </div>
                      }
                    >
                      <div class="fact">
                        <span class="fact__label">{t("integrations.command")}</span>
                        <span class="fact__value mono">{server.command}</span>
                      </div>
                    </Show>
                  </div>
                </div>
              </div>
            )}
          </For>
          <For each={view().skills}>
            {(skill) => (
              <div class="library__row" data-package-skill={skill.skill ?? skill.name}>
                <div class="library__server">
                  <div class="facts">
                    <div class="fact">
                      <span class="fact__label">{t("package.skills")}</span>
                      <span class="fact__value">{skill.name}</span>
                    </div>
                    <Show when={skill.description}>
                      {(description) => <p class="library__description">{description()}</p>}
                    </Show>
                  </div>
                </div>
              </div>
            )}
          </For>
        </Show>
      </section>

      <Show when={view().skipped.length > 0}>
        <section class="library__group" data-group="skipped" aria-label={t("package.skipped")}>
          <div class="library__head">
            <h2>{t("package.skipped")}</h2>
          </div>
          <ul class="package-detail__skipped">
            <For each={view().skipped}>{(line) => <li class="muted mono">{line}</li>}</For>
          </ul>
        </section>
      </Show>
    </div>
  );
}
