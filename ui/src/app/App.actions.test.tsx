// Cross-surface `<App />` action Card coordination, Chat timeline Card rendering,
// and startup landing / action deep links — zero CSS class selectors.
import { fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { BoardView, Card, Group, Message, TaskView, ThreadSummary } from "@/shared/api";
import { api } from "@/shared/http";
import { t } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import {
  button,
  element,
  openChat,
  record,
  renderApp,
  rosterRow,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

const boardId = "0190a5b0-0000-7000-8000-000000000001";
const groupId = "0190a5b0-0000-7000-8000-000000000002";
const invitationId = "0190a5b0-0000-7000-8000-000000000010";
const createdBy = "0190a5b0-0000-7000-8000-000000000011";

afterEach(() => {
  Reflect.deleteProperty(window, "nehaDesktop");
  vi.restoreAllMocks();
});

function boardFixture(overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: boardId,
    owner: "u1",
    name: "Launch Board",
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [],
    archived: false,
    ...overrides,
  };
}

function groupFixture(overrides: Partial<Group> = {}): Group {
  return {
    id: groupId,
    owner: "u1",
    name: "Design",
    created: "2026-01-01T00:00:00.000Z",
    members: [
      { member: { kind: "user", id: "u1" }, role: "manage" },
      { member: { kind: "user", id: "u3" }, role: "read" },
    ],
    status: "idle",
    active_runs: [],
    ...overrides,
  };
}

function actionCard(target: unknown, label = "Open", description?: string): Card {
  return {
    kind: "action",
    input: { target, label, ...(description === undefined ? {} : { description }) },
  };
}

function messageWith(card: Card | undefined, overrides: Partial<Message> = {}): Message {
  return {
    id: "m-card",
    chat: space.chat.id,
    author: { kind: "bot", id: space.bot.id },
    acting: "u1",
    text: "Here is the next step.",
    at: "2026-01-01T00:00:01.000Z",
    seq: "1",
    run: null,
    file: null,
    ...(card === undefined ? {} : { card }),
    ...overrides,
  };
}

function invitationCard(overrides: Record<string, unknown> = {}): Card {
  return {
    kind: "invitation",
    input: {
      invitation_id: invitationId,
      created_by: createdBy,
      max_uses: 1,
      expires_at: new Date(2027, 0, 1, 12).getTime() * 1_000,
      landing_kind: "board",
      landing_id: boardId,
      landing_title: "Launch Board",
      ...overrides,
    },
  };
}

function liveInvitation(status = "pending") {
  return {
    id: invitationId,
    created_at: 1,
    expires_at: new Date(2027, 0, 1, 12).getTime() * 1_000,
    status,
    label: null,
    max_uses: 1,
    use_count: 0,
    kind: "link" as const,
    can_manage: true,
  };
}

async function openActionInChat(target: unknown, label = "Open"): Promise<View> {
  space.messages = [messageWith(actionCard(target, label))];
  const view = await openChat();
  await waitFor(() =>
    expect(within(view.container).getByRole("button", { name: "Open" })).toBeTruthy(),
  );
  return view;
}

function clickAction(view: View) {
  flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "Open" })));
}

function chatHeaderButton(view: View, name: string): HTMLButtonElement {
  const main = within(view.container).getByRole("main");
  const heading = within(main).getByRole("heading", { level: 1 });
  const btn = within(heading).getByRole<HTMLButtonElement>("button");
  if (!btn.textContent?.includes(name)) {
    throw new Error(`expected chat heading to contain ${name}, got ${btn.textContent}`);
  }
  return btn;
}

describe("Card kinds in the Chat timeline", () => {
  it("renders invitation and action Cards and refreshes an invitation on record events", async () => {
    const status = vi
      .spyOn(api, "spaceInvitationStatus")
      .mockResolvedValueOnce(liveInvitation("pending"))
      .mockResolvedValueOnce({ ...liveInvitation("used"), can_manage: false });
    space.messages = [
      messageWith(invitationCard()),
      messageWith(actionCard({ kind: "settings", section: "models" }, "Open Models"), {
        id: "m-action",
        seq: "2",
      }),
      messageWith(
        { kind: "invitation", input: { token: "never-shown" } },
        {
          id: "m-bad",
          seq: "3",
        },
      ),
    ];
    const view = await openChat();

    await waitFor(() => expect(view.container.textContent).toContain("Open Models"));
    expect(view.container.textContent).toContain("This card cannot be shown.");
    expect(view.container.textContent).not.toContain("never-shown");
    await waitFor(() => expect(view.container.textContent).toContain("Pending"));
    expect(view.container.textContent).toContain(
      "Invite to collaborate on the Board “Launch Board”",
    );
    expect(within(view.container).getByRole("button", { name: "Revoke" })).toBeTruthy();

    flush(() => record("neha.invitation.changed", {}));
    await waitFor(() => expect(status).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(view.container.textContent).toContain("Used"));
    expect(within(view.container).queryByRole("button", { name: "Revoke" })).toBeNull();
  });
});

