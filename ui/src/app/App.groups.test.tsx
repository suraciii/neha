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
  boardFixture,
  chatNameText,
  clickPageCard,
  clickThreadLink,
  dispatchPageLink,
  draftValue,
  goBack,
  groupOf,
  installNotificationBridge,
  messageOf,
  openGroupThreads,
  openScout,
  openSearch,
  pageCardMessage,
  resolveEntity,
  resolveThread,
  resultOf,
  searchDialog,
  searchRows,
  seedGroupThread,
  summaryOf,
  T1,
  T2,
  T3,
  taskFixture,
  threadPane,
  typeDraft,
  typeSearch,
  waitForChatName,
  waitForRoster,
  waitForThreadHeading,
} from "@/test/threadNavigation";
import {
  desktop,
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
  if (opener) {
    flush(() => fireEvent.click(opener));
    return;
  }
  const trigger = within(scope).queryByRole<HTMLButtonElement>("button", {
    name: /message actions:/i,
  });
  if (trigger) {
    flush(() => fireEvent.click(trigger));
    const reply = document.querySelector<HTMLButtonElement>('[data-message-menu-action="reply"]');
    if (reply) {
      flush(() => fireEvent.click(reply));
      return;
    }
  }
  throw new Error("no Thread opener in the Group stream");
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
    // A fresh client starts from a blank entry; the first client's history
    // entry would otherwise be restored as a reload would.
    history.replaceState(null, "", "/");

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

  it("opens the Group approval from its Group row without mirroring the Bot row", async () => {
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
    await waitFor(() => expect(rosterRow(view, "Launch").textContent).toContain("Approval needed"));
    // A Group request lights only its Group row; the 1:1 Bot row keeps its
    // private preview and never mirrors the Group's wait.
    const botState = () =>
      rosterRow(view, space.bot.name).querySelector("[data-roster-state]")?.textContent ?? "";
    expect(botState()).toBe("");
    expect(rosterRow(view, space.bot.name).querySelector("[data-roster-dot]")).toBeNull();
    flush(() => fireEvent.click(rosterRow(view, space.otherBot.name)));
    await waitFor(() => expect(view.getByRole("heading", { name: "Quill" })).toBeTruthy());
    flush(() => rosterRow(view, space.bot.name).focus());
    const preview = await waitFor(() =>
      screen.getByRole("button", { name: `Open Chat with ${space.bot.name}` }),
    );
    flush(() => fireEvent.click(preview));
    await waitFor(() => expect(view.getByRole("heading", { name: "Scout" })).toBeTruthy());
    expect(botState()).toBe("");
    expect(rosterRow(view, space.bot.name).querySelector("[data-roster-dot]")).toBeNull();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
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

describe("Thread back navigation across containers", () => {
  it("returns from a Thread link to the draft-bearing Chat in one Back on a phone", async () => {
    mobile();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T1, "Linked thread root");
    resolveThread(T1, "Topic title");
    space.messages = [messageOf("m-link", "h1", `[Topic title](neha:thread/${T1})`)];

    const view = await openScout();
    typeDraft(view, "keep my draft");
    await clickThreadLink(view, "Topic title");

    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: T1 },
      nehaNavOrigin: { kind: "chat", label: "Scout" },
    });
    const back = view.getByRole("button", { name: "Back to Scout" });
    flush(() => fireEvent.click(back));
    await waitForChatName(view, "Scout");
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    expect(draftValue(view)).toBe("keep my draft");
    expect(history.state?.chat).toBe("h1");

    await goBack();
    await waitForRoster(view);
    expect(history.state?.chat ?? null).toBeNull();
    expect(rosterRow(view, "Scout")).toBeTruthy();
  });

  it("returns from a desktop Thread link to the Chat with the draft and its origin label", async () => {
    desktop();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T1, "Linked thread root");
    resolveThread(T1, "Topic title");
    space.messages = [messageOf("m-link", "h1", `[Topic title](neha:thread/${T1})`)];

    const view = await openScout();
    typeDraft(view, "desktop draft");
    await clickThreadLink(view, "Topic title");

    const originBack = view.getByRole("button", { name: "Back to Scout" });
    expect(originBack.textContent).toContain("Back to");
    expect(originBack.textContent).toContain("Scout");
    flush(() => fireEvent.click(originBack));
    await waitForChatName(view, "Scout");
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    expect(draftValue(view)).toBe("desktop draft");
    expect(history.state?.chat).toBe("h1");
  });

  it("walks a multi-hop Thread chain back step by step and forward again", async () => {
    desktop();
    space.groups = [groupOf("g1", "Launch"), groupOf("g2", "Ops")];
    space.groupThreads = [];
    resolveThread(T1, "Topic one", "g1");
    resolveThread(T2, "Topic two", "g1");
    resolveThread(T3, "Topic three", "g2");
    seedGroupThread("g1", T1, "Root one", [
      messageOf("r-one", "g1", "", {
        thread_id: T1,
        card: {
          kind: "task_ref",
          input: { task: "task-two", group: "g1", thread: T2, title: "Go to two", state: "draft" },
        } as Message["card"],
      }),
    ]);
    seedGroupThread("g1", T2, "Root two", [
      messageOf("r-two", "g1", "", {
        thread_id: T2,
        card: {
          kind: "task_ref",
          input: {
            task: "task-three",
            group: "g2",
            thread: T3,
            title: "Go to three",
            state: "draft",
          },
        } as Message["card"],
      }),
    ]);
    seedGroupThread("g2", T3, "Root three");
    space.messages = [messageOf("m-link", "h1", `[Topic one](neha:thread/${T1})`)];

    const view = await openScout();
    await clickThreadLink(view, "Topic one");
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: T1 },
    });

    const openInThread = async (title: string) => {
      const buttonInThread = await waitFor(() => {
        const found = within(threadPane(view)).getByRole<HTMLButtonElement>("button", {
          name: new RegExp(`^Open Task: ${title}`),
        });
        if (!found.closest(`[data-task-ref]`)) throw new Error("no task_ref in thread");
        return found;
      });
      flush(() => fireEvent.click(buttonInThread));
    };
    await waitFor(() => expect(threadPane(view).textContent).toContain("Go to two"));
    await openInThread("Go to two");
    await waitFor(() => expect(threadPane(view).textContent).toContain("Go to three"));
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: T2 },
      nehaNavOrigin: { kind: "thread" },
    });
    await openInThread("Go to three");
    await waitForChatName(view, "Ops");
    await waitFor(() => expect(threadPane(view).textContent).toContain("Root three"));
    expect(history.state).toMatchObject({
      chat: "g2",
      nehaOverlay: { kind: "thread", thread: T3 },
      nehaNavOrigin: { kind: "thread" },
    });

    await goBack();
    await waitForChatName(view, "Launch");
    await waitFor(() => expect(threadPane(view).textContent).toContain("Go to three"));
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: T2 },
    });

    await goBack();
    await waitFor(() => expect(threadPane(view).textContent).toContain("Go to two"));
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: T1 },
    });

    await goBack();
    await waitForChatName(view, "Scout");
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    expect(history.state?.chat).toBe("h1");
    expect(history.state?.nehaOverlay).toBeUndefined();

    history.forward();
    await waitFor(() => expect(threadPane(view).textContent).toContain("Go to two"));
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: T1 },
    });
    history.forward();
    await waitFor(() => expect(threadPane(view).textContent).toContain("Go to three"));
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: T2 },
    });
  });

  it("keeps a Group's own Threads tab and focus on phone Back", async () => {
    mobile();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T1, "Row thread one");
    seedGroupThread("g1", T2, "Row thread two");

    const view = await openScout();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitForChatName(view, "Launch");
    const directory = await openGroupThreads(view);
    const row = await waitFor(() => {
      const found = directory.querySelector<HTMLButtonElement>(`[data-thread-id="${T1}"]`);
      if (!found) throw new Error("no thread row");
      return found;
    });
    flush(() => fireEvent.click(row));
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());

    await goBack();
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    expect(view.container.querySelector('[aria-label="Threads of Launch"]')).toBeTruthy();
    expect(document.activeElement?.getAttribute("data-thread-id")).toBe(T1);
  });

  it("replaces instead of stacking when a desktop sidebar switches Threads", async () => {
    desktop();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T1, "Sidebar thread one");
    seedGroupThread("g1", T2, "Sidebar thread two");

    const view = await openScout();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitForChatName(view, "Launch");
    const directory = await openGroupThreads(view);
    const steps = history.length;
    const rowOne = await waitFor(() => {
      const found = directory.querySelector<HTMLButtonElement>(`[data-thread-id="${T1}"]`);
      if (!found) throw new Error("no first thread row");
      return found;
    });
    flush(() => fireEvent.click(rowOne));
    await waitFor(() => expect(threadPane(view).textContent).toContain("Sidebar thread one"));
    expect(history.length).toBe(steps);
    expect(history.state?.nehaOverlay).toMatchObject({ kind: "thread", thread: T1 });
    await drain();

    const rowTwo = await waitFor(() => {
      const found = view.container.querySelector<HTMLButtonElement>(`[data-thread-id="${T2}"]`);
      if (!found) throw new Error("no second thread row");
      return found;
    });
    flush(() => fireEvent.click(rowTwo));
    await waitFor(() => expect(threadPane(view).textContent).toContain("Sidebar thread two"));
    expect(history.length).toBe(steps);
    expect(history.state?.nehaOverlay).toMatchObject({ kind: "thread", thread: T2 });

    await goBack();
    await waitForChatName(view, "Scout");
  });

  it("keeps desktop close-to-group separate from return-to-origin and restores on refresh", async () => {
    desktop();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T1, "Refresh thread root");
    resolveThread(T1, "Refresh thread");
    space.messages = [messageOf("m-link", "h1", `[Refresh thread](neha:thread/${T1})`)];

    const view = await openScout();
    typeDraft(view, "draft before jump");
    await clickThreadLink(view, "Refresh thread");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Close Thread" })));
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    await waitForChatName(view, "Launch");
    expect(history.state).toMatchObject({ chat: "g1" });
    expect(history.state?.nehaOverlay).toBeUndefined();
    expect(history.state?.nehaNavOrigin).toBeUndefined();

    view.unmount();
    const reloaded = renderApp();
    await waitForChatName(reloaded, "Launch");
    expect(reloaded.container.querySelector("#thread-pane")).toBeNull();
    await goBack();
    await waitForChatName(reloaded, "Scout");
    await waitFor(() => expect(draftValue(reloaded)).toBe("draft before jump"));
  });

  it("restores a Thread on refresh without flashing the Primary Bot and still returns to the Chat", async () => {
    desktop();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T1, "Restored thread root");
    resolveThread(T1, "Restored thread");
    space.messages = [messageOf("m-link", "h1", `[Restored thread](neha:thread/${T1})`)];

    const view = await openScout();
    typeDraft(view, "survives refresh");
    await clickThreadLink(view, "Restored thread");
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: T1 },
    });
    view.unmount();

    let sawScout = false;
    const observer = new MutationObserver(() => {
      if (chatNameText() === "Scout") sawScout = true;
    });
    observer.observe(document.body, { childList: true, subtree: true, characterData: true });
    const reloaded = renderApp();
    try {
      await waitFor(() => expect(reloaded.container.querySelector("#thread-pane")).toBeTruthy());
      await waitForChatName(reloaded, "Launch");
      expect(sawScout).toBe(false);
    } finally {
      observer.disconnect();
    }
    await goBack();
    await waitForChatName(reloaded, "Scout");
    await waitFor(() => expect(draftValue(reloaded)).toBe("survives refresh"));
  });

  it("returns from the waiting sheet's Group Thread to the source Chat on phone and desktop", async () => {
    for (const width of ["phone", "desktop"] as const) {
      history.replaceState(null, "", "/");
      if (width === "phone") mobile();
      else desktop();
      space.reset();
      space.groups = [groupOf("g1", "Launch")];
      space.groupThreads = [];
      seedGroupThread("g1", T1, "Outcome thread root");
      space.questions = [
        {
          question: "q-wait",
          answer: null,
          message: "m-q",
          run: "r-q",
          chat: "h1",
          bot: "b1",
          acting: "u1",
          step: 1,
          index: 0,
          call: "call-q",
          input: { text: "Which environment?", options: ["Staging", "Production"] },
          decision: null,
          expired: false,
          expires_at: null,
          closed: false,
          seq: "1",
        },
      ];
      space.recentOutcomes = [
        {
          board: "g1",
          board_name: "Launch",
          task: "t-group-done",
          thread: T1,
          title: "Finished in group",
          state: "completed",
          result_hint: "Done",
          files: [],
          pages: [],
          at: "2026-01-01T09:00:00.000Z",
          seq: "10",
        },
      ];

      const view = await openScout();
      typeDraft(view, `draft ${width}`);
      await waitFor(() => expect(element(view, "[data-attention-inbox]")).toBeTruthy());
      flush(() => fireEvent.click(element(view, "[data-attention-inbox]")));
      await waitFor(() =>
        expect(document.querySelector('[data-triage-card="q-wait"]')).toBeTruthy(),
      );
      const waitCard = document.querySelector<HTMLElement>('[data-triage-card="q-wait"]')!;
      flush(() => fireEvent.click(within(waitCard).getByRole("button", { name: /Staging/ })));
      const outcomeRow = await waitFor(() => {
        const found = view.baseElement.querySelector<HTMLElement>(
          '[data-completed-task="t-group-done"]',
        );
        if (!found) throw new Error("completed group outcome missing");
        return found;
      });
      flush(() => fireEvent.click(within(outcomeRow).getByRole("button", { name: "Open task" })));
      await waitFor(() => expect(threadPane(view).textContent).toContain("Outcome thread root"));
      expect(history.state).toMatchObject({
        chat: "g1",
        nehaOverlay: { kind: "thread", thread: T1 },
      });

      await goBack();
      await waitForChatName(view, "Scout");
      expect(view.baseElement.querySelector('[role="dialog"][aria-label="Needs you"]')).toBeNull();
      expect(draftValue(view)).toBe(`draft ${width}`);
      expect(history.state?.chat).toBe("h1");
      view.unmount();
    }
  });

  it("returns from Search's Group Thread to the source Chat on phone and desktop", async () => {
    for (const width of ["phone", "desktop"] as const) {
      history.replaceState(null, "", "/");
      if (width === "phone") mobile();
      else desktop();
      space.reset();
      space.groups = [groupOf("g1", "Launch")];
      space.groupThreads = [];
      const root = messageOf(T1, "g1", "Search thread root");
      const reply = messageOf("r-search", "g1", "Search reply", { thread_id: T1 });
      space.groupMessages = [root, reply];
      space.groupThreads = [summaryOf("g1", T1, "Search thread root")];
      space.searchAnswers.thread = resultOf("message", {
        id: "r-search",
        place: "g1",
        message: "r-search",
        snippet: "Search reply",
        author: { kind: "bot", id: "b1" },
        at: "2026-01-01T09:00:00.000Z",
      });

      const view = await openScout();
      typeDraft(view, `search draft ${width}`);
      await openSearch(view);
      await typeSearch(view, "thread");
      await waitFor(() => expect(searchRows(view)).toHaveLength(1));
      flush(() => fireEvent.click(searchRows(view)[0]!));
      await waitFor(() => expect(searchDialog(view)).toBeNull());
      await waitFor(() => expect(threadPane(view).textContent).toContain("Search reply"));
      expect(history.state).toMatchObject({
        chat: "g1",
        nehaOverlay: { kind: "thread", thread: T1 },
      });

      await goBack();
      await waitForChatName(view, "Scout");
      expect(searchDialog(view)).toBeNull();
      expect(draftValue(view)).toBe(`search draft ${width}`);
      expect(history.state?.chat).toBe("h1");
      view.unmount();
    }
  });

  it("returns to an independent Board without a ghost Group frame", async () => {
    mobile();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T1, "Board link thread root");
    resolveThread(T1, "Board linked thread");
    space.boards = [boardFixture()];
    space.tasks = [taskFixture({ group: "board1", root_message: "m1", thread: "m1" })];
    space.groupMessages = [
      messageOf("m1", "board1", "Board task root"),
      messageOf("m2", "board1", `[Board linked thread](neha:thread/${T1})`, { thread_id: "m1" }),
    ];
    space.groupThreads = [...space.groupThreads, summaryOf("board1", "m1", "Board linked thread")];

    const view = await openScout();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitForChatName(view, "Launch");
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(view.getByRole("region", { name: "Launch Board" })).toBeTruthy());
    await waitFor(() => expect(view.container.querySelector('[data-task="task1"]')).toBeTruthy());
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-task="task1"]')!),
    );
    const dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="dialog"][data-task="task1"]');
      if (!found) throw new Error("no task dialog");
      return found;
    });
    const link = await waitFor(() => {
      const found = within(dialog).getByRole<HTMLButtonElement>("button", {
        name: /Board linked thread/,
      });
      if (!found.classList.contains("md-ref")) throw new Error("not an entity link");
      return found;
    });
    flush(() => fireEvent.click(link));
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: T1 },
    });

    let sawGroupStream = false;
    const observer = new MutationObserver((records) => {
      for (const record of records) {
        for (const node of record.addedNodes) {
          if (
            node instanceof HTMLElement &&
            (node.id === "group-stream-panel" || node.querySelector("#group-stream-panel") !== null)
          ) {
            sawGroupStream = true;
          }
        }
      }
    });
    observer.observe(document.body, { childList: true, subtree: true });
    await goBack();
    try {
      await waitFor(() => expect(view.getByRole("region", { name: "Launch Board" })).toBeTruthy());
      expect(view.container.querySelector("#thread-pane")).toBeNull();
      expect(sawGroupStream).toBe(false);
      expect(history.state).toMatchObject({
        chat: "g1",
        view: "board",
        board: "board1",
      });
    } finally {
      observer.disconnect();
    }
  });

  it("synthesizes the Group fallback stack for a cold Thread deep link", async () => {
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T1, "Cold link root");

    history.replaceState(null, "", `/?chat=g1&thread=${T1}`);
    mobile();
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: T1 },
    });

    await goBack();
    await waitForChatName(view, "Launch");
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    expect(history.state?.chat).toBe("g1");
    expect(history.state?.nehaOverlay).toBeUndefined();

    await goBack();
    await waitForRoster(view);
    expect(rosterRow(view, "Scout")).toBeTruthy();
    view.unmount();

    history.replaceState(null, "", "/");
    history.replaceState(null, "", `/?chat=g1&thread=${T1}`);
    desktop();
    const desktopView = renderApp();
    await waitFor(() => expect(desktopView.container.querySelector("#thread-pane")).toBeTruthy());
    await goBack();
    await waitForChatName(desktopView, "Launch");
    await waitFor(() => expect(desktopView.container.querySelector("#thread-pane")).toBeNull());
    expect(history.state?.chat).toBe("g1");
  });

  it("returns from a desktop hot notification to the Chat and its draft", async () => {
    desktop();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T1, "Notification thread root");
    const bridge = installNotificationBridge();
    try {
      const view = await openScout();
      typeDraft(view, "hot notification draft");
      await waitFor(() => expect(bridge.emit).toBeTruthy());
      bridge.emit({ chat: "g1", thread: T1 });
      await waitFor(() =>
        expect(threadPane(view).textContent).toContain("Notification thread root"),
      );
      expect(history.state).toMatchObject({
        chat: "g1",
        nehaOverlay: { kind: "thread", thread: T1 },
        nehaNavOrigin: { kind: "chat", label: "Scout" },
      });

      await goBack();
      await waitForChatName(view, "Scout");
      expect(draftValue(view)).toBe("hot notification draft");
      expect(history.state?.chat).toBe("h1");
    } finally {
      bridge.restore();
    }
  });

  it("offers the Group Up channel from the phone header and the explicit task title menu", async () => {
    mobile();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T1, "Up thread root");
    resolveThread(T1, "Up thread");
    space.messages = [messageOf("m-link", "h1", `[Up thread](neha:thread/${T1})`)];

    const view = await openScout();
    await clickThreadLink(view, "Up thread");
    const groupLink = view.getByRole("button", { name: "Go to Launch" });
    expect(groupLink.textContent).toContain("Launch");
    flush(() => fireEvent.click(groupLink));
    await waitForChatName(view, "Launch");
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    expect(history.state).toMatchObject({ chat: "g1", view: "chats" });
    expect(history.state?.nehaOverlay).toBeUndefined();

    await goBack();
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    await waitFor(() => expect(threadPane(view).textContent).toContain("Up thread root"));
    await goBack();
    await waitForChatName(view, "Scout");
    view.unmount();

    // Explicit task title: the header shows the title, so the overflow menu
    // carries the Group entry.
    history.replaceState(null, "", "/");
    space.reset();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    const root = messageOf(T1, "g1", "Explicit task root", {
      card: {
        kind: "task_ref",
        input: {
          task: "task-up",
          group: "g1",
          thread: T1,
          title: "Explicit task title",
          state: "draft",
        },
      } as Message["card"],
    });
    space.groupMessages = [root];
    space.groupThreads = [summaryOf("g1", T1, "Explicit task root")];
    space.tasks = [
      taskFixture({
        task: "task-up",
        group: "g1",
        root_message: T1,
        thread: T1,
        title: "Explicit task title",
      }),
    ];
    resolveThread(T1, "Explicit task title");
    space.messages = [messageOf("m-link2", "h1", `[Explicit task title](neha:thread/${T1})`)];
    const second = renderApp();
    await waitFor(() => expect(rosterRow(second, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(second, "Scout")));
    await waitForChatName(second, "Scout");
    await clickThreadLink(second, "Explicit task title");
    await waitForThreadHeading(second, "Explicit task title");
    const sourceGroupLink = second.getByRole("button", { name: "Go to Launch" });
    expect(sourceGroupLink.closest("[data-thread-source]")).toBeTruthy();
    flush(() => fireEvent.click(second.getByRole("button", { name: "More actions" })));
    const groupItem = await waitFor(() => {
      const found = [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
        (item) => item.textContent?.trim() === "Go to Launch",
      );
      if (!found) throw new Error("no Go to Launch menu item");
      return found;
    });
    flush(() => fireEvent.click(groupItem));
    await waitForChatName(second, "Launch");
    await waitFor(() => expect(second.container.querySelector("#thread-pane")).toBeNull());
  });

  it("keeps a Chat PageViewer beneath a Thread link on phone and desktop and closes stray Pages first", async () => {
    for (const width of ["phone", "desktop"] as const) {
      history.replaceState(null, "", "/");
      if (width === "phone") mobile();
      else desktop();
      space.reset();
      space.groups = [groupOf("g1", "Launch")];
      space.groupThreads = [];
      seedGroupThread("g1", T1, "Page link thread root");
      resolveThread(T1, "Page linked thread");
      const page = pageOf({ id: "pg1", chat: "h1", title: "Overview report" });
      space.pages = [page];
      space.messages = [pageCardMessage("m-page", "h1", "pg1")];

      const view = await openScout();
      await clickPageCard(view);
      await waitFor(() =>
        expect(view.container.querySelector('[data-page-viewer="pg1"]')).toBeTruthy(),
      );
      await dispatchPageLink("pg1", `neha:thread/${T1}`);
      await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
      expect(history.state).toMatchObject({
        chat: "g1",
        nehaOverlay: { kind: "thread", thread: T1 },
        nehaNavOrigin: { kind: "page" },
      });

      await goBack();
      await waitFor(() =>
        expect(view.container.querySelector('[data-page-viewer="pg1"]')).toBeTruthy(),
      );
      expect(history.state).toMatchObject({
        chat: "h1",
        nehaOverlay: { kind: "page", page: "pg1" },
      });
      await goBack();
      await waitFor(() => expect(view.container.querySelector("[data-page-viewer]")).toBeNull());
      await waitForChatName(view, "Scout");
      expect(history.state).toMatchObject({ chat: "h1" });
      view.unmount();
    }

    // A stray Page closes before the Thread opens, so Back never reopens it.
    history.replaceState(null, "", "/");
    mobile();
    space.reset();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T1, "Stray link thread root");
    resolveThread(T1, "Stray linked thread");
    space.pages = [pageOf({ id: "pg-stray", chat: "gone", title: "Stray report" })];
    space.searchAnswers.report = resultOf("page", {
      id: "pg-stray",
      place: null,
      title: "Stray report",
      at: "2026-01-01T09:00:00.000Z",
    });
    const strayView = await openScout();
    await openSearch(strayView);
    await typeSearch(strayView, "report");
    await waitFor(() => expect(searchRows(strayView)).toHaveLength(1));
    flush(() => fireEvent.click(searchRows(strayView)[0]!));
    await waitFor(() =>
      expect(strayView.container.querySelector('[data-page-viewer="pg-stray"]')).toBeTruthy(),
    );
    await dispatchPageLink("pg-stray", `neha:thread/${T1}`);
    await waitFor(() => expect(strayView.container.querySelector("#thread-pane")).toBeTruthy());
    expect(strayView.container.querySelector("[data-page-viewer]")).toBeNull();
    await goBack();
    await waitForChatName(strayView, "Scout");
    expect(strayView.container.querySelector("[data-page-viewer]")).toBeNull();
  });

  it("survives breakpoint narrowing, an index-0 close, and a desktop settings deep link", async () => {
    desktop();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T1, "Resize thread root");
    resolveThread(T1, "Resize thread");
    space.messages = [messageOf("m-link", "h1", `[Resize thread](neha:thread/${T1})`)];

    const view = await openScout();
    await clickThreadLink(view, "Resize thread");
    mobile();
    await waitFor(() => expect(view.getByRole("button", { name: "Back to Scout" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Back to Scout" })));
    await waitForChatName(view, "Scout");
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    expect(history.state?.chat).toBe("h1");
    view.unmount();

    // Desktop first entry at index 0, narrowed to phone, close via index-0 fallback.
    history.replaceState(null, "", "/");
    desktop();
    const second = renderApp();
    await waitForChatName(second, "Scout");
    mobile();
    const backButton = await waitFor(() => {
      const found = second.getByRole<HTMLButtonElement>("button", { name: "Back to Chats" });
      if (!found) throw new Error("no phone chat back button");
      return found;
    });
    const back = vi.spyOn(window.history, "back").mockImplementation(() => {});
    flush(() => fireEvent.click(backButton));
    try {
      await waitForRoster(second, 1500);
    } finally {
      back.mockRestore();
    }
    expect(history.state?.chat).toBeNull();
    expect(rosterRow(second, "Scout")).toBeTruthy();
    second.unmount();

    history.replaceState(null, "", "/settings/members");
    desktop();
    renderApp();
    await waitFor(() => expect(within(document.body).getByRole("dialog")).toBeTruthy());
    flush(() =>
      fireEvent.click(within(document.body).getByRole("button", { name: "Close Settings" })),
    );
    await waitFor(() => expect(within(document.body).queryByRole("dialog")).toBeNull());
    expect(location.pathname).toBe("/");
    expect(history.state?.settings).toBe(false);
  });

  it("falls back safely when the source Chat disappears and keeps separate visits isolated", async () => {
    mobile();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T1, "Stale source thread root");
    resolveThread(T1, "Stale source thread");
    space.messages = [messageOf("m-link", "h1", `[Stale source thread](neha:thread/${T1})`)];

    const view = await openScout();
    await clickThreadLink(view, "Stale source thread");
    space.chats = [];
    space.extraBots = [space.bot];
    const beforeDelete = space.asked.filter((name) => name === "bot_list").length;
    record("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: [] });
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "bot_list").length).toBeGreaterThan(
        beforeDelete,
      ),
    );
    await drain();
    await goBack();
    await waitForRoster(view);
    expect(view.container.querySelector("#bot-roster")).toBeTruthy();
    expect(history.state?.chat).toBeNull();
    expect(history.state?.nehaOverlay).toBeUndefined();
    expect(history.state?.nehaNavOrigin).toBeUndefined();
    view.unmount();

    // Desktop falls back to the remaining main Bot and strips the dead overlay.
    history.replaceState(null, "", "/");
    space.reset();
    space.chats = [space.chat, space.otherChat];
    space.extraBots = [space.otherBot];
    space.primaryBot = space.otherBot.id;
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T1, "Desktop stale root");
    resolveThread(T1, "Desktop stale thread");
    space.messages = [messageOf("m-link", "h1", `[Desktop stale thread](neha:thread/${T1})`)];
    desktop();
    const desktopView = renderApp();
    await waitFor(() => expect(rosterRow(desktopView, "Scout")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(desktopView, "Scout")));
    await waitForChatName(desktopView, "Scout");
    await clickThreadLink(desktopView, "Desktop stale thread");
    space.chats = space.chats.filter((chat) => chat.id !== "h1");
    const beforeDesktopDelete = space.asked.filter((name) => name === "bot_list").length;
    record("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: [] });
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "bot_list").length).toBeGreaterThan(
        beforeDesktopDelete,
      ),
    );
    await drain();
    await goBack();
    await waitForChatName(desktopView, "Quill");
    expect(history.state).toMatchObject({ chat: "h2" });
    expect(history.state?.nehaOverlay).toBeUndefined();
    expect(history.state?.nehaNavOrigin).toBeUndefined();
    desktopView.unmount();

    // A fresh visit with a different history entry does not inherit the old overlay.
    history.replaceState(
      { chat: "h2", view: "chats", settings: false, search: false, section: null, bot: null },
      "",
    );
    const isolated = renderApp();
    await waitForChatName(isolated, "Quill");
    expect(isolated.container.querySelector("#thread-pane")).toBeNull();
  });

  it("restores the same-Group Page after Back from a Thread link without a ghost Thread", async () => {
    mobile();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    seedGroupThread("g1", T2, "Same group target root");
    resolveThread(T2, "Same group target");
    const page = pageOf({ id: "pg-same", chat: "g1", title: "Group report" });
    space.pages = [page];
    space.pageContents[page.id] = "<!doctype html><html><body>Group report</body></html>";
    space.groupMessages = [pageCardMessage("m-page", "g1", "pg-same")];
    serveFiles();

    const view = await openScout();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitForChatName(view, "Launch");
    await clickPageCard(view);
    await waitFor(() =>
      expect(document.querySelector('[data-page-viewer="pg-same"]')).toBeTruthy(),
    );
    await dispatchPageLink("pg-same", `neha:thread/${T2}`);
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: T2 },
      nehaNavOrigin: { kind: "page" },
    });

    await goBack();
    await waitFor(() =>
      expect(document.querySelector('[data-page-viewer="pg-same"]')).toBeTruthy(),
    );
    expect(view.container.querySelector("#thread-pane")).toBeNull();
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "page", page: "pg-same" },
    });

    await goBack();
    await waitFor(() => expect(document.querySelector("[data-page-viewer]")).toBeNull());
    expect(view.container.querySelector("#thread-pane")).toBeNull();
    expect(history.state).toMatchObject({ chat: "g1" });
  });

  it("restores a Thread's own Page after Back from another same-Group Thread", async () => {
    space.groups = [groupOf("g1", "Launch")];
    const page = pageOf({ id: "pg-thread", chat: "g1", title: "Thread report" });
    space.pages = [page];
    space.pageContents[page.id] = "<!doctype html><html><body>Thread report</body></html>";
    const root: Message = {
      ...groupMessage(T1, "Thread one root", "user", "u1"),
      card: { kind: "page", input: { page: page.id, version: 1 } },
    };
    space.groupMessages = [root, messageOf(T2, "g1", "Thread two root")];
    space.groupThreads = [
      summaryOf("g1", T1, "Thread one root"),
      summaryOf("g1", T2, "Thread two root"),
    ];
    resolveThread(T1, "Thread one");
    resolveThread(T2, "Thread two");
    serveFiles();

    const view = await openGroup(space.groupMessages);
    mobile();
    openThreadFromStream(view, T1);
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
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "page", page: page.id, thread: T1 },
    });

    await dispatchPageLink(page.id, `neha:thread/${T2}`);
    await waitFor(() => expect(threadPane(view).textContent).toContain("Thread two root"));
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: T2 },
    });

    await goBack();
    await waitFor(() =>
      expect(document.querySelector(`[data-page-viewer="${page.id}"]`)).toBeTruthy(),
    );
    expect(threadPane(view).textContent).toContain("Thread one root");
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "page", page: page.id, thread: T1 },
    });

    await goBack();
    await waitFor(() => expect(document.querySelector("[data-page-viewer]")).toBeNull());
    expect(threadPane(view).textContent).toContain("Thread one root");
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: T1 },
    });
  });

  it("names a Board as Search's origin when jumping to a Group Thread", async () => {
    desktop();
    space.groups = [groupOf("g1", "Launch")];
    space.groupThreads = [];
    const root = messageOf(T1, "g1", "Origin thread root");
    const reply = messageOf("r-origin", "g1", "Origin reply", { thread_id: T1 });
    space.groupMessages = [root, reply];
    space.groupThreads = [summaryOf("g1", T1, "Origin thread root")];
    space.searchAnswers.origin = resultOf("message", {
      id: "r-origin",
      place: "g1",
      message: "r-origin",
      snippet: "Origin reply",
      author: { kind: "bot", id: "b1" },
      at: "2026-01-01T09:00:00.000Z",
    });
    space.boards = [boardFixture()];

    const view = await openScout();
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(view.getByRole("region", { name: "Launch Board" })).toBeTruthy());
    await openSearch(view);
    await typeSearch(view, "origin");
    await waitFor(() => expect(searchRows(view)).toHaveLength(1));
    flush(() => fireEvent.click(searchRows(view)[0]!));
    await waitFor(() => expect(threadPane(view).textContent).toContain("Origin reply"));
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: T1 },
      nehaNavOrigin: { kind: "board", label: "Launch Board" },
    });
    expect(view.getByRole("button", { name: "Back to Launch Board" })).toBeTruthy();

    await goBack();
    await waitFor(() => expect(view.getByRole("region", { name: "Launch Board" })).toBeTruthy());
    expect(view.container.querySelector("#thread-pane")).toBeNull();
  });

  it("closes a same-Group PageViewer link without pushing a dirty history step", async () => {
    const groupId = "0190a5b0-1234-7abc-8def-1234567890ad";
    mobile();
    space.groups = [groupOf(groupId, "Launch")];
    space.groupThreads = [];
    const page = pageOf({ id: "pg-same-link", chat: groupId, title: "Group report" });
    space.pages = [page];
    space.pageContents[page.id] = "<!doctype html><html><body>Group report</body></html>";
    space.groupMessages = [pageCardMessage("m-page", groupId, page.id)];
    resolveEntity({ id: groupId, kind: "group", title: "Launch", navigable: true });
    serveFiles();

    const view = await openScout();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitForChatName(view, "Launch");
    await clickPageCard(view);
    await waitFor(() =>
      expect(document.querySelector(`[data-page-viewer="${page.id}"]`)).toBeTruthy(),
    );
    const push = vi.spyOn(window.history, "pushState");
    try {
      await dispatchPageLink(page.id, `neha:group/${groupId}`);
      await waitFor(() => expect(document.querySelector("[data-page-viewer]")).toBeNull());
      await waitFor(() => expect(history.state?.nehaOverlay).toBeUndefined());
      expect(history.state).toMatchObject({ chat: groupId, view: "chats" });
      expect(push).not.toHaveBeenCalled();
    } finally {
      push.mockRestore();
    }
  });

  it("closes a same-Group ThreadView link and leaves a clean history step", async () => {
    const groupId = "0190a5b0-1234-7abc-8def-1234567890ad";
    mobile();
    space.groups = [groupOf(groupId, "Launch")];
    space.groupThreads = [];
    seedGroupThread(groupId, T1, "Thread root", [
      messageOf("r-group-link", groupId, `[Launch](neha:group/${groupId})`, { thread_id: T1 }),
    ]);
    resolveEntity({ id: groupId, kind: "group", title: "Launch", navigable: true });

    const view = await openScout();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitForChatName(view, "Launch");
    await waitFor(() =>
      expect(view.container.querySelector(`article[data-message="${T1}"]`)).toBeTruthy(),
    );
    openThreadFromStream(view, T1);
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
    const link = await waitFor(() => {
      const reply = threadPane(view).querySelector<HTMLElement>(
        'article[data-message="r-group-link"]',
      );
      if (!reply) throw new Error("no reply in ThreadView");
      return within(reply).getByRole<HTMLButtonElement>("button", { name: /Launch/ });
    });
    flush(() => fireEvent.click(link));
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeNull());
    await waitFor(() => expect(history.state?.nehaOverlay).toBeUndefined());
    expect(history.state).toMatchObject({ chat: groupId, view: "chats" });

    await goBack();
    await waitFor(() => expect(view.container.querySelector("#thread-pane")).toBeTruthy());
  });

  it("restores a docked PageViewer after Back from a Board link", async () => {
    const boardId = "01a2badf-226b-7770-9c89-89afef9eaf17";
    desktop();
    space.boards = [boardFixture({ board: boardId })];
    const page = pageOf({ id: "pg-board-link", chat: "h1", title: "Board link report" });
    space.pages = [page];
    space.pageContents[page.id] = "<!doctype html><html><body>Board link report</body></html>";
    space.messages = [pageCardMessage("m-page", "h1", page.id)];
    resolveEntity({ id: boardId, kind: "board", title: "Launch Board", navigable: true });
    serveFiles();

    const view = await openScout();
    await clickPageCard(view);
    const viewer = () =>
      view.container.querySelector<HTMLElement>(`[data-page-viewer="${page.id}"]`);
    await waitFor(() => expect(viewer()?.classList.contains("page-viewer--docked")).toBe(true));
    await dispatchPageLink(page.id, `neha:board/${boardId}`);
    await waitFor(() => expect(view.getByRole("region", { name: "Launch Board" })).toBeTruthy());
    expect(history.state).toMatchObject({ chat: "h1", view: "board", board: boardId });

    await goBack();
    await waitFor(() => expect(viewer()?.classList.contains("page-viewer--docked")).toBe(true));
    await waitForChatName(view, "Scout");
    expect(history.state).toMatchObject({
      chat: "h1",
      view: "chats",
      nehaOverlay: { kind: "page", page: page.id },
    });
  });
});
