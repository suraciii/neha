import { For, Show } from "solid-js";
import type { IndexEntryView, PackageBrowseView } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import type { BrowseFilter } from "../model/browseFilter";
import { categoryLabel, packageDescription } from "../model/text";

export interface PluginBrowseViewProps {
  data: PackageBrowseView | null;
  loading: boolean;
  busy: boolean;
  error: string | null;
  isAdmin: boolean;
  packagesLoaded: boolean;
  onRefresh: () => Promise<void>;
  onDetails: (entry: IndexEntryView) => Promise<void>;
  onInstall: (entry: IndexEntryView) => Promise<void>;
  onUpdate: (entry: IndexEntryView) => Promise<void>;
  filter: BrowseFilter;
  onFilter: (filter: BrowseFilter) => void;
}

interface CategoryGroup {
  value: string;
  label: string;
  entries: IndexEntryView[];
}

interface CategoryChoice {
  value: string;
  label: string;
}

function matches(entry: IndexEntryView, needle: string): boolean {
  if (needle === "") return true;
  return [
    entry.name,
    entry.description ?? "",
    packageDescription(entry.name, entry.description) ?? "",
    categoryLabel(entry.category),
    ...entry.keywords,
  ].some((field) => field.toLowerCase().includes(needle));
}

function builtin(data: PackageBrowseView | null, entry: IndexEntryView): boolean {
  // An older Space may answer the browse view without its indexes; the entry
  // then has no built-in source rather than a failing read.
  return (data?.indexes?.[entry.index]?.url ?? null) === "builtin://official";
}

