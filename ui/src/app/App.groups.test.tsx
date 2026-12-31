// Cross-surface `<App />` shell routing and coordination tests for Groups:
// Roster <-> ChatPage creation/lifecycle, Roster row menus, live Space pushes
// updating Roster unread/waiting indicators, URL deep-linking, and phone remount
// history restoration. Slice-local Group behavior lives in
// `src/pages/chat/ui/Group*.slice.test.tsx`.
import { fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Approval, Group, Message } from "@/shared/api";
import { pageOf, serveFiles, space } from "@/test/fakeSpace";
import {
  drain,
  element,
  mobile,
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

beforeEach(() => {
  localStorage.clear();
});

function groupFixture(): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [
      { member: { kind: "user", id: "u1" }, role: "manage" },
      { member: { kind: "user", id: "u3" }, role: "read" },
      { member: { kind: "bot", id: "b1" }, added_by: "u1", role: "post", subscription: "mentions" },
      { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post", subscription: "mentions" },
    ],
    status: "idle",
    active_runs: [],
  };
}

function groupMessage(
  id: string,
  text: string,
  author: "user" | "bot",
  member: string,
  at = "2026-01-01T09:00:00.000Z",
): Message {
  return {
    id,
    chat: "g1",
    author: { kind: author, id: member },
    acting: author === "bot" ? "u1" : null,
    text,
    at,
    seq: id,
    run: null,
    runs: [],
    mentions: [],
    all_bots: false,
    file: null,
  };
}

async function openGroup(messages: Message[] = [], group = groupFixture()): Promise<View> {
  space.extraBots = [
    space.otherBot,
    ...space.extraBots.filter((bot) => bot.id !== space.otherBot.id),
  ];
  space.groups = [group];
  space.groupMessages = messages;
  const view = await openChat();
  flush(() => fireEvent.click(rosterRow(view, "Launch")));
  await waitFor(() =>
    expect(view.getByRole("button", { name: "Open members of Launch" })).toBeTruthy(),
  );
  await waitFor(() => expect(view.container.querySelector("#group-stream-panel")).toBeTruthy());
  await drain();
  return view;
}

// Open a Thread from the Group stream: its reply summary when it has replies
// or a draft, otherwise the reply icon on its root Message.
function openThreadFromStream(view: View, message?: string): void {
  const stream = view.container.querySelector<HTMLElement>("#group-stream-panel") ?? view.container;
  const scope = message
    ? stream.querySelector<HTMLElement>(`article[data-message="${message}"]`)
    : stream;
  if (!scope) throw new Error(`no message ${message} in stream`);
  const opener =
    scope.querySelector<HTMLButtonElement>("button[data-thread-state]") ??
    within(scope).queryByRole<HTMLButtonElement>("button", { name: /^Reply to / });
  if (!opener) throw new Error("no Thread opener in the Group stream");
  flush(() => fireEvent.click(opener));
}

// The roster's plus opens the New menu; an item there starts a Bot or a Group.
function chooseNew(view: View, label: string): void {
  flush(() => fireEvent.click(view.getByRole("button", { name: "New" })));
  const item = [...view.baseElement.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
    (known) => known.textContent?.includes(label),
  );
  if (!item) throw new Error(`no ${label} item in the New menu`);
  flush(() => fireEvent.click(item));
}

function rowState(view: View): string {
  return rosterRow(view, "Launch").querySelector("[data-roster-state]")?.textContent ?? "";
}

