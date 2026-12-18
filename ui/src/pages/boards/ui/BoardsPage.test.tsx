import { render, waitFor } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import type { Account, BoardView as Board, Commands, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { element, useView } from "@/test/view";
import BoardsPage from "./BoardsPage";

useView();

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;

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

function renderBoards(soloLocal?: boolean) {
  return render(() => (
    <BoardsPage
      section={() => "boards"}
      soloLocal={soloLocal === undefined ? undefined : () => soloLocal === true}
      boardId={() => null}
      boardTask={null}
      onOpenBoardTask={() => {}}
      onCloseBoardTask={() => {}}
      focus={null}
      account={() => account}
      commands={{ command: vi.fn(async () => []) } as unknown as Commands}
      boards={() => [board]}
      archivedBoards={() => []}
      boardsStatus={() => "ready"}
      boardsError={() => null}
      refreshBoards={async () => true}
      events={() => 0}
      openings={() => 0}
      pageEvents={() => 0}
      users={() => [{ ...account, authenticator: false } as User]}
      bots={() => []}
      computers={() => []}
      credentials={() => []}
      attention={() => []}
      approvalDecisions={() => ({})}
      vaultEntries={() => []}
      onVaultChanged={() => {}}
      onOpenBotChat={() => {}}
      groups={() => []}
      notificationMuted={() => false}
      notificationBusy={() => false}
      onNotificationMute={async () => true}
      onNavigate={() => {}}
      onOpenBoard={() => {}}
      onCloseBoard={() => {}}
      onOpenTask={() => {}}
    />
  ));
}

describe("BoardsPage solo Local copy", () => {
  it("omits the owner prefix from the Board row in a personal Local Deployment", async () => {
    const solo = renderBoards(true);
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
