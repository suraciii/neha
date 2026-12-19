import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Account, BoardView as Board, Commands, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { element, useView } from "@/test/view";
import BoardView from "./BoardView";

useView();

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const reader = { id: "u2", display_name: "Grace", is_admin: false, role: "member" } as Account;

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

function renderBoard(soloLocal?: boolean, viewer: Account = reader) {
  const command = vi.fn(async (name: string) => {
    switch (name) {
      case "board_show":
        return board;
      case "task_list":
      case "group_threads_list":
      case "file_list":
      case "approval_list":
      case "question_list":
        return [];
      default:
        return null;
    }
  });
  const view = render(() => (
    <BoardView
      boardId="board1"
      taskId={null}
      onOpenTask={() => {}}
      onCloseTask={() => {}}
      focus={null}
      account={viewer}
      soloLocal={soloLocal}
      boards={[board]}
      users={[
        { ...account, authenticator: false } as User,
        { ...reader, authenticator: false } as User,
      ]}
      bots={[]}
      computers={[]}
      credentials={[]}
      vaultEntries={[]}
      onVaultChanged={() => {}}
      onOpenBotChat={() => {}}
      commands={{ command } as unknown as Commands}
      events={() => 0}
      openings={0}
      pageEvents={0}
      notificationMuted={() => false}
      notificationBusy={() => false}
      onNotificationMute={async () => true}
      refreshBoards={async () => true}
      onBack={() => {}}
    />
  ));
  return { view, command };
}

async function openInfo(view: ReturnType<typeof renderBoard>["view"]): Promise<string> {
  await waitFor(() => expect(element(view, ".board-view__actions")).toBeTruthy());
  flush(() =>
    fireEvent.click(element<HTMLButtonElement>(view, `button[aria-label="${t("boards.info")}"]`)),
  );
  await waitFor(() => expect(document.querySelector(".board-view__info-line")).toBeTruthy());
  return document.querySelector(".board-view__info-line")?.textContent ?? "";
}

describe("BoardView solo Local copy", () => {
  it("omits the owner name from the Board info line in a personal Local Deployment", async () => {
    const solo = renderBoard(true);
    const line = await openInfo(solo.view);
    expect(line).toContain("Created");
    expect(line).not.toContain("Ada");
    solo.view.unmount();

    // A Hosted or multi-member Local Space keeps naming the Board's owner.
    const shared = renderBoard();
    const sharedLine = await openInfo(shared.view);
    expect(sharedLine).toContain("Ada");
    expect(sharedLine).toContain("Created");
    shared.view.unmount();
  });
});
