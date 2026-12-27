import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, BoardView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import RosterBoardsSection from "./RosterBoardsSection";

const account = {
  id: "u1",
  display_name: "Ada",
  is_admin: false,
  role: "member",
} as Account;

function board(id: string, name: string, archived = false): BoardView {
  return {
    board: id,
    owner: account.id,
    name,
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived,
  };
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
});

describe("RosterBoardsSection", () => {
  it("keeps the Boards heading and filter visible when only archived Boards exist", async () => {
    const archived = board("board1", "Old Board", true);
    const onBoard = vi.fn();
    const [showArchived, setShowArchived] = createSignal(false);
    const view = render(() => (
      <RosterBoardsSection
        boards={[]}
        archivedBoards={[archived]}
        showArchived={showArchived()}
        onShowArchived={setShowArchived}
        onBoard={onBoard}
      />
    ));

    expect(view.container.querySelector(".roster__boards-head")).toBeTruthy();
    expect(view.container.querySelector(".roster__boards-filter")).toBeTruthy();
    expect(view.getByText("No Boards you can read yet.")).toBeTruthy();
    expect(view.queryByText("Old Board")).toBeNull();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Archived" })));
    await waitFor(() => expect(view.getByText("Old Board")).toBeTruthy());
    flush(() => fireEvent.click(view.getByText("Old Board")));
    expect(onBoard).toHaveBeenCalledWith(archived);
  });

  it("renders nothing when the Space has neither active nor archived Boards", () => {
    const view = render(() => (
      <RosterBoardsSection
        boards={[]}
        archivedBoards={[]}
        showArchived={false}
        onShowArchived={() => {}}
      />
    ));
    expect(view.container.querySelector(".roster__boards-head")).toBeNull();
  });

  it("hides the Active and Archived filter when no Board is archived", () => {
    const view = render(() => (
      <RosterBoardsSection
        boards={[board("board1", "Launch Board")]}
        archivedBoards={[]}
        showArchived={false}
        onShowArchived={() => {}}
      />
    ));
    expect(view.getByText("Launch Board")).toBeTruthy();
    expect(view.container.querySelector(".roster__boards-filter")).toBeNull();
  });

  it("keeps the active Board name-only and gives unselected Boards their ordinary subline", () => {
    const active = {
      ...board("board1", "Launch Board"),
      description: "Launch the new release",
    };
    const other = {
      ...board("board2", "Research Board"),
      description: "Interview notes and findings",
    };
    const view = render(() => (
      <RosterBoardsSection
        boards={[active, other]}
        activeBoardId="board1"
        showArchived={false}
        onShowArchived={() => {}}
      />
    ));

    const activeRow = view.container.querySelector<HTMLElement>('[data-board-row="board1"]');
    const otherRow = view.container.querySelector<HTMLElement>('[data-board-row="board2"]');
    expect(activeRow?.textContent).toBe("Launch Board");
    expect(activeRow?.querySelector(".roster__preview, .roster__state")).toBeNull();
    expect(otherRow?.textContent).toContain("Research Board");
    expect(otherRow?.querySelector(".roster__preview")?.textContent).toBe(
      "Interview notes and findings",
    );
  });

  it("keeps a phone Board's active subline, moves its dot to the trailing column, and keeps its row action focus-reachable", () => {
    const active = {
      ...board("board1", "Launch Board"),
      description: "Launch the new release",
    };
    const other = {
      ...board("board2", "Research Board"),
      description: "Interview notes and findings",
    };
    const view = render(() => (
      <RosterBoardsSection
        boards={[active, other]}
        unread={{ board2: true }}
        activeBoardId="board1"
        mobile
        showArchived={false}
        onShowArchived={() => {}}
        onOpenMenu={() => {}}
      />
    ));

    const activeRow = view.container.querySelector<HTMLElement>('[data-board-row="board1"]');
    const otherRow = view.container.querySelector<HTMLElement>('[data-board-row="board2"]');
    expect(activeRow?.textContent).toContain("Launch the new release");
    expect(activeRow?.parentElement?.querySelector("[data-board-menu]")).toBeTruthy();
    expect(activeRow?.querySelector("svg")?.classList.contains("icon--md")).toBe(true);
    const dot = otherRow?.querySelector("[data-roster-dot]");
    expect(dot?.classList.contains("roster__dot--trail")).toBe(true);
    expect(dot?.classList.contains("roster__dot--unread")).toBe(true);
    expect(dot?.parentElement?.classList.contains("roster__trail")).toBe(true);
  });
});
