import { createMemo, createSignal, For, Show } from "solid-js";
import type {
  DirectoryEntryView,
  DirectorySearchView,
  IndexEntryView,
  InstalledPlugin,
  PluginBrowseView as PluginBrowseData,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { LoadingState } from "@/shared/ui/Spinner";
import StatePill from "@/shared/ui/StatePill";
import {
  type BrowseFilter,
  type BrowseSource,
  isBuiltinBrowseEntry,
  matchesBrowseFilter,
  orderBrowseEntries,
} from "../model/browseFilter";
import { directoryVerification, directoryVerificationKey } from "../model/directory";
import { packageDescription, packageName } from "../model/text";
import "./PluginBrowseView.css";

export interface PluginBrowseViewProps {
  data: PluginBrowseData | null;
  loading: boolean;
  busy: boolean;
  installingEntry?: string | null;
  error: string | null;
  onRetryError?: () => void;
  isAdmin: boolean;
  packagesLoaded: boolean;
  installed: InstalledPlugin[];
  hasAddedResults: boolean;
  onDetails: (entry: IndexEntryView) => Promise<void>;
  onInstall: (entry: IndexEntryView) => Promise<void>;
  onUpdate: (entry: IndexEntryView) => Promise<void>;
  directory: DirectorySearchView | null;
  directoryBusy: boolean;
  directoryError: string | null;
  onDirectorySearch: (query: string) => Promise<void>;
  onDirectoryOpen: (entry: DirectoryEntryView) => Promise<void>;
  filter: BrowseFilter;
  onSource: (source: BrowseSource) => void;
  onClearFilters: () => void;
}

function run(action: () => Promise<void>) {
  void action().catch(() => undefined);
}

// Discover is the directory's own list. The shared toolbar above this view
// owns search, the view tabs, and the category filter; this view states the
// sources, the public directory search, and the rows. Installed packages stay
// out of the default list; one with an update stays because it is still an
// action here, and installed matches join a quiet "Installed" section while a
// filter is active so the reader can still open them.
export default function PluginBrowseView(props: PluginBrowseViewProps) {
  const [directorySearchOpen, setDirectorySearchOpen] = createSignal(false);
  const [directoryQuery, setDirectoryQuery] = createSignal("");
  let directoryInput: HTMLInputElement | undefined;

  const query = () => props.filter.query;
  const source = () => props.filter.source;
  const category = () => props.filter.category;
  const changeSource = (next: BrowseSource) => props.onSource(next);
  const filtersActive = () => query().trim() !== "" || source() !== "all" || category() !== "all";
  const directoryKind = () => {
    const kind = props.data?.public_directory_kind;
    return kind === undefined || kind === null || kind === "" ? null : kind;
  };
  const directoryEnabled = () => directoryKind() !== null;
  const directoryQueryLength = () => [...directoryQuery().trim()].length;
  const directoryReady = () => directoryQueryLength() >= 3;
  const directoryTooShort = () => directoryQueryLength() > 0 && !directoryReady();

  const installedNames = createMemo(() => new Set(props.installed.map((pkg) => pkg.name)));

  function isInstalled(entry: IndexEntryView): boolean {
    return (props.packagesLoaded && installedNames().has(entry.name)) || entry.installed;
  }

  function matchingEntries(): IndexEntryView[] {
    return (props.data?.packages ?? []).filter((entry) =>
      matchesBrowseFilter(entry, props.data, props.filter),
    );
  }

  function entries(): IndexEntryView[] {
    return orderBrowseEntries(
      matchingEntries().filter((entry) => !isInstalled(entry) || entry.update_available),
      props.data,
    );
  }

  function installedMatches(): IndexEntryView[] {
    if (!filtersActive()) return [];
    return orderBrowseEntries(
      matchingEntries().filter((entry) => isInstalled(entry) && !entry.update_available),
      props.data,
    );
  }

  function hasRemote(): boolean {
    return (props.data?.packages ?? []).some((entry) => !isBuiltinBrowseEntry(entry, props.data));
  }

  // Only the official index gets product branding. A same-name package from
  // another index keeps the name and description its manifest states.
  function displayName(entry: IndexEntryView): string {
    return isBuiltinBrowseEntry(entry, props.data) ? packageName(entry.name) : entry.name;
  }

  function description(entry: IndexEntryView): string | null {
    return isBuiltinBrowseEntry(entry, props.data)
      ? packageDescription(entry.name, entry.description)
      : entry.description;
  }

  function unavailable() {
    return (props.data?.indexes ?? []).filter((index) => index.state !== "ready");
  }

  function openDirectorySearch() {
    setDirectorySearchOpen(true);
    queueMicrotask(() => directoryInput?.focus());
  }

  // The directory is searched only when the reader asks: typing keeps the
  // query local, and a query shorter than the directory's minimum never leaves
  // the page. No ordinary list filter ever reaches the public directory.
  function submitDirectorySearch(event: SubmitEvent) {
    event.preventDefault();
    if (props.directoryBusy || !directoryReady()) return;
    void props.onDirectorySearch(directoryQuery().trim()).catch(() => undefined);
  }

  function directoryRow(entry: DirectoryEntryView) {
    const verification = directoryVerification(entry);
    const glyph = (
      <span class="browse__glyph" aria-hidden="true">
        <Icon name={entry.first_party ? "shield" : "globe"} />
      </span>
    );
    const copy = (
      <span class="browse__copy">
        <span class="browse__name">{entry.name}</span>
        <Show when={entry.description}>
          {(text) => <span class="browse__description">{text()}</span>}
        </Show>
        <Badge
          class="browse__verification"
          data-directory-badge={verification}
          tone={entry.first_party ? "success" : entry.official ? "subtle" : "neutral"}
          icon={entry.first_party ? "shield" : "globe"}
        >
          {t(directoryVerificationKey(entry))}
        </Badge>
      </span>
    );
    return (
      <article
        class="browse__item browse__item--directory"
        data-directory-entry={entry.mcp_url}
        data-directory-name={entry.name}
        data-directory-verification={verification}
      >
        <button
          class="browse__open"
          type="button"
          data-directory-open={entry.mcp_url}
          onClick={() => run(() => props.onDirectoryOpen(entry))}
        >
          {glyph}
          {copy}
        </button>
        <div class="browse__actions">
          <Show when={entry.auth_required}>
            <StatePill
              class="browse__action"
              state="attention"
              label={t("plugins.connection.authRequired")}
            />
          </Show>
          <Button
            variant="soft"
            size="sm"
            class="browse__action"
            data-directory-preview={entry.mcp_url}
            ariaLabel={`${t(props.isAdmin ? "plugins.directory.review" : "plugins.directory.preview")} ${entry.name}`}
            disabled={props.busy || props.directoryBusy}
            onClick={() => run(() => props.onDirectoryOpen(entry))}
          >
            {t(props.isAdmin ? "plugins.directory.review" : "plugins.directory.preview")}
          </Button>
        </div>
      </article>
    );
  }

  function noMatch(): boolean {
    if (!filtersActive() || !props.packagesLoaded || props.hasAddedResults) return false;
    return (
      (props.data?.packages ?? []).length > 0 &&
      entries().length === 0 &&
      installedMatches().length === 0
    );
  }

  function action(entry: IndexEntryView) {
    if (entry.update_available) {
      return (
        <Show
          when={props.isAdmin}
          fallback={
            <StatePill
              class="browse__action"
              state="attention"
              label={t("plugins.updateAvailable")}
            />
          }
        >
          <Button
            variant="soft"
            size="sm"
            class="browse__action"
            data-browse-action="update"
            ariaLabel={`${t("plugins.update")} ${displayName(entry)}`}
            disabled={props.busy || !props.packagesLoaded}
            onClick={() => run(() => props.onUpdate(entry))}
          >
            {t("plugins.update")}
          </Button>
        </Show>
      );
    }
    if (isInstalled(entry)) {
      return (
        <span class="browse__chevron" aria-hidden="true">
          <Icon name="chevron-right" size="sm" />
        </span>
      );
    }
    const installingThis = () => props.installingEntry === `${entry.index}:${entry.name}`;
    return (
      <Show when={props.isAdmin && props.packagesLoaded}>
        <Button
          variant="soft"
          size="sm"
          class="browse__action"
          data-browse-action="install"
          ariaLabel={`${t("plugin.install")} ${displayName(entry)}`}
          loading={installingThis()}
          disabled={props.busy || props.installingEntry != null}
          onClick={() => run(() => props.onInstall(entry))}
        >
          {installingThis() ? t("plugin.installing") : t("plugin.install")}
        </Button>
      </Show>
    );
  }

  function entryRow(entry: IndexEntryView) {
    return (
      <article
        class="browse__item"
        data-browse-index={entry.index}
        data-browse-name={entry.name}
        data-browse-source={isBuiltinBrowseEntry(entry, props.data) ? "builtin" : "remote"}
        data-browse-category={entry.category?.trim() ?? ""}
        data-browse-installed={isInstalled(entry) ? "true" : undefined}
      >
        <button
          class="browse__open"
          type="button"
          data-browse-open={entry.name}
          onClick={() => run(() => props.onDetails(entry))}
        >
          <Show
            when={entry.icon}
            fallback={
              <span class="browse__glyph" aria-hidden="true">
                <Icon name="server" />
              </span>
            }
          >
            {(icon) => <img class="browse__icon" src={icon()} alt="" />}
          </Show>
          <span class="browse__copy">
            <span class="browse__name">{displayName(entry)}</span>
            <Show when={description(entry)}>
              {(text) => <span class="browse__description">{text()}</span>}
            </Show>
          </span>
        </button>
        <div class="browse__actions">{action(entry)}</div>
      </article>
    );
  }

  return (
    <div class="library browse" data-plugins-tab="discover">
      <Show when={props.error}>
        <Banner
          tone="error"
          role="alert"
          retryLabel={props.onRetryError ? t("common.retry") : undefined}
          retryDisabled={props.busy}
          onRetry={props.onRetryError}
        >
          {props.error}
        </Banner>
      </Show>
      <Show when={!props.packagesLoaded && !props.busy}>
        <Banner tone="error" role="alert">
          {t("plugins.install.unconfirmed")}
        </Banner>
      </Show>

      <Show when={!props.isAdmin}>
        <p class="library__member-note">{t("plugins.memberNote")}</p>
      </Show>

      <Show when={directoryEnabled()}>
        <section
          class="browse__directory"
          data-public-directory={directoryKind() ?? ""}
          aria-label={t("plugins.directory.title")}
        >
          <div class="browse__directory-head">
            <div class="browse__directory-copy">
              <h2>{t("plugins.directory.title")}</h2>
              <p class="muted browse__directory-hint">{t("plugins.directory.hint")}</p>
            </div>
            <Show when={!directorySearchOpen()}>
              <Button
                variant="soft"
                size="sm"
                data-directory-search-toggle=""
                onClick={openDirectorySearch}
              >
                <Icon name="globe" size="sm" />
                {t("plugins.directory.search")}
              </Button>
            </Show>
          </div>
          <Show when={directorySearchOpen()}>
            <form
              class="browse__directory-form"
              data-form="directory-search"
              onSubmit={submitDirectorySearch}
            >
              <Field
                label={t("plugins.directory.queryLabel")}
                forId="browse-directory-search"
                class="browse__directory-field"
              >
                <div class="browse__directory-row">
                  <Input
                    id="browse-directory-search"
                    ref={(element) => {
                      directoryInput = element;
                    }}
                    class="mono"
                    name="directory_search"
                    type="search"
                    autocomplete="off"
                    spellcheck={false}
                    placeholder={t("plugins.directory.placeholder")}
                    value={directoryQuery()}
                    onInput={(event) => setDirectoryQuery(event.currentTarget.value)}
                  />
                  <Button
                    variant="primary"
                    size="md"
                    type="submit"
                    data-directory-submit=""
                    disabled={props.directoryBusy || !directoryReady()}
                  >
                    {props.directoryBusy
                      ? t("plugins.directory.busy")
                      : t("plugins.directory.submit")}
                  </Button>
                </div>
                <span
                  class="field__hint"
                  data-directory-hint={directoryTooShort() ? "short" : "ready"}
                >
                  {directoryTooShort()
                    ? t("plugins.directory.min")
                    : t("plugins.directory.privacy")}
                </span>
              </Field>
            </form>
          </Show>
          <Show when={props.directoryError}>
            {(error) => (
              <Banner tone="error" role="alert">
                {error()}
              </Banner>
            )}
          </Show>
          <Show when={props.directory}>
            {(answer) => (
              <>
                <div class="browse__section-head browse__directory-results-head">
                  <h2>{t("plugins.directory.results")}</h2>
                </div>
                <Show when={!props.isAdmin}>
                  <p class="library__member-note">
                    {t(
                      props.data?.allow_custom_mcp_urls === false
                        ? "plugins.directory.memberNoteAdminOnly"
                        : "plugins.directory.memberNote",
                    )}
                  </p>
                </Show>
                <Show
                  when={answer().entries.length > 0}
                  fallback={
                    <EmptyState
                      class="browse__empty"
                      size="sm"
                      align="start"
                      title={t("plugins.directory.empty")}
                    />
                  }
                >
                  <div class="browse__list browse__directory-list">
                    <For each={answer().entries}>{(entry) => directoryRow(entry)}</For>
                  </div>
                </Show>
                <Show when={answer().truncated}>
                  <p class="browse__truncated">{t("plugins.directory.truncated")}</p>
                </Show>
              </>
            )}
          </Show>
        </section>
      </Show>

      <Show when={props.data}>
        {(data) => {
          // The browse view states the indexes it read and the packages they
          // offer. A Space written before either field answers none, and the
          // section shows the empty state it already has instead of reading
          // `.length` off nothing.
          const indexes = () => data().indexes ?? [];
          const packages = () => data().packages ?? [];
          return (
            <>
              <Show when={hasRemote()}>
                <SegmentedControl<BrowseSource>
                  class="browse__source"
                  label={t("plugins.filters.source")}
                  value={source()}
                  items={[
                    { value: "all", label: t("plugins.source.all") },
                    { value: "builtin", label: t("plugins.source.builtin") },
                    { value: "remote", label: t("plugins.source.remote") },
                  ]}
                  onChange={changeSource}
                />
              </Show>

              <Show when={unavailable().length > 0}>
                <div class="browse__indexes">
                  <For each={unavailable()}>
                    {(index) => (
                      <Banner tone="warning" class="browse__index-warning">
                        <span>
                          <span>{t("browse.index.unavailable")}</span>{" "}
                          <span class="mono browse__index-url">{index.url}</span>
                          <Show when={index.error}>{(error) => <span> {error()}</span>}</Show>
                        </span>
                      </Banner>
                    )}
                  </For>
                </div>
              </Show>

              <Show when={data().truncated}>
                <p class="browse__truncated">{t("browse.truncated")}</p>
              </Show>
              <Show when={indexes().length === 0}>
                <EmptyState
                  class="browse__empty"
                  size="sm"
                  align="start"
                  title={t("browse.empty.indexes")}
                />
              </Show>
              <Show when={indexes().length > 0 && packages().length === 0}>
                <EmptyState
                  class="browse__empty"
                  size="sm"
                  align="start"
                  title={t("browse.empty")}
                />
              </Show>

              <Show when={entries().length > 0}>
                <div class="browse__section-head">
                  <h2>{t("plugins.tab.discover")}</h2>
                  <Show when={filtersActive()}>
                    <Button
                      variant="ghost"
                      size="sm"
                      class="browse__reset"
                      onClick={props.onClearFilters}
                    >
                      {t("browse.filter.clear")}
                    </Button>
                  </Show>
                </div>
                <div class="browse__list">
                  <For each={entries()}>{(entry) => entryRow(entry)}</For>
                </div>
              </Show>

              <Show when={installedMatches().length > 0}>
                <div class="browse__section-head browse__installed-head">
                  <h2>{t("plugins.tab.added")}</h2>
                  <Show when={filtersActive()}>
                    <Button
                      variant="ghost"
                      size="sm"
                      class="browse__reset"
                      onClick={props.onClearFilters}
                    >
                      {t("browse.filter.clear")}
                    </Button>
                  </Show>
                </div>
                <div class="browse__list">
                  <For each={installedMatches()}>{(entry) => entryRow(entry)}</For>
                </div>
              </Show>

              <Show when={noMatch()}>
                <EmptyState
                  class="browse__no-match"
                  align="start"
                  live
                  title={
                    query().trim() === ""
                      ? t("browse.empty.filter")
                      : t("browse.empty.search", { query: query().trim() })
                  }
                  action={
                    <Button variant="quiet" size="sm" onClick={props.onClearFilters}>
                      {t("browse.filter.clear")}
                    </Button>
                  }
                />
              </Show>
            </>
          );
        }}
      </Show>

      <Show when={props.data === null && props.loading}>
        <LoadingState class="library__loading" label={t("library.loading")} />
      </Show>
    </div>
  );
}