// Discover searches the names, descriptions, and keywords the indexes state.
// Source and category chips narrow the same hairline list; the built-in index
// always arrives first, as the Space answers it.
export default function PluginBrowseView(props: PluginBrowseViewProps) {
  const query = () => props.filter.query;
  const source = () => props.filter.source;
  const category = () => props.filter.category;
  const change = (next: Partial<BrowseFilter>) => props.onFilter({ ...props.filter, ...next });
  const needle = () => query().trim().toLowerCase();

  function shown(): IndexEntryView[] {
    const text = needle();
    return (props.data?.packages ?? []).filter((entry) => {
      if (source() === "builtin" && !builtin(props.data, entry)) return false;
      if (source() === "remote" && builtin(props.data, entry)) return false;
      if (category() !== "all" && (entry.category?.trim() ?? "") !== category()) return false;
      return matches(entry, text);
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

  function hasRemote(): boolean {
    return (props.data?.packages ?? []).some((entry) => !builtin(props.data, entry));
  }

  function groups(): CategoryGroup[] {
    const byLabel = new Map<string, CategoryGroup>();
    for (const entry of shown()) {
      const value = entry.category?.trim() ?? "";
      let group = byLabel.get(value);
      if (!group) {
        group = { value, label: categoryLabel(value), entries: [] };
        byLabel.set(value, group);
      }
      group.entries.push(entry);
    }
    return [...byLabel.values()];
  }

  function unavailable() {
    return (props.data?.indexes ?? []).filter((index) => index.state !== "ready");
  }

  function run(action: () => Promise<void>) {
    void action().catch(() => undefined);
  }

  function entryCard(entry: IndexEntryView) {
    const official = () => builtin(props.data, entry);
    return (
      <div
        class="plugin-card"
        data-browse-index={entry.index}
        data-browse-name={entry.name}
        data-browse-source={official() ? "builtin" : "remote"}
      >
        <div class="plugin-card__head">
          <Show
            when={entry.icon}
            fallback={
              <span class="plugin-row__glyph" aria-hidden="true">
                <Icon name="server" size="md" />
              </span>
            }
          >
            {(icon) => <img class="plugin-row__icon" src={icon()} alt="" />}
          </Show>
          <div class="plugin-card__text">
            <div class="library__name">
              <button
                class="plugin-row__name"
                type="button"
                data-browse-open={entry.name}
                onClick={() => run(() => props.onDetails(entry))}
              >
                <span class="plugin-row__name-text">{entry.name}</span>
              </button>
              <Show
                when={entry.installed_version}
                fallback={
                  <Show when={entry.version}>
                    {(version) => <span class="mono plugin-version">{version()}</span>}
                  </Show>
                }
              >
                {(installed) => (
                  <>
                    <span class="mono plugin-version">{installed()}</span>
                    <Show when={entry.update_available ? entry.version : null}>
                      {(version) => (
                        <>
                          <span class="plugin-version__arrow">→</span>
                          <span class="mono plugin-version">{version()}</span>
                        </>
                      )}
                    </Show>
                  </>
                )}
              </Show>
            </div>
            <Show when={packageDescription(entry.name, entry.description)}>
              {(description) => <p class="plugin-card__description">{description()}</p>}
            </Show>
          </div>
          <Show when={props.isAdmin}>
            <div class="library__actions">
              <Show when={entry.update_available && entry.installed}>
                <button
                  class="plugin-row__action"
                  type="button"
                  disabled={props.busy}
                  onClick={() => run(() => props.onUpdate(entry))}
                >
                  {t("plugins.update")}
                </button>
              </Show>
              <Show when={!entry.update_available && entry.installed}>
                <span class="plugin-row__action plugin-row__action--muted">
                  <Icon name="check" size="sm" />
                  {t("browse.installed")}
                </span>
              </Show>
              <Show when={!entry.update_available && !entry.installed}>
                <Show when={props.packagesLoaded}>
                  <button
                    class="plugin-row__action"
                    type="button"
                    disabled={props.busy}
                    onClick={() => run(() => props.onInstall(entry))}
                  >
                    <Icon name="plus" size="sm" />
                    {t("plugins.add")}
                  </button>
                </Show>
              </Show>
            </div>
          </Show>
          <Show when={!props.isAdmin && entry.installed}>
            <span class="plugin-row__action plugin-row__action--muted">
              <Icon name="check" size="sm" />
              {entry.update_available ? t("plugins.updateAvailable") : t("browse.installed")}
            </span>
          </Show>
        </div>
      </div>
    );
  }

  return (
    <div class="library" data-plugins-tab="discover">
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

      <div class="browse__search">
        <input
          class="input"
          name="browse_search"
          type="search"
          autocomplete="off"
          aria-label={t("browse.search")}
          placeholder={t("browse.search.placeholder")}
          value={query()}
          onInput={(event) => change({ query: event.currentTarget.value })}
        />
        <button
          class="icon-btn icon-btn--lg icon-btn--outline browse__refresh"
          type="button"
          aria-label={t("browse.refresh")}
          title={t("browse.refresh")}
          disabled={props.busy}
          onClick={() => run(props.onRefresh)}
        >
          <Icon name="repeat" size="sm" />
        </button>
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
                {/* biome-ignore lint/a11y/useSemanticElements: these are filter chips, not a form fieldset. */}
                <div
                  class="chips plugin-filters"
                  role="group"
                  aria-label={t("plugins.filters.source")}
                >
                  <button
                    class={`chip chip--button${source() === "all" ? " is-active" : ""}`}
                    type="button"
                    aria-pressed={source() === "all" ? "true" : "false"}
                    onClick={() => change({ source: "all" })}
                  >
                    {t("plugins.source.all")}
                  </button>
                  <button
                    class={`chip chip--button${source() === "builtin" ? " is-active" : ""}`}
                    type="button"
                    aria-pressed={source() === "builtin" ? "true" : "false"}
                    onClick={() => change({ source: "builtin" })}
                  >
                    {t("plugins.source.builtin")}
                  </button>
                  <button
                    class={`chip chip--button${source() === "remote" ? " is-active" : ""}`}
                    type="button"
                    aria-pressed={source() === "remote" ? "true" : "false"}
                    onClick={() => change({ source: "remote" })}
                  >
                    {t("plugins.source.remote")}
                  </button>
                </div>
              </Show>
              <Show when={categories().length > 0}>
                {/* biome-ignore lint/a11y/useSemanticElements: these are filter chips, not a form fieldset. */}
                <div
                  class="chips plugin-filters"
                  role="group"
                  aria-label={t("plugins.filters.category")}
                >
                  <button
                    class={`chip chip--button${category() === "all" ? " is-active" : ""}`}
                    type="button"
                    aria-pressed={category() === "all" ? "true" : "false"}
                    onClick={() => change({ category: "all" })}
                  >
                    {t("plugins.category.all")}
                  </button>
                  <For each={categories()}>
                    {(choice) => (
                      <button
                        class={`chip chip--button${category() === choice.value ? " is-active" : ""}`}
                        type="button"
                        aria-pressed={category() === choice.value ? "true" : "false"}
                        onClick={() => change({ category: choice.value })}
                      >
                        {choice.label}
                      </button>
                    )}
                  </For>
                </div>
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
              <Show when={packages().length > 0 && shown().length === 0}>
                <p class="muted browse__empty">
                  {t("browse.empty.search", { query: query().trim() })}
                </p>
              </Show>

              <For each={groups()}>
                {(group) => (
                  <section
                    class="library__group browse__group"
                    data-browse-category={group.value}
                    aria-label={group.label}
                  >
                    <div class="library-section__head">
                      <h2>{group.label}</h2>
                    </div>
                    <div class="plugin-grid">
                      <For each={group.entries}>{(entry) => entryCard(entry)}</For>
                    </div>
                  </section>
                )}
              </For>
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
