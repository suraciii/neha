import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, BoardView, Commands, User } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { fileOf, pageOf } from "@/test/fakeSpace";
import BoardLibrary from "./BoardLibrary";

const account = {
  id: "u1",
  display_name: "Ada",
  is_admin: false,
  role: "member",
} as unknown as Account;

function boardOf(board: string, name: string): BoardView {
  return {
    board,
    owner: "u1",
    name,
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived: false,
  };
}

const boardOne = boardOf("board1", "Launch Board");
const boardTwo = boardOf("board2", "Other Board");
const pageOne = pageOf({ id: "pg1", chat: "board1", title: "Plan" });
const pageTwo = pageOf({ id: "pg2", chat: "board2", title: "Notes" });

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("the Board Library's pins", () => {
  it("reads the next Board's pins while the previous Board's pin write is on its way", async () => {
    setLocale("en-US");
    let releasePin: (() => void) | undefined;
    const command = vi.fn(async (name: string, args: { board?: string; scope?: string }) => {
      if (name === "board_library") {
        const board = args.board;
        return {
          board,
          pages: [board === "board1" ? pageOne : pageTwo],
          files: [],
          pins: board === "board2" ? [{ item_kind: "page", item_id: "pg2" }] : [],
        };
      }
      if (name === "library_pin_set") {
        await new Promise<void>((resolve) => {
          releasePin = resolve;
        });
        return {};
      }
      throw new Error(`unexpected ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const [current, setCurrent] = createSignal(boardOne);
    const view = render(() => (
      <BoardLibrary
        board={current()}
        boards={[boardOne, boardTwo]}
        account={account}
        users={[] as User[]}
        commands={commands}
        events={() => 0}
        pageEvents={0}
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelector('[data-pin-key="page:pg1"]')).toBeTruthy(),
    );

    const pin = view.container.querySelector<HTMLButtonElement>('[data-pin-key="page:pg1"]');
    if (!pin) throw new Error("no pin control on the first Board's row");
    fireEvent.click(pin);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("library_pin_set", {
        scope: "board1",
        item_kind: "page",
        item_id: "pg1",
        pinned: true,
      }),
    );

    // The next Board's Library reads its own pins while the first Board's write
    // is still in flight: the old write must not swallow them.
    setCurrent(boardTwo);
    await waitFor(() =>
      expect(view.container.querySelector('[data-pin-key="page:pg2"]')).toBeTruthy(),
    );
    await waitFor(() =>
      expect(
        view.container
          .querySelector<HTMLButtonElement>('[data-pin-key="page:pg2"]')
          ?.getAttribute("aria-pressed"),
      ).toBe("true"),
    );
    expect(
      [...view.container.querySelectorAll<HTMLElement>(".board-library__title")].map(
        (known) => known.textContent,
      ),
    ).toContain("Pinned");

    // The first Board's write landing changes nothing about the Board on screen.
    releasePin?.();
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(
      view.container
        .querySelector<HTMLButtonElement>('[data-pin-key="page:pg2"]')
        ?.getAttribute("aria-pressed"),
    ).toBe("true");
  });

  it("loads more regular pages and files from the cursors the Space named while the pinned area stays whole", async () => {
    setLocale("en-US");
    const pageTwo = pageOf({ id: "pg3", chat: "board1", title: "Older plan" });
    const fileOne = fileOf({ id: "f1", chat: "board1", name: "one.txt" });
    const fileTwo = fileOf({ id: "f2", chat: "board1", name: "older.txt" });
    const pinned = [{ item_kind: "page" as const, item_id: "pg1" }];
    const command = vi.fn(
      async (
        name: string,
        args: { board?: string; pages_cursor?: { page: string }; files_cursor?: string },
      ) => {
        if (name !== "board_library") throw new Error(`unexpected ${name}`);
        if (args.pages_cursor !== undefined) {
          return { pages: [pageOne, pageTwo], files: [fileOne], pins: pinned };
        }
        if (args.files_cursor !== undefined) {
          return { pages: [pageOne], files: [fileOne, fileTwo], pins: pinned };
        }
        return {
          pages: [pageOne],
          files: [fileOne],
          pins: pinned,
          next_pages_cursor: { updated: "2026-01-01T00:00:00.000Z", page: "pg1" },
          next_files_cursor: "5",
        };
      },
    );
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <BoardLibrary
        board={boardOne}
        boards={[boardOne]}
        account={account}
        users={[] as User[]}
        commands={commands}
        events={() => 0}
        pageEvents={0}
      />
    ));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Load more pages" })).toBeTruthy(),
    );
    expect(view.container.querySelectorAll('[data-pin-key="page:pg1"]')).toHaveLength(1);

    fireEvent.click(screen.getByRole("button", { name: "Load more pages" }));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_library", {
        board: "board1",
        pages_cursor: { updated: "2026-01-01T00:00:00.000Z", page: "pg1" },
      }),
    );
    await waitFor(() => expect(view.container.textContent).toContain("Older plan"));
    // The pinned Page arrives in every answer and is never duplicated into
    // the regular rows or the pinned area.
    expect(view.container.querySelectorAll('[data-pin-key="page:pg1"]')).toHaveLength(1);
    expect(screen.queryByRole("button", { name: "Load more pages" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Load more files" }));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("board_library", {
        board: "board1",
        files_cursor: "5",
      }),
    );
    await waitFor(() => expect(view.container.textContent).toContain("older.txt"));
    expect(screen.queryByRole("button", { name: "Load more files" })).toBeNull();
  });
});
