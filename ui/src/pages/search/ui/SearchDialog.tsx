import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
} from "solid-js";
import type {
  Account,
  BoardView,
  Bot,
  Group,
  SearchCursor,
  SearchKind,
  SearchResult,
  SearchResults,
  User,
} from "@/shared/api";
import { locale, type MessageKey, t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { dayLabel, plainPreview, timeOfDay } from "@/shared/lib/format";
import BotAvatar from "@/shared/ui/BotAvatar";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import EmptyState from "@/shared/ui/EmptyState";
import { Select } from "@/shared/ui/Field";
import FilterChip from "@/shared/ui/FilterChip";
import Icon, { type IconName } from "@/shared/ui/Icon";
import Kbd from "@/shared/ui/Kbd";
import SearchInput from "@/shared/ui/SearchInput";
import { LoadingState } from "@/shared/ui/Spinner";
import "./SearchDialog.css";

// How long the surface waits after a keystroke before it asks the Space. A
// fast typist keeps the last answer on screen until the new one lands.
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
  page: "search.kind.page",
  bot: "search.kind.bot",
  group: "search.kind.group",
  board: "search.kind.board",
  canvas: "search.kind.canvas",
};

// The Space may group a result under a kind this build does not label. The
// client's one neutral kind word keeps such a group from borrowing another
// kind's name, "Group" above all.
const NEUTRAL_KIND: MessageKey = "browse.category.other";

// How many conversations a blank surface offers as a scope. The rest stay one
// chip press away, so the blank surface never grows into a second roster.
const SCOPE_SHORTCUTS = 6;

/** What the surface asks the Space for besides the words. */
export interface SearchFilters {
  bot: string | null;
  group: string | null;
  board: string | null;
  file: boolean;
  since: string | null;
  /** Continues older matches with the cursor the previous answer named. */
  before?: SearchCursor;
  /** Legacy fallback for an older Space that names no cursor. */
  older?: boolean;
}

/** One result the reader opened from the surface, kept for this visit. */
export interface RecentSearchVisit {
  kind: SearchKind;
  result: SearchResult;
}

// The single mutually-exclusive narrowing: everything, one Bot, one Group, or
// one Board. A Bot, Group, and Board never stack, so they share one choice.
type SearchScope =
  | { kind: "all" }
  | { kind: "bot"; id: string }
  | { kind: "group"; id: string }
  | { kind: "board"; id: string };

function parseScope(value: string): SearchScope {
  const at = value.indexOf(":");
  if (at <= 0) return { kind: "all" };
  const kind = value.slice(0, at);
  const id = value.slice(at + 1);
  if (id === "" || (kind !== "bot" && kind !== "group" && kind !== "board")) {
    return { kind: "all" };
  }
  return { kind, id };
}

function kindLabel(kind: SearchKind): string {
  // The kind arrives from the Space: a newer Space may name a kind this build
  // does not know, and the label falls back to the neutral word.
  return t(Object.hasOwn(KIND_LABELS, kind) ? KIND_LABELS[kind] : NEUTRAL_KIND);
}

function kindIcon(kind: SearchKind): IconName {
  // Every labelled kind keeps its own mark; a kind this build does not know
  // stays the neutral dot rather than borrowing another kind's icon.
  if (kind === "file") return "file";
  if (kind === "page") return "presentation";
  if (kind === "group") return "users";
  if (kind === "board") return "columns";
  if (kind === "canvas") return "book";
  if (kind === "message" || kind === "bot") return "message";
  return "dot";
}

// The words the reader typed mark the matching run in the title and snippet.
// The preview is escaped before the pattern is built, so the query stays text.
function Highlighted(props: { text: string; query: string }) {
  const parts = createMemo(() => {
    const source = plainPreview(props.text);
    const needle = props.query.trim();
    if (needle === "") return [source];
    const escaped = needle.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    return source.split(new RegExp(`(${escaped})`, "gi"));
  });
  return (
    <For each={parts()}>
      {(part, index) => (
        <Show when={index() % 2 === 1} fallback={part}>
          <mark class="search__mark">{part}</mark>
        </Show>
      )}
    </For>
  );
}

