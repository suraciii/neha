//! The Page, File, and Library slice of the fake Space: state, reset, and commands.

import type {
  CommandResultMap,
  FileSummary,
  LibraryPinKey,
  LibraryPinKind,
  PageAccess,
  PageView,
} from "@/shared/api";
import type { FakeContext } from "./context";
import type { FakeSpace } from "./state";

export function pagesState() {
  return {
    files: [] as FileSummary[],
    // The HTML each File holds, so the File download path can answer it.
    fileContents: {} as Record<string, string>,
    // The Pages the Space holds, like `page_show` answers them. A page keeps its
    // current metadata here; the Cards and viewers under test read it again
    // whenever the record says a Page changed.
    pages: [] as PageView[],
    // Pages that exist but that the caller may not read: `page_show` refuses them
    // the way the Space refuses a private Page, without saying it exists.
    pagePrivate: {} as Record<string, boolean>,
    // The HTML each Page's content route answers, by Page. A test may leave one
    // out to model a missing blob.
    pageContents: {} as Record<string, string>,
    // The `page_show` reads the client sent, in order.
    pageShows: [] as string[],
    // The owner writes the client sent, in order.
    pageRenames: [] as { page: string; title: string }[],
    pageSharings: [] as { page: string; access: PageAccess }[],
    pageDeletes: [] as string[],
    // The reader's Library pins as the Space keeps them, by `account:scope`, so
    // they survive a reload the way a browser preference did not.
    libraryPins: {} as Record<string, LibraryPinKey[]>,
    // The pin writes the client sent, in order.
    libraryPinSets: [] as {
      scope: string;
      item_kind: LibraryPinKind;
      item_id: string;
      pinned: boolean;
    }[],
    // A `page_library` read can be held open, so a test can read the loading
    // state and a failed read's retry.
    pageLibraryDelay: null as null | (() => Promise<void>),
  };
}

export function resetPages(space: FakeSpace): void {
  space.files = [];
  space.fileContents = {};
  space.pages = [];
  space.pagePrivate = {};
  space.pageContents = {};
  space.pageShows = [];
  space.pageRenames = [];
  space.pageSharings = [];
  space.pageDeletes = [];
  space.libraryPins = {};
  space.libraryPinSets = [];
  space.pageLibraryDelay = null;
}