describe("Cross-surface action Card handoffs", () => {
  it("opens a Settings section and the Computers add flow", async () => {
    const view = await openActionInChat(
      { kind: "settings", section: "computers", add: true },
      "Add a computer",
    );
    clickAction(view);
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    await waitFor(() =>
      expect(
        dialog.querySelector(`[aria-label="${t("settings.section.computers")}"]`),
      ).toBeTruthy(),
    );
    await waitFor(() =>
      expect(within(dialog).getByRole("button", { name: /command line/i })).toBeTruthy(),
    );
    expect(space.asked).toContain("computer_list");
  });

  it("carries the Chat Bot into Plugins from an action Card, auto-enables in a multi-Bot Space, and returns to Chat", async () => {
    space.chats = [space.chat, space.otherChat];
    const view = await openActionInChat({ kind: "plugins", plugin: "context7" }, "Open Context7");
    clickAction(view);
    await waitFor(() =>
      expect(document.querySelector('[data-package-detail="preview"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(button(view, "Install")));
    await waitFor(() => expect(document.querySelector("[data-package-installed]")).toBeTruthy());
    await waitFor(() => expect(view.baseElement.textContent).toContain("Enabled for Scout"));
    const installed = space.packages.find((pkg) => pkg.name === "context7");
    const server = space.servers.find((known) => known.plugin === installed?.plugin);
    expect(space.bot.mcps).toContain(server?.server);
    expect(space.otherBot.mcps).not.toContain(server?.server);

    const returnBtn = await waitFor(() => button(view, "Return to chat with Scout"));
    flush(() => fireEvent.click(returnBtn));
    await waitFor(() => expect(document.querySelector("[data-package-detail]")).toBeNull());
    const composer = view.getByRole("textbox") as HTMLTextAreaElement;
    expect(composer.value).toBe("");
  });

  it("opens a Board's settings from an action Card in its Task card after closing the card", async () => {
    const task: TaskView = {
      task: "t1",
      group: boardId,
      root_message: "m1",
      thread: "m1",
      owner: "u1",
      assignee: null,
      tags: [],
      needs: [],
      state: "blocked",
      active_run: null,
      claimed_by: null,
      created: "2026-01-01T09:00:00.000Z",
      changed_seq: "1",
    };
    const root: Message = {
      id: "m1",
      chat: boardId,
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "Prep launch",
      at: "2026-01-01T09:00:00.000Z",
      seq: "1",
      run: null,
      file: null,
      card: actionCard({ kind: "board", board_id: boardId, open: "share" }, "Share this Board"),
    };
    const thread: ThreadSummary = {
      thread: {
        id: "m1",
        chat: boardId,
        author: root.author,
        preview: "Prep launch",
        created: root.at,
        created_seq: root.seq,
        reply_count: 0,
        latest: null,
        participants: [root.author],
        last_activity: root.at,
        last_activity_seq: root.seq,
      },
      status: "idle",
    };
    space.boards = [boardFixture()];
    space.tasks = [task];
    space.groupMessages = [root];
    space.groupThreads = [thread];

    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    const taskCardBtn = await waitFor(
      () => within(view.container).getAllByRole("button", { name: /Prep launch/ })[0],
    );
    if (!taskCardBtn) throw new Error("task card button missing");
    flush(() => fireEvent.click(taskCardBtn));
    const taskDialog = await waitFor(() => screen.getByRole("dialog"));

    const actionButton = await waitFor(() =>
      within(taskDialog).getByRole<HTMLButtonElement>("button", { name: "Open" }),
    );
    flush(() => fireEvent.click(actionButton));
    const settingsDialog = await waitFor(() =>
      screen.getByRole("dialog", {
        name: new RegExp(`${t("boards.share.title")}|${t("boards.settings.title")}`),
      }),
    );
    expect(screen.getAllByRole("dialog")).toHaveLength(1);

    const close = within(settingsDialog).getAllByRole("button", { name: "Close" })[0];
    if (!close) throw new Error("close button missing on Board settings sheet");
    flush(() => fireEvent.click(close));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await Promise.resolve();
    flush();
    expect(screen.queryByRole("dialog")).toBeNull();

    const reopenBtn = within(view.container).getAllByRole("button", { name: /Prep launch/ })[0];
    if (!reopenBtn) throw new Error("task card button missing on reopen");
    flush(() => fireEvent.click(reopenBtn));
    const reopenedTask = await waitFor(() => screen.getByRole("dialog"));
    const again = await waitFor(() =>
      within(reopenedTask).getByRole<HTMLButtonElement>("button", { name: "Open" }),
    );
    expect(again.disabled).toBe(false);
    flush(() => fireEvent.click(again));
    await waitFor(() =>
      expect(
        screen.getByRole("dialog", {
          name: new RegExp(`${t("boards.share.title")}|${t("boards.settings.title")}`),
        }),
      ).toBeTruthy(),
    );
  });
});

describe("startup landing and action links", () => {
  it("opens a Board named by a landing link and strips the query", async () => {
    space.boards = [boardFixture()];
    history.replaceState(null, "", `/?landing=board:${boardId}`);
    const view = renderApp();
    await waitFor(() =>
      expect(element(view, "[data-board-scope-trigger]").textContent).toContain("Launch Board"),
    );
    expect(location.search).toBe("");
  });

  it("confirms a Board not yet in the local list through board_show", async () => {
    space.boards = [boardFixture()];
    const release = space.holdCommand("board_list");
    history.replaceState(null, "", `/?landing=board:${boardId}`);
    const view = renderApp();
    try {
      await waitFor(() => expect(space.asked).toContain("board_show"));
      await waitFor(() =>
        expect(element(view, "[data-board-scope-trigger]").textContent).toContain("Launch Board"),
      );
    } finally {
      release();
    }
    expect(location.search).toBe("");
  });

  it("stays quietly at the root for an unreadable Board landing", async () => {
    space.boards = [];
    history.replaceState(null, "", `/?landing=board:${boardId}`);
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector("form textarea")).toBeTruthy());
    expect(view.container.querySelector("[data-board-scope-trigger]")).toBeNull();
    expect(within(view.container).queryByRole("alert")).toBeNull();
    expect(location.search).toBe("");
  });

  it("opens a Group named by a landing link and strips the query", async () => {
    space.groups = [groupFixture()];
    history.replaceState(null, "", `/?landing=group:${groupId}`);
    const view = renderApp();
    await waitFor(() => expect(chatHeaderButton(view, "Design")).toBeTruthy());
    expect(location.search).toBe("");
  });

  it("stays quietly at the root for a missing Group landing", async () => {
    space.groups = [];
    history.replaceState(null, "", `/?landing=group:${groupId}`);
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector("form textarea")).toBeTruthy());
    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    expect(location.search).toBe("");
  });

  it("opens an action deep link and keeps unrelated query parameters", async () => {
    history.replaceState(null, "", "/?auth=ok&action=automations");
    const view = renderApp();
    await waitFor(() =>
      expect(within(view.baseElement).getByRole("heading", { name: "Automations" })).toBeTruthy(),
    );
    expect(location.search).toBe("?auth=ok");
  });

  it("opens an Automations action link and strips it once", async () => {
    history.replaceState(null, "", "/?action=automations");
    const view = renderApp();
    await waitFor(() =>
      expect(within(view.baseElement).getByRole("heading", { name: "Automations" })).toBeTruthy(),
    );
    expect(location.search).toBe("");
  });

  it("ignores an invalid action link silently and strips it", async () => {
    history.replaceState(null, "", "/?action=shell:rm");
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector("form textarea")).toBeTruthy());
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(within(view.baseElement).queryByRole("heading", { name: "Automations" })).toBeNull();
    expect(location.search).toBe("");
  });

  it("opens a board landing that arrived with an auth parameter and keeps auth", async () => {
    space.boards = [boardFixture()];
    history.replaceState(null, "", `/?auth=ok&landing=board:${boardId}`);
    const view = renderApp();
    await waitFor(() =>
      expect(element(view, "[data-board-scope-trigger]").textContent).toContain("Launch Board"),
    );
    expect(location.search).toBe("?auth=ok");
  });

  it("opens a board landing carried through the /__auth handoff address", async () => {
    space.boards = [boardFixture()];
    history.replaceState(null, "", `/__auth?code=handoff-code&landing=board:${boardId}`);
    const view = renderApp();
    await waitFor(() =>
      expect(element(view, "[data-board-scope-trigger]").textContent).toContain("Launch Board"),
    );
    expect(location.search).toBe("?code=handoff-code");
  });
});
