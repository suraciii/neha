// BoardsPage slice tests backed by an isolated fake Space.

import { fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it } from "vitest";
import type { BoardView as Board, Commands, User } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { createFakeSpace } from "@/test/fakeSpace";
import { drain, stubApi, useView } from "@/test/view";
import type { BoardsStatus } from "../model/boards";
import BoardsPage, { type BoardSection } from "./BoardsPage";

const fake = createFakeSpace();
useView(fake.space);

function boardFixture(overrides: Partial<Board> = {}): Board {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: ["b2"],
    tags: ["launch"],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [
      { member: { kind: "user", id: "u3" }, role: "read" },
      { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post" },
    ],
    archived: false,
    ...overrides,
  };
}

function renderBoardsPage(initialSection: BoardSection = "boards") {
  stubApi({ space: fake.space });
  const commands = fake.createCommands() as unknown as Commands;
  const [section, setSection] = createSignal<BoardSection | null>(initialSection);
  const [boardId, setBoardId] = createSignal<string | null>(null);
  const [boards, setBoards] = createSignal<Board[]>(
    fake.space.boards.filter((board) => !board.archived),
  );
  const [archivedBoards, setArchivedBoards] = createSignal<Board[]>(
    fake.space.boards.filter((board) => board.archived),
  );
  const [boardsStatus, setBoardsStatus] = createSignal<BoardsStatus>("ready");
  const [boardsError, setBoardsError] = createSignal<string | null>(null);

  const refreshBoards = async (): Promise<boolean> => {
    try {
      const active = await commands.command("board_list", { archived: false });
      const archived = await commands.command("board_list", { archived: true });
      setBoards(active);
      setArchivedBoards(archived);
      setBoardsError(null);
      setBoardsStatus("ready");
      return true;
    } catch (reason) {
      setBoardsError(reason instanceof Error ? reason.message : "Could not load Boards.");
      setBoardsStatus("error");
      return false;
    }
  };

  const view = render(() => (
    <BoardsPage
      section={section}
      boardId={boardId}
      focus={null}
      account={() => fake.space.account}
      commands={commands}
      boards={boards}
      archivedBoards={archivedBoards}
      boardsStatus={boardsStatus}
      boardsError={boardsError}
      refreshBoards={refreshBoards}
      events={() => 0}
      openings={() => 0}
      pageEvents={() => 0}
      users={() => fake.space.users as unknown as User[]}
      bots={() => [fake.space.bot, ...fake.space.extraBots]}
      computers={() => fake.space.computers}
      attention={() => []}
      groups={() => []}
      notificationMuted={() => false}
      notificationBusy={() => false}
      onNotificationMute={async () => true}
      onNavigate={(next) => {
        if (next === "boards") {
          setBoardId(null);
          setSection("boards");
        } else if (next === "all-tasks") {
          setBoardId(null);
          setSection("all-tasks");
        } else {
          setBoardId(null);
          setSection(null);
        }
      }}
      onOpenBoard={(id) => {
        setBoardId(id);
        setSection("board");
      }}
      onCloseBoard={() => {
        setBoardId(null);
        setSection("boards");
      }}
      onOpenTask={() => {}}
      onArchiveBoard={async (board) => {
        await commands.command("board_archive", { board: board.board, archived: true });
        await refreshBoards();
        return null;
      }}
      onRestoreBoard={async (board) => {
        await commands.command("board_archive", { board: board.board, archived: false });
        await refreshBoards();
        return null;
      }}
      onDeleteBoard={async (board) => {
        await commands.command("board_delete", { board: board.board });
        await refreshBoards();
        return null;
      }}
    />
  ));

  return { view, refreshBoards, setBoardsError, setBoardsStatus };
}

async function boardAction(name: string, label: string): Promise<void> {
  const trigger = within(document.body).getByRole<HTMLButtonElement>("button", {
    name: `More actions for ${name}`,
  });
  flush(() => fireEvent.click(trigger));
  const menu = await waitFor(() => {
    const id = trigger.getAttribute("aria-controls");
    const found = id === null ? null : document.getElementById(id);
    if (!found) throw new Error("no Board More menu");
    return found;
  });
  flush(() => fireEvent.click(within(menu).getByRole("menuitem", { name: label })));
  await waitFor(() => expect(menu.isConnected).toBe(false));
}

