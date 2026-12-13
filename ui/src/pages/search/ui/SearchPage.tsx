// The search page's surface: the search dialog, gated by the shell's route. The
// shell keeps opening and closing it (and the phone history and focus that go
// with them); the page runs the Space's search and hands the chosen result back
// to the shell, which navigates.
import type { Accessor } from "solid-js";
import { Show } from "solid-js";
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
import SearchDialog, { type SearchFilters } from "./SearchDialog";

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
  // Runs one search for the surface. The Space groups the matches by kind and
  // reads only what this account can read.
  async function runSearch(query: string, filters: SearchFilters): Promise<SearchResults> {
    const arguments_: CommandArgs<"search"> = { query };
    if (filters.bot !== null) arguments_.bot = filters.bot;
    if (filters.group !== null) arguments_.chat = filters.group;
    if (filters.board !== null) arguments_.chat = filters.board;
    if (filters.file) arguments_.file = true;
    if (filters.since !== null) arguments_.since = filters.since;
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
        onSearch={runSearch}
        onOpen={props.onOpen}
        onClose={props.onClose}
      />
    </Show>
  );
}