describe("App Groups", () => {
  it("creates a Group from the sheet and opens it", async () => {
    const view = await openChat();
    chooseNew(view, "New Group");
    await waitFor(() => expect(space.asked).toContain("computer_list"));
    await drain();
    const sheet = screen.getByRole("dialog", { name: "Create a Group" });
    expect(sheet.getAttribute("aria-modal")).toBe("true");

    flush(() =>
      fireEvent.input(sheet.querySelector<HTMLInputElement>('input[name="group_name"]')!, {
        target: { value: "Launch crew" },
      }),
    );
    flush(() => fireEvent.click(within(sheet).getByRole("checkbox", { name: /Scout/ })));
    flush(() => fireEvent.click(within(sheet).getByRole("checkbox", { name: /Grace/ })));
    flush(() =>
      fireEvent.click(within(sheet).getByRole("checkbox", { name: /Public to Everyone/ })),
    );
    fireEvent.submit(sheet.querySelector<HTMLFormElement>("form")!);

    await waitFor(() =>
      expect(view.getByRole("button", { name: "Open members of Launch crew" })).toBeTruthy(),
    );
    expect(space.groupCreates).toEqual([
      { name: "Launch crew", users: ["u2"], bots: ["b1"], public: true },
    ]);
    expect(rosterRow(view, "Launch crew").textContent).toContain("Public");
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Create a Group" })).toBeNull(),
    );
  });

  it("offers each Group row its own menu and never offers Leave on a public Group", async () => {
    const owned = groupFixture();
    const publicRoom: Group = {
      ...groupFixture(),
      id: "g2",
      owner: "u3",
      name: "Public room",
      everyone: "read",
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    };
    const privateRoom: Group = {
      ...groupFixture(),
      id: "g3",
      owner: "u3",
      name: "Private room",
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    };
    space.groups = [owned, publicRoom, privateRoom];
    const view = await openChat();
    const labels = (panel: HTMLElement) =>
      [...panel.querySelectorAll<HTMLElement>('[role="menuitem"]')].map(
        (item) => item.textContent?.trim() ?? "",
      );

    // One open menu at a time: choosing a Group row puts a Bot menu away.
    flush(() =>
      fireEvent.contextMenu(rosterRow(view, space.bot.name), {
        button: 2,
        clientX: 40,
        clientY: 40,
      }),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeTruthy(),
    );
    const ownerRow = rosterRow(view, "Launch");
    flush(() => fireEvent.contextMenu(ownerRow, { button: 2, clientX: 120, clientY: 140 }));
    const ownerPanel = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLElement>('[data-group-menu-panel="g1"]');
      if (!found) throw new Error("no g1 menu panel");
      return found;
    });
    expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeNull();
    expect(labels(ownerPanel)).toEqual([
      "Group settings",
      "Archive Group",
      "Mark as unread",
      "Mute notifications",
      "Delete Group",
    ]);
    expect(
      ownerPanel.querySelector('[data-group-delete="g1"]')?.previousElementSibling?.tagName,
    ).toBe("HR");

    // Opening another row's menu closes the first one.
    const privateTrigger = rosterRow(
      view,
      "Private room",
    ).parentElement?.querySelector<HTMLButtonElement>('[data-group-menu="g3"]');
    if (!privateTrigger) throw new Error("no Private room row menu trigger");
    flush(() => fireEvent.click(privateTrigger));
    const privatePanel = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLElement>('[data-group-menu-panel="g3"]');
      if (!found) throw new Error("no g3 menu panel");
      return found;
    });
    expect(view.baseElement.querySelector('[data-group-menu-panel="g1"]')).toBeNull();
    expect(labels(privatePanel)).toEqual(["Mark as unread", "Mute notifications", "Leave Group"]);
    expect(
      privatePanel.querySelector('[data-group-leave="g3"]')?.previousElementSibling?.tagName,
    ).toBe("HR");

    // A public Group's non-owner member never sees Leave, and cannot manage it.
    const publicRow = rosterRow(view, "Public room");
    flush(() => fireEvent.contextMenu(publicRow, { button: 2, clientX: 100, clientY: 100 }));
    const publicPanel = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLElement>('[data-group-menu-panel="g2"]');
      if (!found) throw new Error("no g2 menu panel");
      return found;
    });
    expect(view.baseElement.querySelector('[data-group-menu-panel="g3"]')).toBeNull();
    expect(labels(publicPanel)).toEqual(["Mark as unread", "Mute notifications"]);
    expect(publicPanel.querySelector("[data-group-leave]")).toBeNull();
    expect(publicPanel.querySelector("[data-group-settings]")).toBeNull();

    // Escape returns the keyboard to the row that opened the menu.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group-menu-panel="g2"]')).toBeNull(),
    );
    expect(document.activeElement).toBe(publicRow);

    // The keyboard menu key opens the same menu from the focused row.
    const privateRow = rosterRow(view, "Private room");
    flush(() => privateRow.focus());
    flush(() => fireEvent.keyDown(privateRow, { key: "ContextMenu" }));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group-menu-panel="g3"]')).toBeTruthy(),
    );
    expect(document.activeElement?.textContent?.trim()).toBe("Mark as unread");
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group-menu-panel="g3"]')).toBeNull(),
    );
    expect(document.activeElement).toBe(privateRow);
  });

  it("confirms deleting an inactive Group without switching the Chat", async () => {
    const active = groupFixture();
    const other: Group = { ...groupFixture(), id: "g2", name: "Ops" };
    space.groups = [active, other];
    space.extraBots = [space.otherBot];
    const view = await openChat();
    await waitFor(() => expect(view.getByRole("heading", { name: space.bot.name })).toBeTruthy());
    const otherRow = rosterRow(view, "Ops");
    flush(() => fireEvent.contextMenu(otherRow, { button: 2 }));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group-menu-panel="g2"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(view.baseElement.querySelector<HTMLElement>('[data-group-delete="g2"]')!),
    );
    const dialog = await waitFor(() => screen.getByRole("alertdialog"));
    expect(dialog.textContent).toContain("Delete Ops?");
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Delete Group" })));
    await waitFor(() => expect(space.groupDeletes).toEqual(["g2"]));
    await waitFor(() => expect(view.container.querySelector('[data-group-row="g2"]')).toBeNull());
    expect(view.getByRole("heading", { name: space.bot.name })).toBeTruthy();
  });

  it("leaves or deletes the open Group from its row menu and returns to the list", async () => {
    const owned = await openGroup();
    flush(() =>
      fireEvent.click(
        owned.baseElement.querySelector<HTMLButtonElement>('[data-group-menu="g1"]')!,
      ),
    );
    await waitFor(() =>
      expect(owned.baseElement.querySelector('[data-group-menu-panel="g1"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(owned.baseElement.querySelector<HTMLElement>('[data-group-delete="g1"]')!),
    );
    const deleted = await waitFor(() => screen.getByRole("alertdialog"));
    expect(deleted.textContent).toContain("Delete Launch?");
    flush(() => fireEvent.click(within(deleted).getByRole("button", { name: "Delete Group" })));
    await waitFor(() => expect(space.groupDeletes).toEqual(["g1"]));
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Open members of Launch" })).toBeNull(),
    );
    expect(screen.getByRole("heading", { name: "Select a Chat to open it." })).toBeTruthy();
    owned.unmount();

    const joined: Group = {
      ...groupFixture(),
      owner: "u3",
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    };
    const left = await openGroup([], joined);
    flush(() =>
      fireEvent.click(left.baseElement.querySelector<HTMLButtonElement>('[data-group-menu="g1"]')!),
    );
    await waitFor(() =>
      expect(left.baseElement.querySelector('[data-group-menu-panel="g1"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(left.baseElement.querySelector<HTMLElement>('[data-group-leave="g1"]')!),
    );
    const leaving = await waitFor(() => screen.getByRole("alertdialog"));
    expect(leaving.textContent).toContain("Leave Launch?");
    flush(() => fireEvent.click(within(leaving).getByRole("button", { name: "Leave Group" })));
    await waitFor(() => expect(space.groupLeaves).toEqual(["g1"]));
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Open members of Launch" })).toBeNull(),
    );
    expect(screen.getByRole("heading", { name: "Select a Chat to open it." })).toBeTruthy();
  });

  it("applies a Group update to the roster row and the open Group in place", async () => {
    const view = await openGroup();
    record("neha.group.updated", {
      group: "g1",
      name: "Launch crew",
      description: "Ships the launch.",
    });
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Open members of Launch crew" })).toBeTruthy(),
    );
    expect(rosterRow(view, "Launch crew")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Open members of Launch crew" })));
    await waitFor(() => expect(screen.getByRole("dialog", { name: "Group members" })).toBeTruthy());
    expect(document.querySelector("[data-group-description]")?.textContent).toBe(
      "Ships the launch.",
    );

    record("neha.group.updated", { group: "g1", clear_description: true });
    await waitFor(() => expect(document.querySelector("[data-group-description]")).toBeNull());
  });

  it("removes a deleted Group and returns an open reader to the list", async () => {
    const view = await openGroup([groupMessage("gm1", "keep no empty row", "bot", "b1")]);
    record("neha.group.deleted", { group: "g1", deleted_by: "u1", members: ["u1"] });
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Open members of Launch" })).toBeNull(),
    );
    expect(screen.getByRole("heading", { name: "Select a Chat to open it." })).toBeTruthy();
    expect(view.container.querySelector('[data-group-row="g1"]')).toBeNull();
  });

  it("restores the Thread under a Page after the phone client remounts", async () => {
    serveFiles();
    const page = pageOf({ id: "pg-reload", chat: "g1", title: "Reload report" });
    space.pages = [page];
    space.pageContents[page.id] = "<!doctype html><html><body>Report</body></html>";
    const root: Message = {
      ...groupMessage("t1", "Page Thread", "user", "u1"),
      card: { kind: "page", input: { page: page.id, version: 1 } },
    };
    space.groupThreads = [
      {
        thread: {
          id: "t1",
          chat: "g1",
          author: root.author,
          preview: root.text,
          created: root.at,
          created_seq: root.seq,
          reply_count: 0,
          participants: [root.author],
          last_activity: root.at,
          last_activity_seq: root.seq,
        },
        status: "idle",
      },
    ];
    const view = await openGroup([root]);
    mobile();
    await waitFor(() => expect(view.getByRole("button", { name: "Back to Chats" })).toBeTruthy());
    openThreadFromStream(view);
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    const pageButton = await waitFor(() => {
      const found = view.container.querySelector<HTMLButtonElement>(
        `#thread-pane button[data-page="${page.id}"]`,
      );
      if (!found) throw new Error("no page card in ThreadView");
      return found;
    });
    flush(() => fireEvent.click(pageButton));
    await waitFor(() =>
      expect(document.querySelector(`[data-page-viewer="${page.id}"]`)).toBeTruthy(),
    );
    expect(history.state?.nehaOverlay).toMatchObject({
      kind: "page",
      page: page.id,
      thread: "t1",
    });
    view.unmount();

    const restored = renderApp();
    await waitFor(() => expect(restored.container.querySelector("#thread-pane")).toBeTruthy());
    await waitFor(() =>
      expect(document.querySelector(`[data-page-viewer="${page.id}"]`)).toBeTruthy(),
    );
    history.back();
    await waitFor(() =>
      expect(document.querySelector(`[data-page-viewer="${page.id}"]`)).toBeNull(),
    );
    expect(restored.container.querySelector("#thread-pane")).toBeTruthy();
  });

  it("keeps a deep-linked reply visible after its focus clears", async () => {
    const root = groupMessage("t1", "Deep-linked root", "user", "u1");
    const reply = { ...groupMessage("r1", "Deep-linked reply", "bot", "b1"), thread_id: "t1" };
    space.groups = [groupFixture()];
    space.groupMessages = [root, reply];
    history.replaceState(null, "", "/?chat=g1&message=r1");
    const view = renderApp();
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Open members of Launch" })).toBeTruthy(),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('article[data-message="r1"]')).toBeTruthy(),
    );
    await drain();
    expect(view.baseElement.querySelector('article[data-message="r1"]')?.textContent).toContain(
      "Deep-linked reply",
    );
    expect(location.search).toBe("");
  });

  it("opens a deep-linked Thread while the remembered Group view is Threads", async () => {
    const root = groupMessage("t1", "Linked Thread", "user", "u1");
    const reply = { ...groupMessage("r1", "Linked reply", "bot", "b1"), thread_id: "t1" };
    space.groups = [groupFixture()];
    space.groupMessages = [root, reply];
    space.groupThreads = [
      {
        thread: {
          id: "t1",
          chat: "g1",
          author: root.author,
          preview: root.text,
          created: root.at,
          created_seq: root.seq,
          reply_count: 1,
          latest: {
            author: reply.author,
            preview: reply.text,
            at: reply.at,
            seq: reply.seq,
          },
          participants: [root.author, reply.author],
          last_activity: reply.at,
          last_activity_seq: reply.seq,
        },
        status: "idle",
      },
    ];
    history.replaceState(null, "", "/?chat=g1&thread=t1&message=r1");
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    expect(view.container.querySelector('[aria-label="Threads of Launch"]')).toBeNull();
    await waitFor(() =>
      expect(view.container.querySelector('#thread-pane article[data-message="r1"]')).toBeTruthy(),
    );
    await drain();
    expect(
      view.container.querySelector('#thread-pane article[data-message="r1"]')?.textContent,
    ).toContain("Linked reply");
  });

  it("resolves a message-only Group link to its Thread without opening the directory", async () => {
    const root = groupMessage("t1", "Message-only Thread", "user", "u1");
    const reply = { ...groupMessage("r1", "Message-only reply", "bot", "b1"), thread_id: "t1" };
    space.groups = [groupFixture()];
    space.groupMessages = [root, reply];
    space.groupThreads = [
      {
        thread: {
          id: "t1",
          chat: "g1",
          author: root.author,
          preview: root.text,
          created: root.at,
          created_seq: root.seq,
          reply_count: 1,
          latest: {
            author: reply.author,
            preview: reply.text,
            at: reply.at,
            seq: reply.seq,
          },
          participants: [root.author, reply.author],
          last_activity: reply.at,
          last_activity_seq: reply.seq,
        },
        status: "idle",
      },
    ];
    history.replaceState(null, "", "/?chat=g1&message=r1");
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    expect(view.container.querySelector('[aria-label="Threads of Launch"]')).toBeNull();
    await waitFor(() =>
      expect(view.container.querySelector('#thread-pane article[data-message="r1"]')).toBeTruthy(),
    );
  });

  it("keeps a Group history entry beneath a fresh mobile Thread deep link", async () => {
    const root = groupMessage("a", "Mobile deep Thread", "user", "u1");
    space.groups = [groupFixture()];
    space.groupMessages = [root];
    space.groupThreads = [
      {
        thread: {
          id: "a",
          chat: "g1",
          author: root.author,
          preview: root.text,
          created: root.at,
          created_seq: root.seq,
          reply_count: 0,
          participants: [root.author],
          last_activity: root.at,
          last_activity_seq: root.seq,
        },
        status: "idle",
      },
    ];
    history.replaceState(null, "", "/?chat=g1&thread=a&message=a");
    mobile();
    const pushState = vi.spyOn(history, "pushState");
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    expect(pushState).toHaveBeenCalledTimes(2);
    expect(history.state?.nehaOverlay).toMatchObject({ kind: "thread", thread: "a" });
    history.back();
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    expect(view.getByRole("button", { name: "Open members of Launch" })).toBeTruthy();
    expect(history.state?.chat).toBe("g1");
  });

  it("opens the Group approval the Bot's roster row is waiting on", async () => {
    space.groups = [{ ...groupFixture(), status: "waiting" }];
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.bot.id;
    const view = await openChat();
    const approval: Approval = {
      approval: "a-group",
      run: "r-group",
      bot: space.bot.id,
      chat: "g1",
      acting: space.account.id,
      action: "action9",
      step: 1,
      tool: "write_file",
      summary: "Write notes",
      reason: "rule",
      rule: null,
    };
    space.groupApprovals = [approval];
    record("neha.approval.requested", {
      ...approval,
      call: "call1",
      arguments: { path: "notes.txt" },
    });
    await waitFor(() =>
      expect(rosterRow(view, space.bot.name).textContent).toContain("Waiting on you"),
    );
    // The preview is still the private conversation. Opening it must not
    // follow the Group's waiting request or clear the mark on the Bot row.
    flush(() => fireEvent.click(rosterRow(view, space.otherBot.name)));
    await waitFor(() => expect(view.getByRole("heading", { name: "Quill" })).toBeTruthy());
    flush(() => rosterRow(view, space.bot.name).focus());
    const preview = await waitFor(() =>
      screen.getByRole("button", { name: `Open Chat with ${space.bot.name}` }),
    );
    flush(() => fireEvent.click(preview));
    await waitFor(() => expect(view.getByRole("heading", { name: "Scout" })).toBeTruthy());
    expect(rosterRow(view, space.bot.name).textContent).toContain("Waiting on you");
    flush(() => fireEvent.click(rosterRow(view, space.bot.name)));
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Open members of Launch" })).toBeTruthy(),
    );
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-approval")).toBe("a-group"),
    );
  });

  it("keeps Waiting over Working over Unread and prefers the viewer's wait", async () => {
    space.groups = [{ ...groupFixture(), status: "working" }];
    const view = await openChat();
    expect(rowState(view)).toBe("Working");

    record("neha.message.added", {
      chat: "g1",
      message: "gm9",
      text: "A Bot answered",
      run: null,
      runs: [],
      mentions: [],
      all_bots: false,
    });
    await waitFor(() => expect(rowState(view)).toBe("Working"));
    record("neha.approval.requested", {
      approval: "a-other",
      conversation: "g1",
      bot: "b1",
      tool: "shell",
      cautions: [],
      waiting_on: "u2",
      decided: null,
      can_answer: false,
    });
    await waitFor(() => expect(rowState(view)).toBe("Working"));

    record("neha.approval.requested", {
      approval: "a-mine",
      run: "r9",
      bot: "b2",
      chat: "g1",
      acting: "u1",
      action: "act9",
      step: 1,
      call: "c9",
      tool: "write_file",
      arguments: { path: "notes.txt" },
      summary: "write_file: notes.txt",
      reason: "rule",
      rule: null,
    });
    await waitFor(() => expect(rowState(view)).toBe("Approval needed"));
  });

  it("marks another User's Group Message unread but not the viewer's own", async () => {
    space.groups = [groupFixture()];
    const view = await openChat();
    record(
      "neha.message.added",
      { chat: "g1", message: "gm-user", text: "Grace said this", run: null, runs: [] },
      { kind: "user", id: "u3" },
    );
    await waitFor(() => expect(rosterRow(view, "Launch").getAttribute("data-unread")).toBe("true"));
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() => expect(rosterRow(view, "Launch").getAttribute("data-unread")).toBeNull());
    record(
      "neha.message.added",
      { chat: "g1", message: "gm-mine", text: "I said this", run: null, runs: [] },
      { kind: "user", id: "u1" },
    );
    await drain();
    expect(rosterRow(view, "Launch").getAttribute("data-unread")).toBeNull();
  });

  it("refreshes authoritative Group status and approvals on a state change", async () => {
    space.groups = [{ ...groupFixture(), status: "waiting" }];
    space.groupApprovals = [
      {
        approval: "a-cancelled",
        conversation: "g1",
        bot: "b1",
        tool: "shell",
        cautions: [],
        waiting_on: "u1",
        decided: null,
        can_answer: true,
        direct: true,
      },
    ];
    const view = await openChat();
    expect(rowState(view)).toContain("Approval needed");
    space.groups = [groupFixture()];
    space.groupApprovals = [];
    record("neha.group.state_changed", { group: "g1" });
    await waitFor(() => expect(rowState(view)).not.toContain("Approval needed"));
  });
});