describe("BoardsPage slice", () => {
  it("creates, renames, and deletes a Board from the Boards surface", async () => {
    fake.space.extraBots = [fake.space.otherBot];
    const { view } = renderBoardsPage();

    const newButtons = view.getAllByRole("button", { name: "New Board" });
    flush(() => fireEvent.click(newButtons[0]!));
    const dialog = await waitFor(() => within(document.body).getByRole("dialog"));
    const form = dialog.querySelector<HTMLFormElement>("form")!;
    const nameInput = form.querySelector<HTMLInputElement>('input[name="board_name"]')!;
    flush(() => fireEvent.input(nameInput, { target: { value: "Delivery" } }));
    const quill = within(form).getByLabelText(/Quill/);
    flush(() => fireEvent.click(quill));
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(fake.space.boardCreates.at(-1)?.name).toBe("Delivery"));
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Delivery",
      ),
    );

    // Rename from Board settings.
    await boardAction("Delivery", "Board settings");
    const settingsDialog = await waitFor(() => within(document.body).getByRole("dialog"));
    const settingsForm = settingsDialog.querySelector<HTMLFormElement>("form")!;
    const settingsName = settingsForm.querySelector<HTMLInputElement>(
      'input[name="settings_name"]',
    )!;
    flush(() => fireEvent.input(settingsName, { target: { value: "Launch Delivery" } }));
    flush(() => fireEvent.submit(settingsForm));
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Launch Delivery",
      ),
    );
    flush(() =>
      fireEvent.click(within(settingsDialog).getAllByRole("button", { name: "Close" })[0]!),
    );
    await waitFor(() => expect(settingsDialog.isConnected).toBe(false));

    // Delete the Board and verify it disappears from the Boards index.
    await boardAction("Launch Delivery", "Delete Board");
    const confirm = await waitFor(() => {
      const fieldset = view.container.querySelector("fieldset");
      if (!fieldset) throw new Error("no delete confirmation");
      return fieldset;
    });
    flush(() => fireEvent.click(within(confirm).getByRole("button", { name: "Delete Board" })));
    await waitFor(() => expect(fake.space.boardDeletes).toHaveLength(1));
    await waitFor(() => expect(view.queryByRole("button", { name: /Launch Delivery/ })).toBeNull());
  });

  it("saves a Board description in create and settings and clears it", async () => {
    const { view } = renderBoardsPage();

    flush(() => fireEvent.click(view.getAllByRole("button", { name: "New Board" })[0]!));
    const dialog = await waitFor(() => within(document.body).getByRole("dialog"));
    const form = dialog.querySelector<HTMLFormElement>("form")!;
    flush(() =>
      fireEvent.input(form.querySelector<HTMLInputElement>('input[name="board_name"]')!, {
        target: { value: "Delivery" },
      }),
    );
    flush(() =>
      fireEvent.input(form.querySelector<HTMLInputElement>('input[name="board_description"]')!, {
        target: { value: "Ships launch work." },
      }),
    );
    flush(() => fireEvent.submit(form));
    await waitFor(() =>
      expect(fake.space.boardCreates.at(-1)).toMatchObject({
        name: "Delivery",
        description: "Ships launch work.",
      }),
    );

    // The Board head omits the description; returning to the Boards list shows it.
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Delivery",
      ),
    );
    expect(view.container.querySelector("header")?.textContent).not.toContain("Ships launch work.");

    flush(() => fireEvent.click(view.getByRole("button", { name: "All Boards" })));
    const row = await waitFor(() => view.getByRole("button", { name: "Open Delivery" }));
    expect(row.textContent).toContain("Ships launch work.");
    await drain();

    // Open the Board again and clear the description in Board settings.
    flush(() => fireEvent.click(row));
    await waitFor(() =>
      expect(view.container.querySelector("[data-board-scope-trigger]")?.textContent).toContain(
        "Delivery",
      ),
    );
    await boardAction("Delivery", "Board settings");
    const settingsDialog = await waitFor(() => within(document.body).getByRole("dialog"));
    const description = settingsDialog.querySelector<HTMLInputElement>(
      'input[name="settings_description"]',
    )!;
    expect(description.value).toBe("Ships launch work.");
    flush(() => fireEvent.input(description, { target: { value: "" } }));
    fireEvent.submit(settingsDialog.querySelector<HTMLFormElement>("form")!);
    await waitFor(() =>
      expect(fake.space.boardUpdates.at(-1)).toMatchObject({ clear_description: true }),
    );
    await waitFor(() => expect(description.value).toBe(""));
  });

  it("keeps a failed Board list with a Retry that recovers", async () => {
    fake.space.boards = [boardFixture()];
    fake.space.refuse.board_list = new ProtocolError("unavailable", "Board list unavailable");
    const { view, refreshBoards } = renderBoardsPage();
    await refreshBoards();

    await waitFor(() => expect(view.getByRole("alert")).toBeTruthy());
    fake.space.refuse.board_list = undefined;
    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Open Launch Board" })).toBeTruthy(),
    );
  });

  it("removes a Bot's claim when the create form unchecks it", async () => {
    fake.space.extraBots = [fake.space.otherBot];
    const { view } = renderBoardsPage();

    flush(() => fireEvent.click(view.getAllByRole("button", { name: "New Board" })[0]!));
    const dialog = await waitFor(() => within(document.body).getByRole("dialog"));
    const form = dialog.querySelector<HTMLFormElement>("form")!;
    const check = within(form).getByLabelText<HTMLInputElement>(/Quill/);
    flush(() => fireEvent.click(check));
    flush(() => fireEvent.click(check));
    flush(() =>
      fireEvent.input(form.querySelector<HTMLInputElement>('input[name="board_name"]')!, {
        target: { value: "No Quill" },
      }),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(fake.space.boardCreates.at(-1)?.name).toBe("No Quill"));
    expect(fake.space.boardCreates.at(-1)?.bots).toEqual([]);
    expect(fake.space.boardCreates.at(-1)?.claimants).toEqual([]);
  });

  it("lists Boards by segmented choice without tab roles", async () => {
    fake.space.boards = [
      boardFixture(),
      boardFixture({ board: "board2", name: "Old", archived: true }),
    ];
    const { view } = renderBoardsPage();

    const views = view.getByRole("group", { name: "Boards" });
    const active = within(views).getByRole("button", { name: /Active/ });
    const archived = within(views).getByRole("button", { name: /Archived/ });
    expect(active.getAttribute("aria-pressed")).toBe("true");
    expect(archived.getAttribute("aria-pressed")).toBe("false");
    expect(within(views).queryByRole("tab")).toBeNull();

    flush(() => fireEvent.click(archived));
    await waitFor(() => expect(archived.getAttribute("aria-pressed")).toBe("true"));
    expect(active.getAttribute("aria-pressed")).toBe("false");
    expect(view.getByRole("button", { name: "Open Old" })).toBeTruthy();
  });
});
