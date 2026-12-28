import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, BoardView, CanvasView, Commands } from "@/shared/api";
import { ApiError } from "@/shared/http";

import { setLocale } from "@/shared/i18n";
import BoardCanvas, { clearBoardCanvasDrafts } from "./BoardCanvas";

const account = {
  id: "u1",
  display_name: "Ada",
  is_admin: true,
  role: "owner",
} as Account;

const otherAccount = {
  id: "u2",
  display_name: "Grace",
  is_admin: false,
  role: "member",
} as Account;

function canvas(revision: number, content: string): CanvasView {
  return {
    revision,
    content,
    updated_at: "2026-01-01T10:00:00.000Z",
    updated_by: { kind: "user", id: "u1" },
  };
}

function boardFixture(overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived: false,
    canvas: canvas(3, "# Plan"),
    ...overrides,
  };
}

type SaveInput = { board: string; expected_revision: number; content: string };

function renderCanvas(
  options: {
    initialBoard?: BoardView;
    account?: Account;
    onSave?: (input: SaveInput) => Promise<CanvasView>;
  } = {},
) {
  const [currentBoard, setBoard] = createSignal(options.initialBoard ?? boardFixture());
  const command = vi.fn(async (name: string, ...args: unknown[]) => {
    if (name === "board_canvas_save") {
      const input = args[0] as SaveInput;
      if (options.onSave) return options.onSave(input);
      return canvas(input.expected_revision + 1, input.content);
    }
    if (name === "board_show") {
      return { canvas: currentBoard().canvas ?? null };
    }
    throw new Error(`unexpected command ${name}`);
  });
  const view = render(() => (
    <BoardCanvas
      board={currentBoard()}
      account={options.account ?? account}
      users={[]}
      bots={[]}
      commands={{ command } as unknown as Commands}
    />
  ));
  return { view, command, setBoard };
}

function button(view: { container: HTMLElement }, text: string): HTMLButtonElement {
  const found = [...view.container.querySelectorAll<HTMLButtonElement>("button")].find(
    (known) =>
      known.textContent?.trim() === text || known.getAttribute("aria-label")?.trim() === text,
  );
  if (!found) throw new Error(`no "${text}" button`);
  return found;
}

function editor(view: { container: HTMLElement }): HTMLTextAreaElement | null {
  return view.container.querySelector<HTMLTextAreaElement>(".board-canvas__textarea");
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  clearBoardCanvasDrafts();
});

