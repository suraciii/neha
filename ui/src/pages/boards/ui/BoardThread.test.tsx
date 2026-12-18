import { render, waitFor } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import type { Account, Approval, BoardView, Commands, TaskView, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { element, useView } from "@/test/view";
import BoardThread from "./BoardThread";

useView();

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const other = { id: "u2", display_name: "Linus", is_admin: true, role: "owner" } as Account;
const userOf = (known: Account): User => ({ ...known, authenticator: false }) as User;

const board: BoardView = {
  board: "board1",
  owner: "u2",
  name: "Launch Board",
  claimants: [],
  tags: [],
  created: "2026-01-01T00:00:00.000Z",
  standalone: true,
  members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
  archived: false,
};

const task: TaskView = {
  task: "t1",
  group: "board1",
  root_message: "m1",
  thread: "m1",
  owner: "u2",
  assignee: null,
  tags: [],
  needs: [],
  state: "ready",
  active_run: null,
  claimed_by: null,
  created: "2026-01-01T09:00:00.000Z",
  changed_seq: "1",
};

const approval: Approval = {
  approval: "a1",
  run: "r1",
  bot: "b1",
  chat: "board1",
  thread: "m1",
  action: "act1",
  step: 1,
  tool: "shell",
  summary: "printf hi",
  reason: "rule",
  rule: "rule1",
  acting: "u2",
  decided: null,
  expires_at: null,
  seq: "1",
};

function renderThread(soloLocal?: boolean) {
  const command = vi.fn(async (name: string) => {
    switch (name) {
      case "conversation_read":
        return { messages: [], has_more: false };
      case "approval_list":
        return [approval];
      case "question_list":
        return [];
      default:
        return null;
    }
  });
  const view = render(() => (
    <BoardThread
      board={board}
      boards={[board]}
      task={task}
      title="Print hello"
      account={account}
      soloLocal={soloLocal}
      users={[userOf(account), userOf(other)]}
      bots={[]}
      computers={[]}
      files={{}}
      credentials={[]}
      vaultEntries={[]}
      tasks={[task]}
      titles={{ m1: "Print hello" }}
      commands={{ command } as unknown as Commands}
      events={() => 0}
      pageEvents={0}
      onVaultChanged={() => {}}
      onOpenBotChat={() => {}}
      onClose={() => {}}
      onTaskChanged={() => {}}
    />
  ));
  return { view, command };
}

describe("BoardThread solo Local copy", () => {
  it("hides the redundant owner line in a personal Local Deployment", async () => {
    const solo = renderThread(true);
    await waitFor(() => expect(element(solo.view, ".board-thread__meta")).toBeTruthy());
    expect(solo.view.container.textContent).not.toContain(
      t("boards.threadOwner", { name: "Linus" }),
    );
    solo.view.unmount();

    // A shared Space keeps naming the Task's owner.
    const shared = renderThread();
    await waitFor(() => expect(element(shared.view, ".board-thread__meta")).toBeTruthy());
    expect(shared.view.container.textContent).toContain(t("boards.threadOwner", { name: "Linus" }));
    shared.view.unmount();
  });

  it("uses the personal waiting-approval wording in a personal Local Deployment", async () => {
    const solo = renderThread(true);
    await waitFor(() => expect(element(solo.view, ".board-thread__requests")).toBeTruthy());
    expect(solo.view.container.textContent).toContain(t("boards.thread.waitingApprovalPersonal"));
    expect(solo.view.container.textContent).not.toContain(t("boards.thread.waitingApproval"));
    solo.view.unmount();

    const shared = renderThread();
    await waitFor(() => expect(element(shared.view, ".board-thread__requests")).toBeTruthy());
    expect(shared.view.container.textContent).toContain(t("boards.thread.waitingApproval"));
    expect(shared.view.container.textContent).not.toContain(
      t("boards.thread.waitingApprovalPersonal"),
    );
    shared.view.unmount();
  });
});