describe("Group conversation cache", () => {
  const groupTitle = (view: View): string =>
    view.getByRole("heading", { level: 1 }).textContent ?? "";
  const loading = (view: View): HTMLElement | null => view.queryByText("Loading…");

  it("switches back to a cached Group without a loading flash and merges in place", async () => {
    const first = { ...groupFixture(), id: "g1", name: "Launch" };
    const second = { ...groupFixture(), id: "g2", name: "Second" };
    space.groups = [first, second];
    space.groupMessages = [
      groupMessage("gm1", "Launch topic", "user", "u1"),
      { ...groupMessage("gm2", "Second topic", "user", "u1"), chat: "g2", seq: "2" },
    ];
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() => expect(groupTitle(view)).toContain("Launch"));
    await waitFor(() => expect(loading(view)).toBeNull());
    await waitFor(() => expect(element(view, '[data-message="gm1"]')).toBeTruthy());

    flush(() => fireEvent.click(rosterRow(view, "Second")));
    await waitFor(() => expect(groupTitle(view)).toContain("Second"));
    await waitFor(() => expect(loading(view)).toBeNull());
    await waitFor(() => expect(element(view, '[data-message="gm2"]')).toBeTruthy());

    const release = space.holdCommand("conversation_read");
    try {
      flush(() => fireEvent.click(rosterRow(view, "Launch")));
      expect(groupTitle(view)).toContain("Launch");
      expect(loading(view)).toBeNull();
      const row = element<HTMLElement>(view, '[data-message="gm1"]');
      release();
      await waitFor(() => expect(element(view, '[data-message="gm1"]')).toBe(row));
      expect(loading(view)).toBeNull();
    } finally {
      release();
    }
  });

  it("evicts a cached Group after a grant is revoked and cold-opens it next time", async () => {
    const first = { ...groupFixture(), id: "g1", name: "Launch" };
    const second = { ...groupFixture(), id: "g2", name: "Second" };
    space.groups = [first, second];
    space.groupMessages = [groupMessage("gm1", "Launch topic", "user", "u1")];
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() => expect(groupTitle(view)).toContain("Launch"));
    await waitFor(() => expect(loading(view)).toBeNull());
    flush(() => fireEvent.click(rosterRow(view, "Second")));
    await waitFor(() => expect(groupTitle(view)).toContain("Second"));
    await waitFor(() => expect(loading(view)).toBeNull());

    record("neha.group.grant_revoked", {
      group: "g1",
      principal: { kind: "user", id: "u1" },
    });
    await drain();

    const release = space.holdCommand("conversation_read");
    try {
      flush(() => fireEvent.click(rosterRow(view, "Launch")));
      await waitFor(() => expect(loading(view)).toBeTruthy());
      release();
      await waitFor(() => expect(element(view, '[data-message="gm1"]')).toBeTruthy());
      await waitFor(() => expect(loading(view)).toBeNull());
    } finally {
      release();
    }
  });
});