function ResultRow(props: {
  kind: SearchKind;
  result: SearchResult;
  meta: string;
  query: string;
  bots: Bot[];
  // An option in the combobox listbox keeps the keyboard in the field; a
  // recent row is an ordinary button.
  option?: { id: string; selected: boolean };
  // The mark at the row's end: a result opens in place, a scope shortcut
  // narrows the surface.
  end?: IconName;
  // A shortcut names what it does, since its visible words are only a name.
  ariaLabel?: string;
  current?: boolean;
  class?: string;
  onOpen: () => void;
  onHover?: () => void;
}) {
  const title = () => props.result.title ?? props.result.snippet ?? "";
  const content = () => (
    <>
      {/* A Bot shows its picture; every other kind its mark in a quiet tile. */}
      <span class="search__row-icon">
        <Show
          when={props.kind === "bot" ? props.result.title : null}
          fallback={<Icon name={kindIcon(props.kind)} size="sm" />}
        >
          {(name) => {
            const known = () => props.bots.find((bot) => bot.name === name());
            return <BotAvatar name={name()} picture={known()?.picture} size="sm" />;
          }}
        </Show>
      </span>
      <span class="search__row-body">
        <span class="search__row-title">
          <Highlighted text={title()} query={props.query} />
        </span>
        <Show when={props.result.title != null && props.result.snippet != null}>
          <span class="search__row-snippet">
            <Highlighted text={props.result.snippet ?? ""} query={props.query} />
          </span>
        </Show>
        <Show when={props.meta !== ""}>
          <span class="search__row-meta">{props.meta}</span>
        </Show>
      </span>
      <Icon name={props.end ?? "chevron-right"} size="sm" class="search__row-end" />
    </>
  );
  return (
    <Show
      when={props.option}
      fallback={
        <button
          class={["search__row", props.class ?? ""].filter(Boolean).join(" ")}
          type="button"
          aria-label={props.ariaLabel}
          aria-current={props.current ? "true" : undefined}
          onClick={() => props.onOpen()}
        >
          {content()}
        </button>
      }
    >
      {(option) => (
        // biome-ignore lint/a11y/useFocusableInteractive: the combobox keeps focus and moves aria-activedescendant; options stay out of the tab order.
        <div
          class="search__row"
          id={option().id}
          role="option"
          tabindex={-1}
          aria-selected={option().selected ? "true" : "false"}
          onMouseEnter={props.onHover}
          onClick={() => props.onOpen()}
          onKeyDown={(event) => {
            if (event.key !== "Enter" && event.key !== " ") return;
            event.preventDefault();
            props.onOpen();
          }}
        >
          {content()}
        </div>
      )}
    </Show>
  );
}

interface SearchDialogProps {
  account: Account;
  // Every Bot the surface may narrow the search to.
  bots: Bot[];
  groups: Group[];
  boards: BoardView[];
  users: User[];
  // Results opened during this visit, so an empty surface offers them again.
  recent?: RecentSearchVisit[];
  // Runs one search and answers the Space's grouped result.
  onSearch: (query: string, filters: SearchFilters) => Promise<SearchResults>;
  // Opens one result at its place; answers whether the client could open it.
  onOpen: (kind: SearchKind, result: SearchResult) => boolean;
  onClose: () => void;
}

