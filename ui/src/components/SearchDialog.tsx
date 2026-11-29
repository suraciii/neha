import { createSignal, For, onCleanup, onSettled, Show } from "solid-js";

import { locale, type MessageKey, t } from "../i18n";
import { messageFor } from "../lib/errors";
import { dayLabel, timeOfDay } from "../lib/format";
import { openShortcutLayer } from "../lib/shortcuts";
import type { Account, Bot, SearchKind, SearchResult, SearchResults } from "../types";
import BotAvatar from "./BotAvatar";
import Icon from "./Icon";

// How long the surface waits after a keystroke before it asks the Space.
const SEARCH_DELAY_MS = 150;

// How far back each time range reaches, in hours.
const SEARCH_RANGES = {
  any: null,
  day: 24,
  week: 24 * 7,
  month: 24 * 30,
} as const;

type SearchRange = keyof typeof SEARCH_RANGES;

const RANGE_LABELS: Record<SearchRange, MessageKey> = {
  any: "search.filter.any",
  day: "search.filter.day",
  week: "search.filter.week",
  month: "search.filter.month",
};

const KIND_LABELS: Record<SearchKind, MessageKey> = {
  message: "search.kind.message",
  file: "search.kind.file",
  bot: "search.kind.bot",
  group: "search.kind.group",
};

/** What the surface asks the Space for besides the words. */
export interface SearchFilters {
  bot: string | null;
  file: boolean;
  since: string | null;
  older: boolean;
}

interface SearchDialogProps {
  account: Account;
  // Every Bot the surface may narrow the search to.
  bots: Bot[];
  // Runs one search and answers the Space's grouped result.
  onSearch: (query: string, filters: SearchFilters) => Promise<SearchResults>;
  // Opens one result at its place; answers whether the client could open it.
  onOpen: (kind: SearchKind, result: SearchResult) => boolean;
  onClose: () => void;
}