describe("BoardCanvas drafts", () => {
  it("restores an unsaved draft after remount and clears it on Discard changes", async () => {
    const first = renderCanvas();
    flush(() => fireEvent.click(button(first.view, "Edit")));
    const field = editor(first.view);
    if (!field) throw new Error("no Canvas editor");
    flush(() => fireEvent.input(field, { target: { value: "# Draft\nKeep me" } }));
    expect(first.view.container.querySelector(".board-canvas__status")?.textContent).toBe(
      "Unsaved",
    );
    expect(button(first.view, "Discard changes")).toBeTruthy();
    first.view.unmount();

    const second = renderCanvas();
    const restored = editor(second.view);
    if (!restored) throw new Error("draft was not restored");
    expect(restored.value).toBe("# Draft\nKeep me");
    expect(button(second.view, "Discard changes")).toBeTruthy();
    expect(button(second.view, "Save").disabled).toBe(false);

    flush(() => fireEvent.click(button(second.view, "Discard changes")));
    await waitFor(() => expect(editor(second.view)).toBeNull());
    second.view.unmount();

    const third = renderCanvas();
    expect(editor(third.view)).toBeNull();
    expect(third.view.container.querySelector(".board-canvas__read")?.textContent).toContain(
      "Plan",
    );
  });

  it("saves with the revision the draft was based on and clears the draft after success", async () => {
    const saved = vi.fn(async (input: SaveInput) =>
      canvas(input.expected_revision + 1, input.content),
    );
    const first = renderCanvas({ onSave: saved });
    flush(() => fireEvent.click(button(first.view, "Edit")));
    const field = editor(first.view);
    if (!field) throw new Error("no Canvas editor");
    flush(() => fireEvent.input(field, { target: { value: "# Saved" } }));
    flush(() => fireEvent.click(button(first.view, "Save")));
    await waitFor(() =>
      expect(saved).toHaveBeenCalledWith({
        board: "board1",
        expected_revision: 3,
        content: "# Saved",
      }),
    );
    await waitFor(() => expect(editor(first.view)).toBeNull());
    expect(first.view.container.querySelector(".board-canvas__read")?.textContent).toContain(
      "Saved",
    );
    first.view.unmount();

    const second = renderCanvas();
    expect(editor(second.view)).toBeNull();
  });

  it("keeps the draft and base revision when the save loses a revision race", async () => {
    const conflict = vi.fn(async () => {
      throw new ApiError(409, "conflict", "the Canvas is at revision 4, expected 3");
    });
    const first = renderCanvas({ onSave: conflict });
    flush(() => fireEvent.click(button(first.view, "Edit")));
    const field = editor(first.view);
    if (!field) throw new Error("no Canvas editor");
    flush(() => fireEvent.input(field, { target: { value: "# Mine" } }));
    flush(() => fireEvent.click(button(first.view, "Save")));
    await waitFor(() =>
      expect(first.view.container.querySelector(".board-canvas__conflict")).toBeTruthy(),
    );
    expect(first.view.container.querySelector(".board-canvas__conflict")?.textContent).toContain(
      "4",
    );
    expect(editor(first.view)?.value).toBe("# Mine");
    expect(first.view.container.querySelector(".board-canvas__status")?.textContent).toBe(
      "Unsaved",
    );
    first.view.unmount();

    // The draft survives a remount and still saves against the revision it saw.
    const retry = vi.fn(async (input: SaveInput) =>
      canvas(input.expected_revision + 1, input.content),
    );
    const second = renderCanvas({ onSave: retry });
    const restored = editor(second.view);
    if (!restored) throw new Error("conflict draft was not restored");
    expect(restored.value).toBe("# Mine");
    flush(() => fireEvent.click(button(second.view, "Save")));
    await waitFor(() =>
      expect(retry).toHaveBeenCalledWith({
        board: "board1",
        expected_revision: 3,
        content: "# Mine",
      }),
    );
  });

  it("keeps drafts isolated by Board and Account", () => {
    const first = renderCanvas();
    flush(() => fireEvent.click(button(first.view, "Edit")));
    const field = editor(first.view);
    if (!field) throw new Error("no Canvas editor");
    flush(() => fireEvent.input(field, { target: { value: "# Board one" } }));
    first.view.unmount();

    const otherBoard = renderCanvas({
      initialBoard: boardFixture({
        board: "board2",
        name: "Other Board",
        canvas: canvas(1, "# Other"),
      }),
    });
    expect(editor(otherBoard.view)).toBeNull();
    otherBoard.view.unmount();

    const otherAccountView = renderCanvas({ account: otherAccount });
    expect(editor(otherAccountView.view)).toBeNull();
    otherAccountView.view.unmount();

    const sameAgain = renderCanvas();
    expect(editor(sameAgain.view)?.value).toBe("# Board one");
  });

  it("switches between Boards without losing either Board's draft", async () => {
    const first = renderCanvas();
    flush(() => fireEvent.click(button(first.view, "Edit")));
    const field = editor(first.view);
    if (!field) throw new Error("no Canvas editor");
    flush(() => fireEvent.input(field, { target: { value: "# One" } }));

    flush(() =>
      first.setBoard(
        boardFixture({ board: "board2", name: "Other Board", canvas: canvas(1, "# Two") }),
      ),
    );
    expect(editor(first.view)).toBeNull();
    await waitFor(() =>
      expect(first.view.container.querySelector(".board-canvas__read")?.textContent).toContain(
        "Two",
      ),
    );

    flush(() => first.setBoard(boardFixture()));
    const restored = editor(first.view);
    if (!restored) throw new Error("draft was not restored after switching back");
    expect(restored.value).toBe("# One");
  });

  it("drops a stored draft when the Board is archived or write access is lost", () => {
    const first = renderCanvas();
    flush(() => fireEvent.click(button(first.view, "Edit")));
    const field = editor(first.view);
    if (!field) throw new Error("no Canvas editor");
    flush(() => fireEvent.input(field, { target: { value: "# Unsaved" } }));
    first.view.unmount();

    const archived = renderCanvas({ initialBoard: boardFixture({ archived: true }) });
    expect(editor(archived.view)).toBeNull();
    expect(archived.view.container.querySelector(".board-canvas")?.textContent).toContain(
      "read-only",
    );
    archived.view.unmount();

    const writableAgain = renderCanvas();
    expect(editor(writableAgain.view)).toBeNull();
  });

  it("does not reopen an untouched editor after remount", () => {
    const first = renderCanvas();
    flush(() => fireEvent.click(button(first.view, "Edit")));
    expect(editor(first.view)).toBeTruthy();
    first.view.unmount();

    const second = renderCanvas();
    expect(editor(second.view)).toBeNull();
  });
});
