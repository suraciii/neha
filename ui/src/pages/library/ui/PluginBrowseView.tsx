import { createSignal, For, Show } from "solid-js";
import type { IndexEntryView, PackageBrowseView } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";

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
}

interface CategoryGroup {
  label: string;
  entries: IndexEntryView[];
}

type Source = "all" | "builtin" | "remote";

function matches(entry: IndexEntryView, needle: string): boolean {
  if (needle === "") return true;
  return [entry.name, entry.description ?? "", ...entry.keywords].some((field) =>
    field.toLowerCase().includes(needle),
  );
}

function builtin(data: PackageBrowseView | null, entry: IndexEntryView): boolean {
  return data?.indexes[entry.index]?.url === "builtin://official";
}

// Discover searches the names, descriptions, and keywords the indexes state.
// Source and category chips narrow the same hairline list; the built-in index
// always arrives first, as the Space answers it.
export default function PluginBrowseView(props: PluginBrowseViewProps) {
  const [query, setQuery] = createSignal("");
  const [source, setSource] = createSignal<Source>("all");
  const [category, setCategory] = createSignal("all");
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

  function categories(): string[] {
    const values = new Set<string>();
    for (const entry of props.data?.packages ?? []) {
      const label = entry.category?.trim() ?? "";
      if (label !== "") values.add(label);
    }
    return [...values];
  }

  function groups(): CategoryGroup[] {
    const byLabel = new Map<string, CategoryGroup>();
    for (const entry of shown()) {
      const label = entry.category?.trim() || t("browse.category.other");
      let group = byLabel.get(label);
      if (!group) {
        group = { label, entries: [] };
        byLabel.set(label, group);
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

  function entryRow(entry: IndexEntryView) {
    const official = () => builtin(props.data, entry);
    return (
      <div
        class="library__row"
        data-browse-index={entry.index}
        data-browse-name={entry.name}
        data-browse-source={official() ? "builtin" : "remote"}
      >
        <Show when={entry.icon}>
          {(icon) => <img class="plugin-row__icon" src={icon()} alt="" />}
        </Show>
        <div class="library__server">
          <div class="library__name">
            <button
              class="plugin-row__name"
              type="button"
              onClick={() => run(() => props.onDetails(entry))}
            >
              <span class="plugin-row__name-text">{entry.name}</span>
            </button>
            <Show when={entry.version}>
              {(version) => <span class="mono browse__version">{version()}</span>}
            </Show>
            <Show when={entry.installed_version}>
              {(version) => (
                <span class="badge">{t("plugins.installedVersion", { version: version() })}</span>
              )}
            </Show>
          </div>
          <Show when={entry.description}>
            {(description) => <p class="library__description">{description()}</p>}
          </Show>
        </div>
        <div class="library__actions">
          <Show
            when={props.isAdmin}
            fallback={<span class="plugin-row__member-note">{t("plugins.memberAdd")}</span>}
          >
            <Show when={entry.update_available && entry.installed}>
              <button
                class="btn btn--primary"
                type="button"
                disabled={props.busy}
                onClick={() => run(() => props.onUpdate(entry))}
              >
                {t("plugins.update")}
              </button>
            </Show>
            <Show when={entry.update_available && !entry.installed}>
              <span class="plugin-row__member-note">{t("plugins.updateAvailable")}</span>
            </Show>
            <Show when={!entry.update_available && entry.installed}>
              <span class="badge browse__installed">
                <Icon name="check" size="sm" />
                {t("browse.installed")}
              </span>
            </Show>
            <Show when={!entry.update_available && !entry.installed}>
              <Show
                when={props.packagesLoaded}
                fallback={
                  <span class="plugin-row__member-note">{t("plugins.install.unconfirmed")}</span>
                }
              >
                <button
                  class="btn btn--primary"
                  type="button"
                  disabled={props.busy}
                  onClick={() => run(() => props.onInstall(entry))}
                >
                  <Icon name="plus" size="sm" />
                  {t("plugins.add")}
                </button>
              </Show>
            </Show>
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

      <div class="browse__search">
        <label class="field">
          <span class="field__label">{t("browse.search")}</span>
          <input
            class="input"
            name="browse_search"
            type="search"
            autocomplete="off"
            placeholder={t("browse.search.placeholder")}
            value={query()}
            onInput={(event) => setQuery(event.currentTarget.value)}
          />
        </label>
        <button
          class="btn btn--quiet"
          type="button"
          disabled={props.busy}
          onClick={() => run(props.onRefresh)}
        >
          <Icon name="repeat" size="sm" />
          {props.busy && props.data !== null ? t("browse.refreshing") : t("browse.refresh")}
        </button>
      </div>

      <Show when={props.data}>
        {(data) => (
          <>
            {/* biome-ignore lint/a11y/useSemanticElements: these are filter chips, not a form fieldset. */}
            <div class="chips plugin-filters" role="group" aria-label={t("plugins.filters.source")}>
              <button
                class={`chip chip--button${source() === "all" ? " is-active" : ""}`}
                type="button"
                aria-pressed={source() === "all" ? "true" : "false"}
                onClick={() => setSource("all")}
              >
                {t("plugins.source.all")}
              </button>
              <button
                class={`chip chip--button${source() === "builtin" ? " is-active" : ""}`}
                type="button"
                aria-pressed={source() === "builtin" ? "true" : "false"}
                onClick={() => setSource("builtin")}
              >
                {t("plugins.source.builtin")}
              </button>
              <button
                class={`chip chip--button${source() === "remote" ? " is-active" : ""}`}
                type="button"
                aria-pressed={source() === "remote" ? "true" : "false"}
                onClick={() => setSource("remote")}
              >
                {t("plugins.source.remote")}
              </button>
            </div>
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
                onClick={() => setCategory("all")}
              >
                {t("plugins.category.all")}
              </button>
              <For each={categories()}>
                {(label) => (
                  <button
                    class={`chip chip--button${category() === label ? " is-active" : ""}`}
                    type="button"
                    aria-pressed={category() === label ? "true" : "false"}
                    onClick={() => setCategory(label)}
                  >
                    {label}
                  </button>
                )}
              </For>
            </div>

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
            <Show when={data().indexes.length === 0}>
              <p class="muted browse__empty">{t("browse.empty.indexes")}</p>
            </Show>
            <Show when={data().indexes.length > 0 && data().packages.length === 0}>
              <p class="muted browse__empty">{t("browse.empty")}</p>
            </Show>
            <Show when={data().packages.length > 0 && shown().length === 0}>
              <p class="muted browse__empty">
                {t("browse.empty.search", { query: query().trim() })}
              </p>
            </Show>

            <For each={groups()}>
              {(group) => (
                <section
                  class="library__group"
                  data-browse-category={group.label}
                  aria-label={group.label}
                >
                  <div class="library__head">
                    <h2>{group.label}</h2>
                  </div>
                  <For each={group.entries}>{(entry) => entryRow(entry)}</For>
                </section>
              )}
            </For>
          </>
        )}
      </Show>
      <Show when={props.data === null && props.loading}>
        <p class="muted library__loading">{t("library.loading")}</p>
      </Show>
    </div>
  );
}