export default function SearchDialog(props: SearchDialogProps) {
  const [query, setQuery] = createSignal("");
  const [bot, setBot] = createSignal("");
  const [fileOnly, setFileOnly] = createSignal(false);
  const [range, setRange] = createSignal<SearchRange>("any");
  const [older, setOlder] = createSignal(false);
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [answer, setAnswer] = createSignal<SearchResults | null>(null);
  let generation = 0;
  let timer: number | undefined;
  let input: HTMLInputElement | undefined;
  let panel: HTMLDivElement | undefined;

  // The instant a time range reaches back to, as the Space reads a time.
  function since(): string | null {
    const hours = SEARCH_RANGES[range()];
    if (hours === null) return null;
    return new Date(Date.now() - hours * 60 * 60 * 1000).toISOString();
  }

  function clearTimer() {
    if (timer === undefined) return;
    window.clearTimeout(timer);
    timer = undefined;
  }

  // Asks the Space for the words the surface holds. A newer ask replaces an
  // older one: only the newest answer reaches the surface, so a slow answer
  // never lands over the words the User typed after it.
  async function search(wide: boolean) {
    clearTimer();
    generation += 1;
    const current = generation;
    const words = query().trim();
    setOlder(wide);
    if (words === "") {
      setLoading(false);
      setError(null);
      setAnswer(null);
      return;
    }
    setLoading(true);
    setError(null);
    setAnswer(null);
    try {
      const found = await props.onSearch(words, {
        bot: bot() === "" ? null : bot(),
        file: fileOnly(),
        since: since(),
        older: wide,
      });
      if (current !== generation) return;
      setAnswer(found);
      setLoading(false);
    } catch (reason) {
      if (current !== generation) return;
      setError(messageFor(reason));
      setLoading(false);
    }
  }

  function typeQuery(value: string) {
    setQuery(value);
    // New words are a new search: it starts over the newest matches.
    setOlder(false);
    clearTimer();
    timer = window.setTimeout(() => {
      timer = undefined;
      void search(false);
    }, SEARCH_DELAY_MS);
  }

  function narrow() {
    // A narrowing is read after the signal it set lands: the field the User
    // moved writes its value first, and the search reads that value.
    queueMicrotask(() => void search(false));
  }

  // Escape closes this surface through the keyboard layer. The layer closes
  // the dialog the same way its Close control does, and the shell gives the
  // focus back to the control that opened it.
  onSettled(() => {
    input?.focus();
    const remove = openShortcutLayer({ id: "search", close: props.onClose });
    return () => {
      remove();
      clearTimer();
    };
  });
  onCleanup(clearTimer);

  // The dialog is modal: it holds the keyboard while it is open. Tab and
  // Shift+Tab stay on its own controls, and a focus that lands outside comes
  // back to the field. A click on the dialog's words can leave the focus on the
  // page body, and the keys must still be the dialog's.
  const focusable = (): HTMLElement[] => {
    if (!panel) return [];

    return Array.from(
      panel.querySelectorAll<HTMLElement>(
        'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])',
      ),
    );
  };
  function holdKey(event: KeyboardEvent) {
    if (event.key !== "Tab") return;
    const items = focusable();
    const first = items[0];
    const last = items[items.length - 1];
    if (first === undefined || last === undefined) {
      // The dialog is open but its controls are not rendered yet: a Tab that
      // reached the client behind it belongs to the dialog all the same.
      event.preventDefault();
      return;
    }
    const active = document.activeElement;
    const inside = panel !== undefined && active instanceof Node && panel.contains(active);
    if (!inside) {
      event.preventDefault();
      (event.shiftKey ? last : first).focus();
      return;
    }
    if (event.shiftKey && active === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && active === last) {
      event.preventDefault();
      first.focus();
    }
  }
  function holdFocus(event: FocusEvent) {
    const target = event.target;
    if (!panel?.isConnected || !(target instanceof Node) || panel.contains(target)) return;
    input?.focus();
  }
  document.addEventListener("keydown", holdKey, true);
  document.addEventListener("focusin", holdFocus, true);
  onCleanup(() => {
    document.removeEventListener("keydown", holdKey, true);
    document.removeEventListener("focusin", holdFocus, true);
  });

  // The Chat or Bot a result sits in, in the User's words.
  function placeName(place: string | null | undefined): string | null {
    if (place == null) return null;
    const known = props.bots.find((bot) => bot.chat === place);
    return known?.name ?? null;
  }

  function authorName(author: SearchResult["author"]): string | null {
    if (author == null) return null;
    if (author.kind === "user") {
      return author.id === props.account.id ? props.account.display_name : null;
    }
    const known = props.bots.find((bot) => bot.id === author.id);
    return known?.name ?? null;
  }

  function when(at: string | null | undefined): string | null {
    if (at == null) return null;
    const day = dayLabel(at, locale());
    const time = timeOfDay(at);
    if (day === "" || time === "") return null;
    return `${day} · ${time}`;
  }

  // What one row says about where it is, who wrote it, and when.
  function meta(kind: SearchKind, result: SearchResult): string {
    const parts: string[] = [];
    if (kind === "message" || kind === "file") {
      const place = placeName(result.place);
      if (place !== null) parts.push(t("search.result.in", { place }));
      const author = authorName(result.author);
      if (author !== null) parts.push(author);
      const at = when(result.at);
      if (at !== null) parts.push(at);
    } else {
      parts.push(kind === "bot" ? t("search.result.bot") : t("search.result.group"));
      const at = when(result.at);
      if (at !== null) parts.push(t("search.result.created", { when: at }));
    }

    return parts.join(" · ");
  }

  function kindLabel(kind: SearchKind): string {
    return t(KIND_LABELS[kind]);
  }

  function groupsWithMatches(): SearchResults["groups"] {
    return answer()?.groups.filter((group) => group.results.length > 0) ?? [];
  }

  function hasOlder(): boolean {
    return answer()?.groups.some((group) => group.more) ?? false;
  }

  return (
    <div class="dialog-layer">
      <div
        class="dialog search"
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-labelledby="search-title"
      >
        <header class="dialog__head">
          <h1 class="dialog__title" id="search-title">
            {t("search.title")}
          </h1>
          <button
            class="dialog__close"
            type="button"
            aria-label={t("search.close")}
            onClick={props.onClose}
          >
            <Icon name="x" size="sm" />
          </button>
        </header>
        <div class="search__field">
          <Icon name="search" size="sm" />
          <input
            class="search__input"
            ref={input}
            type="search"
            value={query()}
            placeholder={t("search.placeholder")}
            aria-label={t("search.title")}
            onInput={(event) => typeQuery(event.currentTarget.value)}
          />
        </div>
        {/* biome-ignore lint/a11y/useSemanticElements: the narrowings are buttons and selects, not a form fieldset. */}
        <div class="search__filters" role="group" aria-label={t("search.filters")}>
          <Show when={props.bots.length > 0}>
            <label class="search__filter">
              <span class="search__filter-label">{t("search.filter.bot")}</span>
              <select
                class="input search__select"
                value={bot()}
                onChange={(event) => {
                  setBot(event.currentTarget.value);
                  narrow();
                }}
              >
                <option value="">{t("search.filter.allBots")}</option>
                <For each={props.bots}>
                  {(known) => <option value={known.id}>{known.name}</option>}
                </For>
              </select>
            </label>
          </Show>
          <button
            class={`chip chip--button${fileOnly() ? " is-active" : ""}`}
            type="button"
            aria-pressed={fileOnly() ? "true" : "false"}
            onClick={() => {
              setFileOnly(!fileOnly());
              narrow();
            }}
          >
            {t("search.filter.file")}
          </button>
          <label class="search__filter">
            <span class="search__filter-label">{t("search.filter.range")}</span>
            <select
              class="input search__select"
              value={range()}
              onChange={(event) => {
                setRange(event.currentTarget.value as SearchRange);
                narrow();
              }}
            >
              <For each={Object.keys(SEARCH_RANGES) as SearchRange[]}>
                {(known) => <option value={known}>{t(RANGE_LABELS[known])}</option>}
              </For>
            </select>
          </label>
        </div>
        <section
          class="search__body"
          aria-live="polite"
          aria-busy={loading() ? "true" : "false"}
          aria-label={t("search.results")}
        >
          <Show when={error()}>
            {(said) => (
              <div class="search__state" role="alert">
                <p class="search__state-text">{said()}</p>
                <button class="btn btn--quiet" type="button" onClick={() => void search(older())}>
                  {t("search.retry")}
                </button>
              </div>
            )}
          </Show>
          <Show when={!error() && loading()}>
            <p class="search__state search__state-text" role="status">
              {t("search.loading")}
            </p>
          </Show>
          <Show when={!error() && !loading() && answer() === null}>
            <p class="search__state search__state-text">{t("search.placeholder")}</p>
          </Show>
          <Show when={!error() && !loading() && answer() !== null}>
            <Show
              when={groupsWithMatches().length > 0}
              fallback={
                <p class="search__state search__state-text">
                  {t("search.empty", { query: query().trim() })}
                </p>
              }
            >
              <For each={groupsWithMatches()}>
                {(group) => (
                  <section class="search__group" aria-label={kindLabel(group.kind)}>
                    <h2 class="search__heading">{kindLabel(group.kind)}</h2>
                    <ul class="search__results">
                      <For each={group.results}>
                        {(result) => (
                          <li>
                            <button
                              class="search__row"
                              type="button"
                              onClick={() => {
                                if (props.onOpen(group.kind, result)) props.onClose();
                              }}
                            >
                              <span class="search__row-head">
                                <Show
                                  when={group.kind === "bot" ? result.title : null}
                                  fallback={
                                    <Icon
                                      name={group.kind === "file" ? "file" : "message"}
                                      size="sm"
                                    />
                                  }
                                >
                                  {(name) => <BotAvatar name={name()} size="sm" />}
                                </Show>
                                <span class="search__row-title">
                                  {result.title ?? result.snippet ?? ""}
                                </span>
                              </span>
                              <Show when={result.title != null && result.snippet != null}>
                                <span class="search__row-snippet">{result.snippet}</span>
                              </Show>
                              <span class="search__row-meta">{meta(group.kind, result)}</span>
                            </button>
                          </li>
                        )}
                      </For>
                    </ul>
                  </section>
                )}
              </For>
              <Show when={hasOlder()}>
                <Show
                  when={!older()}
                  fallback={<p class="search__state search__state-text">{t("search.more")}</p>}
                >
                  <button
                    class="btn btn--quiet search__older"
                    type="button"
                    onClick={() => void search(true)}
                  >
                    {t("search.older")}
                  </button>
                </Show>
              </Show>
            </Show>
          </Show>
        </section>
      </div>
    </div>
  );
}
