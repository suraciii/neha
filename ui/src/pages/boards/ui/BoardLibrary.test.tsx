import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, BoardView, Commands, User } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { pageOf } from "@/test/fakeSpace";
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
});
