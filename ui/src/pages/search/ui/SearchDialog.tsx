import { createSignal, For, onCleanup, Show } from "solid-js";
import type {
  Account,
  BoardView,
  Bot,
  Group,
  SearchKind,
  SearchResult,
  SearchResults,
  User,
} from "@/shared/api";
import { locale, type MessageKey, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { dayLabel, plainPreview, timeOfDay } from "@/shared/lib/format";
import BotAvatar from "@/shared/ui/BotAvatar";
import DialogShell from "@/shared/ui/DialogShell";
import EmptyState from "@/shared/ui/EmptyState";
import FilterChip from "@/shared/ui/FilterChip";
import Icon, { type IconName } from "@/shared/ui/Icon";
import "./SearchDialog.css";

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
  board: "search.kind.board",
  canvas: "search.kind.canvas",
};

// The Space may group a result under a kind this build does not label. The
// client's one neutral kind word keeps such a group from borrowing another
// kind's name, "Group" above all.
const NEUTRAL_KIND: MessageKey = "browse.category.other";

/** What the surface asks the Space for besides the words. */
export interface SearchFilters {
  bot: string | null;
  group: string | null;
  board: string | null;
  file: boolean;
  since: string | null;
  older: boolean;
}

interface SearchDialogProps {
  account: Account;
  // Every Bot the surface may narrow the search to.
  bots: Bot[];
  groups: Group[];
  boards: BoardView[];
  users: User[];
  // Runs one search and answers the Space's grouped result.
  onSearch: (query: string, filters: SearchFilters) => Promise<SearchResults>;
  // Opens one result at its place; answers whether the client could open it.
  onOpen: (kind: SearchKind, result: SearchResult) => boolean;
  onClose: () => void;
}

