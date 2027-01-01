import {
  createEffect,
  createMemo,
  createProjection,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
} from "solid-js";
import { BotAvatar } from "@/entities/bot";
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
import {
  dateTimeLabel,
  effectiveTimeZone,
  plainPreview,
  timeOfDay,
  zonedDayNumber,
} from "@/shared/lib/format";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import EmptyState from "@/shared/ui/EmptyState";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Kbd from "@/shared/ui/Kbd";
import SearchInput from "@/shared/ui/SearchInput";
import { LoadingState } from "@/shared/ui/Spinner";
import SearchFiltersBar, { type SearchRange } from "./SearchFilters";
import "./SearchDialog.css";

// How long the surface waits after a keystroke before it asks the Space. A
// fast typist keeps the last answer on screen until the new one lands.
const SEARCH_DELAY_MS = 150;

// How far back each time range reaches, in hours.
const SEARCH_RANGES: Record<SearchRange, number | null> = {
  any: null,
  day: 24,
  week: 24 * 7,
  month: 24 * 30,
};

// A long group would push every later kind off the screen, so it shows its
// newest few matches and offers the rest at its tail. Only a group with
// another non-empty group after it is worth folding.
const FOLD_OVER = 5;
const FOLD_SHOWN = 3;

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

// The words the reader typed mark the matching run in the title and snippet.
// The preview is escaped before the pattern is built, so the query stays text.
// Only Message words are Markdown, so only they take the preview treatment;
// names such as File titles keep every character they were given.
function Highlighted(props: { text: string; query: string; plain?: boolean }) {
  const parts = createMemo(() => {
    const source = props.plain === false ? props.text : plainPreview(props.text);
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

// A match keeps its conversation or Bot as its mark: a Bot's own picture, a
// Group's or Board's icon, or the neutral Message mark when the source is not
// among the lists this page holds.
type RowSource =
  { via: "bot"; name: string; picture?: Bot["picture"] } | { via: "icon"; icon: IconName };

function RowSourceIcon(props: { source: RowSource }) {
  const bot = () => {
    const source = props.source;
    return source.via === "bot" ? source : null;
  };
  const icon = () => {
    const source = props.source;
    return source.via === "icon" ? source.icon : "dot";
  };
  return (
    <span class="search__row-icon">
      <Show when={bot()} fallback={<Icon name={icon()} size="sm" />}>
        {(source) => <BotAvatar name={source().name} picture={source().picture} size="md" />}
      </Show>
    </span>
  );
}

function ResultRow(props: {
  kind: SearchKind;
  result: SearchResult;
  query: string;
  // The source and author in the reader's words; the row only says it once.
  meta?: string;
  time?: string | null;
  // The source and author hoisted to the group head, kept here for screen
  // readers so every row still names its own attribution.
  attribution?: string;
  // The exact time a row keeps when the shared displayed time moved to the
  // group head.
  preciseTime?: string | null;
  // The one-line kind at the end of a recent visit.
  type?: string;
  source: RowSource;
  optionId: string;
  selected: boolean;
  onOpen: () => void;
  onHover: () => void;
}) {
  // A Message's own words are the result; a File's carrier text is the
  // Message hit beside it, so the File row shows its name alone.
  const primary = () => {
    if (props.kind === "message") return props.result.snippet ?? props.result.title ?? "";
    return props.result.title ?? props.result.snippet ?? "";
  };
  const secondary = () => {
    if (props.kind === "message" || props.kind === "file") return null;
    return props.result.title != null && props.result.snippet != null ? props.result.snippet : null;
  };
  const primaryPlain = () => props.kind === "message" || props.result.title == null;
  const rowClass = () =>
    [
      "search__row",
      props.type !== undefined
        ? "search__row--entity"
        : props.kind === "message"
          ? "search__row--message"
          : props.kind === "file"
            ? "search__row--file"
            : "",
    ]
      .filter(Boolean)
      .join(" ");
  const hasMeta = () =>
    props.type === undefined && ((props.meta ?? "") !== "" || (props.time ?? null) !== null);
  return (
    <div
      class={rowClass()}
      id={props.optionId}
      role="option"
      tabindex={-1}
      aria-selected={props.selected ? "true" : "false"}
      onMouseMove={() => props.onHover()}
      onClick={() => props.onOpen()}
      onKeyDown={(event) => {
        if (event.key !== "Enter" && event.key !== " ") return;
        event.preventDefault();
        props.onOpen();
      }}
    >
      <RowSourceIcon source={props.source} />
      <span class="search__row-body">
        <span class="search__row-title">
          <Highlighted text={primary()} query={props.query} plain={primaryPlain()} />
          <Show when={props.result.archived === true}>
            <span class="search__row-archived">{t("search.row.archived")}</span>
          </Show>
        </span>
        <Show when={secondary()}>
          {(snippet) => (
            <span class="search__row-snippet">
              <Highlighted text={snippet()} query={props.query} />
            </span>
          )}
        </Show>
        <Show when={props.attribution}>
          {(attribution) => (
            <span class="search__row-attribution sr-only">
              {attribution()}
              <Show when={props.preciseTime}>
                {(precise) => (
                  <>
                    {" · "}
                    <time datetime={props.result.at ?? undefined}>{precise()}</time>
                  </>
                )}
              </Show>
            </span>
          )}
        </Show>
        <Show when={hasMeta()}>
          <span class="search__row-meta">
            <Show when={(props.meta ?? "") !== ""}>
              <span class="search__row-source">{props.meta}</span>
            </Show>
            <Show when={props.time != null}>
              <time class="search__row-time" datetime={props.result.at ?? undefined}>
                {props.time}
              </time>
            </Show>
          </span>
        </Show>
      </span>
      <Show when={props.type}>
        <span class="search__row-type">{props.type}</span>
      </Show>
    </div>
  );
}

// Recent visits and search hits open identically. The group tail is the only
// option that expands in place instead of navigating.
type NavItem = RecentSearchVisit | { more: SearchKind };

// The source, author, and shared displayed time a whole result group repeats
// at its head instead of on every row.
interface GroupHeading {
  attribution: string;
  time: string | null;
}

// A normal search shows Messages first; the file narrowing makes Files the
// leading kind. The Space's order inside every group is never touched.
function arrangeGroups(
  groups: SearchResults["groups"],
  fileFirst: boolean,
): SearchResults["groups"] {
  const shown = groups.filter((group) => group.results.length > 0);
  const first = fileFirst ? "file" : "message";
  return [
    ...shown.filter((group) => group.kind === first),
    ...shown.filter((group) => group.kind !== first),
  ];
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
  // The file narrowing the shown answer was asked with, so a pending change
  // does not reorder the answer already on screen.
  const [answeredFileOnly, setAnsweredFileOnly] = createSignal(false);
  // Which long groups the reader already opened. A condition change starts
  // over; older pages keep the reader's choice.
  const [expandedGroups, setExpandedGroups] = createSignal<ReadonlySet<SearchKind>>(new Set());
  // The blank surface keeps the narrowings behind a quiet toggle until the
  // reader opens them, so the first look stays a field and recent visits.
  const [filtersOpen, setFiltersOpen] = createSignal(false);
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

  async function requestMatches() {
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
      });
      if (current !== generation) return;
      setAnswer(found);
      setExpandedGroups(new Set<SearchKind>());
      setNextCursor(found.next_cursor ?? null);
      setAnsweredQuery(words);
      setAnsweredFileOnly(fileOnly());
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
      setAnsweredFileOnly(false);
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
    void requestMatches();
  }

  // The bottom action can be used before the reader expands a preview. Never
  // tuck the older matches it just fetched behind that same preview.
  function revealOlderPage(page: SearchResults) {
    setNextCursor(page.next_cursor ?? null);
    setExpandedGroups((expanded) => {
      const next = new Set(expanded);
      for (const group of page.groups) {
        if (group.results.length > 0) next.add(group.kind);
      }
      return next;
    });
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
      revealOlderPage(found);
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
      revealOlderPage(found);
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
    setFiltersOpen(false);
    if (value.trim() === "") {
      setLoading(false);
      setAnswer(null);
      setNextCursor(null);
      setAnsweredQuery("");
      setAnsweredFileOnly(false);
      return;
    }
    if (composing) {
      setLoading(false);
      return;
    }
    timer = window.setTimeout(() => {
      timer = undefined;
      void requestMatches();
    }, SEARCH_DELAY_MS);
  }

  function narrow() {
    // Before typing, let the reader adjust several conditions in one go.
    if (query().trim() === "") setFiltersOpen(true);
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
        ? t("search.you")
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

  // A Bot writing in its own Chat is both the source and the author, so its
  // name appears once; any other pairing keeps both even when the labels
  // happen to read the same.
  function sourceIsAuthor(result: SearchResult): boolean {
    const author = result.author;
    if (author == null || author.kind !== "bot" || result.place == null) return false;
    const bot = props.bots.find((known) => known.chat === result.place);
    return bot?.id === author.id;
  }

  // Share the three calendar formats across all pages of the current search.
  const calendar = createMemo(() => {
    const timeZone = effectiveTimeZone();
    const day: Intl.DateTimeFormatOptions = { timeZone, month: "short", day: "numeric" };
    return {
      year: new Intl.DateTimeFormat("en-US", { timeZone, year: "numeric" }),
      local: new Intl.DateTimeFormat(locale(), day),
      full: new Intl.DateTimeFormat(locale(), { ...day, year: "numeric" }),
    };
  });

  // A short time: the clock for today, a word for yesterday, and the calendar
  // day after that, with the year only when it is not the current one. Every
  // boundary is the viewer's calendar day.
  function shortWhen(at: string | null | undefined): string | null {
    if (at == null) return null;
    const date = new Date(at);
    if (Number.isNaN(date.getTime())) return null;
    const tz = effectiveTimeZone();
    const now = new Date();
    const day = zonedDayNumber(date, tz);
    const today = zonedDayNumber(now, tz);
    if (day === today) return timeOfDay(at, tz) || null;
    if (day === today - 1) return t("search.yesterday");
    const { year, local, full } = calendar();
    return (year.format(date) === year.format(now) ? local : full).format(date);
  }

  // Compare all loaded results, including folded rows. A Group or Board keeps
  // attribution on each row even if the current page has only one author.
  function groupHeading(results: SearchResult[]): GroupHeading | null {
    const first = results[0];
    if (results.length < 2 || !first?.place || !first.author?.id) return null;
    const { place, author } = first;
    if (
      results.some(
        (row) =>
          row.place !== place || row.author?.kind !== author.kind || row.author.id !== author.id,
      )
    )
      return null;
    const bot = props.bots.find((known) => known.chat === place);
    if (!bot) return null;
    const writer = authorName(author);
    if (!writer) return null;
    // Yesterday and date-only labels can hide different times of day.
    const minute = (at?: string | null) => (at ? Math.floor(Date.parse(at) / 60_000) : NaN);
    const start = minute(first.at);
    return {
      attribution: sourceIsAuthor(first) ? bot.name : `${bot.name} · ${writer}`,
      time: results.every((row) => minute(row.at) === start) ? shortWhen(first.at) : null,
    };
  }

  // What the row says before the time: where it sits and who wrote it, each
  // once. A title that already names the place does not say it again, and a
  // Bot writing in its own Chat does not repeat its name.
  function meta(kind: SearchKind, result: SearchResult): string {
    const title =
      kind === "message"
        ? (result.snippet ?? result.title ?? "")
        : (result.title ?? result.snippet ?? "");
    const place = placeName(result.place);
    const author = authorName(result.author);
    const parts: string[] = [];
    if (place !== null && place !== title) parts.push(place);
    if (author !== null && !sourceIsAuthor(result) && author !== title) parts.push(author);
    return parts.join(" · ");
  }

  // The leading mark: a Message borrows its source's picture or icon; a Bot
  // result shows the Bot itself; every other kind keeps its own file/page mark.
  function rowSource(kind: SearchKind, result: SearchResult): RowSource {
    if (kind === "bot") {
      const known =
        props.bots.find((bot) => bot.id === result.id) ??
        props.bots.find((bot) => bot.name === result.title);
      const name = result.title ?? known?.name;
      if (name !== undefined && name !== "") {
        return { via: "bot", name, picture: known?.picture };
      }
      return { via: "icon", icon: "message" };
    }
    if (kind === "group") return { via: "icon", icon: "users" };
    if (kind === "board") return { via: "icon", icon: "columns" };
    if (kind === "file") return { via: "icon", icon: "file" };
    if (kind === "page") return { via: "icon", icon: "presentation" };
    if (kind === "canvas") return { via: "icon", icon: "book" };
    if (kind === "message") {
      const place = result.place;
      if (place != null) {
        if (props.groups.some((known) => known.id === place)) {
          return { via: "icon", icon: "users" };
        }
        if (props.boards.some((known) => known.board === place)) {
          return { via: "icon", icon: "columns" };
        }
        const bot = props.bots.find((known) => known.chat === place);
        if (bot !== undefined && bot.name !== "") {
          return { via: "bot", name: bot.name, picture: bot.picture };
        }
      }
      return { via: "icon", icon: "message" };
    }
    return { via: "icon", icon: "dot" };
  }

  function entityType(kind: SearchKind): string {
    if (kind === "bot") return t("search.result.bot");
    if (kind === "group") return t("search.result.group");
    if (kind === "board") return t("search.result.board");
    return kindLabel(kind);
  }

  const resultGroups = createMemo(() => arrangeGroups(answer()?.groups ?? [], answeredFileOnly()));

  const plans = createMemo(() => {
    const groups = resultGroups();
    let offset = 0;
    return groups.map((group, index) => {
      const foldable =
        (group.kind === "message" || group.kind === "file") &&
        group.results.length > FOLD_OVER &&
        index < groups.length - 1;
      const folded = foldable && !expandedGroups().has(group.kind);
      const shown = folded ? group.results.slice(0, FOLD_SHOWN) : group.results;
      const start = offset;
      offset += shown.length + (folded ? 1 : 0);
      return { group, shown, folded, start, heading: groupHeading(group.results) };
    });
  });

  const blankSurface = () => !error() && !loading() && answer() === null && query().trim() === "";

  const navItems = createMemo<NavItem[]>(() => {
    if (blankSurface()) return props.recent ?? [];
    const items: NavItem[] = [];
    for (const { group, shown, folded } of plans()) {
      for (const result of shown) items.push({ kind: group.kind, result });
      if (folded) items.push({ more: group.kind });
    }
    return items;
  });

  // The highlighted row wraps around; Enter opens it, or the first row when
  // the pointer never chose one.
  const effectiveActive = () => {
    const count = navItems().length;
    if (count === 0) return -1;
    const at = active();
    return at >= 0 && at < count ? at : 0;
  };
  let previousActive = -1;
  const selectedRows = createProjection<Record<number, boolean>>((draft) => {
    const next = effectiveActive();
    if (previousActive !== next) {
      if (previousActive >= 0) delete draft[previousActive];
      if (next >= 0) draft[next] = true;
      previousActive = next;
    }
  }, {});
  const isSelected = (index: number) => selectedRows[index] === true;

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

  const filtersVisible = () => query().trim() !== "" || hasActiveFilters() || filtersOpen();

  const showFilterToggle = () => query() === "" && !hasActiveFilters();

  function toggleFilters() {
    setFiltersOpen((open) => !open);
  }

  // The narrowed field changes the answer; its chip or toggle keeps the
  // pointer, never the field, so a phone does not open its keyboard for it.
  function changeScope(value: string) {
    setScope(parseScope(value));
    narrow();
  }

  function changeRange(value: SearchRange) {
    setRange(value);
    narrow();
  }

  function changeFileOnly(value: boolean) {
    setFileOnly(value);
    narrow();
  }

  // The reader opens the rest of a long group. The first newly shown record
  // takes its place in the list, while the field keeps the keyboard.
  function expandGroup(kind: SearchKind, firstNewIndex: number) {
    setExpandedGroups((known) => {
      const next = new Set(known);
      next.add(kind);
      return next;
    });
    setActive(firstNewIndex);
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
    // While typing, the last answer stays visible but the keyboard must not
    // open one of its rows as if it answered the new words or conditions.
    if (loading() || query().trim() !== answeredQuery()) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      const count = navItems().length;
      if (count === 0) return;
      event.preventDefault();
      setActive((current) => {
        const known = current >= 0 && current < count ? current : 0;
        return event.key === "ArrowDown" ? (known + 1) % count : (known - 1 + count) % count;
      });
      return;
    }
    if (event.key === "Home" || event.key === "End") {
      const count = navItems().length;
      if (count === 0) return;
      event.preventDefault();
      setActive(event.key === "Home" ? 0 : count - 1);
      return;
    }
    if (event.key !== "Enter") return;
    const at = effectiveActive();
    const item = navItems()[at];
    if (item === undefined) return;
    event.preventDefault();
    if ("more" in item) expandGroup(item.more, at);
    else openResult(item.kind, item.result);
  }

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
        <div class="search__input-wrap">
          <SearchInput
            class="search__field search__input"
            value={query()}
            placeholder={t("search.placeholder")}
            ariaLabel={t("search.title")}
            role="combobox"
            ariaExpanded={navItems().length > 0}
            ariaControls={navItems().length > 0 ? listId : undefined}
            ariaActiveDescendant={activeOptionId()}
            ariaAutocomplete="list"
            ariaHasPopup="listbox"
            ref={bindInput}
            onInput={typeQuery}
            onKeyDown={onFieldKeyDown}
          />
          <Show when={showFilterToggle()}>
            <IconButton
              icon="filter"
              label={t("search.filters")}
              size="md"
              class="search__filter-toggle"
              ariaExpanded={filtersVisible()}
              ariaControls={filtersVisible() ? "search-filters" : undefined}
              onClick={toggleFilters}
            />
          </Show>
        </div>
      )}
      // Cancel sits beside the field, where the eye already is, and is the
      // surface's one close control.
      headerActions={
        <Button variant="quiet" class="search__cancel" onClick={props.onClose}>
          {t("common.cancel")}
        </Button>
      }
    >
      <Show when={filtersVisible()}>
        <SearchFiltersBar
          bots={props.bots}
          groups={props.groups}
          boards={props.boards}
          scope={scopeValue()}
          range={range()}
          fileOnly={fileOnly()}
          onScope={changeScope}
          onRange={changeRange}
          onFileOnly={changeFileOnly}
        />
      </Show>
      <section
        class="search__body"
        aria-live="polite"
        aria-busy={loading() ? "true" : "false"}
        aria-label={t("search.results")}
      >
        <Show when={blankSurface()}>
          <Show when={props.recent !== undefined && props.recent.length > 0}>
            <div class="search__recent" id={listId} role="listbox" aria-label={t("search.recent")}>
              <h2 class="search__heading">{t("search.recent")}</h2>
              <ul class="search__results" role="presentation">
                <For each={props.recent ?? []}>
                  {(visit, index) => (
                    <li role="presentation">
                      <ResultRow
                        kind={visit.kind}
                        result={visit.result}
                        query=""
                        type={entityType(visit.kind)}
                        source={rowSource(visit.kind, visit.result)}
                        optionId={optionId(index())}
                        selected={isSelected(index())}
                        onHover={() => setActive(index())}
                        onOpen={() => openResult(visit.kind, visit.result)}
                      />
                    </li>
                  )}
                </For>
              </ul>
            </div>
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
            when={plans().length > 0}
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
              <For each={plans()}>
                {(plan) => (
                  // biome-ignore lint/a11y/useSemanticElements: each kind group labels a listbox section, not a form fieldset.
                  <section
                    class="search__group"
                    role="group"
                    aria-label={kindLabel(plan.group.kind)}
                  >
                    <div class="search__group-head">
                      <h2 class="search__heading">{kindLabel(plan.group.kind)}</h2>
                      <Show when={plan.heading}>
                        {(heading) => (
                          <>
                            <span class="search__group-context">{heading().attribution}</span>
                            <Show when={heading().time}>
                              {(time) => <span class="search__group-time">{time()}</span>}
                            </Show>
                          </>
                        )}
                      </Show>
                    </div>
                    <ul class="search__results" role="presentation">
                      <For each={plan.shown}>
                        {(result, index) => {
                          const flat = () => plan.start + index();
                          return (
                            <li role="presentation">
                              <ResultRow
                                kind={plan.group.kind}
                                result={result}
                                query={answeredQuery()}
                                meta={plan.heading === null ? meta(plan.group.kind, result) : ""}
                                time={plan.heading?.time != null ? null : shortWhen(result.at)}
                                attribution={plan.heading?.attribution}
                                preciseTime={
                                  plan.heading?.time != null && result.at
                                    ? dateTimeLabel(result.at)
                                    : null
                                }
                                source={rowSource(plan.group.kind, result)}
                                optionId={optionId(flat())}
                                selected={isSelected(flat())}
                                onHover={() => setActive(flat())}
                                onOpen={() => openResult(plan.group.kind, result)}
                              />
                            </li>
                          );
                        }}
                      </For>
                      <Show when={plan.folded}>
                        <li role="presentation">
                          <div
                            class="search__row search__row--more"
                            id={optionId(plan.start + plan.shown.length)}
                            role="option"
                            tabindex={-1}
                            aria-selected={
                              isSelected(plan.start + plan.shown.length) ? "true" : "false"
                            }
                            onMouseMove={() => setActive(plan.start + plan.shown.length)}
                            onMouseDown={(event) => event.preventDefault()}
                            onClick={() =>
                              expandGroup(plan.group.kind, plan.start + plan.shown.length)
                            }
                            onKeyDown={(event) => {
                              if (event.key !== "Enter" && event.key !== " ") return;
                              event.preventDefault();
                              expandGroup(plan.group.kind, plan.start + plan.shown.length);
                            }}
                          >
                            {t(
                              plan.group.kind === "message"
                                ? "search.moreMessages"
                                : "search.moreFiles",
                            )}
                            <Icon name="chevron-down" size="sm" />
                          </div>
                        </li>
                      </Show>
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
      <Show when={navItems().length > 0}>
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
      </Show>
    </DialogShell>
  );
}
