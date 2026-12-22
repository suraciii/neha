import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, BoardView as Board, Commands, NotificationScope, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { element, useView } from "@/test/view";
import BoardsPage from "./BoardsPage";

useView();

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
});

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const grace = { id: "u2", display_name: "Grace", is_admin: false, role: "admin" } as Account;

const board: Board = {
  board: "board1",
  owner: "u1",
  name: "Launch Board",
  claimants: [],
  tags: [],
  created: "2026-01-01T00:00:00.000Z",
  standalone: true,
  members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
  archived: false,
};

function renderBoards(
  options: {
    soloLocal?: boolean;
    boards?: Board[];
    archivedBoards?: Board[];
    notificationMuted?: (scope: NotificationScope) => boolean;
    notificationBusy?: (scope: NotificationScope) => boolean;
    onNotificationMute?: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
    onArchiveBoard?: (board: Board) => Promise<string | null>;
    onRestoreBoard?: (board: Board) => Promise<string | null>;
    onDeleteBoard?: (board: Board) => Promise<string | null>;
  } = {},
) {
  return render(() => (
    <BoardsPage
      section={() => "boards"}
      soloLocal={options.soloLocal === undefined ? undefined : () => options.soloLocal === true}
      boardId={() => null}
      focus={null}
      account={() => account}
      commands={{ command: vi.fn(async () => []) } as unknown as Commands}
      boards={() => options.boards ?? [board]}
      archivedBoards={() => options.archivedBoards ?? []}
      boardsStatus={() => "ready"}
      boardsError={() => null}
      refreshBoards={async () => true}
      events={() => 0}
      openings={() => 0}
      pageEvents={() => 0}
      users={() => [
        { ...account, authenticator: false } as User,
        { ...grace, authenticator: false } as User,
      ]}
      bots={() => []}
      computers={() => []}
      attention={() => []}
      groups={() => []}
      notificationMuted={options.notificationMuted ?? (() => false)}
      notificationBusy={options.notificationBusy ?? (() => false)}
      onNotificationMute={options.onNotificationMute ?? (async () => true)}
      onNavigate={() => {}}
      onOpenBoard={() => {}}
      onCloseBoard={() => {}}
      onOpenTask={() => {}}
      onArchiveBoard={options.onArchiveBoard ?? (async () => null)}
      onRestoreBoard={options.onRestoreBoard ?? (async () => null)}
      onDeleteBoard={options.onDeleteBoard ?? (async () => null)}
    />
  ));
}

function menuLabels(panel: HTMLElement): string[] {
  return [...panel.querySelectorAll<HTMLElement>('[role="menuitem"]')].map(
    (item) => item.textContent?.trim() ?? "",
  );
}

function rowMenu(view: ReturnType<typeof renderBoards>, id = "board1"): HTMLElement {
  const panel = view.baseElement.querySelector<HTMLElement>(`[data-board-menu-panel="${id}"]`);
  if (!panel) throw new Error(`no Board row menu for ${id}`);
  return panel;
}

describe("BoardsPage solo Local copy", () => {
  it("omits the owner prefix from the Board row in a personal Local Deployment", async () => {
    const solo = renderBoards({ soloLocal: true });
    await waitFor(() => expect(element(solo, ".boards-page__row-meta")).toBeTruthy());
    const soloMeta = element(solo, ".boards-page__row-meta").textContent ?? "";
    expect(soloMeta).toContain("Created");
    expect(soloMeta).not.toContain(`${t("boards.owner")}:`);
    solo.unmount();

    // A Hosted or multi-member Local Space keeps the owner prefix.
    const shared = renderBoards();
    await waitFor(() => expect(element(shared, ".boards-page__row-meta")).toBeTruthy());
    const sharedMeta = element(shared, ".boards-page__row-meta").textContent ?? "";
    expect(sharedMeta).toContain(`${t("boards.owner")}: Ada`);
    shared.unmount();
  });
});

