import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, BoardView } from "@/shared/api";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import BoardScopeMenu from "./BoardScopeMenu";

const account: Account = { id: "u1", display_name: "Ada", is_admin: false, role: "member" };

function board(id: string, name: string, overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: id,
    owner: "u1",
    name,
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived: false,
    ...overrides,
  };
}

const active = board("launch", "Launch Board");
const quiet = board("quiet", "Quiet Board", {
  owner: "u2",
  members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
});
const archived = board("old", "Old Board", { archived: true });
const legacy = board("legacy", "Legacy Board", { standalone: false });
const boards = [active, quiet, archived, legacy];

function renderScope(
  options: {
    current?: { kind: "all" } | { kind: "board"; boardId: string };
    onAllTasks?: () => void;
    onOpenBoard?: (id: string) => void;
    onManageBoards?: () => void;
  } = {},
) {
  const onAllTasks = options.onAllTasks ?? vi.fn();
  const onOpenBoard = options.onOpenBoard ?? vi.fn();
  const onManageBoards = options.onManageBoards ?? vi.fn();
  const view = render(() => (
    <BoardScopeMenu
      label={options.current?.kind === "board" ? "Launch Board" : "All Tasks"}
      current={options.current ?? { kind: "all" }}
      boards={boards}
      account={account}
      onAllTasks={onAllTasks}
      onOpenBoard={onOpenBoard}
      onManageBoards={onManageBoards}
    />
  ));
  const trigger = view.container.querySelector<HTMLButtonElement>("[data-board-scope-trigger]");
  if (!trigger) throw new Error("no scope trigger");
  return { view, trigger, onAllTasks, onOpenBoard, onManageBoards };
}

function menuItems(): HTMLButtonElement[] {
  return [...document.querySelectorAll<HTMLButtonElement>("[data-board-scope-item]")];
}

afterEach(() => {
  forgetShortcutLayers();
  cleanup();
  document.body.replaceChildren();
});

describe("BoardScopeMenu", () => {
  it("opens from the current scope title and lists All Tasks, readable active Boards, and Manage boards", async () => {
    const { trigger } = renderScope();
    expect(trigger.textContent).toContain("All Tasks");
    expect(trigger.getAttribute("aria-haspopup")).toBe("menu");
    expect(trigger.getAttribute("aria-expanded")).toBe("false");

    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    // Focus lands on the first item of the opened menu.
    await waitFor(() =>
      expect(document.activeElement).toBe(document.querySelector('[data-board-scope-item="all"]')),
    );

    const items = menuItems();
    expect(items.map((item) => item.dataset.boardScopeItem)).toEqual([
      "all",
      "board:launch",
      "board:quiet",
      "manage",
    ]);
    // Archived and legacy Boards are not scope choices here.
    expect(document.body.textContent).not.toContain("Old Board");
    expect(document.body.textContent).not.toContain("Legacy Board");
    expect(document.querySelector(".action-menu__sep")).toBeTruthy();

    const all = items[0];
    expect(all?.textContent).toContain("All Tasks");
    expect(all?.getAttribute("aria-current")).toBe("page");
    expect(all?.querySelector('use[href$="i-check"]')).toBeTruthy();

    const launch = items[1];
    expect(launch?.textContent).toContain("Launch Board");
    expect(launch?.querySelector('use[href$="i-kanban"]')).toBeTruthy();
    expect(launch?.querySelector('use[href$="i-lock"]')).toBeNull();

    // A Board the account cannot post to shows a lock and says it is read-only.
    const readOnly = items[2];
    expect(readOnly?.textContent).toContain("Quiet Board");
    expect(readOnly?.querySelector('use[href$="i-lock"]')).toBeTruthy();
    expect(readOnly?.getAttribute("aria-label")).toContain("Read only");

    const manage = items[3];
    expect(manage?.textContent).toContain("Manage boards");
    expect(manage?.querySelector('use[href$="i-gear"]')).toBeTruthy();
  });

  it("marks the open Board and routes the three choices through the caller", async () => {
    const { trigger, onAllTasks, onOpenBoard, onManageBoards } = renderScope({
      current: { kind: "board", boardId: "launch" },
    });
    expect(trigger.textContent).toContain("Launch Board");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(menuItems()).toHaveLength(4));
    const launch = document.querySelector<HTMLButtonElement>(
      '[data-board-scope-item="board:launch"]',
    );
    expect(launch?.getAttribute("aria-current")).toBe("page");
    expect(launch?.querySelector('use[href$="i-check"]')).toBeTruthy();
    expect(
      document.querySelector('[data-board-scope-item="all"]')?.getAttribute("aria-current"),
    ).toBeNull();

    flush(() => fireEvent.click(launch!));
    expect(onOpenBoard).toHaveBeenCalledWith("launch");
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    expect(document.activeElement).toBe(trigger);

    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(menuItems()).toHaveLength(4));
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-board-scope-item="board:quiet"]')!,
      ),
    );
    expect(onOpenBoard).toHaveBeenLastCalledWith("quiet");

    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(menuItems()).toHaveLength(4));
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[data-board-scope-item="manage"]')!,
      ),
    );
    expect(onManageBoards).toHaveBeenCalledTimes(1);

    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(menuItems()).toHaveLength(4));
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>('[data-board-scope-item="all"]')!),
    );
    expect(onAllTasks).toHaveBeenCalledTimes(1);
  });

  it("closes on Escape and gives the keyboard back to the title trigger", async () => {
    const { trigger, onAllTasks } = renderScope();
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    await waitFor(() => expect(document.activeElement?.getAttribute("role")).toBe("menuitem"));

    // Escape unwinds the shared shortcut layer; the panel closes first, then
    // focus returns to the trigger.
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    expect(document.activeElement).toBe(trigger);
    expect(onAllTasks).not.toHaveBeenCalled();
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
  });
});
