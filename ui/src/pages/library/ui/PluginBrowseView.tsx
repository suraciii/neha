import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type { IndexEntryView, InstalledPackage, PackageBrowseView } from "@/shared/api";
import { t } from "@/shared/i18n";
import { createMediaQuery } from "@/shared/lib/viewport";
import Button from "@/shared/ui/Button";
import FilterChip from "@/shared/ui/FilterChip";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import SegmentedControl from "@/shared/ui/SegmentedControl";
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

  function noMatch(): boolean {
    if (!filtersActive() || !props.packagesLoaded || props.hasAddedResults) return false;
    return (props.data?.packages ?? []).length > 0 && entries().length === 0;
  }

  function clearSearch() {
    change({ query: "" });
    queueMicrotask(() => searchInput?.focus());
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
            <span class="browse__action browse__action--status">
              {t("plugins.updateAvailable")}
            </span>
          }
        >
          <button
            class="browse__action"
            type="button"
            data-browse-action="update"
            aria-label={`${t("plugins.update")} ${displayName(entry)}`}
            disabled={props.busy}
            onClick={() => run(() => props.onUpdate(entry))}
          >
            {t("plugins.update")}
          </button>
        </Show>
      );
    }
    const installed = () => entry.installed || installedNames().has(entry.name);
    return (
      <Show
        when={installed()}
        fallback={
          <Show when={props.isAdmin && props.packagesLoaded}>
            <button
              class="browse__action"
              type="button"
              data-browse-action="add"
              aria-label={`${t("plugins.add")} ${displayName(entry)}`}
              disabled={props.busy}
              onClick={() => run(() => props.onInstall(entry))}
            >
              {t("plugins.add")}
            </button>
          </Show>
        }
      >
        <span class="browse__action browse__action--status">
          <Icon name="check" size="sm" />
          {t("browse.installed")}
        </span>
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
        <p class="banner banner--error" role="alert">
          <Icon name="alert" size="sm" />
          {props.error}
        </p>
      </Show>
      <Show when={!props.packagesLoaded && !props.busy}>
        <p class="banner banner--error" role="alert">
          <Icon name="alert" size="sm" />
          {t("plugins.install.unconfirmed")}
        </p>
      </Show>

      <Show when={!props.isAdmin}>
        <p class="library__member-note">{t("plugins.memberNote")}</p>
      </Show>

      <div class="browse__toolbar">
        <div class="browse__searchbox">
          <Icon name="search" class="browse__search-icon" />
          <input
            ref={(element) => {
              searchInput = element;
            }}
            class="browse__input"
            name="browse_search"
            type="search"
            autocomplete="off"
            spellcheck={false}
            aria-label={t("browse.search")}
            placeholder={searchPlaceholder()}
            value={query()}
            onInput={(event) => change({ query: event.currentTarget.value })}
            onKeyDown={(event) => {
              if (event.key !== "Escape" || event.currentTarget.value === "") return;
              event.preventDefault();
              clearSearch();
            }}
          />
          <Show when={query() !== ""}>
            <button
              class="browse__clear"
              type="button"
              aria-label={t("browse.search.clear")}
              title={t("browse.search.clear")}
              onClick={clearSearch}
            >
              <Icon name="x" size="sm" />
            </button>
          </Show>
          <Show when={query() === ""}>
            <span class="browse__shortcut" aria-hidden="true">
              /
            </span>
          </Show>
        </div>
        <button
          class="btn btn--quiet browse__manual"
          type="button"
          data-plugins-manual-add
          onClick={props.onManualAdd}
        >
          <Icon name="plus" size="sm" />
          {t("plugins.manual.add")}
        </button>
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
            <label
              class={`browse__more${hiddenChoice() === undefined ? "" : " is-active"}`}
              data-browse-more
            >
              <span>{hiddenChoice()?.label ?? t("browse.more")}</span>
              <Icon name="chevron-down" size="sm" />
              <select
                class="browse__more-select"
                aria-label={t("browse.moreCategories")}
                value={hiddenChoice()?.value ?? ""}
                onChange={(event) => change({ category: event.currentTarget.value })}
              >
                <option value="" disabled>
                  {t("browse.more")}
                </option>
                <For each={hiddenCategories()}>
                  {(choice) => <option value={choice.value}>{choice.label}</option>}
                </For>
              </select>
            </label>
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
                      <p class="browse__index-warning">
                        <Icon name="alert" size="sm" />
                        <span>
                          <span>{t("browse.index.unavailable")}</span>{" "}
                          <span class="mono browse__index-url">{index.url}</span>
                          <Show when={index.error}>{(error) => <span> {error()}</span>}</Show>
                        </span>
                      </p>
                    )}
                  </For>
                </div>
              </Show>

              <Show when={data().truncated}>
                <p class="browse__truncated">{t("browse.truncated")}</p>
              </Show>
              <Show when={indexes().length === 0}>
                <p class="muted browse__empty">{t("browse.empty.indexes")}</p>
              </Show>
              <Show when={indexes().length > 0 && packages().length === 0}>
                <p class="muted browse__empty">{t("browse.empty")}</p>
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
                <div class="browse__no-match">
                  <p class="browse__no-match-title">
                    {query().trim() === ""
                      ? t("browse.empty.filter")
                      : t("browse.empty.search", { query: query().trim() })}
                  </p>
                  <Button variant="quiet" size="sm" onClick={resetFilters}>
                    {t("browse.filter.clear")}
                  </Button>
                </div>
              </Show>
            </>
          );
        }}
      </Show>

      <Show when={props.data === null && props.loading}>
        <p class="muted library__loading">{t("library.loading")}</p>
      </Show>
    </div>
  );
}