export default function SearchDialog(props: SearchDialogProps) {
  const [query, setQuery] = createSignal("");
  const [scope, setScope] = createSignal<SearchScope>({ kind: "all" });
  const [fileOnly, setFileOnly] = createSignal(false);
  const [range, setRange] = createSignal<SearchRange>("any");
  const [loading, setLoading] = createSignal(false);
  const [loadingMore, setLoadingMore] = createSignal(false);
  // An older Space answers with `more` but no cursor. Remember that the
  // reader asked for the wider search so it does not look like a fresh query.
  const [legacyOlder, setLegacyOlder] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [answer, setAnswer] = createSignal<SearchResults | null>(null);
  // The cursor the shown answer named for older matches; absent when the
  // answer left none behind.
  const [nextCursor, setNextCursor] = createSignal<SearchCursor | null>(null);
  // The words the shown answer was asked for: typing the next ones keeps the
  // old rows on screen and their highlight stays true to them.
  const [answeredQuery, setAnsweredQuery] = createSignal("");
  const [active, setActive] = createSignal(0);
  const listId = createUniqueId();
  let generation = 0;
  let composing = false;
  // The time-range lower bound the shown answer was asked with: older pages
  // continue that same window even after the clock moves on.
  let answeredSince: string | null = null;
  let timer: number | undefined;
  let input: HTMLInputElement | undefined;

  const optionId = (index: number) => `${listId}-option-${index}`;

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

  function scopeFilters(): Pick<SearchFilters, "bot" | "group" | "board"> {
    const current = scope();
    return {
      bot: current.kind === "bot" ? current.id : null,
      group: current.kind === "group" ? current.id : null,
      board: current.kind === "board" ? current.id : null,
    };
  }

  function scopeValue(): string {
    const current = scope();
    return current.kind === "all" ? "all" : `${current.kind}:${current.id}`;
  }

  async function requestMatches(before: SearchCursor | null) {
    const current = generation;
    const words = query().trim();
    if (composing || words === "") {
      if (current === generation) setLoading(false);
      return;
    }
    setLoading(true);
    const sentSince = since();
    try {
      const found = await props.onSearch(words, {
        ...scopeFilters(),
        file: fileOnly(),
        since: sentSince,
        ...(before === null ? {} : { before }),
      });
      if (current !== generation) return;
      setAnswer(found);
      setNextCursor(found.next_cursor ?? null);
      setAnsweredQuery(words);
      answeredSince = sentSince;
      setLegacyOlder(false);
      setError(null);
      setLoading(false);
      setActive(0);
    } catch (reason) {
      if (current !== generation) return;
      setError(messageFor(reason));
      setAnswer(null);
      setNextCursor(null);
      setAnsweredQuery("");
      setLoading(false);
    }
  }

  // An immediate read for a narrowing or a retry; the answer already on screen
  // stays until the new one lands, so the list never blinks empty.
  function search() {
    clearTimer();
    generation += 1;
    setError(null);
    setLoadingMore(false);
    setLegacyOlder(false);
    setActive(0);
    if (composing || query().trim() === "") {
      setLoading(false);
      return;
    }
    void requestMatches(null);
  }

  // Loads the next page of older matches the answer named and appends it to
  // the shown groups. The words and filters are the ones the answer was asked
  // with, so results from an older query never mix into a newer one.
  async function loadMore() {
    const cursor = nextCursor();
    const words = answeredQuery();
    if (cursor === null || loading() || loadingMore() || words === "" || words !== query().trim()) {
      return;
    }
    const current = generation;
    setLoadingMore(true);
    setError(null);
    try {
      const found = await props.onSearch(words, {
        ...scopeFilters(),
        file: fileOnly(),
        since: answeredSince,
        before: cursor,
      });
      if (current !== generation) return;
      setAnswer((known) => {
        if (known === null) return found;
        const incoming = new Map(found.groups.map((group) => [group.kind, group]));
        const mergedKinds = new Set<SearchKind>();
        const groups = known.groups.map((group) => {
          const older = incoming.get(group.kind);
          if (older === undefined) return { ...group, more: false };
          mergedKinds.add(group.kind);
          return { ...group, results: [...group.results, ...older.results], more: older.more };
        });
        for (const group of found.groups) {
          if (
            !mergedKinds.has(group.kind) &&
            !known.groups.some((shown) => shown.kind === group.kind)
          ) {
            groups.push(group);
          }
        }
        return {
          groups,
          ...(found.next_cursor === undefined ? {} : { next_cursor: found.next_cursor }),
        };
      });
      setNextCursor(found.next_cursor ?? null);
    } catch (reason) {
      if (current !== generation) return;
      setError(messageFor(reason));
    } finally {
      if (current === generation) setLoadingMore(false);
    }
  }

  // An older Space has no cursor: re-run the answered query with `older` to
  // widen each group, then leave the reader the old "more results" notice.
  async function loadLegacyOlder() {
    const words = answeredQuery();
    if (
      legacyOlder() ||
      loading() ||
      loadingMore() ||
      words === "" ||
      words !== query().trim() ||
      !(answer()?.groups.some((group) => group.more) ?? false)
    ) {
      return;
    }
    const current = generation;
    setLoadingMore(true);
    setError(null);
    try {
      const found = await props.onSearch(words, {
        ...scopeFilters(),
        file: fileOnly(),
        since: answeredSince,
        older: true,
      });
      if (current !== generation) return;
      setAnswer(found);
      setNextCursor(found.next_cursor ?? null);
      setAnsweredQuery(words);
      setLegacyOlder(true);
      setLoadingMore(false);
      setActive(0);
    } catch (reason) {
      if (current !== generation) return;
      setError(messageFor(reason));
      setLoadingMore(false);
    }
  }

  function retry() {
    if (answer() === null) {
      search();
    } else if (nextCursor() !== null) {
      void loadMore();
    } else if (answer()?.groups.some((group) => group.more) ?? false) {
      void loadLegacyOlder();
    } else {
      search();
    }
  }

  function typeQuery(value: string) {
    setQuery(value);
    clearTimer();
    generation += 1;
    setError(null);
    setLoadingMore(false);
    setActive(0);
    if (value.trim() === "") {
      setLoading(false);
      setAnswer(null);
      setNextCursor(null);
      setAnsweredQuery("");
      return;
    }
    if (composing) {
      setLoading(false);
      return;
    }
    timer = window.setTimeout(() => {
      timer = undefined;
      void requestMatches(null);
    }, SEARCH_DELAY_MS);
  }

  function narrow() {
    // A narrowing is read after the signal it set lands: the field the User
    // moved writes its value first, and the search reads that value.
    queueMicrotask(() => search());
  }

  function clearFilters() {
    setScope({ kind: "all" });
    setFileOnly(false);
    setRange("any");
    narrow();
    input?.focus();
  }

  // Clearing the words leaves every narrowing as it is and hands the keyboard
  // back to the blank surface.
  function clearQuery() {
    typeQuery("");
    input?.focus();
  }

  function onCompositionStart() {
    composing = true;
    clearTimer();
    generation += 1;
    setLoading(false);
  }

  function onCompositionEnd(event: CompositionEvent) {
    composing = false;
    typeQuery((event.currentTarget as HTMLInputElement).value);
  }

  function bindInput(element: HTMLInputElement) {
    if (input === element) return;
    input?.removeEventListener("compositionstart", onCompositionStart);
    input?.removeEventListener("compositionend", onCompositionEnd);
    input = element;
    element.addEventListener("compositionstart", onCompositionStart);
    element.addEventListener("compositionend", onCompositionEnd);
  }

  onCleanup(() => {
    clearTimer();
    input?.removeEventListener("compositionstart", onCompositionStart);
    input?.removeEventListener("compositionend", onCompositionEnd);
  });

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
    if (kind === "message" || kind === "file" || kind === "page" || kind === "canvas") {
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

  function groupsWithMatches(): SearchResults["groups"] {
    return answer()?.groups.filter((group) => group.results.length > 0) ?? [];
  }

  const resultGroups = createMemo(() => {
    let offset = 0;
    return groupsWithMatches().map((group) => {
      const start = offset;
      offset += group.results.length;
      return { kind: group.kind, results: group.results, start };
    });
  });

  const flatResults = createMemo(() =>
    resultGroups().flatMap((group) =>
      group.results.map((result, index) => ({
        kind: group.kind,
        result,
        index: group.start + index,
      })),
    ),
  );

  // The conversations a blank surface offers as a scope: Bots first, then
  // Groups, each one already readable by this account.
  const scopeShortcuts = createMemo(() => {
    const bots = props.bots.map((bot) => ({ kind: "bot" as const, id: bot.id, name: bot.name }));
    const groups = props.groups.map((group) => ({
      kind: "group" as const,
      id: group.id,
      name: group.name,
    }));
    return [...bots, ...groups].slice(0, SCOPE_SHORTCUTS);
  });

  // The highlighted row wraps around; Enter opens it, or the first row when
  // the pointer never chose one.
  const effectiveActive = () => {
    const count = flatResults().length;
    if (count === 0) return -1;
    const at = active();
    return at >= 0 && at < count ? at : 0;
  };

  const activeOptionId = () => {
    const at = effectiveActive();
    return at >= 0 ? optionId(at) : undefined;
  };

  createEffect(
    () => activeOptionId(),
    (id) => {
      if (id === undefined) return;
      const row = document.getElementById(id);
      if (row !== null && typeof row.scrollIntoView === "function") {
        row.scrollIntoView({ block: "nearest" });
      }
    },
  );

  function hasActiveFilters(): boolean {
    return scope().kind !== "all" || fileOnly() || range() !== "any";
  }

  function isScope(kind: "bot" | "group", id: string): boolean {
    const current = scope();
    return current.kind !== "all" && current.kind === kind && current.id === id;
  }

  // A shortcut narrows the surface to one conversation and hands the keyboard
  // back to the field, ready for the words.
  function limitScope(kind: "bot" | "group", id: string) {
    setScope({ kind, id });
    narrow();
    input?.focus();
  }

  function openResult(kind: SearchKind, result: SearchResult) {
    if (props.onOpen(kind, result)) props.onClose();
  }

  // The field owns the keyboard: the arrows move a virtual highlight while the
  // caret stays in the field. Escape is not claimed here: SearchInput clears a
  // non-empty query first, and an empty field lets the dialog close.
  function onFieldKeyDown(event: KeyboardEvent) {
    if (event.isComposing || event.keyCode === 229) return;
    if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      const count = flatResults().length;
      if (count === 0) return;
      event.preventDefault();
      setActive((current) => {
        const known = current >= 0 && current < count ? current : 0;
        return event.key === "ArrowDown" ? (known + 1) % count : (known - 1 + count) % count;
      });
      return;
    }
    if (event.key === "Home" || event.key === "End") {
      const count = flatResults().length;
      if (count === 0) return;
      event.preventDefault();
      setActive(event.key === "Home" ? 0 : count - 1);
      return;
    }
    if (event.key !== "Enter") return;
    const item = flatResults()[effectiveActive()];
    if (item === undefined) return;
    event.preventDefault();
    openResult(item.kind, item.result);
  }

  // The two value chips are native selects styled as the shared chip: each
  // keeps its own accessible name, so the chip's visible words stay the value.
  const scopeChipClass = () => `search__select${scope().kind === "all" ? "" : " is-active"}`;
  const rangeChipClass = () => `search__select${range() === "any" ? "" : " is-active"}`;

  return (
    <DialogShell
      ariaLabel={t("search.title")}
      closeLabel={t("search.close")}
      hideClose
      size="wide"
      class="search"
      layerClass="search__layer"
      rawBody
      initialFocus={() => input}
      onClose={props.onClose}
      headerContent={() => (
        <SearchInput
          class="search__field search__input"
          value={query()}
          placeholder={t("search.placeholder")}
          ariaLabel={t("search.title")}
          role="combobox"
          ariaExpanded={resultGroups().length > 0}
          ariaControls={resultGroups().length > 0 ? listId : undefined}
          ariaActiveDescendant={activeOptionId()}
          ariaAutocomplete="list"
          ariaHasPopup="listbox"
          ref={bindInput}
          onInput={typeQuery}
          onKeyDown={onFieldKeyDown}
        />
      )}
      // Cancel sits beside the field, where the eye already is, and is the
      // surface's one close control.
      headerActions={
        <Button variant="ghost" class="search__cancel" onClick={props.onClose}>
          {t("common.cancel")}
        </Button>
      }
    >
      {/* biome-ignore lint/a11y/useSemanticElements: the narrowings are a chip pair over selects and a toggle, not a form fieldset. */}
      <div class="search__filters" role="group" aria-label={t("search.filters")}>
        <Select
          id="search-scope"
          class={scopeChipClass()}
          ariaLabel={t("search.scope")}
          value={scopeValue()}
          onChange={(event) => {
            setScope(parseScope(event.currentTarget.value));
            narrow();
          }}
        >
          <option value="all">{t("search.scope.all")}</option>
          <Show when={props.bots.length > 0}>
            {/* The group heading keeps a Bot's name apart from a Group's or a
                Board's of the same name without repeating the kind in the chip. */}
            <optgroup label={t("search.kind.bot")}>
              <For each={props.bots}>
                {(known) => <option value={`bot:${known.id}`}>{known.name}</option>}
              </For>
            </optgroup>
          </Show>
          <Show when={props.groups.length > 0}>
            <optgroup label={t("search.kind.group")}>
              <For each={props.groups}>
                {(known) => <option value={`group:${known.id}`}>{known.name}</option>}
              </For>
            </optgroup>
          </Show>
          <Show when={props.boards.length > 0}>
            <optgroup label={t("search.kind.board")}>
              <For each={props.boards}>
                {(known) => <option value={`board:${known.board}`}>{known.name}</option>}
              </For>
            </optgroup>
          </Show>
        </Select>
        <FilterChip
          active={fileOnly()}
          onClick={() => {
            setFileOnly(!fileOnly());
            narrow();
          }}
        >
          <Icon name="paperclip" size="sm" />
          {t("search.filter.file")}
        </FilterChip>
        <Select
          id="search-range"
          class={rangeChipClass()}
          ariaLabel={t("search.filter.range")}
          value={range()}
          onChange={(event) => {
            setRange(event.currentTarget.value as SearchRange);
            narrow();
          }}
        >
          <For each={Object.keys(SEARCH_RANGES) as SearchRange[]}>
            {(known) => <option value={known}>{t(RANGE_LABELS[known])}</option>}
          </For>
        </Select>
      </div>
      <section
        class="search__body"
        aria-live="polite"
        aria-busy={loading() ? "true" : "false"}
        aria-label={t("search.results")}
      >
        <Show when={!error() && !loading() && answer() === null && query().trim() === ""}>
          <Show when={props.recent !== undefined && props.recent.length > 0}>
            <section class="search__recent" aria-label={t("search.recent")}>
              <h2 class="search__heading">{t("search.recent")}</h2>
              <ul class="search__results">
                <For each={props.recent}>
                  {(visit) => (
                    <li>
                      <ResultRow
                        kind={visit.kind}
                        result={visit.result}
                        meta={meta(visit.kind, visit.result)}
                        query=""
                        bots={props.bots}
                        onOpen={() => openResult(visit.kind, visit.result)}
                      />
                    </li>
                  )}
                </For>
              </ul>
            </section>
          </Show>
          {/* With nothing to recall, the surface offers the conversations to
              narrow to instead of an empty list. */}
          <Show when={scopeShortcuts().length > 0}>
            <section class="search__scopes" aria-label={t("search.scopes")}>
              <h2 class="search__heading">{t("search.scopes")}</h2>
              <ul class="search__results">
                <For each={scopeShortcuts()}>
                  {(known) => (
                    <li>
                      <ResultRow
                        kind={known.kind}
                        result={{ id: known.id, title: known.name, place: known.id }}
                        meta=""
                        query=""
                        bots={props.bots}
                        end="arrow-up-right"
                        ariaLabel={t("search.scope.in", { name: known.name })}
                        current={isScope(known.kind, known.id)}
                        class="search__row--scope"
                        onOpen={() => limitScope(known.kind, known.id)}
                      />
                    </li>
                  )}
                </For>
              </ul>
            </section>
          </Show>
        </Show>
        <Show when={error()}>
          {(said) => (
            <div class="search__state" role="alert">
              <p class="search__state-text">{said()}</p>
              <Button variant="quiet" onClick={retry}>
                {t("search.retry")}
              </Button>
            </div>
          )}
        </Show>
        <Show when={!error() && loading() && answer() === null}>
          <LoadingState class="search__state" label={t("search.loading")} />
        </Show>
        <Show when={answer() !== null}>
          <Show
            when={resultGroups().length > 0}
            fallback={
              // A blank answer hands the reader the one reset that moves them
              // on: the filters go and the words stay, or the words go.
              <EmptyState
                class="search__state"
                live
                icon="search"
                title={t("search.empty", { query: query().trim() })}
                description={
                  hasActiveFilters() ? t("search.empty.filteredHint") : t("search.empty.hint")
                }
                action={
                  hasActiveFilters() ? (
                    <Button variant="quiet" onClick={clearFilters}>
                      {t("search.filter.clear")}
                    </Button>
                  ) : (
                    <Button variant="quiet" onClick={clearQuery}>
                      {t("common.clearSearch")}
                    </Button>
                  )
                }
              />
            }
          >
            <div class="search__list" id={listId} role="listbox" aria-label={t("search.results")}>
              <For each={resultGroups()}>
                {(group) => (
                  // biome-ignore lint/a11y/useSemanticElements: each kind group labels a listbox section, not a form fieldset.
                  <section class="search__group" role="group" aria-label={kindLabel(group.kind)}>
                    <h2 class="search__heading">{kindLabel(group.kind)}</h2>
                    <ul class="search__results" role="presentation">
                      <For each={group.results}>
                        {(result, index) => {
                          const flat = () => group.start + index();
                          return (
                            <li role="presentation">
                              <ResultRow
                                kind={group.kind}
                                result={result}
                                meta={meta(group.kind, result)}
                                query={answeredQuery()}
                                bots={props.bots}
                                option={{
                                  id: optionId(flat()),
                                  selected: effectiveActive() === flat(),
                                }}
                                onHover={() => setActive(flat())}
                                onOpen={() => openResult(group.kind, result)}
                              />
                            </li>
                          );
                        }}
                      </For>
                    </ul>
                  </section>
                )}
              </For>
            </div>
            <Show when={nextCursor() !== null}>
              <Button
                variant="quiet"
                class="search__older"
                disabled={loading() || loadingMore()}
                onClick={() => void loadMore()}
              >
                {loadingMore() ? t("common.loading") : t("search.loadMore")}
              </Button>
            </Show>
            <Show
              when={
                nextCursor() === null && (answer()?.groups.some((group) => group.more) ?? false)
              }
            >
              <Show
                when={!legacyOlder()}
                fallback={<p class="search__state search__state-text">{t("search.more")}</p>}
              >
                <Button
                  variant="quiet"
                  class="search__older"
                  disabled={loading() || loadingMore()}
                  onClick={() => void loadLegacyOlder()}
                >
                  {loadingMore() ? t("common.loading") : t("search.older")}
                </Button>
              </Show>
            </Show>
            {/* One reset per surface: with matches it closes the list, and
                without any the empty state holds it instead. */}
            <Show when={hasActiveFilters()}>
              <Button variant="quiet" class="search__clear" onClick={clearFilters}>
                {t("search.filter.clear")}
              </Button>
            </Show>
          </Show>
        </Show>
      </section>
      <footer class="search__foot">
        <div class="search__keys">
          <span class="search__key">
            <Kbd size="sm" ariaLabel={t("search.key.arrowUp")}>
              ↑
            </Kbd>
            <Kbd size="sm" ariaLabel={t("search.key.arrowDown")}>
              ↓
            </Kbd>
            {t("search.key.move")}
          </span>
          <span class="search__key">
            <Kbd size="sm" ariaLabel={t("search.key.enter")}>
              ↵
            </Kbd>
            {t("search.key.open")}
          </span>
          <span class="search__key">
            <Kbd size="sm" ariaLabel={t("search.key.escapeKey")}>
              Esc
            </Kbd>
            {t("search.key.escape")}
          </span>
        </div>
      </footer>
    </DialogShell>
  );
}