export default function SearchDialog(props: SearchDialogProps) {
  const [query, setQuery] = createSignal("");
  const [bot, setBot] = createSignal("");
  const [group, setGroup] = createSignal("");
  const [board, setBoard] = createSignal("");
  const [fileOnly, setFileOnly] = createSignal(false);
  const [range, setRange] = createSignal<SearchRange>("any");
  const [older, setOlder] = createSignal(false);
  const [loading, setLoading] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [answer, setAnswer] = createSignal<SearchResults | null>(null);
  let generation = 0;
  let composing = false;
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

  // Retire the previous answer at the edit, before the next request is due.
  function resetSearch(wide: boolean) {
    clearTimer();
    generation += 1;
    setOlder(wide);
    setLoading(false);
    setError(null);
    setAnswer(null);
  }

  async function requestMatches(wide: boolean) {
    const current = generation;
    const words = query().trim();
    if (composing || words === "") return;
    setLoading(true);
    try {
      const found = await props.onSearch(words, {
        bot: bot() === "" ? null : bot(),
        group: group() === "" ? null : group(),
        board: board() === "" ? null : board(),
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

  function search(wide: boolean) {
    resetSearch(wide);
    void requestMatches(wide);
  }

  function typeQuery(value: string, isComposing = false) {
    setQuery(value);
    resetSearch(false);
    if (composing || isComposing || value.trim() === "") return;
    timer = window.setTimeout(() => {
      timer = undefined;
      void requestMatches(false);
    }, SEARCH_DELAY_MS);
  }

  function narrow() {
    // A narrowing is read after the signal it set lands: the field the User
    // moved writes its value first, and the search reads that value.
    queueMicrotask(() => search(false));
  }

  function navigateResults(event: KeyboardEvent & { currentTarget: HTMLElement }) {
    if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
    if (composing || event.isComposing || event.keyCode === 229) return;
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    if (!input || !panel) return;

    // Real focus follows the current rows across groups; Enter stays native.
    const stops = [input, ...panel.querySelectorAll<HTMLElement>(".search__row")];
    const index = stops.indexOf(event.currentTarget);
    if (stops.length === 1 || index === -1) return;
    event.preventDefault();
    const step = event.key === "ArrowDown" ? 1 : -1;
    stops.at((index + step) % stops.length)?.focus();
  }

  onCleanup(clearTimer);

  // The Chat or Bot a result sits in, in the User's words.
  function placeName(place: string | null | undefined): string | null {
    if (place == null) return null;
    const group = props.groups.find((known) => known.id === place);
    if (group) return group.name;
    const board = props.boards.find((known) => known.board === place);
    if (board) return board.name;
    const known = props.bots.find((bot) => bot.chat === place);
    return known?.name ?? null;
  }

  function authorName(author: SearchResult["author"]): string | null {
    if (author == null) return null;
    if (author.kind === "user") {
      return author.id === props.account.id
        ? props.account.display_name
        : (props.users.find((known) => known.id === author.id)?.display_name ?? null);
    }
    const known = props.bots.find((bot) => bot.id === author.id);
    if (known) return known.name;
    const deleted = [
      ...props.groups.flatMap((group) => group.deleted_bots ?? []),
      ...props.boards.flatMap((board) => board.deleted_bots ?? []),
    ].find((bot) => bot.bot === author.id);
    return deleted ? t("group.botDeleted", { name: deleted.name }) : null;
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
    if (kind === "message" || kind === "file" || kind === "canvas") {
      const place = placeName(result.place);
      if (place !== null) parts.push(t("search.result.in", { place }));
      const author = authorName(result.author);
      if (author !== null) parts.push(author);
      const at = when(result.at);
      if (at !== null) parts.push(at);
    } else if (kind === "bot" || kind === "group" || kind === "board") {
      parts.push(
        kind === "bot"
          ? t("search.result.bot")
          : kind === "group"
            ? t("search.result.group")
            : t("search.result.board"),
      );
      const at = when(result.at);
      if (at !== null) parts.push(t("search.result.created", { when: at }));
    } else {
      // An unknown kind says only when the record holds the result; the row
      // never claims to be a Bot or a Group.
      const at = when(result.at);
      if (at !== null) parts.push(t("search.result.created", { when: at }));
    }

    return parts.join(" · ");
  }

  function kindLabel(kind: SearchKind): string {
    // The kind arrives from the Space: a newer Space may name a kind this
    // build does not know, and the label falls back to the neutral word.
    return t(Object.hasOwn(KIND_LABELS, kind) ? KIND_LABELS[kind] : NEUTRAL_KIND);
  }

  function kindIcon(kind: SearchKind): IconName {
    // Every labelled kind keeps its own mark; a kind this build does not know
    // stays the neutral dot rather than borrowing another kind's icon.
    if (kind === "file") return "file";
    if (kind === "group") return "users";
    if (kind === "board") return "columns";
    if (kind === "canvas") return "book";
    if (kind === "message" || kind === "bot") return "message";
    return "dot";
  }

  function groupsWithMatches(): SearchResults["groups"] {
    return answer()?.groups.filter((group) => group.results.length > 0) ?? [];
  }

  function hasOlder(): boolean {
    return answer()?.groups.some((group) => group.more) ?? false;
  }

  function hasActiveFilters(): boolean {
    return bot() !== "" || group() !== "" || board() !== "" || fileOnly() || range() !== "any";
  }

  function clearFilters() {
    setBot("");
    setGroup("");
    setBoard("");
    setFileOnly(false);
    setRange("any");
    narrow();
    input?.focus();
  }

  return (
    <DialogShell
      ariaLabel={t("search.title")}
      closeLabel={t("search.close")}
      size="lg"
      class="search"
      rawBody
      panelRef={(element) => {
        panel = element;
      }}
      initialFocus={() => input}
      onClose={props.onClose}
      headerContent={() => (
        <div class="search__field">
          <Icon name="search" size="sm" />
          <input
            class="search__input"
            ref={input}
            type="search"
            value={query()}
            placeholder={t("search.placeholder")}
            aria-label={t("search.title")}
            onKeyDown={navigateResults}
            onCompositionStart={() => {
              composing = true;
              resetSearch(false);
            }}
            onCompositionEnd={(event) => {
              composing = false;
              typeQuery(event.currentTarget.value);
            }}
            onInput={(event) => typeQuery(event.currentTarget.value, event.isComposing)}
          />
        </div>
      )}
    >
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
                if (event.currentTarget.value) {
                  setGroup("");
                  setBoard("");
                }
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
        <Show when={props.groups.length > 0}>
          <label class="search__filter">
            <span class="search__filter-label">{t("search.filter.group")}</span>
            <select
              class="input search__select"
              value={group()}
              onChange={(event) => {
                setGroup(event.currentTarget.value);
                if (event.currentTarget.value) {
                  setBot("");
                  setBoard("");
                }
                narrow();
              }}
            >
              <option value="">{t("search.filter.allGroups")}</option>
              <For each={props.groups}>
                {(known) => <option value={known.id}>{known.name}</option>}
              </For>
            </select>
          </label>
        </Show>
        <Show when={props.boards.length > 0}>
          <label class="search__filter">
            <span class="search__filter-label">{t("search.filter.board")}</span>
            <select
              class="input search__select"
              value={board()}
              onChange={(event) => {
                setBoard(event.currentTarget.value);
                if (event.currentTarget.value) {
                  setBot("");
                  setGroup("");
                }
                narrow();
              }}
            >
              <option value="">{t("search.filter.anyBoard")}</option>
              <For each={props.boards}>
                {(known) => <option value={known.board}>{known.name}</option>}
              </For>
            </select>
          </label>
        </Show>
        <FilterChip
          active={fileOnly()}
          onClick={() => {
            setFileOnly(!fileOnly());
            narrow();
          }}
        >
          {t("search.filter.file")}
        </FilterChip>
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
        <Show when={!error() && !loading() && answer() === null && query().trim() === ""}>
          <p class="search__state search__state-text search__hint">
            {t("search.kind.message")} · {t("search.kind.file")} · {t("search.kind.bot")} ·{" "}
            {t("search.kind.group")} · {t("search.kind.board")} · {t("search.kind.canvas")}
          </p>
        </Show>
        <Show when={error()}>
          {(said) => (
            <div class="search__state" role="alert">
              <p class="search__state-text">{said()}</p>
              <button class="btn btn--quiet" type="button" onClick={() => search(older())}>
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
        <Show when={!error() && !loading() && answer() !== null}>
          <Show
            when={groupsWithMatches().length > 0}
            fallback={
              <EmptyState
                class="search__state"
                live
                title={t("search.empty", { query: query().trim() })}
                action={
                  <Show when={hasActiveFilters()}>
                    <button class="btn btn--quiet btn--sm" type="button" onClick={clearFilters}>
                      {t("search.filter.clear")}
                    </button>
                  </Show>
                }
              />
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
                            onKeyDown={navigateResults}
                            onClick={() => {
                              if (props.onOpen(group.kind, result)) props.onClose();
                            }}
                          >
                            <span class="search__row-head">
                              <Show
                                when={group.kind === "bot" ? result.title : null}
                                fallback={<Icon name={kindIcon(group.kind)} size="sm" />}
                              >
                                {(name) => {
                                  const known = () => props.bots.find((bot) => bot.name === name());
                                  return (
                                    <BotAvatar name={name()} picture={known()?.picture} size="sm" />
                                  );
                                }}
                              </Show>
                              <span class="search__row-title">
                                {plainPreview(result.title ?? result.snippet ?? "")}
                              </span>
                            </span>
                            <Show when={result.title != null && result.snippet != null}>
                              <span class="search__row-snippet">
                                {plainPreview(result.snippet ?? "")}
                              </span>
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
                  onClick={() => search(true)}
                >
                  {t("search.older")}
                </button>
              </Show>
            </Show>
          </Show>
        </Show>
      </section>
    </DialogShell>
  );
}