export function pagesCommand(ctx: FakeContext, name: string, args: unknown): unknown {
  const { space, account, emit, refuseCommand, copyPage } = ctx;
  switch (name) {
    case "file_list":
      return [...space.files] satisfies CommandResultMap["file_list"];
    case "page_show": {
      const asked = args as { page: string };
      space.pageShows.push(asked.page);
      const known = space.pages.find((page) => page.id === asked.page);
      // A Page the caller may not read and a Page that does not exist get the
      // same refusal, as the Space answers both.
      if (!known || space.pagePrivate[asked.page] === true) {
        throw refuseCommand("not_found", "no such Page");
      }
      return copyPage(known) satisfies CommandResultMap["page_show"];
    }
    case "library_pin_set": {
      const asked = args as {
        scope: string;
        item_kind: LibraryPinKind;
        item_id: string;
        pinned: boolean;
      };
      if (space.refuse.library_pin_set) throw space.refuse.library_pin_set;
      space.libraryPinSets.push({ ...asked });
      const bots = [space.bot, space.otherBot, ...space.extraBots];
      const botScope = bots.some((bot) => bot.id === asked.scope);
      const boardScope = space.boards.some((board) => board.board === asked.scope);
      if (!botScope && !boardScope) throw refuseCommand("not_found", "no such Library");
      const key = `${space.account.id}:${asked.scope}`;
      const current = space.libraryPins[key] ?? [];
      if (asked.pinned) {
        // Pinning names an item the caller may read in that Library; unpinning
        // always works, even for an item that is gone.
        const library = space.boardLibraries[asked.scope];
        const visible = botScope
          ? asked.item_kind === "page"
            ? space.pages.some(
                (page) =>
                  page.id === asked.item_id &&
                  page.bot === asked.scope &&
                  space.pagePrivate[page.id] !== true,
              )
            : space.files.some(
                (file) =>
                  file.id === asked.item_id &&
                  file.author.kind === "bot" &&
                  file.author.id === asked.scope,
              )
          : asked.item_kind === "page"
            ? (library?.pages.some((page) => page.id === asked.item_id) ?? false)
            : (library?.files.some((file) => file.id === asked.item_id) ?? false);
        if (!visible) throw refuseCommand("not_found", "no such item in this Library");
        if (current.length >= 50) {
          throw refuseCommand("invalid_argument", "a reader may pin 50 items in one Library");
        }
        if (
          !current.some((pin) => pin.item_kind === asked.item_kind && pin.item_id === asked.item_id)
        ) {
          space.libraryPins[key] = [
            ...current,
            { item_kind: asked.item_kind, item_id: asked.item_id },
          ];
        }
      } else {
        space.libraryPins[key] = current.filter(
          (pin) => pin.item_kind !== asked.item_kind || pin.item_id !== asked.item_id,
        );
      }
      return {
        user: space.account.id,
        scope: asked.scope,
        item_kind: asked.item_kind,
        item_id: asked.item_id,
        pinned: asked.pinned,
      } satisfies CommandResultMap["library_pin_set"];
    }
    case "page_rename": {
      const asked = args as { page: string; title: string };
      space.pageRenames.push(asked);
      const known = space.pages.find((page) => page.id === asked.page);
      if (!known || known.owner !== space.account.id) {
        throw refuseCommand("not_found", "no such Page");
      }
      const title = asked.title.trim();
      if (title === "") throw refuseCommand("invalid_argument", "a Page needs a title");
      space.pages = space.pages.map((page) =>
        page.id === known.id ? { ...page, title, updated: "2026-01-01T00:00:02.000Z" } : page,
      );
      emit("neha.page.renamed", { page: known.id, title });
      const next = space.pages.find((page) => page.id === known.id);
      if (!next) throw refuseCommand("not_found", "no such Page");
      return { ...copyPage(next), user: account.id } satisfies CommandResultMap["page_rename"];
    }
    case "page_sharing": {
      const asked = args as { page: string; access: PageAccess };
      space.pageSharings.push(asked);
      const known = space.pages.find((page) => page.id === asked.page);
      if (!known || known.owner !== space.account.id) {
        throw refuseCommand("not_found", "no such Page");
      }
      if (asked.access.kind === "people" && asked.access.users.length === 0) {
        throw refuseCommand("invalid_argument", "a Page shared with People names someone");
      }
      const previous = known.access;
      space.pages = space.pages.map((page) =>
        page.id === known.id
          ? { ...page, access: asked.access, updated: "2026-01-01T00:00:02.000Z" }
          : page,
      );
      emit("neha.page.access.changed", {
        page: known.id,
        previous,
        access: asked.access,
      });
      const next = space.pages.find((page) => page.id === known.id);
      if (!next) throw refuseCommand("not_found", "no such Page");
      return { ...copyPage(next), user: account.id } satisfies CommandResultMap["page_sharing"];
    }
    case "page_delete": {
      const asked = args as { page: string };
      space.pageDeletes.push(asked.page);
      const known = space.pages.find((page) => page.id === asked.page);
      if (!known || known.owner !== space.account.id) {
        throw refuseCommand("not_found", "no such Page");
      }
      space.pages = space.pages.filter((page) => page.id !== known.id);
      emit("neha.page.deleted", { page: known.id, access: known.access });
      return { page: known.id, user: account.id } satisfies CommandResultMap["page_delete"];
    }
    case "page_public_link_enable":
    case "page_public_link_revoke": {
      const asked = args as { page: string };
      const known = space.pages.find((page) => page.id === asked.page);
      if (!known || known.owner !== space.account.id) {
        throw refuseCommand("not_found", "no such Page");
      }
      return {
        ...copyPage(known),
        user: account.id,
      } satisfies CommandResultMap["page_public_link_enable"];
    }
  }
  throw new Error(`the fake Space cannot answer ${name}`);
}
