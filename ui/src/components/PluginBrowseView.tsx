import { createSignal, For, Show } from "solid-js";
import type { IndexEntryView, PackageBrowseView } from "@/shared/api/wire";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";

export interface PluginBrowseViewProps {
  // The indexes and the packages they offered, once the read answered. A null
  // view means the read has not answered yet, or the Space refused it.
  data: PackageBrowseView | null;
  // The first read of the indexes is on its way.
  loading: boolean;
  // A command this view owns is in flight: the read, a refresh, or a details
  // read the page opened.
  busy: boolean;
  error: string | null;
  onRefresh: () => Promise<void>;
  onDetails: (entry: IndexEntryView) => Promise<void>;
}

// One category's packages: the shelf the index files them under, named in the
// reader's words when the index names none.
interface CategoryGroup {
  label: string;
  entries: IndexEntryView[];
}

// Whether one index entry matches what the reader typed. The search reads the
// fields a browse page shows, so a package is found by what the reader can see:
// its name, its description, and the search words the index gives it.
function matches(entry: IndexEntryView, needle: string): boolean {
  if (needle === "") return true;
  const fields = [entry.name, entry.description ?? "", ...entry.keywords];
  return fields.some((field) => field.toLowerCase().includes(needle));
}

// The Browse tab: the packages the Space's indexes offer, searched and grouped
// by category. Selecting one reads it before the install, so the Admin reads
// what the package would bring before deciding.
export default function PluginBrowseView(props: PluginBrowseViewProps) {
  const [query, setQuery] = createSignal("");

  const needle = (): string => query().trim().toLowerCase();

  // The packages that match the search. A blank search shows every package the
  // indexes offered, in the order the indexes listed them.
  function shown(): IndexEntryView[] {
    const packages = props.data?.packages ?? [];
    const text = needle();
    return text === "" ? packages : packages.filter((entry) => matches(entry, text));
  }

  // The configured indexes the Space could not read. A ready index needs no
  // row: the packages it offered say all there is to know about it.
  function unavailable(): { url: string; error: string | null }[] {
    return (props.data?.indexes ?? []).filter((index) => index.state !== "ready");
  }

  const noIndexes = (): boolean => props.data !== null && props.data.indexes.length === 0;

  // Groups keep the order their first package arrived in, so each index's
  // entries stay together within their shelf. The Other shelf holds the
  // packages no index files under a category.
  function groups(): CategoryGroup[] {
    const byLabel = new Map<string, CategoryGroup>();
    for (const entry of shown()) {
      const category = entry.category?.trim() ?? "";
      const label = category === "" ? t("browse.category.other") : category;
      let group = byLabel.get(label);
      if (!group) {
        group = { label, entries: [] };
        byLabel.set(label, group);
      }
      group.entries.push(entry);
    }
    return [...byLabel.values()];
  }

  function run(action: () => Promise<void>) {
    void action().catch(() => undefined);
  }

  function refresh() {
    if (props.busy) return;
    run(props.onRefresh);
  }

  function openDetails(entry: IndexEntryView) {
    if (props.busy) return;
    run(() => props.onDetails(entry));
  }

  function entryRow(entry: IndexEntryView) {
    return (
      <div class="library__row" data-browse-index={entry.index} data-browse-name={entry.name}>
        <div class="library__server">
          <div class="library__name">
            <h3>{entry.name}</h3>
            <Show when={entry.version}>
              {(version) => <span class="mono browse__version">{version()}</span>}
            </Show>
            <Show when={entry.installed}>
              <span class="badge browse__installed">
                <Icon name="check" size="sm" />
                {t("browse.installed")}
              </span>
            </Show>
          </div>
          <Show when={entry.description}>
            {(description) => <p class="library__description">{description()}</p>}
          </Show>
          <Show when={entry.keywords.length > 0}>
            <ul class="browse__keywords" aria-label={t("browse.keywords")}>
              <For each={entry.keywords}>
                {(keyword) => <li class="browse__keyword">{keyword}</li>}
              </For>
            </ul>
          </Show>
        </div>
        <div class="library__actions">
          <button
            class="btn btn--quiet"
            type="button"
            disabled={props.busy}
            onClick={() => openDetails(entry)}
          >
            {t("integrations.details")}
          </button>
        </div>
      </div>
    );
  }

  return (
    <>
      <Show when={props.error}>
        <p class="banner banner--error" role="alert">
          <Icon name="alert" size="sm" />
          {props.error}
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
        <button class="btn btn--quiet" type="button" disabled={props.busy} onClick={refresh}>
          <Icon name="repeat" size="sm" />
          {props.busy && props.data !== null ? t("browse.refreshing") : t("browse.refresh")}
        </button>
      </div>

      <Show
        when={props.data}
        fallback={
          <Show when={props.loading}>
            <p class="muted library__loading">{t("library.loading")}</p>
          </Show>
        }
      >
        {(data) => (
          <>
            <Show when={unavailable().length > 0}>
              <div class="browse__indexes">
                <For each={unavailable()}>
                  {(index) => (
                    <p class="browse__index-warning">
                      <Icon name="alert" size="sm" />
                      <span>
                        <span class="browse__index-prefix">{t("browse.index.unavailable")}</span>{" "}
                        <span class="mono browse__index-url">{index.url}</span>
                        <Show when={index.error}>
                          {(error) => <span class="browse__index-error"> {error()}</span>}
                        </Show>
                      </span>
                    </p>
                  )}
                </For>
              </div>
            </Show>

            {/* The answer may leave packages out when the indexes or one frame
                are too large; the page says so instead of looking complete. */}
            <Show when={data().truncated}>
              <p class="browse__truncated">{t("browse.truncated")}</p>
            </Show>

            <Show when={noIndexes()}>
              <p class="muted browse__empty">{t("browse.empty.indexes")}</p>
            </Show>

            <Show when={!noIndexes() && data().packages.length === 0}>
              <p class="muted browse__empty">{t("browse.empty")}</p>
            </Show>

            <Show when={!noIndexes() && data().packages.length > 0 && shown().length === 0}>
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
    </>
  );
}
