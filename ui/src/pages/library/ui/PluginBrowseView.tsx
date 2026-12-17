import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type {
  DirectoryEntryView,
  DirectorySearchView,
  IndexEntryView,
  InstalledPackage,
  PackageBrowseView,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { createMediaQuery } from "@/shared/lib/viewport";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import { Input, Select } from "@/shared/ui/Field";
import FilterChip from "@/shared/ui/FilterChip";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import SearchInput from "@/shared/ui/SearchInput";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { LoadingState } from "@/shared/ui/Spinner";
import StatePill from "@/shared/ui/StatePill";
import {
  type BrowseFilter,
  browseFilterStart,
  isBuiltinBrowseEntry,
  matchesBrowseFilter,
} from "../model/browseFilter";
import { categoryLabel, packageDescription, packageName } from "../model/text";
import "./PluginBrowseView.css";

export interface PluginBrowseViewProps {
  data: PackageBrowseView | null;
  loading: boolean;
  busy: boolean;
  error: string | null;
  isAdmin: boolean;
  packagesLoaded: boolean;
  installed: InstalledPackage[];
  hasAddedResults: boolean;
  onRefresh: () => Promise<void>;
  onManualAdd: () => void;
  onDetails: (entry: IndexEntryView) => Promise<void>;
  onInstall: (entry: IndexEntryView) => Promise<void>;
  onUpdate: (entry: IndexEntryView) => Promise<void>;
  directory: DirectorySearchView | null;
  directoryBusy: boolean;
  directoryError: string | null;
  onDirectorySearch: (query: string) => Promise<void>;
  onDirectoryOpen: (entry: DirectoryEntryView) => Promise<void>;
  filter: BrowseFilter;
  onFilter: (filter: BrowseFilter) => void;
}

interface CategoryChoice {
  value: string;
  label: string;
}

function run(action: () => Promise<void>) {
  void action().catch(() => undefined);
}

// Discover is a continuous directory: one list of borderless rows in two
// columns on a wide screen and one on a phone. Installed packages leave the
// directory once the installed list is known; an update stays because it is
// still an action here. The search and filters survive a preview because
// LibraryPage owns the filter, and Added narrows the same list by it.
export default function PluginBrowseView(props: PluginBrowseViewProps) {
  let searchInput: HTMLInputElement | undefined;
  let root: HTMLDivElement | undefined;

  // The directory is two columns on the wide surface. The category row keeps
  // every whole chip its width holds and folds the rest behind More, so a long
  // label is never clipped and no category hides outside reach.
  const compact = createMediaQuery("(max-width: 560px)");
  // Show every chip until the first measurement lands, so an engine without
  // layout still renders the full choice and the browser only shrinks to fit.
  const [visibleCount, setVisibleCount] = createSignal(Number.POSITIVE_INFINITY);
  const [measureTick, setMeasureTick] = createSignal(0);
  const [directorySearchOpen, setDirectorySearchOpen] = createSignal(false);
  const [directoryQuery, setDirectoryQuery] = createSignal("");
  let directoryInput: HTMLInputElement | undefined;
  let categoryWrap: HTMLDivElement | undefined;
  let measureRow: HTMLDivElement | undefined;
  const searchPlaceholder = () => (compact() ? t("browse.search") : t("browse.search.placeholder"));

  const query = () => props.filter.query;
  const source = () => props.filter.source;
  const category = () => props.filter.category;
  const change = (next: Partial<BrowseFilter>) => props.onFilter({ ...props.filter, ...next });
  const resetFilters = () => {
    props.onFilter({ ...browseFilterStart });
    queueMicrotask(() => searchInput?.focus());
  };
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

  function entries(): IndexEntryView[] {
    return (props.data?.packages ?? []).filter((entry) => {
      if (props.packagesLoaded && installedNames().has(entry.name) && !entry.update_available) {
        return false;
      }
      return matchesBrowseFilter(entry, props.data, props.filter);
    });
  }

  function categories(): CategoryChoice[] {
    const values = new Map<string, CategoryChoice>();
    for (const entry of props.data?.packages ?? []) {
      const value = entry.category?.trim() ?? "";
      if (value !== "" && !values.has(value)) {
        values.set(value, { value, label: categoryLabel(value) });
      }
    }
    return [...values.values()];
  }

  function visibleCategories(): CategoryChoice[] {
    return categories().slice(0, visibleCount());
  }

  function hiddenCategories(): CategoryChoice[] {
    return categories().slice(visibleCount());
  }

  function hiddenChoice(): CategoryChoice | undefined {
    return hiddenCategories().find((choice) => choice.value === category());
  }

  // Measure the labels in the chip styles, then keep only the whole chips that
  // fit beside All and, when some remain, More.
  createEffect(
    () => {
      // Reading the labels and the tick keeps a locale or width change here.
      const labels = categories().map((choice) => choice.label);
      return { labels, tick: measureTick() };
    },
    () => {
      const measure = () => {
        if (categoryWrap === undefined || measureRow === undefined) return;
        const measured = [...measureRow.querySelectorAll<HTMLElement>("[data-measure]")];
        const all = measured.shift();
        if (all === undefined) return;
        // More shows the selected category when one of its choices is hidden, so
        // budget the widest label it can show, not just the word More.
        const moreWidth = Math.max(
          0,
          ...[...measureRow.querySelectorAll<HTMLElement>("[data-more-measure]")].map(
            (element) => element.offsetWidth,
          ),
        );
        const available = categoryWrap.clientWidth;
        // A layout engine that cannot measure (the test DOM) follows the phone
        // breakpoint; the browser measures at its real width.
        if (typeof ResizeObserver === "undefined" || available === 0) {
          setVisibleCount(compact() ? 0 : measured.length);
          return;
        }
        const gap = 8;
        const widthFor = (count: number) => {
          let width = all.offsetWidth;
          for (let index = 0; index < count; index += 1) {
            width += gap + (measured[index]?.offsetWidth ?? 0);
          }
          return width;
        };
        let count = measured.length;
        while (count > 0 && widthFor(count) > available) count -= 1;
        if (count < measured.length) {
          while (count > 0 && widthFor(count) + gap + moreWidth > available) count -= 1;
        }
        setVisibleCount(count);
      };
      measure();
      // Refs assigned after this effect get one more try before the browser's
      // resize and font observers take over.
      queueMicrotask(measure);
    },
  );

  createEffect(
    () => undefined,
    () => {
      if (categoryWrap === undefined || typeof ResizeObserver === "undefined") return;
      const observer = new ResizeObserver(() => setMeasureTick((tick) => tick + 1));
      observer.observe(categoryWrap);
      void document.fonts?.ready.then(() => setMeasureTick((tick) => tick + 1));
      return () => observer.disconnect();
    },
  );

  function hasRemote(): boolean {
    return (props.data?.packages ?? []).some((entry) => !isBuiltinBrowseEntry(entry, props.data));
  }

  // Only the official index gets product branding. A same-name package from
  // another index keeps the name and description its manifest states.
  function displayName(entry: IndexEntryView): string {
    return isBuiltinBrowseEntry(entry, props.data) ? packageName(entry.name) : entry.name;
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
  // the page.
  function submitDirectorySearch(event: SubmitEvent) {
    event.preventDefault();
    if (props.directoryBusy || !directoryReady()) return;
    void props.onDirectorySearch(directoryQuery().trim()).catch(() => undefined);
  }

  function verificationTone(entry: DirectoryEntryView): "first-party" | "official" | "community" {
    if (entry.first_party) return "first-party";
    return entry.official ? "official" : "community";
  }

  function verificationLabel(entry: DirectoryEntryView): string {
    if (entry.first_party) return t("plugins.directory.verified");
    return entry.official ? t("plugins.directory.official") : t("plugins.directory.community");
  }

  function directoryRow(entry: DirectoryEntryView) {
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
          data-directory-badge={verificationTone(entry)}
          tone={entry.first_party ? "success" : entry.official ? "subtle" : "neutral"}
          icon={entry.first_party ? "shield" : "globe"}
        >
          {verificationLabel(entry)}
        </Badge>
      </span>
    );
    return (
      <article
        class="browse__item browse__item--directory"
        data-directory-entry={entry.mcp_url}
        data-directory-name={entry.name}
        data-directory-verification={verificationTone(entry)}
      >
        <Show
          when={props.isAdmin}
          fallback={
            <div class="browse__open browse__open--static">
              {glyph}
              {copy}
            </div>
          }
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
        </Show>
        <div class="browse__actions">
          <Show when={entry.auth_required}>
            <StatePill
              class="browse__action"
              state="attention"
              label={t("plugins.connection.authRequired")}
            />
          </Show>
          <Show when={props.isAdmin}>
            <Button
              variant="soft"
              size="sm"
              class="browse__action"
              data-directory-preview={entry.mcp_url}
              ariaLabel={`${t("plugins.directory.review")} ${entry.name}`}
              disabled={props.busy || props.directoryBusy}
              onClick={() => run(() => props.onDirectoryOpen(entry))}
            >
              {t("plugins.directory.review")}
            </Button>
          </Show>
        </div>
      </article>
    );
  }

  function noMatch(): boolean {
    if (!filtersActive() || !props.packagesLoaded || props.hasAddedResults) return false;
    return (props.data?.packages ?? []).length > 0 && entries().length === 0;
  }

  createEffect(
    () => true,
    () => {
      // `/` is the field's shortcut while this surface owns focus. A press in
      // another field belongs to that field, an IME composition keeps its key,
      // and a browser shortcut with a modifier stays with the browser.
      const onShortcut = (event: KeyboardEvent) => {
        if (event.defaultPrevented || event.isComposing || event.keyCode === 229) return;
        if (event.key !== "/" || event.metaKey || event.ctrlKey || event.altKey) return;
        const active = document.activeElement;
        const surface = root?.closest<HTMLElement>("[data-focus-owner]") ?? root;
        const ownsFocus =
          active === null ||
          active === document.body ||
          active === document.documentElement ||
          surface?.contains(active);
        if (!ownsFocus) return;
        if (
          active instanceof HTMLElement &&
          active.closest("input, textarea, select, [contenteditable='true']") !== null
        ) {
          return;
        }
        event.preventDefault();
        searchInput?.focus();
      };
      window.addEventListener("keydown", onShortcut);
      return () => window.removeEventListener("keydown", onShortcut);
    },
  );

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
            disabled={props.busy}
            onClick={() => run(() => props.onUpdate(entry))}
          >
            {t("plugins.update")}
          </Button>
        </Show>
      );
    }
    const installed = () => entry.installed || installedNames().has(entry.name);
    return (
      <Show
        when={installed()}
        fallback={
          <Show when={props.isAdmin && props.packagesLoaded}>
            <Button
              variant="soft"
              size="sm"
              class="browse__action"
              data-browse-action="add"
              ariaLabel={`${t("plugins.add")} ${displayName(entry)}`}
              disabled={props.busy}
              onClick={() => run(() => props.onInstall(entry))}
            >
              {t("plugins.add")}
            </Button>
          </Show>
        }
      >
        <StatePill class="browse__action" state="connected" label={t("browse.installed")} />
      </Show>
    );
  }

  function entryRow(entry: IndexEntryView) {
    const builtin = () => isBuiltinBrowseEntry(entry, props.data);
    const description = () =>
      builtin() ? packageDescription(entry.name, entry.description) : entry.description;
    return (
      <article
        class="browse__item"
        data-browse-index={entry.index}
        data-browse-name={entry.name}
        data-browse-source={builtin() ? "builtin" : "remote"}
        data-browse-category={entry.category?.trim() ?? ""}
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
            <Show when={description()}>
              {(text) => <span class="browse__description">{text()}</span>}
            </Show>
          </span>
        </button>
        <div class="browse__actions">{action(entry)}</div>
      </article>
    );
  }

  return (
    <div
      ref={(element) => {
        root = element;
      }}
      class="library browse"
      data-plugins-tab="discover"
    >
      <Show when={props.error}>
        <Banner tone="error" role="alert">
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

      <div class="browse__toolbar">
        <SearchInput
          ref={(element) => {
            searchInput = element;
          }}
          class="browse__search"
          name="browse_search"
          spellcheck={false}
          ariaLabel={t("browse.search")}
          placeholder={searchPlaceholder()}
          clearLabel={t("browse.search.clear")}
          shortcut="/"
          value={query()}
          onInput={(value) => change({ query: value })}
        />
        <Button
          variant="quiet"
          class="browse__manual"
          data-plugins-manual-add=""
          onClick={props.onManualAdd}
        >
          <Icon name="plus" size="sm" />
          {t("plugins.manual.add")}
        </Button>
      </div>

      <div class="browse__filters">
        <div
          class="browse__category-wrap"
          ref={(element) => {
            categoryWrap = element;
          }}
        >
          <Show when={categories().length > 0}>
            {/* biome-ignore lint/a11y/useSemanticElements: these are filter chips, not a form fieldset. */}
            <div
              class="chips browse__categories"
              role="group"
              aria-label={t("plugins.filters.category")}
            >
              <FilterChip active={category() === "all"} onClick={() => change({ category: "all" })}>
                <span class="browse__chip-label">{t("plugins.category.all")}</span>
              </FilterChip>
              <For each={visibleCategories()}>
                {(choice) => (
                  <FilterChip
                    active={category() === choice.value}
                    onClick={() => change({ category: choice.value })}
                  >
                    <span class="browse__chip-label">{choice.label}</span>
                  </FilterChip>
                )}
              </For>
            </div>
          </Show>
          <Show when={hiddenCategories().length > 0}>
            <div
              class={`browse__more${hiddenChoice() === undefined ? "" : " is-active"}`}
              data-browse-more
            >
              <span>{hiddenChoice()?.label ?? t("browse.more")}</span>
              <Icon name="chevron-down" size="sm" />
              <Select
                id="browse-more-categories"
                class="browse__more-select"
                ariaLabel={t("browse.moreCategories")}
                value={hiddenChoice()?.value ?? ""}
                onChange={(event) => change({ category: event.currentTarget.value })}
              >
                <option value="" disabled>
                  {t("browse.more")}
                </option>
                <For each={hiddenCategories()}>
                  {(choice) => <option value={choice.value}>{choice.label}</option>}
                </For>
              </Select>
            </div>
          </Show>
          <div
            class="browse__measure"
            aria-hidden="true"
            ref={(element) => {
              measureRow = element;
            }}
          >
            <span class="chip chip--button" data-measure>
              {t("plugins.category.all")}
            </span>
            <For each={categories()}>
              {(choice) => (
                <span class="chip chip--button" data-measure>
                  {choice.label}
                </span>
              )}
            </For>
            <span class="browse__more" data-more-measure>
              <span>{t("browse.more")}</span>
              <Icon name="chevron-down" size="sm" />
            </span>
            <For each={categories()}>
              {(choice) => (
                <span class="browse__more" data-more-measure>
                  <span>{choice.label}</span>
                  <Icon name="chevron-down" size="sm" />
                </span>
              )}
            </For>
          </div>
        </div>
        <IconButton
          icon="repeat"
          label={t("browse.refresh")}
          class="browse__refresh"
          disabled={props.busy}
          onClick={() => run(props.onRefresh)}
        />
      </div>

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
              <div class="field browse__directory-field">
                <label class="field__label" for="browse-directory-search">
                  {t("plugins.directory.queryLabel")}
                </label>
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
                <span
                  class="field__hint"
                  data-directory-hint={directoryTooShort() ? "short" : "ready"}
                >
                  {directoryTooShort()
                    ? t("plugins.directory.min")
                    : t("plugins.directory.privacy")}
                </span>
              </div>
              <Button
                variant="primary"
                size="sm"
                type="submit"
                data-directory-submit=""
                disabled={props.directoryBusy || !directoryReady()}
              >
                {props.directoryBusy ? t("plugins.directory.busy") : t("plugins.directory.submit")}
              </Button>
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
                  <p class="library__member-note">{t("plugins.directory.memberNote")}</p>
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
                <SegmentedControl<"all" | "builtin" | "remote">
                  class="browse__source"
                  label={t("plugins.filters.source")}
                  value={source()}
                  items={[
                    { value: "all", label: t("plugins.source.all") },
                    { value: "builtin", label: t("plugins.source.builtin") },
                    { value: "remote", label: t("plugins.source.remote") },
                  ]}
                  onChange={(next) => change({ source: next })}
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
                    <Button variant="ghost" size="sm" class="browse__reset" onClick={resetFilters}>
                      {t("browse.filter.clear")}
                    </Button>
                  </Show>
                </div>
                <div class="browse__list">
                  <For each={entries()}>{(entry) => entryRow(entry)}</For>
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
                    <Button variant="quiet" size="sm" onClick={resetFilters}>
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