describe("BoardsPage row menu", () => {
  it("opens the shared menu from the row action, right-click, and the keyboard key", async () => {
    const view = renderBoards();
    await waitFor(() => expect(element(view, ".boards-page__row")).toBeTruthy());
    const row = element<HTMLButtonElement>(view, ".boards-page__row");

    flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-board-menu="board1"]')));
    await waitFor(() => expect(rowMenu(view)).toBeTruthy());
    expect(menuLabels(rowMenu(view))).toEqual([
      "Share",
      "Board settings",
      "Mute notifications",
      "Archive",
      "Delete Board",
    ]);
    const danger = rowMenu(view).querySelector<HTMLButtonElement>('[data-board-action="delete"]');
    expect(danger?.classList.contains("action-menu__item--danger")).toBe(true);
    expect(danger?.previousElementSibling?.tagName).toBe("HR");
    const trigger = element<HTMLButtonElement>(view, '[data-board-menu="board1"]');
    flush(() => fireEvent.click(trigger));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-board-menu-panel="board1"]')).toBeNull(),
    );
    expect(document.activeElement).toBe(trigger);

    flush(() => fireEvent.contextMenu(row, { button: 2, clientX: 80, clientY: 90 }));
    await waitFor(() => expect(rowMenu(view)).toBeTruthy());
    flush(() => fireEvent.click(trigger));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-board-menu-panel="board1"]')).toBeNull(),
    );

    flush(() => row.focus());
    flush(() => fireEvent.keyDown(row, { key: "ContextMenu" }));
    await waitFor(() => expect(rowMenu(view)).toBeTruthy());
    expect(document.activeElement?.textContent?.trim()).toBe("Share");
    flush(() => fireEvent.click(trigger));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-board-menu-panel="board1"]')).toBeNull(),
    );
    expect(document.activeElement).toBe(row);
  });

  it("offers Board information to a reader who cannot manage the Board", async () => {
    const view = renderBoards({
      boards: [
        {
          ...board,
          owner: "u2",
          members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
        },
      ],
    });
    await waitFor(() => expect(element(view, ".boards-page__row")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-board-menu="board1"]')));
    await waitFor(() => expect(rowMenu(view)).toBeTruthy());
    expect(menuLabels(rowMenu(view))).toEqual(["Board information", "Mute notifications"]);
    flush(() => fireEvent.click(element(view, '[data-board-action="info"]')));
    await waitFor(() => expect(document.querySelector(".board-view__info")).toBeTruthy());
    expect(document.querySelector(".board-view__info")?.textContent).toContain("Launch Board");
    expect(document.querySelector(".board-settings")).toBeNull();
  });

  it("archives and deletes through the local confirmation dialog", async () => {
    const onArchiveBoard = vi.fn(async () => null);
    const onDeleteBoard = vi.fn(async () => null);
    const view = renderBoards({ onArchiveBoard, onDeleteBoard });
    await waitFor(() => expect(element(view, ".boards-page__row")).toBeTruthy());

    flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-board-menu="board1"]')));
    await waitFor(() => expect(rowMenu(view)).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-board-action="archive"]')));
    const archiveDialog = element<HTMLElement>(view, ".board-confirm");
    expect(archiveDialog.textContent).toContain("Archive Launch Board?");
    expect(onArchiveBoard).not.toHaveBeenCalled();
    flush(() => fireEvent.click(archiveDialog.querySelector<HTMLButtonElement>(".btn--primary")!));
    await waitFor(() => expect(onArchiveBoard).toHaveBeenCalledWith(board));
    await waitFor(() => expect(document.querySelector(".board-confirm")).toBeNull());

    flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-board-menu="board1"]')));
    await waitFor(() => expect(rowMenu(view)).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-board-action="delete"]')));
    const deleteDialog = element<HTMLElement>(view, ".board-confirm");
    expect(deleteDialog.textContent).toContain("Delete Launch Board?");
    flush(() => fireEvent.click(deleteDialog.querySelector<HTMLButtonElement>(".btn--danger")!));
    await waitFor(() => expect(onDeleteBoard).toHaveBeenCalledWith(board));
    await waitFor(() => expect(document.querySelector(".board-confirm")).toBeNull());
  });

  it("offers Restore on an archived Board and runs it without a confirmation", async () => {
    const onRestoreBoard = vi.fn(async () => null);
    const archived = { ...board, archived: true };
    const view = renderBoards({
      boards: [],
      archivedBoards: [archived],
      onRestoreBoard,
    });
    const archivedChoice = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".boards-page__views button"),
    ].find((known) => known.textContent?.includes("Archived"));
    if (!archivedChoice) throw new Error("no Archived Boards view");
    flush(() => fireEvent.click(archivedChoice));
    await waitFor(() => expect(element(view, ".boards-page__row")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-board-menu="board1"]')));
    await waitFor(() => expect(rowMenu(view)).toBeTruthy());
    expect(menuLabels(rowMenu(view))).toEqual([
      "Share",
      "Board settings",
      "Mute notifications",
      "Restore",
      "Delete Board",
    ]);
    expect(rowMenu(view).querySelector('[data-board-action="archive"]')).toBeNull();
    flush(() => fireEvent.click(element(view, '[data-board-action="restore"]')));
    await waitFor(() => expect(onRestoreBoard).toHaveBeenCalledWith(archived));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-board-menu-panel="board1"]')).toBeNull(),
    );
    expect(document.querySelector(".board-confirm")).toBeNull();
  });

  it("mutes from the row menu and reports a refused mute inside the menu", async () => {
    let allowed = true;
    const onNotificationMute = vi.fn(async () => allowed);
    const view = renderBoards({ onNotificationMute });
    await waitFor(() => expect(element(view, ".boards-page__row")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-board-menu="board1"]')));
    await waitFor(() => expect(rowMenu(view)).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-board-action="mute"]')));
    await waitFor(() =>
      expect(onNotificationMute).toHaveBeenCalledWith({ kind: "board", board: "board1" }, true),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-board-menu-panel="board1"]')).toBeNull(),
    );

    allowed = false;
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-board-menu="board1"]')));
    await waitFor(() => expect(rowMenu(view)).toBeTruthy());
    await Promise.resolve();
    await Promise.resolve();
    const mute = element<HTMLButtonElement>(view, '[data-board-action="mute"]');
    flush(() => mute.focus());
    flush(() => fireEvent.click(mute));
    await waitFor(() =>
      expect(element(view, '[data-board-menu-panel="board1"] [role="alert"]')).toBeTruthy(),
    );
    expect(rowMenu(view).textContent).toContain(t("notify.error"));
    expect(document.activeElement).toBe(mute);
  });

  it("hides Share from the row menu in a personal Local Deployment", async () => {
    const view = renderBoards({ soloLocal: true });
    await waitFor(() => expect(element(view, ".boards-page__row")).toBeTruthy());
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-board-menu="board1"]')));
    await waitFor(() => expect(rowMenu(view)).toBeTruthy());
    expect(menuLabels(rowMenu(view))).toEqual([
      "Board settings",
      "Mute notifications",
      "Archive",
      "Delete Board",
    ]);
  });

  it("keeps an in-flight restore lock across menu switches and closes an orphaned menu", async () => {
    let releaseRestore: ((value: string | null) => void) | undefined;
    const onRestoreBoard = vi.fn(
      () =>
        new Promise<string | null>((resolve) => {
          releaseRestore = resolve;
        }),
    );
    const archivedOne = { ...board, board: "board1", name: "First", archived: true };
    const archivedTwo = { ...board, board: "board2", name: "Second", archived: true };
    const [archivedList, setArchivedList] = createSignal([archivedOne, archivedTwo]);
    const view = render(() => (
      <BoardsPage
        section={() => "boards"}
        boardId={() => null}
        focus={null}
        account={() => account}
        commands={{ command: vi.fn(async () => []) } as unknown as Commands}
        boards={() => []}
        archivedBoards={archivedList}
        boardsStatus={() => "ready"}
        boardsError={() => null}
        refreshBoards={async () => true}
        events={() => 0}
        openings={() => 0}
        pageEvents={() => 0}
        users={() => [{ ...account, authenticator: false } as User]}
        bots={() => []}
        computers={() => []}
        attention={() => []}
        groups={() => []}
        notificationMuted={() => false}
        notificationBusy={() => false}
        onNotificationMute={async () => true}
        onArchiveBoard={async () => null}
        onRestoreBoard={onRestoreBoard}
        onDeleteBoard={async () => null}
        onNavigate={() => {}}
        onOpenBoard={() => {}}
        onCloseBoard={() => {}}
        onOpenTask={() => {}}
      />
    ));
    const archivedChoice = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".boards-page__views button"),
    ].find((known) => known.textContent?.includes("Archived"));
    flush(() => fireEvent.click(archivedChoice!));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".boards-page__row")).toHaveLength(2),
    );

    // Start restoring board1, then switch to board2's menu: board1's lock holds.
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-board-menu="board1"]')));
    await waitFor(() => expect(rowMenu(view)).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-board-action="restore"]')));
    expect(onRestoreBoard).toHaveBeenCalledTimes(1);

    flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-board-menu="board2"]')));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-board-menu-panel="board2"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(view, '[data-board-action="restore"]')));
    expect(onRestoreBoard).toHaveBeenCalledTimes(1);

    // Removing the open menu's board remotely closes the orphaned menu.
    flush(() => setArchivedList([archivedOne]));
    await waitFor(() => expect(view.baseElement.querySelector('[role="menu"]')).toBeNull());
    releaseRestore?.(null);
    await Promise.resolve();
  });
});
