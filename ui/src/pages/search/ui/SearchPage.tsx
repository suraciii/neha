// The search page's surface: the search dialog, gated by the shell's route. The
// shell keeps opening and closing it (and the phone history and focus that go
// with them); the page runs the Space's search and hands the chosen result back
// to the shell, which navigates.
import type { Accessor } from "solid-js";
import { createSignal, Show } from "solid-js";
import type {
  Account,
  BoardView,
  Bot,
  CommandArgs,
  Commands,
  Group,
  SearchKind,
  SearchResult,
  SearchResults,
  User,
} from "@/shared/api";
import SearchDialog, { type RecentSearchVisit, type SearchFilters } from "./SearchDialog";

export interface SearchPageProps {
  commands: Commands;
  account: Accessor<Account>;
  // Every Bot the surface may narrow the search to.
  bots: Accessor<Bot[]>;
  groups: Accessor<Group[]>;
  // The Boards the surface may narrow the search to.
  boards: Accessor<BoardView[]>;
  users: Accessor<User[]>;
  // The shell's route says the surface is open.
  open: Accessor<boolean>;
  // Opens one result at its place; answers whether the client could open it.
  onOpen: (kind: SearchKind, result: SearchResult) => boolean;
  onClose: () => void;
}

export default function SearchPage(props: SearchPageProps) {
  // The entities opened from the surface during this visit, kept as ids only:
  // no title or snippet enters memory or browser storage, and the empty state
  // re-resolves every visit against the lists this account may read right now,
  // so a revoked Bot, Group, or Board disappears at once.
  type StoredVisit = { kind: SearchKind; id: string };
  const [recent, setRecent] = createSignal<StoredVisit[]>([]);

  function storedVisit(kind: SearchKind, result: SearchResult): StoredVisit | null {
    if (kind === "bot") return { kind, id: result.id };
    if (kind === "group") return { kind, id: result.place ?? result.id };
    if (kind === "board") return { kind, id: result.place ?? result.id };
    // A Message, File, or Canvas hit cannot be re-checked against a readable
    // list without asking the Space again, so it never becomes a recent visit.
    return null;
  }

  function openResult(kind: SearchKind, result: SearchResult): boolean {
    const opened = props.onOpen(kind, result);
    if (!opened) return false;
    const visit = storedVisit(kind, result);
    if (visit === null) return true;
    setRecent((known) =>
      [visit, ...known.filter((entry) => entry.kind !== visit.kind || entry.id !== visit.id)].slice(
        0,
        5,
      ),
    );
    return true;
  }

  function recentVisits(): RecentSearchVisit[] {
    return recent().flatMap((visit): RecentSearchVisit[] => {
      if (visit.kind === "bot") {
        const bot = props.bots().find((known) => known.id === visit.id);
        return bot === undefined
          ? []
          : [{ kind: "bot" as const, result: { id: bot.id, title: bot.name } }];
      }
      if (visit.kind === "group") {
        const group = props.groups().find((known) => known.id === visit.id);
        return group === undefined
          ? []
          : [
              {
                kind: "group" as const,
                result: { id: group.id, title: group.name, place: group.id },
              },
            ];
      }
      if (visit.kind === "board") {
        const board = props.boards().find((known) => known.board === visit.id);
        return board === undefined
          ? []
          : [
              {
                kind: "board" as const,
                result: { id: board.board, title: board.name, place: board.board },
              },
            ];
      }
      return [];
    });
  }

  // Runs one search for the surface. The Space groups the matches by kind and
  // reads only what this account can read.
  async function runSearch(query: string, filters: SearchFilters): Promise<SearchResults> {
    const arguments_: CommandArgs<"search"> = { query };
    if (filters.bot !== null) arguments_.bot = filters.bot;
    if (filters.group !== null) arguments_.chat = filters.group;
    if (filters.board !== null) arguments_.chat = filters.board;
    if (filters.file) arguments_.file = true;
    if (filters.since !== null) arguments_.since = filters.since;
    if (filters.before !== undefined) arguments_.before = filters.before;
    if (filters.older) arguments_.older = true;

    return props.commands.command("search", arguments_);
  }

  return (
    <Show when={props.open()}>
      <SearchDialog
        account={props.account()}
        bots={props.bots()}
        groups={props.groups()}
        boards={props.boards()}
        users={props.users()}
        recent={recentVisits()}
        onSearch={runSearch}
        onOpen={openResult}
        onClose={props.onClose}
      />
    </Show>
  );
}
