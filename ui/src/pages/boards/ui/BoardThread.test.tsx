import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type {
  Account,
  Approval,
  BoardView,
  Card,
  Commands,
  FileSummary,
  Message,
  TaskView,
  User,
} from "@/shared/api";
import { api } from "@/shared/api";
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

function renderThread(
  soloLocal?: boolean,
  listed: Approval | Approval[] = approval,
  options: { files?: Record<string, FileSummary>; messages?: Message[] } = {},
) {
  const command = vi.fn(async (name: string) => {
    switch (name) {
      case "conversation_read":
        return { messages: options.messages ?? [], has_more: false };
      case "approval_list":
        return Array.isArray(listed) ? listed : [listed];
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
      files={options.files ?? {}}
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

describe("BoardThread expired outgoing drafts", () => {
  it("keeps an expired draft read-only instead of dropping its original text", async () => {
    const expired: Approval = {
      ...approval,
      tool: "run_skill_script",
      summary: "run_skill_script: email mail-send.sh",
      expired: true,
      outgoing_draft: {
        source: "email",
        kind: "email",
        values: { to: "ada@example.com", subject: "Unsent subject", body: "Unsent body" },
        binding: { flags: { to: "--to", subject: "--subject", body: "--body" } },
      },
    };
    const view = renderThread(false, expired);
    await waitFor(() => expect(element(view.view, ".outgoing-draft")).toBeTruthy());
    expect(
      view.view.container.querySelector(".outgoing-draft")?.getAttribute("data-draft-state"),
    ).toBe("expired");
    expect(
      view.view.container.querySelector<HTMLInputElement>('input[name="outgoing_draft_subject"]')
        ?.value,
    ).toBe("Unsent subject");
    expect(
      view.view.container.querySelector<HTMLTextAreaElement>('textarea[name="outgoing_draft_body"]')
        ?.value,
    ).toBe("Unsent body");
    expect(view.view.container.textContent).toContain(t("outgoingDraft.expired"));
    view.view.unmount();
  });
});

const invitationId = "0190a5b0-0000-7000-8000-000000000010";
const createdBy = "0190a5b0-0000-7000-8000-000000000011";
const groupId = "0190a5b0-0000-7000-8000-000000000012";

function threadMessage(id: string, card: Card | undefined): Message {
  return {
    id,
    chat: "board1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: "Here it is.",
    at: "2026-01-01T09:00:00.000Z",
    seq: id,
    run: null,
    file: null,
    ...(card === undefined ? {} : { card }),
  };
}

describe("BoardThread Cards", () => {
  it("renders invitation and action Cards and opens the action target", async () => {
    vi.spyOn(api, "spaceInvitationStatus").mockResolvedValue({
      id: invitationId,
      created_at: 1,
      expires_at: 2,
      status: "pending",
      label: null,
      max_uses: 1,
      use_count: 0,
      kind: "link",
      can_manage: true,
    });
    const onOpenAction = vi.fn(async () => null);
    const messages = [
      threadMessage("m-invite", {
        kind: "invitation",
        input: {
          invitation_id: invitationId,
          created_by: createdBy,
          max_uses: 1,
          expires_at: 1_800_000_000_000_000,
          landing_kind: "group",
          landing_id: groupId,
          landing_title: "Design",
        },
      }),
      threadMessage("m-action", {
        kind: "action",
        input: {
          target: { kind: "group", group_id: groupId, open: "members" },
          label: "Open Members",
        },
      }),
      threadMessage("m-bad", { kind: "invitation", input: { token: "never-shown" } }),
    ];
    const command = vi.fn(async (name: string) => {
      switch (name) {
        case "conversation_read":
          return { messages, has_more: false };
        case "approval_list":
          return [];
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
        peopleEvents={0}
        onOpenAction={onOpenAction}
        onVaultChanged={() => {}}
        onOpenBotChat={() => {}}
        onClose={() => {}}
        onTaskChanged={() => {}}
      />
    ));

    await waitFor(() => expect(element(view, ".invitation-card")).toBeTruthy());
    await waitFor(() => expect(element(view, ".action-bar")).toBeTruthy());
    await waitFor(() =>
      expect(element(view, ".invitation-card__status").textContent).toBe("Pending"),
    );
    expect(view.container.textContent).toContain("Invite to collaborate in the Group “Design”");
    expect(element(view, ".card-placeholder").textContent).toContain("This card cannot be shown.");
    expect(view.container.textContent).not.toContain("never-shown");

    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".action-bar button")));
    await waitFor(() =>
      expect(onOpenAction).toHaveBeenCalledWith({
        kind: "group",
        group_id: groupId,
        open: "members",
      }),
    );
  });
});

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

describe("BoardThread Message Files", () => {
  it("renders every image, audio player, and PDF card in recorded order", async () => {
    const files: FileSummary[] = [
      { id: "i1", name: "one.png", media_type: "image/png", size: 10 },
      { id: "i2", name: "two.png", media_type: "image/png", size: 20 },
      { id: "a1", name: "voice.mp3", media_type: "audio/mpeg", size: 30 },
      { id: "p1", name: "report.pdf", media_type: "application/pdf", size: 40 },
    ].map((file, index) => ({
      ...file,
      chat: "board1",
      sha256: "ab".repeat(32),
      author: { kind: "bot", id: "b1" },
      at: "2026-01-01T09:00:00.000Z",
      seq: String(index + 1),
    }));
    const message: Message = {
      ...threadMessage("m-files", undefined),
      file: "i1",
      files: files.map((file) => file.id),
    };
    const rendered = renderThread(false, [], {
      files: Object.fromEntries(files.map((file) => [file.id, file])),
      messages: [message],
    });

    await waitFor(() =>
      expect(
        rendered.view.container.querySelectorAll(".message-images .message-image"),
      ).toHaveLength(2),
    );
    expect(
      rendered.view.container.querySelector(".message-images")?.getAttribute("data-layout"),
    ).toBe("two");
    const audio = rendered.view.container.querySelector("audio");
    expect(audio?.getAttribute("src")).toBe("/api/files/a1?inline=1");
    expect(rendered.view.container.querySelector(".audio-player")).toBeTruthy();
    expect(
      rendered.view.container.querySelector(".file-card__open")?.getAttribute("aria-label"),
    ).toBe("View PDF report.pdf");
    expect(rendered.view.container.querySelectorAll(".file-card")).toHaveLength(1);
    rendered.view.unmount();
  });
});
