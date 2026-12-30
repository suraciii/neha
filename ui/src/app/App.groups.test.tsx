import { fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Approval,
  ApprovalAudienceView,
  FileSummary,
  Group,
  Message,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { api } from "@/shared/http";
import {
  appCard,
  appFile,
  appHtml,
  fileOf,
  pageOf,
  runListItem,
  runTraceResult,
  serveFiles,
  space,
} from "@/test/fakeSpace";
import {
  button,
  desktop,
  drain,
  element,
  mobile,
  openChat,
  record,
  renderApp,
  rosterRow,
  setViewWidth,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

// A portaled dialog lives in the document, not the app's container.
function groupSheet(): HTMLElement {
  const sheet = document.querySelector<HTMLElement>(".group-sheet");
  if (!sheet) throw new Error("no group sheet");
  return sheet;
}

function groupSettingsSheet(): HTMLElement {
  const sheet = document.querySelector<HTMLElement>(".group-settings");
  if (!sheet) throw new Error("no Group settings sheet");
  return sheet;
}

// Opens the quiet row action of the Group the test names, then its one item.
function openGroupSettings(view: View, name: string): void {
  const row = rosterRow(view, name);
  const trigger = row.parentElement?.querySelector<HTMLButtonElement>("[data-group-menu]");
  if (!trigger) throw new Error(`no row menu for ${name}`);
  flush(() => fireEvent.click(trigger));
  const item = [...view.baseElement.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
    (known) => known.textContent?.trim() === "Group settings",
  );
  if (!item) throw new Error("no Group settings item in the row menu");
  flush(() => fireEvent.click(item));
}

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

// One Thread summary the Space answers with, for the Threads list.
function groupThread(preview = "Kickoff notes", id = "t1"): ThreadSummary {
  return {
    thread: {
      id,
      chat: "g1",
      author: { kind: "user", id: "u3" },
      preview,
      created: "2026-01-01T09:00:00.000Z",
      created_seq: "1",
      reply_count: 3,
      participants: [{ kind: "user", id: "u3" }],
      last_activity: "2026-01-01T09:05:00.000Z",
      last_activity_seq: "4",
    },
    status: "idle",
  };
}

function groupTaskFixture(root = "t1"): TaskView {
  return {
    task: "tk1",
    group: "g1",
    root_message: root,
    thread: root,
    title: "Ship the launch",
    owner: "u1",
    assignee: "b1",
    tags: [],
    needs: [],
    state: "ready",
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T09:00:00.000Z",
    changed_seq: "1",
  };
}

function touchPointer(type: string, x = 0, y = 0): MouseEvent {
  const event = new MouseEvent(type, { bubbles: true, clientX: x, clientY: y });
  Object.defineProperties(event, {
    pointerId: { value: 1 },
    pointerType: { value: "touch" },
    isPrimary: { value: true },
  });
  return event;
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
  await waitFor(() => expect(element(view, ".chat__name--group").textContent).toContain("Launch"));
  await waitFor(() => expect(view.baseElement.querySelector(".chat__loading")).toBeNull());
  await drain();
  return view;
}

function groupViewControl(
  view: View,
  name: "stream" | "threads" | "board",
): HTMLButtonElement | null {
  const control = view.baseElement.querySelector<HTMLFieldSetElement>('[aria-label="Group view"]');
  return control?.querySelector<HTMLButtonElement>(`[data-value="${name}"]`) ?? null;
}

function headerGroupMore(view: View, name = "Launch"): HTMLButtonElement {
  const found = [
    ...view.baseElement.querySelectorAll<HTMLButtonElement>(
      `[aria-label="More actions for ${name}"]`,
    ),
  ].find((button) => !button.hasAttribute("data-group-menu"));
  if (!found) throw new Error(`no header More action for ${name}`);
  return found;
}

async function openThreadsView(view: View): Promise<void> {
  const direct = groupViewControl(view, "threads");
  if (direct) {
    flush(() => fireEvent.click(direct));
  } else {
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".chat__group-more")));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group-action="threads"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-group-action="threads"]')));
  }
  await waitFor(() => expect(view.baseElement.querySelector(".group-threads")).toBeTruthy());
}

// Open a Thread from the Group stream: its reply summary when it has replies
// or a draft, otherwise the reply icon on its root Message.
function openThreadFromStream(view: View, message?: string): void {
  const scope = message ? `[data-message="${message}"]` : "";
  const opener =
    view.baseElement.querySelector<HTMLButtonElement>(`${scope} .group-thread-root`) ??
    view.baseElement.querySelector<HTMLButtonElement>(`${scope} .chat__reply`);
  if (!opener) throw new Error("no Thread opener in the Group stream");
  flush(() => fireEvent.click(opener));
}

// The roster's plus opens the New menu; an item there starts a Bot or a Group.
function chooseNew(view: View, label: string): void {
  flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".roster__new")));
  const item = [...view.baseElement.querySelectorAll<HTMLElement>('[role="menuitem"]')].find(
    (known) => known.textContent?.includes(label),
  );
  if (!item) throw new Error(`no ${label} item in the New menu`);
  flush(() => fireEvent.click(item));
}

function rowState(view: View): string {
  return rosterRow(view, "Launch").querySelector(".roster__state")?.textContent ?? "";
}

describe("App Groups", () => {
  it("opens a Users-only Group even when the Space lists no Bots", async () => {
    space.chats = [];
    space.extraBots = [];
    space.users = space.users.filter((user) => user.id === space.account.id);
    const view = renderApp();
    await waitFor(() => expect(view.baseElement.querySelector(".roster__new")).toBeTruthy());
    // A Space with no Bot to list still offers New Group from the plus.
    chooseNew(view, "New Group");
    const sheet = groupSheet();
    if (!sheet) throw new Error("no New Group sheet");
    expect(
      [...sheet.querySelectorAll(".group-sheet__legend")].some(
        (legend) => legend.textContent === "Users",
      ),
    ).toBe(false);
    flush(() =>
      fireEvent.input(sheet.querySelector<HTMLInputElement>("input[type=text]")!, {
        target: { value: "People" },
      }),
    );
    fireEvent.submit(sheet.querySelector<HTMLFormElement>("form")!);
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("People"),
    );
    expect(space.groupCreates).toEqual([{ name: "People", users: [], bots: [], public: false }]);
  });

  it("creates a Group from the sheet and opens it", async () => {
    const view = await openChat();
    chooseNew(view, "New Group");
    await waitFor(() => expect(space.asked).toContain("computer_list"));
    await drain();
    const sheet = groupSheet();
    if (!sheet) throw new Error("no New Group sheet");
    expect(sheet.getAttribute("role")).toBe("dialog");
    expect(sheet.getAttribute("aria-modal")).toBe("true");

    flush(() =>
      fireEvent.input(sheet.querySelector<HTMLInputElement>("input[type=text]")!, {
        target: { value: "Launch crew" },
      }),
    );
    const choices = [...sheet.querySelectorAll<HTMLLabelElement>(".group-sheet__choice")];
    const scout = choices.find((choice) => choice.textContent?.includes("Scout"));
    const grace = choices.find((choice) => choice.textContent?.includes("Grace"));
    const publicChoice = choices.find((choice) =>
      choice.textContent?.includes("Public to Everyone"),
    );
    if (!scout || !grace || !publicChoice) {
      throw new Error("the member picker does not offer Scout, Grace, and Public to Everyone");
    }
    flush(() => fireEvent.click(scout.querySelector("input")!));
    flush(() => fireEvent.click(grace.querySelector("input")!));
    flush(() => fireEvent.click(publicChoice.querySelector("input")!));
    fireEvent.submit(sheet.querySelector<HTMLFormElement>("form")!);

    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch crew"),
    );
    expect(space.groupCreates).toEqual([
      { name: "Launch crew", users: ["u2"], bots: ["b1"], public: true },
    ]);
    expect(rosterRow(view, "Launch crew").textContent).toContain("Public");
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeNull());
  });

  it("warns gently only when a Local Bot joins a shared new Group", async () => {
    const view = await openChat();
    chooseNew(view, "New Group");
    const sheet = groupSheet();
    const choices = [...sheet.querySelectorAll<HTMLLabelElement>(".group-sheet__choice")];
    const scout = choices.find((choice) => choice.textContent?.includes("Scout"));
    const grace = choices.find((choice) => choice.textContent?.includes("Grace"));
    const publicChoice = choices.find((choice) =>
      choice.textContent?.includes("Public to Everyone"),
    );
    if (!scout || !grace || !publicChoice) {
      throw new Error("the member picker does not offer Scout, Grace, and Public to Everyone");
    }

    // A private Group with only its creator runs the Local Bot for the creator.
    flush(() => fireEvent.click(scout.querySelector("input")!));
    expect(sheet.querySelector("[data-local-bot-note]")).toBeNull();

    // Another member or a public Group shares the Bot's machine. The
    // Computers read may land just after the form opens.
    flush(() => fireEvent.click(grace.querySelector("input")!));
    await waitFor(() =>
      expect(sheet.querySelector("[data-local-bot-note]")?.textContent).toBe(
        "This Bot runs on a local computer; other members' requests won't run there automatically. A Hosted Computer is recommended for collaboration.",
      ),
    );
    flush(() => fireEvent.click(grace.querySelector("input")!));
    expect(sheet.querySelector("[data-local-bot-note]")).toBeNull();
    flush(() => fireEvent.click(publicChoice.querySelector("input")!));
    expect(sheet.querySelector("[data-local-bot-note]")).not.toBeNull();
  });

  it("creates a Group with a description and shows it under its name", async () => {
    const view = await openChat();
    chooseNew(view, "New Group");
    const sheet = groupSheet();
    flush(() =>
      fireEvent.input(sheet.querySelector<HTMLInputElement>('input[name="group_name"]')!, {
        target: { value: "Launch crew" },
      }),
    );
    flush(() =>
      fireEvent.input(sheet.querySelector<HTMLInputElement>('input[name="group_description"]')!, {
        target: { value: " Ships the launch. " },
      }),
    );
    fireEvent.submit(sheet.querySelector<HTMLFormElement>("form")!);

    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch crew"),
    );
    expect(space.groupCreates.at(-1)).toMatchObject({
      name: "Launch crew",
      description: "Ships the launch.",
    });
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeNull());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Open members of Launch crew" })));
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeTruthy());
    expect(document.querySelector("[data-group-description]")?.textContent).toBe(
      "Ships the launch.",
    );
  });

  it("renames a Group and clears its description from the row menu", async () => {
    const view = await openGroup();
    openGroupSettings(view, "Launch");
    await waitFor(() => expect(groupSettingsSheet()).toBeTruthy());
    const sheet = groupSettingsSheet();
    const name = sheet.querySelector<HTMLInputElement>('input[name="group_name"]')!;
    const description = sheet.querySelector<HTMLInputElement>('input[name="group_description"]')!;
    expect(name.value).toBe("Launch");
    expect(description.value).toBe("");
    flush(() => fireEvent.input(name, { target: { value: "Launch crew" } }));
    flush(() => fireEvent.input(description, { target: { value: "Ships the launch." } }));
    fireEvent.submit(sheet.querySelector<HTMLFormElement>("form")!);

    await waitFor(() =>
      expect(space.groupUpdates.at(-1)).toMatchObject({
        group: "g1",
        name: "Launch crew",
        description: "Ships the launch.",
      }),
    );
    await waitFor(() => expect(document.querySelector(".group-settings")).toBeNull());
    // The open Group and the roster row both carry the new name and line.
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch crew"),
    );
    expect(rosterRow(view, "Launch crew")).toBeTruthy();

    // An emptied field goes back to no line at all, not to an empty one.
    openGroupSettings(view, "Launch crew");
    await waitFor(() => expect(groupSettingsSheet()).toBeTruthy());
    const reopened = groupSettingsSheet();
    const cleared = reopened.querySelector<HTMLInputElement>('input[name="group_description"]')!;
    expect(cleared.value).toBe("Ships the launch.");
    flush(() => fireEvent.input(cleared, { target: { value: "" } }));
    fireEvent.submit(reopened.querySelector<HTMLFormElement>("form")!);
    await waitFor(() =>
      expect(space.groupUpdates.at(-1)).toMatchObject({ group: "g1", clear_description: true }),
    );
    await waitFor(() => expect(document.querySelector(".group-settings")).toBeNull());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Open members of Launch crew" })));
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeTruthy());
    expect(document.querySelector("[data-group-description]")).toBeNull();
  });

  it("opens Group settings from the Group header menu", async () => {
    const view = await openGroup();
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".chat__group-more")));
    const item = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLButtonElement>(
        '[data-group-action="settings"]',
      );
      if (!found) throw new Error("no Group settings item in the header menu");
      return found;
    });
    expect(item.textContent?.trim()).toBe("Group settings");
    flush(() => fireEvent.click(item));
    await waitFor(() => expect(groupSettingsSheet()).toBeTruthy());
    const sheet = groupSettingsSheet();
    const name = sheet.querySelector<HTMLInputElement>('input[name="group_name"]')!;
    const description = sheet.querySelector<HTMLInputElement>('input[name="group_description"]')!;
    flush(() => fireEvent.input(name, { target: { value: "Launch room" } }));
    flush(() => fireEvent.input(description, { target: { value: "Where launch work happens." } }));
    fireEvent.submit(sheet.querySelector<HTMLFormElement>("form")!);
    await waitFor(() =>
      expect(space.groupUpdates.at(-1)).toMatchObject({
        group: "g1",
        name: "Launch room",
        description: "Where launch work happens.",
      }),
    );
    await waitFor(() => expect(document.querySelector(".group-settings")).toBeNull());
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch room"),
    );
  });

  it("returns the keyboard to the Group row menu after its settings close", async () => {
    const view = await openGroup();
    const trigger = rosterRow(view, "Launch").parentElement?.querySelector<HTMLButtonElement>(
      "[data-group-menu]",
    );
    if (!trigger) throw new Error("no row menu for Launch");

    openGroupSettings(view, "Launch");
    await waitFor(() => expect(groupSettingsSheet()).toBeTruthy());
    const close = groupSettingsSheet().querySelector<HTMLButtonElement>(".dialog__close");
    if (!close) throw new Error("no close control on the Group settings sheet");
    flush(() => fireEvent.click(close));

    await waitFor(() => expect(document.querySelector(".group-settings")).toBeNull());
    // The sheet took the trigger as its opener, so closing it gives the row
    // menu back instead of dropping the keyboard on the page body.
    await waitFor(() => expect(document.activeElement).toBe(trigger));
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
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group-menu-panel="g1"]')).toBeTruthy(),
    );
    expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeNull();
    const ownerPanel = element<HTMLElement>(view, '[data-group-menu-panel="g1"]');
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
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group-menu-panel="g3"]')).toBeTruthy(),
    );
    expect(view.baseElement.querySelector('[data-group-menu-panel="g1"]')).toBeNull();
    const privatePanel = element<HTMLElement>(view, '[data-group-menu-panel="g3"]');
    expect(labels(privatePanel)).toEqual(["Mark as unread", "Mute notifications", "Leave Group"]);
    expect(
      privatePanel.querySelector('[data-group-leave="g3"]')?.previousElementSibling?.tagName,
    ).toBe("HR");

    // A public Group's non-owner member never sees Leave, and cannot manage it.
    const publicRow = rosterRow(view, "Public room");
    flush(() => fireEvent.contextMenu(publicRow, { button: 2, clientX: 100, clientY: 100 }));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group-menu-panel="g2"]')).toBeTruthy(),
    );
    expect(view.baseElement.querySelector('[data-group-menu-panel="g3"]')).toBeNull();
    const publicPanel = element<HTMLElement>(view, '[data-group-menu-panel="g2"]');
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

  it("mutes a Group from its row menu and keeps a refused mute inline", async () => {
    const view = await openGroup();
    const open = () =>
      flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-group-menu="g1"]')));
    open();
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group-menu-panel="g1"]')).toBeTruthy(),
    );
    const mute = element<HTMLButtonElement>(view, '[data-group-mute="g1"]');
    expect(mute.textContent).toContain("Mute notifications");
    flush(() => fireEvent.click(mute));
    await waitFor(() =>
      expect(space.notificationMutes).toContainEqual({
        scope: { kind: "group", group: "g1" },
        muted: true,
      }),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group-menu-panel="g1"]')).toBeNull(),
    );

    open();
    await waitFor(() =>
      expect(element(view, '[data-group-mute="g1"]').textContent).toContain("Unmute notifications"),
    );
    space.refuse.notification_mute = new Error("the Space said no");
    await Promise.resolve();
    await Promise.resolve();
    const refused = element<HTMLButtonElement>(view, '[data-group-mute="g1"]');
    flush(() => refused.focus());
    flush(() => fireEvent.click(refused));
    await waitFor(() =>
      expect(element(view, '[data-group-menu-panel="g1"] [role="alert"]')).toBeTruthy(),
    );
    expect(element(view, '[data-group-menu-panel="g1"]').textContent).toContain(
      "Unmute notifications",
    );
    expect(document.activeElement).toBe(refused);
  });

  it("confirms deleting an inactive Group without switching the Chat", async () => {
    const active = groupFixture();
    const other: Group = { ...groupFixture(), id: "g2", name: "Ops" };
    space.groups = [active, other];
    space.extraBots = [space.otherBot];
    const view = await openChat();
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name));
    const otherRow = rosterRow(view, "Ops");
    flush(() => fireEvent.contextMenu(otherRow, { button: 2 }));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group-menu-panel="g2"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(view, '[data-group-delete="g2"]')));
    const dialog = await waitFor(() => element<HTMLElement>(view, ".group-action"));
    expect(dialog.textContent).toContain("Delete Ops?");
    flush(() => fireEvent.click(dialog.querySelector<HTMLButtonElement>(".btn--danger")!));
    await waitFor(() => expect(space.groupDeletes).toEqual(["g2"]));
    await waitFor(() => expect(view.container.querySelector('[data-group-row="g2"]')).toBeNull());
    expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name);
  });

  it("opens a Group row menu on a touch long press and swallows the following click", async () => {
    const active = groupFixture();
    const other: Group = { ...groupFixture(), id: "g2", name: "Ops" };
    space.groups = [active, other];
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Open members of Launch" }).textContent).toContain(
        "Launch",
      ),
    );
    const opsRow = rosterRow(view, "Ops");

    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      fireEvent(opsRow, touchPointer("pointerdown"));
      vi.advanceTimersByTime(500);
      await drain();
      expect(view.baseElement.querySelector('[data-group-menu-panel="g2"]')).toBeTruthy();
      fireEvent(opsRow, touchPointer("pointerup"));
      fireEvent.mouseDown(opsRow, { button: 0 });
      flush(() => fireEvent.click(opsRow));
      await drain();
      // The long press suppressed the click, so the Group on screen stays put.
      expect(element(view, ".chat__name--group").textContent).toContain("Launch");
      expect(view.baseElement.querySelector('[data-group-menu-panel="g2"]')).toBeTruthy();
      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      await drain();
      expect(view.baseElement.querySelector('[data-group-menu-panel="g2"]')).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("leaves or deletes the open Group from its row menu and returns to the list", async () => {
    const owned = await openGroup();
    flush(() => fireEvent.click(element<HTMLButtonElement>(owned, '[data-group-menu="g1"]')));
    await waitFor(() =>
      expect(owned.baseElement.querySelector('[data-group-menu-panel="g1"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(owned, '[data-group-delete="g1"]')));
    const deleted = element<HTMLElement>(owned, ".group-action");
    expect(deleted.textContent).toContain("Delete Launch?");
    flush(() => fireEvent.click(deleted.querySelector<HTMLButtonElement>(".btn--danger")!));
    await waitFor(() => expect(space.groupDeletes).toEqual(["g1"]));
    await waitFor(() => expect(owned.baseElement.querySelector(".chat__name--group")).toBeNull());
    expect(owned.baseElement.querySelector(".select-chat")).toBeTruthy();
    owned.unmount();

    const joined: Group = {
      ...groupFixture(),
      owner: "u3",
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    };
    const left = await openGroup([], joined);
    flush(() => fireEvent.click(element<HTMLButtonElement>(left, '[data-group-menu="g1"]')));
    await waitFor(() =>
      expect(left.baseElement.querySelector('[data-group-menu-panel="g1"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(left, '[data-group-leave="g1"]')));
    const leaving = element<HTMLElement>(left, ".group-action");
    expect(leaving.textContent).toContain("Leave Launch?");
    flush(() => fireEvent.click(leaving.querySelector<HTMLButtonElement>(".btn--primary")!));
    await waitFor(() => expect(space.groupLeaves).toEqual(["g1"]));
    await waitFor(() => expect(left.baseElement.querySelector(".chat__name--group")).toBeNull());
    expect(left.baseElement.querySelector(".select-chat")).toBeTruthy();
  });

  it("applies a Group update to the roster row and the open Group in place", async () => {
    const view = await openGroup();
    record("neha.group.updated", {
      group: "g1",
      name: "Launch crew",
      description: "Ships the launch.",
    });
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch crew"),
    );
    expect(rosterRow(view, "Launch crew")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Open members of Launch crew" })));
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeTruthy());
    expect(document.querySelector("[data-group-description]")?.textContent).toBe(
      "Ships the launch.",
    );

    record("neha.group.updated", { group: "g1", clear_description: true });
    await waitFor(() => expect(document.querySelector("[data-group-description]")).toBeNull());
  });

  it("sends resolved all-Bots addresses and carries every queued Run", async () => {
    const view = await openGroup();
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    expect(view.baseElement.querySelector("input[type=file]")).toBeTruthy();

    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    expect(element(view, ".mention")).toBeTruthy();
    flush(() => fireEvent.click(button(view, "All Bots")));
    flush(() => fireEvent.input(input, { target: { value: "@all research" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));

    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({
      chat: "g1",
      text: "@all research",
      all_bots: true,
    });
    await waitFor(() => expect(view.baseElement.querySelector(".composer__queue")).toBeTruthy());
    expect(Object.keys(space.runs)).toHaveLength(2);
    expect(view.baseElement.querySelector(".composer__attach")?.getAttribute("aria-label")).toBe(
      "Attach a file",
    );
    // The separate @ button is gone; typing @ alone still opens the mention
    // list and the send arrow stays next to the field.
    expect(view.baseElement.querySelector(".composer__mention")).toBeNull();
  });

  it("keeps following a Group Run when a new Message has one target", async () => {
    const started = groupMessage("m1", "first", "user", "u1");
    started.runs = ["r7"];
    started.run = "r7";
    const group: Group = {
      ...groupFixture(),
      status: "working",
      active_runs: [{ run: "r7", bot: "b1", status: "running" }],
    };
    const view = await openGroup([started], group);
    space.runs.r7 = { status: "running", position: 1 };
    space.statuses.g1 = "working";
    space.activeRuns.g1 = "r7";
    record("neha.run.started", { chat: "g1", run: "r7", bot: "b1" });
    await waitFor(() => expect(element(view, ".activity__bot").textContent).toContain("Scout"));

    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const quill = Array.from(
      view.baseElement.querySelectorAll<HTMLButtonElement>(".mention__row"),
    ).find((row) => row.textContent?.includes("Quill"));
    expect(quill).toBeTruthy();
    flush(() => fireEvent.click(quill as HTMLButtonElement));
    flush(() => fireEvent.input(input, { target: { value: "@Quill more" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    const newRun = Object.keys(space.runs).find((run) => run !== "r7");
    expect(newRun).toBeTruthy();
    record("neha.run.started", { chat: "g1", run: newRun, bot: "b2" });
    await drain();
    // One target in a Group does not take the page away from the Run it was
    // already following.
    expect(element(view, ".activity__bot").textContent).toContain("Scout");
    expect(element(view, ".activity__title").textContent).toBe("Thinking…");
  });

  it("uploads a Group File and sends it with the Message", async () => {
    const file: FileSummary = {
      id: "f-group",
      chat: "g1",
      name: "brief.txt",
      media_type: "text/plain",
      size: 4,
      sha256: "0".repeat(64),
      author: { kind: "user", id: "u1" },
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
    };
    const upload = vi.spyOn(api, "uploadFile").mockResolvedValue(file);
    const view = await openGroup();
    const picked = new File(["brief"], "brief.txt", { type: "text/plain" });
    flush(() =>
      fireEvent.change(element<HTMLInputElement>(view, "input[type=file]"), {
        target: { files: [picked] },
      }),
    );
    await waitFor(() => expect(element(view, ".attachment__name").textContent).toBe("brief.txt"));
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(upload).toHaveBeenCalledWith(
      "g1",
      picked,
      "brief.txt",
      "text/plain",
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    );
    expect(space.sent[0]).toEqual({ chat: "g1", text: "", file: "f-group", files: ["f-group"] });
  });

  it("confirms before the Group Owner deletes the Group", async () => {
    const view = await openGroup();
    flush(() => fireEvent.click(element(view, ".chat__group-more")));
    flush(() => fireEvent.click(element(view, '[data-group-action="delete"]')));
    const dialog = await waitFor(() => element<HTMLElement>(view, ".group-action"));
    expect(dialog.textContent).toContain("Delete Launch?");
    expect(space.groupDeletes).toEqual([]);
    flush(() => fireEvent.click(dialog.querySelector<HTMLButtonElement>(".btn--danger")!));
    await waitFor(() => expect(space.groupDeletes).toEqual(["g1"]));
    await waitFor(() => expect(view.baseElement.querySelector(".chat__name--group")).toBeNull());
    expect(view.baseElement.querySelector(".select-chat")).toBeTruthy();
  });

  it("removes a deleted Group and returns an open reader to the list", async () => {
    const view = await openGroup([groupMessage("gm1", "keep no empty row", "bot", "b1")]);
    record("neha.group.deleted", { group: "g1", deleted_by: "u1", members: ["u1"] });
    await waitFor(() => expect(view.baseElement.querySelector(".chat__name--group")).toBeNull());
    expect(view.baseElement.querySelector(".select-chat")).toBeTruthy();
    expect(view.baseElement.querySelector(".roster__row--group")).toBeNull();
  });

  it("keeps a silent RunFinished reply null out of the stream and unread state", async () => {
    const view = await openGroup();
    record("neha.run.started", { chat: "g1", run: "r-silent", bot: "b1" });
    record("neha.run.finished", {
      run: "r-silent",
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });
    record("neha.group.state_changed", { group: "g1", status: "idle" });
    await waitFor(() => expect(rowState(view)).toBe(""));
    expect(view.baseElement.querySelector(".chat__bubble")).toBeNull();
    expect(view.baseElement.querySelector(".chat__author")).toBeNull();
  });

  it("names each real author and routes a Reply to the Bot Message", async () => {
    const view = await openGroup([
      groupMessage("gm1", "I will review it.", "user", "u3"),
      groupMessage("gm2", "Send it over.", "bot", "b2", "2026-01-01T09:01:00.000Z"),
      groupMessage("gm3", "On it.", "user", "u1", "2026-01-01T09:02:00.000Z"),
    ]);
    expect(
      [...view.baseElement.querySelectorAll(".chat__author")].map((node) => node.textContent),
    ).toEqual(["Linus", "Quill", "Ada"]);
    expect(element(view, '[data-message="gm1"] .chat__bubble').className).toContain(
      "chat__bubble--bot",
    );
    expect(element(view, '[data-message="gm3"] .chat__bubble').className).toContain(
      "chat__bubble--user",
    );

    flush(() => fireEvent.click(element(view, '[data-message="gm2"] .chat__reply')));
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeTruthy());
    const input = element<HTMLTextAreaElement>(view, ".thread-view .composer__input");
    flush(() => fireEvent.input(input, { target: { value: "Follow up" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".thread-view .composer"));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({ chat: "g1", text: "Follow up", reply_to: "gm2" });
  });

  it("renders a handoff as a marker on its ordinary Group Message", async () => {
    space.extraBots = [space.thirdBot];
    const message: Message = {
      ...groupMessage("gm-handoff", "Review the draft.", "bot", "b2"),
      handoff: {
        root: "root-1",
        hop: 2,
        path: ["b1", "b2", "b3"],
        command: "command-1",
      },
    };
    const view = await openGroup([message]);
    const marker = element(view, '[data-message="gm-handoff"] .chat__handoff');
    expect(marker.textContent).toContain("Quill to Sage");
    expect(marker.textContent).toContain("Hop 2");
    expect(marker.textContent).toContain("Scout / Quill / Sage");
    expect(element(view, '[data-message="gm-handoff"] .chat__bubble').textContent).toContain(
      "Review the draft.",
    );
    expect(element(view, '[data-message="gm-handoff"] .chat__author').textContent).toBe("Quill");
    expect(view.baseElement.querySelectorAll(".chat__turn")).toHaveLength(1);
  });

  it("keeps a live handoff projection on the Message it names", async () => {
    const view = await openGroup();
    record(
      "neha.message.added",
      {
        chat: "g1",
        message: "gm-live-handoff",
        text: "Take it from here.",
        file: null,
        run: null,
        runs: ["r-live"],
        mentions: ["b2"],
        all_bots: false,
        reply_to: null,
        handoff: {
          root: "root-1",
          hop: 1,
          path: ["b1", "b2"],
          command: "command-1",
        },
      },
      { kind: "bot", id: "b1" },
    );
    await waitFor(() =>
      expect(
        element(view, '[data-message="gm-live-handoff"] .chat__handoff').textContent,
      ).toContain("Scout to Quill"),
    );
    expect(element(view, '[data-message="gm-live-handoff"] .chat__handoff').textContent).toContain(
      "Hop 1",
    );
  });

  it("marks a deleted Bot in Group authors and handoff chains", async () => {
    const message: Message = {
      ...groupMessage("gm-deleted-bot", "Pass it on.", "bot", "b1"),
      handoff: {
        root: "root-1",
        hop: 1,
        path: ["b1", "b2"],
        command: "command-1",
      },
    };
    const view = await openGroup([message]);
    const group = space.groups[0];
    if (!group) throw new Error("no Group fixture");
    group.members = group.members.filter(
      (member) => member.member.kind !== "bot" || member.member.id !== "b1",
    );
    group.deleted_bots = [{ bot: "b1", name: "Scout" }];
    space.chats = space.chats.filter((chat) => chat.bot !== "b1");
    record("neha.group.member_removed", {
      group: "g1",
      member: { kind: "bot", id: "b1" },
      removed_by: "u1",
    });
    record("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: ["g1"] });
    await waitFor(() =>
      expect(element(view, '[data-message="gm-deleted-bot"] .chat__author').textContent).toBe(
        "Scout (deleted)",
      ),
    );
    expect(element(view, '[data-message="gm-deleted-bot"] .chat__handoff').textContent).toContain(
      "Scout (deleted) to Quill",
    );
    expect(element(view, '[data-message="gm-deleted-bot"] .chat__bubble').textContent).toContain(
      "Pass it on.",
    );
  });

  it("refreshes a Group Page Card when its Bot is deleted", async () => {
    const page = pageOf({ id: "pg-group", chat: "g1" });
    space.pages = [page];
    const message: Message = {
      ...groupMessage("gm-page", "The report is ready.", "bot", "b1"),
      card: { kind: "page", input: { page: page.id, version: 1 } },
    };
    const view = await openGroup([message]);
    await waitFor(() => expect(element(view, "button.page-card")).toBeTruthy());
    const reads = space.pageShows.length;
    space.pages = [];
    space.chats = space.chats.filter((chat) => chat.bot !== "b1");
    record("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: ["g1"] });
    await waitFor(() => expect(element(view, ".page-card--private")).toBeTruthy());
    expect(space.pageShows.length).toBeGreaterThan(reads);
    expect(element(view, ".page-card--private").textContent).toContain("Private");
  });

  it("closes an open Page viewer when its Bot is deleted", async () => {
    const page = pageOf({ id: "pg-open", chat: "g1" });
    space.pages = [page];
    const message: Message = {
      ...groupMessage("gm-open-page", "Open the report.", "bot", "b1"),
      card: { kind: "page", input: { page: page.id, version: 1 } },
    };
    const view = await openGroup([message]);
    await waitFor(() => expect(element(view, "button.page-card")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "button.page-card")));
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    space.pages = [];
    space.chats = space.chats.filter((chat) => chat.bot !== "b1");
    record("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: ["g1"] });
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
  });

  it("sends User mentions as ids without starting a Bot", async () => {
    const view = await openGroup();
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const linus = [...view.baseElement.querySelectorAll<HTMLButtonElement>(".mention__row")].find(
      (row) => row.textContent?.includes("Linus"),
    );
    if (!linus) throw new Error("no Linus mention");
    flush(() => fireEvent.click(linus));
    flush(() => fireEvent.input(input, { target: { value: "@Linus please review" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({
      chat: "g1",
      text: "@Linus please review",
      mentions: ["u3"],
    });
    expect(Object.keys(space.runs)).toHaveLength(0);
  });

  it("drops a selected mention when its text is removed", async () => {
    const view = await openGroup();
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const scout = [...view.baseElement.querySelectorAll<HTMLButtonElement>(".mention__row")].find(
      (row) => row.textContent?.includes("Scout"),
    );
    if (!scout) throw new Error("no Scout mention");
    flush(() => fireEvent.click(scout));
    flush(() => fireEvent.input(input, { target: { value: "work" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({ chat: "g1", text: "work" });
  });

  it("manages Group members from the header sheet", async () => {
    const view = await openGroup();
    const trigger = element<HTMLButtonElement>(view, ".chat__name--group");
    trigger.focus();
    flush(() => fireEvent.click(trigger));
    const sheet = await waitFor(() => groupSheet());
    if (!sheet) throw new Error("no Group members sheet");
    // Threads is a page-level quiet action, not a control wedged into the head.
    expect(sheet.querySelector(".dialog__head .btn")).toBeNull();
    expect(sheet.querySelector(".group-members__links .btn--link")?.textContent).toBe("Threads");
    const users = sheet.querySelector("#group-members-users")?.closest(".group-members__section");
    if (!users) throw new Error("no User members section");
    flush(() =>
      fireEvent.change(
        users.querySelector<HTMLSelectElement>('select[aria-label="Choose a User"]')!,
        {
          target: { value: "u2" },
        },
      ),
    );
    const addUser = [...users.querySelectorAll<HTMLButtonElement>("button")].find(
      (known) => known.textContent === "Add",
    );
    if (!addUser) throw new Error("no Add User control");
    flush(() => fireEvent.click(addUser));
    await waitFor(() => expect(space.groupMemberAdds).toHaveLength(1));
    expect(space.groupMemberAdds[0]).toEqual({ group: "g1", member: { kind: "user", id: "u2" } });

    await waitFor(() => expect(sheet.querySelectorAll(".group-members__row")).toHaveLength(5));
    await waitFor(() =>
      expect(
        sheet.querySelector<HTMLButtonElement>('button[aria-label="Revoke Quill"]')?.disabled,
      ).toBe(false),
    );
    const revokeQuill = sheet.querySelector<HTMLButtonElement>(
      'button[aria-label="Revoke Quill"]',
    )!;
    flush(() => fireEvent.click(revokeQuill));
    const confirmRevoke = await waitFor(() => {
      const button = sheet.querySelector<HTMLButtonElement>(".inline-confirm .btn--danger");
      if (!button) throw new Error("no revoke confirmation");
      return button;
    });
    flush(() => fireEvent.click(confirmRevoke));
    await waitFor(() => expect(space.groupGrantRevokes).toHaveLength(1));
    expect(space.groupGrantRevokes[0]).toEqual({
      group: "g1",
      principal: { kind: "bot", id: "b2" },
    });
    const close = sheet.querySelector<HTMLButtonElement>(
      'button[aria-label="Close Group members"]',
    );
    if (!close) throw new Error("no close Group members control");
    // The revoke write has finished when its button re-enables; only then can
    // the sheet be dismissed.
    await waitFor(() => expect(close.disabled).toBe(false));
    flush(() => fireEvent.click(close));
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("renders member roles and keeps Bot and Everyone grants within their roles", async () => {
    const view = await openGroup([], { ...groupFixture(), everyone: "post" });
    flush(() => fireEvent.click(element(view, ".chat__name--group")));
    const sheet = await waitFor(() => groupSheet());
    if (!sheet) throw new Error("no Group members sheet");
    const row = (name: string) =>
      [...sheet.querySelectorAll<HTMLElement>(".group-members__row")].find((known) =>
        known.textContent?.includes(name),
      );

    expect(row("Ada")?.textContent).toContain("Manage");
    const linus = row("Linus")?.querySelector<HTMLButtonElement>(
      'button[aria-label="Role for Linus"]',
    );
    expect(linus?.textContent).toContain("Post");
    expect(row("Scout")?.textContent).toContain("Post");
    expect(row("Scout")?.textContent).not.toContain("Manage");
    // A role label is the standard Badge, not the roster's 18px inline mark.
    expect(row("Scout")?.querySelector(".badge")).toBeTruthy();
    expect(row("Scout")?.querySelector(".roster__badge")).toBeNull();
    const scoutSubscription = row("Scout")?.querySelector<HTMLSelectElement>("select");
    expect(scoutSubscription?.value).toBe("mentions");
    expect([...(scoutSubscription?.options ?? [])].map((option) => option.value)).toEqual([
      "mentions",
      "new_threads",
    ]);
    const everyone = row("Everyone")?.querySelector<HTMLSelectElement>("select");
    expect(everyone?.value).toBe("post");
    expect([...(everyone?.options ?? [])].map((option) => option.value)).toEqual(["read", "post"]);

    if (!linus) throw new Error("no Linus role control");
    flush(() => fireEvent.click(linus));
    const manage = await waitFor(() => {
      const item = [
        ...document.querySelectorAll<HTMLElement>('[role="menuitem"], [role="menuitemradio"]'),
      ].find((known) => known.textContent?.startsWith("Manage"));
      if (!item) throw new Error("no Manage role item");
      return item;
    });
    flush(() => fireEvent.click(manage));
    await waitFor(() => expect(space.groupGrants).toHaveLength(1));
    expect(space.groupGrants[0]).toEqual({
      group: "g1",
      principal: { kind: "user", id: "u3" },
      role: "manage",
    });
    await waitFor(() =>
      expect(
        row("Linus")?.querySelector<HTMLButtonElement>('button[aria-label="Role for Linus"]')
          ?.textContent,
      ).toContain("Manage"),
    );
  });

  it("lists Group Threads with their preview, replies, status, and participants", async () => {
    const threads: ThreadSummary[] = [
      {
        thread: {
          id: "t1",
          chat: "g1",
          author: { kind: "user", id: "u3" },
          preview: "Kickoff notes",
          created: "2026-01-01T09:00:00.000Z",
          created_seq: "1",
          reply_count: 3,
          latest: {
            author: { kind: "bot", id: "b1" },
            preview: "The latest reply preview",
            at: "2026-01-01T09:05:00.000Z",
            seq: "4",
          },
          participants: [
            { kind: "user", id: "u3" },
            { kind: "bot", id: "b1" },
          ],
          last_activity: "2026-01-01T09:05:00.000Z",
          last_activity_seq: "4",
        },
        status: "working",
      },
    ];
    space.groupThreads = threads;
    const view = await openGroup();
    await openThreadsView(view);
    const sheet = element<HTMLElement>(view, ".group-threads");
    expect(sheet.getAttribute("role")).toBeNull();

    await waitFor(() => expect(sheet.textContent).toContain("Kickoff notes"));
    expect(space.frames).toContainEqual({ name: "group_threads_list", args: { group: "g1" } });
    expect(sheet.textContent).toContain("3 replies");
    expect(sheet.textContent).toContain("The latest reply preview");
    expect(sheet.textContent).toContain("Working");
    expect(sheet.textContent).toContain("2 members");
  });

  it("opens a Thread and reads its replies without flattening the Group stream", async () => {
    const root = groupMessage("t1", "Kickoff notes", "user", "u3");
    const reply: Message = {
      ...groupMessage("r1", "Thread reply", "bot", "b1"),
      thread_id: "t1",
    };
    space.groupMessages = [root, reply];
    space.groupThreads = [
      {
        thread: {
          id: "t1",
          chat: "g1",
          author: { kind: "user", id: "u3" },
          preview: "Kickoff notes",
          created: "2026-01-01T09:00:00.000Z",
          created_seq: "1",
          reply_count: 1,
          participants: [{ kind: "user", id: "u3" }],
          last_activity: "2026-01-01T09:05:00.000Z",
          last_activity_seq: "2",
        },
        status: "idle",
      },
    ];
    const view = await openGroup([root, reply]);
    expect(element(view, ".chat__stream").textContent).not.toContain("Thread reply");
    await openThreadsView(view);
    const sheet = element<HTMLElement>(view, ".group-threads");
    await waitFor(() => expect(sheet.textContent).toContain("Kickoff notes"));
    const row = sheet.querySelector<HTMLButtonElement>(".group-threads__row");
    if (!row) throw new Error("no Thread row");
    flush(() => fireEvent.click(row));
    await waitFor(() =>
      expect(element(view, ".thread-view").textContent).toContain("Thread reply"),
    );
    expect(space.frames).toContainEqual({
      name: "conversation_read",
      args: { conversation: "g1", thread: "t1", limit: 50 },
    });
  });

  it("opens every Group on its message stream and keeps Threads on demand", async () => {
    const first = { ...groupFixture(), id: "g1", name: "Launch" };
    const second = { ...groupFixture(), id: "g2", name: "Second" };
    space.groups = [first, second];
    space.groupMessages = [];
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Open members of Launch" }).textContent).toContain(
        "Launch",
      ),
    );
    await openThreadsView(view);
    expect(localStorage.getItem("neha.group.view.u1:g1")).toBe("threads");
    flush(() => fireEvent.click(groupViewControl(view, "stream")!));
    await waitFor(() => expect(view.baseElement.querySelector(".group-threads")).toBeNull());
    expect(localStorage.getItem("neha.group.view.u1:g1")).toBeNull();

    flush(() => fireEvent.click(rosterRow(view, "Second")));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Second"),
    );
    expect(view.baseElement.querySelector(".group-threads")).toBeNull();
    expect(element(view, "#group-stream-panel")).toBeTruthy();

    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch"),
    );
    expect(view.baseElement.querySelector(".group-threads")).toBeNull();
    expect(element(view, "#group-stream-panel")).toBeTruthy();
  });

  it("shows the view switch progressively and remembers Threads per account and Group", async () => {
    const first = { ...groupFixture(), id: "g1", name: "Launch" };
    const second = { ...groupFixture(), id: "g2", name: "Second" };
    space.groups = [first, second];
    space.groupMessages = [groupMessage("t1", "Topic one", "user", "u1")];
    space.groupThreads = [groupThread("Topic one", "t1")];
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch"),
    );
    const control = await waitFor(() =>
      element<HTMLFieldSetElement>(view, '[aria-label="Group view"]'),
    );
    expect(
      [...control.querySelectorAll("button")].map((button) => button.textContent?.trim()),
    ).toEqual(["Chat", "Threads"]);
    expect(control.querySelector('[data-value="board"]')).toBeNull();

    flush(() => fireEvent.click(headerGroupMore(view)));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group-action="board"]')).toBeTruthy(),
    );
    expect(view.baseElement.querySelector('[data-group-action="threads"]')).toBeNull();
    flush(() =>
      fireEvent.click(control.querySelector<HTMLButtonElement>('[data-value="threads"]')!),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[aria-label="Threads of Launch"]')).toBeTruthy(),
    );
    expect(localStorage.getItem("neha.group.view.u1:g1")).toBe("threads");

    flush(() => fireEvent.click(rosterRow(view, "Second")));
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Open members of Second" }).textContent).toContain(
        "Second",
      ),
    );
    expect(view.baseElement.querySelector('[aria-label="Threads of Launch"]')).toBeNull();
    expect(view.baseElement.querySelector('[aria-label="Group view"]')).toBeNull();

    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Open members of Launch" }).textContent).toContain(
        "Launch",
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[aria-label="Threads of Launch"]')).toBeTruthy(),
    );
  });

  it("reopens a quiet Group on remembered Threads before its Task read lands", async () => {
    space.groups = [groupFixture()];
    space.groupMessages = [];
    space.groupThreads = [];
    localStorage.setItem("neha.group.view.u1:g1", "threads");
    const release = space.holdCommand("task_list");
    try {
      const view = await openChat();
      flush(() => fireEvent.click(rosterRow(view, "Launch")));
      await waitFor(() =>
        expect(view.getByRole("button", { name: "Open members of Launch" }).textContent).toContain(
          "Launch",
        ),
      );
      await waitFor(() =>
        expect(view.baseElement.querySelector('[aria-label="Threads of Launch"]')).toBeTruthy(),
      );
      const control = element<HTMLFieldSetElement>(view, '[aria-label="Group view"]');
      expect(
        [...control.querySelectorAll("button")].map((button) => button.textContent?.trim()),
      ).toEqual(["Chat", "Threads"]);
    } finally {
      release();
    }
  });

  it("restores Board only after active Tasks confirm and falls back to stream without them", async () => {
    localStorage.setItem("neha.group.view.u1:g1", "board");
    const view = await openGroup([], groupFixture());
    await waitFor(() => expect(view.baseElement.querySelector("#group-stream-panel")).toBeTruthy());
    expect(view.baseElement.querySelector("#group-board-panel")).toBeNull();
    expect(localStorage.getItem("neha.group.view.u1:g1")).toBeNull();
    view.unmount();

    localStorage.setItem("neha.group.view.u1:g1", "board");
    space.tasks = [groupTaskFixture("m1")];
    const restored = await openGroup([groupMessage("m1", "Ship it", "user", "u1")]);
    await waitFor(() =>
      expect(restored.baseElement.querySelector("#group-board-panel")).toBeTruthy(),
    );
    expect(localStorage.getItem("neha.group.view.u1:g1")).toBe("board");
    const control = element<HTMLFieldSetElement>(restored, '[aria-label="Group view"]');
    expect(
      [...control.querySelectorAll("button")].map((button) => button.textContent?.trim()),
    ).toEqual(["Chat", "Threads", "Board"]);
    flush(() => fireEvent.click(headerGroupMore(restored)));
    await waitFor(() =>
      expect(restored.baseElement.querySelector('[data-group-action="mute"]')).toBeTruthy(),
    );
    expect(restored.baseElement.querySelector('[data-group-action="board"]')).toBeNull();
    expect(restored.baseElement.querySelector('[data-group-action="threads"]')).toBeNull();
  });

  it("sends a new Thread from the Threads composer without leaving Threads and folds to a stub beside an open Thread", async () => {
    const root = groupMessage("t1", "Existing topic", "user", "u1");
    space.groupThreads = [groupThread("Existing topic", "t1")];
    const view = await openGroup([root]);
    await openThreadsView(view);
    const input = view.getByRole<HTMLTextAreaElement>("combobox", {
      name: "Start a new Thread…",
    });
    expect(input.getAttribute("placeholder")).toBe("Start a new Thread…");
    const threadReadsBefore = space.frames.filter(
      (frame) => frame.name === "group_threads_list",
    ).length;
    flush(() => fireEvent.input(input, { target: { value: "Brand new topic" } }));
    fireEvent.submit(view.container.querySelector("form")!);
    await waitFor(() => expect(space.sent).toContainEqual({ chat: "g1", text: "Brand new topic" }));
    expect(space.sent.at(-1)).not.toHaveProperty("reply_to");
    expect(view.baseElement.querySelector('[aria-label="Threads of Launch"]')).toBeTruthy();
    expect(groupViewControl(view, "threads")?.getAttribute("aria-pressed")).toBe("true");
    await waitFor(() =>
      expect(
        space.frames.filter((frame) => frame.name === "group_threads_list").length,
      ).toBeGreaterThan(threadReadsBefore),
    );

    const row = element<HTMLButtonElement>(view, '[aria-label="Open Thread: Existing topic"]');
    flush(() => fireEvent.click(row));
    await waitFor(() => expect(view.baseElement.querySelector("#thread-pane")).toBeTruthy());
    const stub = element<HTMLElement>(view, "#group-composer-stub");
    expect(stub.textContent).toContain("Start a new Thread");
    expect(stub.querySelector("button")?.getAttribute("aria-label")).toBe(
      "Return to Threads and edit the new Thread",
    );
    const composerWrap = element<HTMLElement>(view, "[inert]");
    expect(composerWrap.hasAttribute("inert")).toBe(true);
    expect(composerWrap.getAttribute("class")).toContain("chat__group-composer--hidden");

    flush(() => fireEvent.click(stub.querySelector<HTMLButtonElement>("button")!));
    await waitFor(() => expect(view.baseElement.querySelector("#thread-pane")).toBeNull());
    const composerInput = view.getByRole<HTMLTextAreaElement>("combobox", {
      name: "Start a new Thread…",
    });
    flush(() => fireEvent.input(composerInput, { target: { value: "Half-written topic" } }));
    flush(() =>
      fireEvent.click(
        element<HTMLButtonElement>(view, '[aria-label="Open Thread: Existing topic"]'),
      ),
    );
    await waitFor(() => expect(view.baseElement.querySelector("#thread-pane")).toBeTruthy());
    const draftStub = element<HTMLElement>(view, "#group-composer-stub");
    expect(draftStub.textContent).toContain("Thread draft");
    expect(draftStub.textContent).toContain("Half-written topic");
    expect(draftStub.querySelector("button")?.getAttribute("aria-label")).toBe(
      "Return to Threads and continue the draft",
    );
  });

  it("hides an empty Thread summary until that Thread has a reply or a draft", async () => {
    const root = groupMessage("t1", "Quiet Thread", "user", "u1");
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
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-message="t1"] .chat__reply')).toBeTruthy(),
    );
    expect(view.baseElement.querySelector(".group-thread-root")).toBeNull();

    openThreadFromStream(view);
    await waitFor(() =>
      expect(view.baseElement.querySelector(".thread-view .composer__input")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, ".thread-view .composer__input"), {
        target: { value: "Unsent reply" },
      }),
    );
    flush(() => fireEvent.click(element(view, ".thread-view__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeNull());
    const summary = element<HTMLButtonElement>(view, ".group-thread-root");
    expect(summary.textContent).toContain("Draft");
    expect(summary.textContent).not.toContain("0 reply");
  });

  it("keeps a refused Threads read apart from an empty list and retries it", async () => {
    space.refuse.group_threads_list = new Error("the Space failed");
    const view = await openGroup();
    await openThreadsView(view);
    const threads = element<HTMLElement>(view, ".group-threads");

    await waitFor(() => expect(threads.querySelector(".banner--error")).toBeTruthy());
    expect(threads.textContent).toContain("The Space cannot complete this request.");
    // A failed read says nothing about how many Threads exist.
    expect(threads.textContent).not.toContain("No Threads yet.");

    delete space.refuse.group_threads_list;
    const retry = threads.querySelector<HTMLButtonElement>(".banner__retry");
    if (!retry) throw new Error("no retry for the Threads read");
    flush(() => fireEvent.click(retry));
    await waitFor(() => expect(threads.textContent).toContain("No Threads yet."));
  });

  it("keeps the Threads it read when a later read is refused", async () => {
    space.groupThreads = [groupThread()];
    const view = await openGroup();
    await openThreadsView(view);
    const threads = element<HTMLElement>(view, ".group-threads");
    await waitFor(() => expect(threads.textContent).toContain("Kickoff notes"));

    // Opening a Thread reads the list again. The refusal that comes back is
    // news above the rows the reader already has, not a replacement for them.
    space.refuse.group_threads_list = new Error("the Space failed");
    const threadRow = threads.querySelector<HTMLButtonElement>(".group-threads__row");
    if (!threadRow) throw new Error("no Thread row");
    flush(() => fireEvent.click(threadRow));
    await waitFor(() => expect(threads.querySelector(".banner--error")).toBeTruthy());
    expect(threads.textContent).toContain("Kickoff notes");
  });

  it("keeps a known-empty Threads list clear of the first-read wait", async () => {
    const view = await openGroup();
    await openThreadsView(view);
    const threads = element<HTMLElement>(view, ".group-threads");
    await waitFor(() => expect(threads.textContent).toContain("No Threads yet."));

    const release = space.holdCommand("group_threads_list");
    try {
      // The Group changes state, so the list reads again, and the held answer
      // now holds a Thread. While it waits the known-empty answer stays.
      space.groupThreads = [groupThread()];
      record("neha.group.state_changed", { group: "g1", status: "working" });
      await drain();
      expect(threads.textContent).toContain("No Threads yet.");
      expect(threads.querySelector("[role='status']")).toBeNull();
    } finally {
      release();
    }
    // The refresh really did run: its answer replaces the empty line.
    await waitFor(() => expect(threads.textContent).toContain("Kickoff notes"));
  });

  it("keeps Stream roots oldest-first with their count and no reply preview", async () => {
    const first = groupMessage("t1", "First root", "user", "u1");
    const second = groupMessage("t2", "Second root", "user", "u3");
    const reply = { ...groupMessage("r1", "Newest reply", "bot", "b1"), thread_id: "t1" };
    space.groupThreads = [
      {
        thread: {
          id: "t2",
          chat: "g1",
          author: second.author,
          preview: second.text,
          created: second.at,
          created_seq: second.seq,
          reply_count: 0,
          participants: [second.author],
          last_activity: second.at,
          last_activity_seq: second.seq,
        },
        status: "idle",
      },
      {
        thread: {
          id: "t1",
          chat: "g1",
          author: first.author,
          preview: first.text,
          created: first.at,
          created_seq: first.seq,
          reply_count: 1,
          latest: {
            author: reply.author,
            preview: reply.text,
            at: reply.at,
            seq: reply.seq,
          },
          participants: [first.author, reply.author],
          last_activity: reply.at,
          last_activity_seq: reply.seq,
        },
        status: "idle",
      },
    ];
    const view = await openGroup([first, second, reply]);
    expect(
      [...view.baseElement.querySelectorAll<HTMLElement>(".chat__turn")].map(
        (row) => row.dataset.message,
      ),
    ).toEqual(["t1", "t2"]);
    const root = element(view, '[data-message="t1"]');
    expect(root.textContent).not.toContain("Newest reply");
    expect(root.textContent).toContain("1 reply");
    expect(view.baseElement.querySelector('[data-message="r1"]')).toBeNull();
  });

  it("replies in ThreadView through the Group composer and keeps the Thread open", async () => {
    const root = groupMessage("t1", "Kickoff notes", "user", "u3");
    const reply = { ...groupMessage("r1", "First reply", "bot", "b1"), thread_id: "t1" };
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
    const view = await openGroup([root, reply]);
    openThreadFromStream(view);
    await waitFor(() => expect(element(view, ".thread-view").textContent).toContain("First reply"));
    const thread = element(view, ".thread-view");
    expect(thread.querySelector("input[type=file]")).toBeTruthy();
    expect(thread.querySelector(".composer__mention")).toBeNull();
    const input = thread.querySelector<HTMLTextAreaElement>(".composer__input");
    if (!input) throw new Error("no ThreadView composer field");
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const scout = [...thread.querySelectorAll<HTMLButtonElement>(".mention__row")].find((row) =>
      row.textContent?.includes("Scout"),
    );
    if (!scout) throw new Error("no Scout mention in ThreadView");
    flush(() => fireEvent.click(scout));
    expect(input.value).toBe("@Scout ");
    flush(() =>
      fireEvent.input(input, {
        target: { value: `${input.value}A Thread reply` },
      }),
    );
    expect(input.value).toBe("@Scout A Thread reply");
    fireEvent.submit(thread.querySelector<HTMLFormElement>(".composer")!);
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({
      chat: "g1",
      text: "@Scout A Thread reply",
      mentions: ["b1"],
      reply_to: "t1",
    });
    await waitFor(() =>
      expect(element(view, ".thread-view").textContent).toContain("A Thread reply"),
    );
  });

  it("sends a new Group message in place without opening a Thread", async () => {
    const view = await openGroup();
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, ".composer__input"), {
        target: { value: "A new Thread" },
      }),
    );
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({ chat: "g1", text: "A new Thread" });
    await waitFor(() =>
      expect(element(view, ".chat__stream").textContent).toContain("A new Thread"),
    );
    expect(view.baseElement.querySelector(".thread-view")).toBeNull();
  });

  it("keeps the Group composer live for consecutive in-place messages", async () => {
    const view = await openGroup();
    const mainInput = element<HTMLTextAreaElement>(view, ".chat__conversation .composer__input");
    flush(() => fireEvent.input(mainInput, { target: { value: "Alpha root" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".chat__conversation .composer"));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(view.baseElement.querySelector(".thread-view")).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.baseElement.querySelector(".chat__conversation .composer__input"),
      ),
    );

    flush(() => fireEvent.input(mainInput, { target: { value: "Beta root" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".chat__conversation .composer"));
    await waitFor(() => expect(space.sent).toHaveLength(2));
    expect(view.baseElement.querySelector(".thread-view")).toBeNull();
    expect(space.sent).toEqual([
      { chat: "g1", text: "Alpha root" },
      { chat: "g1", text: "Beta root" },
    ]);
  });

  it("keeps each Thread's draft, attachment, mention and reply target isolated and restores them", async () => {
    const upload = vi.spyOn(api, "uploadFile").mockResolvedValue({
      id: "f-thread",
      chat: "g1",
      name: "brief.txt",
      media_type: "text/plain",
      size: 5,
      sha256: "0".repeat(64),
      author: { kind: "user", id: "u1" },
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
    });
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const beta = groupMessage("b", "Beta", "user", "u1");
    const alphaReply: Message = {
      ...groupMessage("a2", "Alpha reply", "bot", "b1"),
      thread_id: "a",
    };
    space.groupThreads = [alpha, beta].map((root) => ({
      thread: {
        id: root.id,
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
    }));
    const view = await openGroup([alpha, beta, alphaReply]);
    openThreadFromStream(view, "a");
    await waitFor(() => expect(element(view, ".thread-view").textContent).toContain("Alpha reply"));
    await waitFor(() =>
      expect(
        view.baseElement.querySelector('.thread-view [data-message="a2"] .chat__reply'),
      ).toBeTruthy(),
    );
    expect(
      view.baseElement.querySelector(".chat__conversation .chat-row--thread-active"),
    ).toBeTruthy();
    flush(() => fireEvent.click(element(view, '.thread-view [data-message="a2"] .chat__reply')));
    const alphaInput = element<HTMLTextAreaElement>(view, ".thread-view .composer__input");
    flush(() => fireEvent.input(alphaInput, { target: { value: "Alpha draft @" } }));
    const mentionRow = await waitFor(() => {
      const row = view.baseElement.querySelector<HTMLButtonElement>(
        ".thread-view .mention__row:not(.mention__row--all)",
      );
      if (!row) throw new Error("no mention row");
      return row;
    });
    flush(() => fireEvent.click(mentionRow));
    const alphaDraft = alphaInput.value;
    expect(alphaDraft).toContain("@");
    fireEvent.change(element<HTMLInputElement>(view, '.thread-view input[type="file"]'), {
      target: { files: [new File(["brief"], "brief.txt", { type: "text/plain" })] },
    });
    await waitFor(() =>
      expect(element(view, ".thread-view .attachment__name").textContent).toBe("brief.txt"),
    );
    expect(view.baseElement.querySelector(".thread-view .composer__reply")).toBeTruthy();

    openThreadFromStream(view, "b");
    await waitFor(() => expect(element(view, ".thread-view").textContent).toContain("Beta"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="b"]')).toBeTruthy(),
    );
    expect(view.baseElement.querySelector('.thread-view [data-message="a"]')).toBeNull();
    expect(view.baseElement.querySelector('.thread-view [data-message="b"]')).toBeTruthy();
    expect(element<HTMLTextAreaElement>(view, ".thread-view .composer__input").value).toBe("");
    expect(view.baseElement.querySelector(".thread-view .composer__reply")).toBeNull();
    expect(view.baseElement.querySelector(".thread-view .attachment__name")).toBeNull();
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, ".thread-view .composer__input"), {
        target: { value: "Beta reply" },
      }),
    );
    fireEvent.submit(element<HTMLFormElement>(view, ".thread-view .composer"));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({ chat: "g1", text: "Beta reply", reply_to: "b" });

    openThreadFromStream(view, "a");
    await waitFor(() => expect(element(view, ".thread-view").textContent).toContain("Alpha reply"));
    const restored = element<HTMLTextAreaElement>(view, ".thread-view .composer__input");
    expect(restored.value).toBe(alphaDraft);
    expect(element(view, ".thread-view .attachment__name").textContent).toBe("brief.txt");
    expect(view.baseElement.querySelector(".thread-view .composer__reply")).toBeTruthy();
    fireEvent.submit(element<HTMLFormElement>(view, ".thread-view .composer"));
    await waitFor(() => expect(space.sent).toHaveLength(2), { timeout: 3000 });
    expect(upload).toHaveBeenCalledWith(
      "g1",
      expect.any(File),
      "brief.txt",
      "text/plain",
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    );
    const restoredSend = space.sent[1] as { mentions?: string[]; file?: string };
    expect(restoredSend).toMatchObject({ chat: "g1", reply_to: "a2" });
    expect(restoredSend.mentions?.length).toBeGreaterThan(0);
    expect(restoredSend.file).toBeTruthy();
  });

  it("clears a Thread's reply target when its send lands after the Thread closed", async () => {
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const alphaReply: Message = {
      ...groupMessage("a2", "Alpha reply", "bot", "b1"),
      thread_id: "a",
    };
    space.groupThreads = [
      {
        thread: {
          id: "a",
          chat: "g1",
          author: alpha.author,
          preview: alpha.text,
          created: alpha.at,
          created_seq: alpha.seq,
          reply_count: 1,
          participants: [alpha.author, alphaReply.author],
          last_activity: alphaReply.at,
          last_activity_seq: alphaReply.seq,
        },
        status: "idle",
      },
    ];
    const view = await openGroup([alpha, alphaReply]);
    openThreadFromStream(view, "a");
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="a2"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(view, '.thread-view [data-message="a2"] .chat__reply')));
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, ".thread-view .composer__input"), {
        target: { value: "In flight" },
      }),
    );
    space.holdSends();
    fireEvent.submit(element<HTMLFormElement>(view, ".thread-view .composer"));
    await waitFor(() => expect(space.asked).toContain("message_send"));
    flush(() => fireEvent.click(element(view, ".thread-view__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeNull());
    space.releaseSends();
    await waitFor(() => expect(space.sent).toHaveLength(1));
    await waitFor(() => expect(space.sendsDone).toBe(1));
    // The send's answer handlers clear the reply target a few microtasks after
    // the command itself settles.
    await new Promise((resolve) => setTimeout(resolve, 0));

    openThreadFromStream(view, "a");
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="a2"]')).toBeTruthy(),
    );
    expect(element<HTMLTextAreaElement>(view, ".thread-view .composer__input").value).toBe("");
    expect(view.baseElement.querySelector(".thread-view .composer__reply")).toBeNull();
  });

  it("restores a Thread's draft and attachment when its upload fails after the Thread closed", async () => {
    let rejectUpload: ((reason?: unknown) => void) | undefined;
    const upload = vi.spyOn(api, "uploadFile").mockImplementation(
      () =>
        new Promise((_, reject) => {
          rejectUpload = reject;
        }),
    );
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    space.groupThreads = [
      {
        thread: {
          id: "a",
          chat: "g1",
          author: alpha.author,
          preview: alpha.text,
          created: alpha.at,
          created_seq: alpha.seq,
          reply_count: 0,
          participants: [alpha.author],
          last_activity: alpha.at,
          last_activity_seq: alpha.seq,
        },
        status: "idle",
      },
    ];
    const view = await openGroup([alpha]);
    openThreadFromStream(view, "a");
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="a"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, ".thread-view .composer__input"), {
        target: { value: "Draft to keep" },
      }),
    );
    fireEvent.change(element<HTMLInputElement>(view, '.thread-view input[type="file"]'), {
      target: { files: [new File(["brief"], "brief.txt", { type: "text/plain" })] },
    });
    await waitFor(() =>
      expect(element(view, ".thread-view .attachment__name").textContent).toBe("brief.txt"),
    );
    fireEvent.submit(element<HTMLFormElement>(view, ".thread-view .composer"));
    await waitFor(() => expect(upload).toHaveBeenCalled());
    flush(() => fireEvent.click(element(view, ".thread-view__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeNull());
    rejectUpload?.(new Error("upload refused"));
    await waitFor(() => expect(view.baseElement.querySelector(".banner--error")).toBeTruthy());
    await new Promise((resolve) => setTimeout(resolve, 0));

    openThreadFromStream(view, "a");
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="a"]')).toBeTruthy(),
    );
    expect(element<HTMLTextAreaElement>(view, ".thread-view .composer__input").value).toBe(
      "Draft to keep",
    );
    expect(element(view, ".thread-view .attachment__name").textContent).toBe("brief.txt");
  });

  it("keeps a reply target chosen while an earlier Thread send is still in flight", async () => {
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const alphaReply: Message = {
      ...groupMessage("a2", "Alpha reply", "bot", "b1"),
      thread_id: "a",
    };
    const view = await openGroup([alpha, alphaReply]);
    openThreadFromStream(view, "a");
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="a2"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(view, '.thread-view [data-message="a2"] .chat__reply')));
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, ".thread-view .composer__input"), {
        target: { value: "In flight" },
      }),
    );
    space.holdSends();
    fireEvent.submit(element<HTMLFormElement>(view, ".thread-view .composer"));
    await waitFor(() => expect(space.asked).toContain("message_send"));
    flush(() => fireEvent.click(element(view, '.thread-view [data-message="a"] .chat__reply')));
    space.releaseSends();
    await waitFor(() => expect(space.sent).toHaveLength(1));
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(element(view, ".thread-view .composer__reply").textContent).toContain("Ada");
  });

  it("lets a reopened Thread hear an earlier send's settled context", async () => {
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const alphaReply: Message = {
      ...groupMessage("a2", "Alpha reply", "bot", "b1"),
      thread_id: "a",
    };
    const view = await openGroup([alpha, alphaReply]);
    openThreadFromStream(view, "a");
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="a2"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(view, '.thread-view [data-message="a2"] .chat__reply')));
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, ".thread-view .composer__input"), {
        target: { value: "In flight" },
      }),
    );
    space.holdSends();
    fireEvent.submit(element<HTMLFormElement>(view, ".thread-view .composer"));
    await waitFor(() => expect(space.asked).toContain("message_send"));
    flush(() => fireEvent.click(element(view, ".thread-view__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeNull());
    openThreadFromStream(view, "a");
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="a2"]')).toBeTruthy(),
    );
    expect(view.baseElement.querySelector(".thread-view .composer__reply")).toBeTruthy();
    space.releaseSends();
    await waitFor(() => expect(space.sent).toHaveLength(1));
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".thread-view .composer__reply")).toBeNull(),
    );
  });

  it("keeps a replacement Thread's new reply target when an older send settles", async () => {
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const alphaReply: Message = {
      ...groupMessage("a2", "Alpha reply", "bot", "b1"),
      thread_id: "a",
    };
    const view = await openGroup([alpha, alphaReply]);
    openThreadFromStream(view, "a");
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="a2"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(view, '.thread-view [data-message="a2"] .chat__reply')));
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, ".thread-view .composer__input"), {
        target: { value: "In flight" },
      }),
    );
    space.holdSends();
    fireEvent.submit(element<HTMLFormElement>(view, ".thread-view .composer"));
    await waitFor(() => expect(space.asked).toContain("message_send"));
    flush(() => fireEvent.click(element(view, ".thread-view__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeNull());
    openThreadFromStream(view, "a");
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="a"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(view, '.thread-view [data-message="a"] .chat__reply')));
    space.releaseSends();
    await waitFor(() => expect(space.sent).toHaveLength(1));
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(element(view, ".thread-view .composer__reply").textContent).toContain("Ada");
  });

  it("keeps a mention on a new draft typed while an earlier Group send is in flight", async () => {
    const view = await openGroup();
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "@S" } }));
    const scout = [...view.baseElement.querySelectorAll<HTMLButtonElement>(".mention__row")].find(
      (row) => row.textContent?.includes("Scout"),
    );
    if (!scout) throw new Error("no Scout mention");
    flush(() => fireEvent.click(scout));
    flush(() => fireEvent.input(input, { target: { value: "@Scout first" } }));
    space.holdSends();
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(space.asked).toContain("message_send"));
    flush(() => fireEvent.input(input, { target: { value: "@Scout second" } }));
    space.releaseSends();
    await waitFor(() => expect(space.sent).toHaveLength(1));
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await drain();
    expect(element<HTMLTextAreaElement>(view, ".composer__input").value).toBe("@Scout second");

    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(space.sent).toHaveLength(2));
    expect(space.sent[1]).toEqual({
      chat: "g1",
      text: "@Scout second",
      mentions: ["b1"],
    });
  });

  it("keeps all-Bots routing on a new draft typed while an earlier Group send is in flight", async () => {
    const view = await openGroup();
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    flush(() => fireEvent.click(button(view, "All Bots")));
    flush(() => fireEvent.input(input, { target: { value: "@all first" } }));
    space.holdSends();
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(space.asked).toContain("message_send"));
    flush(() => fireEvent.input(input, { target: { value: "@all second" } }));
    space.releaseSends();
    await waitFor(() => expect(space.sent).toHaveLength(1));
    await waitFor(() => expect(space.sendsDone).toBe(1));
    await drain();
    expect(element<HTMLTextAreaElement>(view, ".composer__input").value).toBe("@all second");

    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(space.sent).toHaveLength(2));
    expect(space.sent[1]).toEqual({
      chat: "g1",
      text: "@all second",
      all_bots: true,
    });
  });

  it("restores a failed Thread File when a newer reply target is chosen during upload", async () => {
    let rejectUpload: ((reason?: unknown) => void) | undefined;
    const upload = vi.spyOn(api, "uploadFile").mockImplementation(
      () =>
        new Promise((_, reject) => {
          rejectUpload = reject;
        }),
    );
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const first: Message = {
      ...groupMessage("a2", "First reply", "bot", "b1"),
      thread_id: "a",
    };
    const second: Message = {
      ...groupMessage("a3", "Second reply", "user", "u3"),
      thread_id: "a",
    };
    space.groupThreads = [
      {
        thread: {
          id: "a",
          chat: "g1",
          author: alpha.author,
          preview: alpha.text,
          created: alpha.at,
          created_seq: alpha.seq,
          reply_count: 2,
          participants: [alpha.author, first.author, second.author],
          last_activity: second.at,
          last_activity_seq: second.seq,
        },
        status: "idle",
      },
    ];
    const view = await openGroup([alpha, first, second]);
    openThreadFromStream(view, "a");
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="a3"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(view, '.thread-view [data-message="a2"] .chat__reply')));
    expect(element(view, ".thread-view .composer__reply").textContent).toContain("Scout");
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, ".thread-view .composer__input"), {
        target: { value: "Failed draft" },
      }),
    );
    fireEvent.change(element<HTMLInputElement>(view, '.thread-view input[type="file"]'), {
      target: { files: [new File(["brief"], "brief.txt", { type: "text/plain" })] },
    });
    await waitFor(() =>
      expect(element(view, ".thread-view .attachment__name").textContent).toBe("brief.txt"),
    );
    fireEvent.submit(element<HTMLFormElement>(view, ".thread-view .composer"));
    await waitFor(() => expect(upload).toHaveBeenCalled());
    flush(() => fireEvent.click(element(view, '.thread-view [data-message="a3"] .chat__reply')));
    expect(element(view, ".thread-view .composer__reply").textContent).toContain("Linus");
    rejectUpload?.(new Error("upload refused"));
    await waitFor(() => expect(view.baseElement.querySelector(".banner--error")).toBeTruthy());
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, ".thread-view .composer__input").value).toBe(
        "Failed draft",
      ),
    );
    await waitFor(() =>
      expect(element(view, ".thread-view .attachment__name").textContent).toBe("brief.txt"),
    );
    expect(element(view, ".thread-view .composer__reply").textContent).toContain("Linus");
  });

  it("keeps a replacement Thread's newer reply while restoring an older failed File", async () => {
    let rejectUpload: ((reason?: unknown) => void) | undefined;
    const upload = vi.spyOn(api, "uploadFile").mockImplementation(
      () =>
        new Promise((_, reject) => {
          rejectUpload = reject;
        }),
    );
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const first: Message = {
      ...groupMessage("a2", "First reply", "bot", "b1"),
      thread_id: "a",
    };
    const second: Message = {
      ...groupMessage("a3", "Second reply", "user", "u3"),
      thread_id: "a",
    };
    space.groupThreads = [
      {
        thread: {
          id: "a",
          chat: "g1",
          author: alpha.author,
          preview: alpha.text,
          created: alpha.at,
          created_seq: alpha.seq,
          reply_count: 2,
          participants: [alpha.author, first.author, second.author],
          last_activity: second.at,
          last_activity_seq: second.seq,
        },
        status: "idle",
      },
    ];
    const view = await openGroup([alpha, first, second]);
    openThreadFromStream(view, "a");
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="a3"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(view, '.thread-view [data-message="a2"] .chat__reply')));
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, ".thread-view .composer__input"), {
        target: { value: "Failed draft" },
      }),
    );
    fireEvent.change(element<HTMLInputElement>(view, '.thread-view input[type="file"]'), {
      target: { files: [new File(["brief"], "brief.txt", { type: "text/plain" })] },
    });
    await waitFor(() =>
      expect(element(view, ".thread-view .attachment__name").textContent).toBe("brief.txt"),
    );
    fireEvent.submit(element<HTMLFormElement>(view, ".thread-view .composer"));
    await waitFor(() => expect(upload).toHaveBeenCalled());
    flush(() => fireEvent.click(element(view, ".thread-view__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeNull());

    openThreadFromStream(view, "a");
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="a3"]')).toBeTruthy(),
    );
    expect(element(view, ".thread-view .composer__reply").textContent).toContain("Scout");
    flush(() => fireEvent.click(element(view, '.thread-view [data-message="a3"] .chat__reply')));
    expect(element(view, ".thread-view .composer__reply").textContent).toContain("Linus");
    rejectUpload?.(new Error("upload refused"));
    await waitFor(() => expect(view.baseElement.querySelector(".banner--error")).toBeTruthy());
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, ".thread-view .composer__input").value).toBe(
        "Failed draft",
      ),
    );
    await waitFor(() =>
      expect(element(view, ".thread-view .attachment__name").textContent).toBe("brief.txt"),
    );
    expect(element(view, ".thread-view .composer__reply").textContent).toContain("Linus");
  });

  it("renders Thread Messages with the Chat's Files, Pages, Apps, Cards, and identity", async () => {
    serveFiles();
    space.fileContents[appFile.id] = appHtml;
    const file = fileOf({ id: "f-thread", chat: "g1", name: "brief.txt", size: 5 });
    const page = pageOf({ id: "pg-thread", chat: "g1", title: "Thread report" });
    space.files = [file, appFile];
    space.pages = [page];
    const root = groupMessage("t1", "Rich Thread", "user", "u1");
    root.runs = ["r-thread"];
    const fileReply: Message = {
      ...groupMessage("r-file", "The file", "bot", "b1"),
      thread_id: "t1",
      file: file.id,
    };
    const pageReply: Message = {
      ...groupMessage("r-page", "The Page", "bot", "b2"),
      thread_id: "t1",
      card: { kind: "page", input: { page: page.id, version: 1 } },
    };
    const appReply: Message = {
      ...groupMessage("r-app", "The App", "bot", "b1"),
      thread_id: "t1",
      card: appCard,
    };
    const questionReply: Message = {
      ...groupMessage("r-question", "Choose one", "bot", "b2"),
      thread_id: "t1",
      run: "r-thread",
      card: { kind: "question", question: "q-thread", input: { text: "Choose one" } },
    };
    const handoffReply: Message = {
      ...groupMessage("r-handoff", "Next Bot", "bot", "b1"),
      thread_id: "t1",
      handoff: { root: "t1", hop: 1, path: ["b1", "b2"], command: "command-thread" },
    };
    space.questions = [
      {
        question: "q-thread",
        answer: null,
        message: "r-question",
        run: "r-thread",
        chat: "g1",
        bot: "b2",
        acting: "u1",
        step: 1,
        index: 0,
        call: "call-thread",
        input: { text: "Choose one" },
        decision: null,
        expired: false,
        expires_at: null,
        closed: false,
        seq: "1",
      },
    ];
    space.groupApprovals = [
      {
        approval: "a-thread",
        run: "r-thread",
        bot: "b1",
        chat: "g1",
        action: "act-thread",
        step: 1,
        tool: "shell",
        summary: "printf thread",
        reason: "rule",
        rule: null,
      },
    ];
    space.groupThreads = [
      {
        thread: {
          id: "t1",
          chat: "g1",
          author: root.author,
          preview: root.text,
          created: root.at,
          created_seq: root.seq,
          reply_count: 5,
          participants: [root.author, { kind: "bot", id: "b1" }, { kind: "bot", id: "b2" }],
          last_activity: handoffReply.at,
          last_activity_seq: handoffReply.seq,
        },
        status: "waiting",
      },
    ];
    const view = await openGroup([
      root,
      fileReply,
      pageReply,
      appReply,
      questionReply,
      handoffReply,
    ]);
    openThreadFromStream(view);
    await waitFor(() =>
      expect(view.baseElement.querySelector(".thread-view .app-card")).toBeTruthy(),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector(".thread-view button.page-card")).toBeTruthy(),
    );
    await waitFor(() =>
      expect(element(view, ".thread-view button.page-card")?.textContent).toContain(
        "Thread report",
      ),
    );
    const thread = element(view, ".thread-view");
    expect(thread.querySelector(".chat__author-line .bav")).toBeTruthy();
    expect(thread.querySelector(".file-card")?.textContent).toContain("brief.txt");
    expect(thread.querySelector(".app-card")).toBeTruthy();
    expect(thread.querySelector(".question")).toBeTruthy();
    expect(thread.querySelector(".approval")).toBeTruthy();
    expect(thread.querySelector(".chat__handoff")?.textContent).toContain("Scout to Quill");
  });

  it("pushes ThreadView on a phone and Back returns to Threads once", async () => {
    const root = groupMessage("t1", "Phone Thread", "user", "u1");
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
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());
    await openThreadsView(view);
    flush(() => fireEvent.click(element(view, ".group-threads__row")));
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeTruthy());
    expect(history.state?.nehaOverlay).toEqual({ kind: "thread", thread: "t1" });

    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeNull());
    expect(view.baseElement.querySelector(".group-threads")).toBeTruthy();
    expect(history.state?.chat).toBe("g1");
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
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());
    openThreadFromStream(view);
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeTruthy());
    await waitFor(() =>
      expect(view.baseElement.querySelector(".thread-view button.page-card")).toBeTruthy(),
    );
    flush(() => fireEvent.click(element(view, ".thread-view button.page-card")));
    await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeTruthy());
    expect(history.state?.nehaOverlay).toMatchObject({
      kind: "page",
      page: page.id,
      thread: "t1",
    });
    view.unmount();

    const restored = renderApp();
    await waitFor(() => expect(restored.container.querySelector(".thread-view")).toBeTruthy());
    await waitFor(() => expect(restored.container.querySelector(".page-viewer")).toBeTruthy());
    history.back();
    await waitFor(() => expect(restored.container.querySelector(".page-viewer")).toBeNull());
    expect(restored.container.querySelector(".thread-view")).toBeTruthy();
  });

  it("opens Threads from Members without pushing a duplicate mobile closer", async () => {
    const view = await openGroup();
    mobile();
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());
    const push = vi.spyOn(history, "pushState");
    const back = vi.spyOn(history, "back");
    flush(() => fireEvent.click(element(view, ".chat__name--group")));
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeTruthy());
    expect(push).toHaveBeenCalledTimes(1);
    const members = groupSheet();
    const threads = members.querySelector<HTMLButtonElement>(".group-members__links .btn--link");
    if (!threads) throw new Error("no Threads control in Members");
    flush(() => fireEvent.click(threads));
    await waitFor(() => expect(view.baseElement.querySelector(".group-threads")).toBeTruthy());
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeNull());
    expect(push).toHaveBeenCalledTimes(1);
    expect(back).toHaveBeenCalledTimes(1);
    expect(history.state?.nehaOverlay).not.toEqual({ kind: "threads" });
  });

  it("shows Thread read, failed-send, and unknown-send errors on a phone", async () => {
    const root = groupMessage("t1", "Error Thread", "user", "u1");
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
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());
    space.refuse.conversation_read = new Error("Thread read refused");
    openThreadFromStream(view);
    await waitFor(() =>
      expect(view.baseElement.querySelector(".thread-view [role=alert]")).toBeTruthy(),
    );
    delete space.refuse.conversation_read;
    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() =>
      expect(element(view, ".thread-view").textContent).toContain("Error Thread"),
    );

    space.refuse.message_send = new Error("Send refused");
    const input = element<HTMLTextAreaElement>(view, ".thread-view .composer__input");
    flush(() => fireEvent.input(input, { target: { value: "Never sent" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".thread-view .composer"));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".thread-view [role=alert]")?.textContent).toContain(
        "The Message did not reach the Space.",
      ),
    );
    expect(input.value).toBe("Never sent");

    delete space.refuse.message_send;
    space.loseSendAnswer(new ProtocolError("timeout", "The Space did not answer in time.", false));
    fireEvent.submit(element<HTMLFormElement>(view, ".thread-view .composer"));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".thread-view [role=alert]")?.textContent).toContain(
        "Delivery is unknown; the Space may already have it.",
      ),
    );
    expect(input.value).toBe("");
    expect(space.sent).toEqual([{ chat: "g1", text: "Never sent", reply_to: "t1" }]);
  });

  it("keeps a deep-linked reply visible after its focus clears", async () => {
    const root = groupMessage("t1", "Deep-linked root", "user", "u1");
    const reply = { ...groupMessage("r1", "Deep-linked reply", "bot", "b1"), thread_id: "t1" };
    space.groups = [groupFixture()];
    space.groupMessages = [root, reply];
    history.replaceState(null, "", "/?chat=g1&message=r1");
    const view = renderApp();
    await waitFor(() => expect(view.baseElement.querySelector(".chat__name--group")).toBeTruthy());
    await waitFor(() => expect(view.baseElement.querySelector('[data-message="r1"]')).toBeTruthy());
    await drain();
    expect(view.baseElement.querySelector('[data-message="r1"]')?.textContent).toContain(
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
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeTruthy());
    expect(view.baseElement.querySelector(".group-threads")).toBeNull();
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="r1"]')).toBeTruthy(),
    );
    await drain();
    expect(
      view.baseElement.querySelector('.thread-view [data-message="r1"]')?.textContent,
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
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeTruthy());
    expect(view.baseElement.querySelector(".group-threads")).toBeNull();
    await waitFor(() =>
      expect(view.baseElement.querySelector('.thread-view [data-message="r1"]')).toBeTruthy(),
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
    const before = history.length;
    const view = renderApp();
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeTruthy());
    expect(history.length).toBe(before + 2);
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeNull());
    expect(element(view, ".chat__name--group").textContent).toContain("Launch");
    expect(history.state?.chat).toBe("g1");
  });

  it("classifies a run-only live Bot reply and refreshes a Thread read in flight", async () => {
    const root = groupMessage("t1", "Live Thread", "user", "u1");
    root.runs = ["r-live"];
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
    let release: () => void = () => undefined;
    let reading = false;
    space.threadReadDelay = () => {
      reading = true;
      space.threadReadDelay = null;
      return new Promise<void>((resolve) => {
        release = resolve;
      });
    };
    const view = await openGroup([root]);
    openThreadFromStream(view);
    await waitFor(() => expect(reading).toBe(true));
    space.groupMessages.push({
      ...groupMessage("r-live", "Live Bot reply", "bot", "b1"),
      thread_id: "t1",
      run: "r-live",
    });
    record(
      "neha.message.added",
      {
        chat: "g1",
        message: "r-live",
        text: "Live Bot reply",
        file: null,
        run: "r-live",
        runs: [],
        mentions: [],
        all_bots: false,
      },
      { kind: "bot", id: "b1" },
    );
    expect(view.baseElement.querySelector('.chat__stream [data-message="r-live"]')).toBeNull();
    release();
    await waitFor(() =>
      expect(element(view, ".thread-view").textContent).toContain("Live Bot reply"),
    );
  });

  it("shows a sole Thread's audience Approval and lets a Post member skip its Question", async () => {
    const root = groupMessage("t1", "Request Thread", "user", "u1");
    const questionMessage: Message = {
      ...groupMessage("r-question", "Choose a direction", "bot", "b1"),
      thread_id: "t1",
      card: { kind: "question", question: "q-other", input: { text: "Choose a direction" } },
    };
    space.questions = [
      {
        question: "q-other",
        answer: null,
        message: "r-question",
        run: "r-question",
        chat: "g1",
        bot: "b1",
        acting: "u2",
        step: 1,
        index: 0,
        call: "call-other",
        input: { text: "Choose a direction" },
        decision: null,
        expired: false,
        expires_at: null,
        closed: false,
        seq: "1",
      },
    ];
    space.groupApprovals = [
      {
        approval: "a-audience",
        conversation: "g1",
        bot: "b1",
        tool: "shell",
        summary: "printf approved",
        cautions: [],
        waiting_on: "u2",
        decided: null,
        can_answer: true,
      },
    ];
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
          participants: [root.author, questionMessage.author],
          last_activity: questionMessage.at,
          last_activity_seq: questionMessage.seq,
        },
        status: "waiting",
      },
    ];
    const view = await openGroup([root, questionMessage]);
    openThreadFromStream(view);
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeTruthy());
    await waitFor(() =>
      expect(view.baseElement.querySelector(".thread-view .question form")).toBeTruthy(),
    );
    const thread = element(view, ".thread-view");
    expect(thread.querySelector(".approval--group")?.textContent).toContain("Waiting for Grace");
    expect(thread.querySelector(".approval__summary")?.textContent).toContain("printf approved");
    expect(thread.querySelector(".question form")).toBeTruthy();
    // A Group's composer keeps no Chat-only sending notice.
    expect(thread.querySelector(".composer__pending")).toBeNull();
    const allow = [...thread.querySelectorAll<HTMLButtonElement>(".approval--group button")].find(
      (known) => known.textContent === "Allow once",
    );
    if (!allow) throw new Error("no Allow once control for a Post member");
    flush(() => fireEvent.click(allow));
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({ approval: "a-audience", allow: true, lasting: false });
    const skip = [...thread.querySelectorAll<HTMLButtonElement>(".question button")].find(
      (known) => known.textContent === "Skip",
    );
    if (!skip) throw new Error("no Skip control for a Post member");
    flush(() => fireEvent.click(skip));
    expect(space.questionDecisions).toHaveLength(0);
    const confirm = [
      ...thread.querySelectorAll<HTMLButtonElement>(".question-dock__confirm button"),
    ].find((known) => known.textContent === "Skip question");
    if (!confirm) throw new Error("no confirmation for skipping the Question");
    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(space.questionDecisions).toHaveLength(1));
    expect(space.questionDecisions[0]).toEqual({
      question: "q-other",
      decision: { kind: "skipped" },
    });
  });

  it("places a multi-Thread audience Approval by its explicit Thread context", async () => {
    const alpha = groupMessage("a", "Alpha", "user", "u1");
    const beta = groupMessage("b", "Beta", "user", "u1");
    space.groupThreads = [alpha, beta].map((root) => ({
      thread: {
        id: root.id,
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
      status: "idle" as const,
    }));
    space.groupApprovals = [
      {
        approval: "a-explicit",
        conversation: "g1",
        bot: "b1",
        tool: "shell",
        summary: "printf explicit",
        cautions: [],
        waiting_on: "u2",
        decided: null,
        can_answer: true,
        thread: "a",
      },
    ];
    const view = await openGroup([alpha, beta]);
    openThreadFromStream(view, "a");
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeTruthy());
    await waitFor(() =>
      expect(view.baseElement.querySelector(".thread-view .approval--group")).toBeTruthy(),
    );
    expect(element(view, ".thread-view .approval__summary").textContent).toContain(
      "printf explicit",
    );
    expect(button(view, "Allow once")).toBeTruthy();

    openThreadFromStream(view, "b");
    await waitFor(() => expect(element(view, ".thread-view").textContent).toContain("Beta"));
    expect(view.baseElement.querySelector(".thread-view .approval--group")).toBeNull();
  });

  it("shows and answers an Acting User's Subagent Approval inside its Thread", async () => {
    const root = groupMessage("t-sub", "Subagent Thread", "user", "u1");
    space.groupThreads = [
      {
        thread: {
          id: "t-sub",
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
        status: "waiting",
        // The Thread's Subagent waits on the approval below. Its Run is no
        // Message's Run, so the Thread's background read is what places the
        // Card here.
        background: [{ subagent: "s-sub", title: "Research", status: "waiting", run: "run-sub" }],
      },
    ];
    space.groupApprovals = [
      {
        approval: "a-sub",
        run: "run-sub",
        bot: "b1",
        chat: "g1",
        action: "act-sub",
        step: 1,
        tool: "shell",
        summary: "shell: ls",
        reason: "first_use_local",
        cautions: [],
        acting: "u1",
        decided: null,
        subagent_title: "Research",
      },
    ];
    const view = await openGroup([root]);
    openThreadFromStream(view);
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeTruthy());
    await waitFor(() =>
      expect(view.baseElement.querySelector(".thread-view .approval")).toBeTruthy(),
    );
    const thread = element(view, ".thread-view");
    expect(thread.querySelector(".approval")?.textContent).toContain("From Subagent Research");
    const allow = [...thread.querySelectorAll<HTMLButtonElement>(".approval button")].find(
      (known) => known.textContent === "Allow once",
    );
    if (!allow) throw new Error("no Allow once control on the Subagent's Approval");
    flush(() => fireEvent.click(allow));
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({ approval: "a-sub", allow: true, lasting: false });
  });

  it("names a live Subagent audience Approval and lifts the Group to Waiting", async () => {
    const root = groupMessage("t-audience", "Audience Thread", "user", "u1");
    space.groupThreads = [
      {
        thread: {
          id: "t-audience",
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
    openThreadFromStream(view);
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeTruthy());
    expect(view.baseElement.querySelector(".thread-view .approval--group")).toBeNull();

    // Another member's Subagent asks for a first-use approval. The Space's
    // bounded projection names the Subagent and the Thread that holds it, and
    // its Group projection says the Group waits.
    const audience: ApprovalAudienceView = {
      approval: "a-audience-sub",
      conversation: "g1",
      thread: "t-audience",
      bot: "b1",
      tool: "shell",
      cautions: [],
      waiting_on: "u2",
      decided: null,
      can_answer: true,
      subagent_title: "Research",
    };
    space.groupApprovals = [audience];
    space.groups[0]!.status = "working";
    space.handlers?.onEvent?.({
      seq: "70",
      kind: "neha.approval.requested",
      version: 1,
      at: "2026-01-01T00:01:10.000Z",
      author: { kind: "bot", id: "b1" },
      acting: "u2",
      data: { ...audience, action: "act-audience" },
    });
    await waitFor(() =>
      expect(
        view.baseElement.querySelector(".thread-view .approval--group")?.textContent,
      ).toContain("From Subagent Research"),
    );
    expect(view.baseElement.querySelector(".thread-view .approval--group")?.textContent).toContain(
      "Waiting for Grace to approve — you can also respond",
    );
    expect(view.baseElement.querySelector(".thread-view .approval__actions")).toBeTruthy();
    expect(rowState(view)).not.toContain("Waiting");
  });

  it("refreshes an open Thread's background as its Subagent starts", async () => {
    const root = groupMessage("t-live", "Live Thread", "user", "u1");
    space.groupThreads = [
      {
        thread: {
          id: "t-live",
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
    openThreadFromStream(view);
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeTruthy());
    const thread = element(view, ".thread-view");
    expect(thread.querySelector(".thread-view__head .chat__background")).toBeNull();

    // The Space projects the Thread's background from both its Group and its
    // Thread summaries; the live event alone changes the Group the page holds.
    const subagent = {
      subagent: "s-live",
      title: "Research",
      status: "running" as const,
      run: "run-live",
    };
    space.groupThreads = [{ ...space.groupThreads[0]!, status: "working", background: [subagent] }];
    space.groups[0]!.background = [subagent];
    record("neha.run.queued", {
      run: "run-live",
      chat: "g1",
      bot: "b1",
      command: "run-live",
      message: root.id,
      origin: "subagent",
      subagent: "s-live",
      subagent_title: "Research",
      subagent_parent: "parent-live",
      input: "Check the list",
    });
    await waitFor(() =>
      expect(
        element(view, ".thread-view").querySelector(".thread-view__head .chat__background")
          ?.textContent,
      ).toContain("Research"),
    );
  });

  it("offers no Leave in a public Group", async () => {
    const group: Group = {
      ...groupFixture(),
      owner: "u3",
      everyone: "read",
      members: [
        { member: { kind: "user", id: "u3" }, role: "manage" },
        { member: { kind: "user", id: "u1" }, role: "read" },
      ],
    };
    const view = await openGroup([], group);
    // The overflow still offers Mute to every member; a public Group offers
    // neither Leave nor Delete.
    flush(() => fireEvent.click(element(view, ".chat__group-more")));
    expect(view.baseElement.querySelector('[data-group-action="mute"]')).toBeTruthy();
    expect(view.baseElement.querySelector('[data-group-action="leave"]')).toBeNull();
    expect(view.baseElement.querySelector('[data-group-action="delete"]')).toBeNull();
  });

  it("disables Thread composers for a Read-only Group and enables them for a writer", async () => {
    const readOnly: Group = {
      ...groupFixture(),
      owner: "u3",
      members: [
        { member: { kind: "user", id: "u3" }, role: "manage" },
        { member: { kind: "user", id: "u1" }, role: "read" },
      ],
    };
    const root = groupMessage("t-read", "Read-only Thread", "user", "u1");
    space.groupThreads = [
      {
        thread: {
          id: "t-read",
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
    const readView = await openGroup([root], readOnly);
    openThreadFromStream(readView);
    await waitFor(() => expect(readView.container.querySelector(".thread-view")).toBeTruthy());
    expect(
      readView.container.querySelector<HTMLTextAreaElement>(".thread-view .composer__input")
        ?.disabled,
    ).toBe(true);
    expect(
      readView.container.querySelector<HTMLButtonElement>(".thread-view .composer__attach")
        ?.disabled,
    ).toBe(true);
    flush(() => fireEvent.click(element(readView, ".thread-view__close")));
    await waitFor(() => expect(readView.container.querySelector(".thread-view")).toBeNull());
    await openThreadsView(readView);
    const threadsInput = element<HTMLTextAreaElement>(readView, ".composer__input");
    expect(threadsInput.disabled).toBe(true);
    expect(element<HTMLButtonElement>(readView, ".composer__attach").disabled).toBe(true);
    expect(readView.baseElement.querySelector(".composer__mention")).toBeNull();
    expect(threadsInput.getAttribute("placeholder")).toBe("Start a new Thread…");

    readView.unmount();
    const writeView = await openGroup([], groupFixture());
    await openThreadsView(writeView);
    expect(element<HTMLTextAreaElement>(writeView, ".composer__input").disabled).toBe(false);
  });

  it("keeps Group and Thread drafts separate and preserves the editor across the panel layout", async () => {
    const root = groupMessage("t1", "Draft Thread", "user", "u1");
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
          participants: [root.author],
          last_activity: root.at,
          last_activity_seq: root.seq,
        },
        status: "idle",
      },
    ];
    const view = await openGroup([root]);
    const groupForm = () => element<HTMLFormElement>(view, ".chat__conversation .composer");
    expect(groupForm().classList.contains("composer--group")).toBe(true);
    expect(groupForm().classList.contains("composer--composed")).toBe(false);
    const groupInput = element<HTMLTextAreaElement>(view, ".chat__conversation .composer__input");
    flush(() => fireEvent.input(groupInput, { target: { value: "Group half" } }));
    expect(groupForm().classList.contains("composer--composed")).toBe(true);
    openThreadFromStream(view);
    await waitFor(() =>
      expect(view.baseElement.querySelector(".thread-view .composer__input")).toBeTruthy(),
    );
    const threadForm = () => element<HTMLFormElement>(view, ".thread-view .composer");
    expect(threadForm().classList.contains("composer--group")).toBe(false);
    expect(threadForm().classList.contains("composer--composed")).toBe(false);
    expect(groupInput.value).toBe("Group half");
    const threadInput = element<HTMLTextAreaElement>(view, ".thread-view .composer__input");
    // Opening a Thread to read does not take the keyboard.
    expect(document.activeElement).not.toBe(threadInput);
    // Exactly one editable composer: the Group's own form is hidden and inert,
    // replaced by the "write a Group message" control beside the Thread.
    const groupComposer = element<HTMLElement>(view, ".chat__group-composer");
    expect(groupComposer.classList.contains("chat__group-composer--hidden")).toBe(true);
    expect(view.baseElement.querySelector("#group-composer-stub")).toBeTruthy();

    flush(() => fireEvent.input(threadInput, { target: { value: "Thread reply" } }));
    expect(threadForm().classList.contains("composer--group")).toBe(false);
    expect(threadForm().classList.contains("composer--composed")).toBe(false);
    const layout = element<HTMLButtonElement>(view, ".thread-view__layout");
    expect(layout.getAttribute("aria-label")).toBe("Expand Thread");
    flush(() => fireEvent.click(layout));
    await waitFor(() =>
      expect(element(view, "section.chat").classList.contains("chat--thread-wide")).toBe(true),
    );
    expect(element(view, ".thread-view__layout").getAttribute("aria-label")).toBe(
      "Show this Thread beside the Group",
    );
    expect(element(view, ".chat__conversation").getAttribute("aria-hidden")).toBe("true");
    // The same editor node moves through the layout change with its draft.
    expect(element(view, ".thread-view .composer__input")).toBe(threadInput);
    expect(threadInput.value).toBe("Thread reply");
    flush(() => fireEvent.click(element(view, ".chat__thread-peek")));
    await waitFor(() =>
      expect(element(view, "section.chat").classList.contains("chat--thread-wide")).toBe(false),
    );

    flush(() => fireEvent.click(element(view, "#group-composer-stub button")));
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeNull());
    expect(element<HTMLTextAreaElement>(view, ".composer__input").value).toBe("Group half");
    expect(groupForm().classList.contains("composer--composed")).toBe(true);

    openThreadFromStream(view);
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, ".thread-view .composer__input").value).toBe(
        "Thread reply",
      ),
    );
  });

  it("keeps a Question draft across closing and reopening its Thread", async () => {
    const root = groupMessage("t1", "Question Thread", "user", "u1");
    const questionMessage: Message = {
      ...groupMessage("r-question", "Pick a time", "bot", "b1"),
      thread_id: "t1",
      card: {
        kind: "question",
        question: "q-draft",
        input: { text: "Pick a time", options: ["Morning", "Evening"] },
      },
    };
    space.questions = [
      {
        question: "q-draft",
        answer: null,
        message: "r-question",
        run: "r-question",
        chat: "g1",
        bot: "b1",
        acting: "u1",
        step: 1,
        index: 0,
        call: "ask-draft",
        input: { text: "Pick a time", options: ["Morning", "Evening"] },
        decision: null,
        expired: false,
        expires_at: null,
        closed: false,
        seq: "2",
      },
    ];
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
          participants: [root.author, questionMessage.author],
          last_activity: questionMessage.at,
          last_activity_seq: questionMessage.seq,
        },
        status: "waiting",
      },
    ];
    const view = await openGroup([root, questionMessage]);
    openThreadFromStream(view);
    await waitFor(() => expect(view.baseElement.querySelector(".question-dock")).toBeTruthy());
    expect(
      element(view, ".thread-view__composer").classList.contains("thread-view__composer--hidden"),
    ).toBe(true);
    const dock = element<HTMLElement>(view, ".question-dock");
    const option = dock.querySelector<HTMLButtonElement>(".question__option");
    if (!option) throw new Error("no Question option");
    flush(() => fireEvent.click(option));
    flush(() =>
      fireEvent.input(element<HTMLTextAreaElement>(view, ".question-dock .question__text"), {
        target: { value: "After lunch" },
      }),
    );
    flush(() => fireEvent.click(element(view, ".thread-view__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeNull());
    openThreadFromStream(view);
    await waitFor(() => expect(view.baseElement.querySelector(".question-dock")).toBeTruthy());
    expect(element<HTMLTextAreaElement>(view, ".question-dock .question__text").value).toBe(
      "After lunch",
    );
    expect(
      view.baseElement
        .querySelector(".question-dock .question__option")
        ?.getAttribute("aria-pressed"),
    ).toBe("true");
  });

  it("reconciles every missing overlay history step when the workspace becomes compact", async () => {
    serveFiles();
    const page = pageOf({ id: "pg-compact", chat: "g1", title: "Compact report" });
    space.pages = [page];
    space.pageContents[page.id] = "<!doctype html><html><body>Report</body></html>";
    const root: Message = {
      ...groupMessage("t1", "Compact Page Thread", "user", "u1"),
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
    type RectObserver = { target?: Element; callback: ResizeObserverCallback };
    const observers: RectObserver[] = [];
    class FakeResizeObserver {
      private readonly entry: RectObserver;
      constructor(callback: ResizeObserverCallback) {
        this.entry = { callback };
        observers.push(this.entry);
      }
      observe(target: Element) {
        this.entry.target = target;
      }
      disconnect() {}
      unobserve() {}
    }
    const resize = (observer: RectObserver, width: number) =>
      observer.callback([{ contentRect: { width } } as ResizeObserverEntry], {} as ResizeObserver);
    vi.stubGlobal("ResizeObserver", FakeResizeObserver);
    try {
      const view = await openGroup([root]);
      const chatObserver = observers.find((observer) =>
        observer.target?.querySelector(".chat__name--group"),
      );
      if (!chatObserver) throw new Error("no Chat resize observer");
      flush(() => resize(chatObserver, 1000));
      mobile();
      openThreadFromStream(view);
      await waitFor(() =>
        expect(view.baseElement.querySelector(".thread-view button.page-card")).toBeTruthy(),
      );
      expect(history.state?.nehaOverlay).toMatchObject({ kind: "thread", thread: "t1" });

      // Widen the workspace, then open a reader over the Thread while the
      // Thread's phone history step already exists. Opening a reader on a
      // wide workspace adds no step of its own.
      desktop();
      flush(() => resize(chatObserver, 1000));
      flush(() => fireEvent.click(element(view, ".thread-view button.page-card")));
      await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeTruthy());
      expect(history.state?.nehaOverlay).toMatchObject({ kind: "thread", thread: "t1" });

      // Narrowing the workspace again gives the reader the missing step.
      flush(() => resize(chatObserver, 500));
      await waitFor(() =>
        expect(history.state?.nehaOverlay).toMatchObject({
          kind: "page",
          page: page.id,
          thread: "t1",
        }),
      );
      history.back();
      await waitFor(() => expect(view.baseElement.querySelector(".page-viewer")).toBeNull());
      expect(view.baseElement.querySelector(".thread-view")).toBeTruthy();
      history.back();
      await waitFor(() => expect(view.baseElement.querySelector(".thread-view")).toBeNull());
      expect(element(view, ".chat__name--group").textContent).toContain("Launch");
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("closes the Group members sheet before the Chat on a phone Back", async () => {
    const view = await openGroup();
    mobile();
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());
    const trigger = element<HTMLButtonElement>(view, ".chat__name--group");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeTruthy());
    expect(history.state?.nehaOverlay).toMatchObject({ kind: "members" });

    history.back();
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeNull());
    expect(element(view, ".chat__name--group").textContent).toContain("Launch");
    expect(history.state?.chat).toBe("g1");
  });

  it("closes the Group members sheet from its own control on a phone", async () => {
    const view = await openGroup();
    mobile();
    await waitFor(() => expect(view.baseElement.querySelector(".app--detail")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".chat__name--group")));
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeTruthy());

    flush(() =>
      fireEvent.click(
        (() => {
          const close = groupSheet().querySelector<HTMLButtonElement>(
            'button[aria-label="Close Group members"]',
          );
          if (!close) throw new Error("no close control");
          return close;
        })(),
      ),
    );
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeNull());
    expect(element(view, ".chat__name--group").textContent).toContain("Launch");
    expect(history.state?.chat).toBe("g1");
  });

  it("opens the viewer's actionable Approval first and keeps spectator cards readable", async () => {
    space.groups = [{ ...groupFixture(), status: "waiting" }];
    space.groupApprovals = [
      {
        approval: "a-1-other",
        conversation: "g1",
        bot: "b1",
        tool: "shell",
        cautions: [],
        waiting_on: "u2",
        decided: null,
        can_answer: false,
      },
      {
        approval: "a-2-mine",
        run: "r1",
        bot: "b2",
        chat: "g1",
        action: "act1",
        step: 1,
        tool: "write_file",
        summary: "write notes",
        reason: "rule",
        rule: null,
        acting: "u1",
      },
    ];
    const view = await openGroup([], { ...groupFixture(), status: "waiting" });
    expect(button(view, "Allow once")).toBeTruthy();
    flush(() => fireEvent.click(button(view, "Previous approval")));
    await waitFor(() => expect(element(view, ".approval--group")).toBeTruthy());
    flush(() => fireEvent.click(button(view, "Next approval")));
    await waitFor(() => expect(button(view, "Allow once")).toBeTruthy());
  });

  it("keeps the Computer panel and an empty Group Subagent panel out of a wide Group", async () => {
    desktop();
    flush(() => setViewWidth(1280));
    const view = await openGroup();
    expect(view.baseElement.querySelector(".computer")).toBeNull();
  });

  it("lists a Group's background Subagents in the wide side panel", async () => {
    desktop();
    flush(() => setViewWidth(1280));
    const view = await openGroup([], {
      ...groupFixture(),
      background: [
        {
          subagent: "s-group",
          title: "Group research",
          status: "running",
          run: "run-group",
        },
      ],
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector(".computer--group")?.textContent).toContain(
        "Group research",
      ),
    );
  });

  it("shows recent Group Subagents and de-duplicates the active row", async () => {
    desktop();
    flush(() => setViewWidth(1280));
    space.subagentRows = [
      { subagent: "s-group", title: "Old title", status: "succeeded", runs: 1 },
      { subagent: "s-old", title: "Recent research", status: "succeeded", runs: 1 },
    ];
    const view = await openGroup([], {
      ...groupFixture(),
      background: [
        {
          subagent: "s-group",
          title: "Group research",
          status: "running",
          run: "run-group",
        },
      ],
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector(".computer--group")?.textContent).toContain(
        "Recent research",
      ),
    );
    expect(view.baseElement.querySelectorAll(".computer--group .chat__agent")).toHaveLength(2);
    expect(view.baseElement.querySelector(".computer--group")?.textContent).toContain(
      "Group research",
    );
    space.subagentRows = [];
  });

  it("shows a spectator a read-only Group Approval with no private action details", async () => {
    space.groups = [{ ...groupFixture(), status: "waiting" }];
    space.groupApprovals = [
      {
        approval: "a1",
        conversation: "g1",
        bot: "b1",
        tool: "shell",
        cautions: ["shares_data"],
        waiting_on: "u2",
        decided: null,
        can_answer: false,
      },
    ];
    const view = await openGroup([], { ...groupFixture(), status: "waiting" });
    const card = element(view, ".approval--group");
    expect(card.textContent).toContain("Scout");
    expect(card.textContent).toContain("Shell command");
    expect(card.textContent).toContain("Waiting for Grace to approve");
    expect(card.textContent).toContain("Sends data externally");
    expect(card.querySelector(".approval__actions")).toBeNull();
    expect(card.textContent).not.toContain("Always allow");
    expect(view.queryByRole("button", { name: "Approval needed" })).toBeNull();
    expect(rowState(view)).toBe("");
  });

  it("keeps a shared Group's answer one-time", async () => {
    space.groups = [{ ...groupFixture(), status: "waiting" }];
    const approval: Approval = {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "g1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf secret",
      reason: "first_use_local",
      rule: null,
      path_style: "posix",
      lasting_scope: { local_computer: { computer: "c1" } },
      acting: "u1",
    };
    space.groupApprovals = [approval];
    const view = await openGroup([], { ...groupFixture(), status: "waiting" });
    expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    expect(rowState(view)).toBe("Approval needed");
    expect(view.baseElement.querySelector(".approval__actions")).toBeTruthy();
    expect(view.baseElement.textContent).not.toContain("Allow all my Bots");
    fireEvent.click(button(view, "Allow once"));
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({ approval: "a1", allow: true, lasting: false });
  });

  it("lets the machine owner allow every Bot from a shared Group", async () => {
    // The default fixture has a second human member, so the Group is shared.
    space.groups = [{ ...groupFixture(), status: "waiting" }];
    const approval: Approval = {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "g1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi > notes.txt",
      reason: "first_use_local",
      rule: null,
      path_style: "posix",
      computer: "p9",
      lasting_scope: { local_computer: { computer: "p9" } },
      acting: "u1",
    };
    space.groupApprovals = [approval];
    const view = await openGroup([], { ...groupFixture(), status: "waiting" });
    fireEvent.click(button(view, "Allow all Bots on Laptop"));
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({ approval: "a1", allow: true, lasting: true });
  });

  it("offers a solo Group the lasting answer and sends it", async () => {
    // Only the owner is human here; Bots do not make a Group shared.
    const solo: Group = {
      ...groupFixture(),
      members: groupFixture().members.filter(
        (entry) => entry.member.kind === "bot" || entry.member.id === "u1",
      ),
      status: "waiting",
    };
    space.groups = [solo];
    space.groupApprovals = [
      {
        approval: "a1",
        run: "r1",
        bot: "b1",
        chat: "g1",
        action: "act1",
        step: 1,
        tool: "shell",
        summary: "printf hi > notes.txt",
        reason: "first_use_local",
        rule: null,
        path_style: "posix",
        lasting_scope: { local_computer: { computer: "c1" } },
        acting: "u1",
      },
    ];
    const view = await openGroup([], solo);
    fireEvent.click(button(view, "Allow all my Bots"));
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({ approval: "a1", allow: true, lasting: true });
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
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    flush(() => rosterRow(view, space.bot.name).focus());
    const preview = await waitFor(() => element(view, ".roster__peek-body"));
    flush(() => fireEvent.click(preview));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    expect(rosterRow(view, space.bot.name).textContent).toContain("Waiting on you");
    flush(() => fireEvent.click(rosterRow(view, space.bot.name)));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch"),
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

  it("shows one activity row per Run in a multi-Bot Group", async () => {
    const view = await openGroup();
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    flush(() => fireEvent.click(button(view, "All Bots")));
    flush(() => fireEvent.input(input, { target: { value: "@all work" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(Object.keys(space.runs)).toHaveLength(2));
    const runs = Object.keys(space.runs);
    space.groups = [
      {
        ...groupFixture(),
        status: "working",
        active_runs: runs.map((run, index) => ({
          run,
          bot: index === 0 ? "b1" : "b2",
          status: "running",
          position: 1,
        })),
      },
    ];
    for (const [index, run] of runs.entries()) {
      record("neha.run.started", { chat: "g1", run, bot: index === 0 ? "b1" : "b2" });
      record("neha.action.started", {
        run,
        step: 1,
        action: `act-${index}`,
        tool: index === 0 ? "shell" : "write_file",
      });
    }
    await waitFor(() => {
      const live = element(view, ".chat__view .chat__live");
      expect([...live.querySelectorAll(".activity__bot")].map((node) => node.textContent)).toEqual([
        "Scout",
        "Quill",
      ]);
    });
    const firstRun = runs[0];
    if (!firstRun) throw new Error("no first Run");
    space.runTraces[firstRun] = runTraceResult(
      runListItem({ run: firstRun, bot: "b1", message: "gm1" }),
      {
        steps: [
          {
            step: 1,
            omitted_actions: 0,
            actions: [
              {
                action: "act-0",
                tool: "shell",
                status: "succeeded",
                summary: "printf approved",
                arguments: { text: "{}", inlined: true, bytes: 2 },
                output: { text: "", inlined: true, bytes: 0 },
                truncated: false,
                omitted_bytes: 0,
              },
            ],
          },
        ],
      },
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-message="gm1"]')).toBeTruthy(),
    );
    const scout = view.getByRole("button", { name: /Scout.*Shell command/ });
    flush(() => fireEvent.click(scout));
    // One Group panel opens at a time: choosing Quill folds Scout's list.
    expect(element(view, '[data-run="r1"] .activity__head').getAttribute("aria-expanded")).toBe(
      "true",
    );
    const quill = view.getByRole("button", { name: /Quill.*Write file/ });
    flush(() => fireEvent.click(quill));
    expect(element(view, '[data-run="r1"] .activity__head').getAttribute("aria-expanded")).toBe(
      "false",
    );
    expect(element(view, '[data-run="r1-2"] .activity__head').getAttribute("aria-expanded")).toBe(
      "true",
    );
    flush(() => fireEvent.click(scout));
    // L1 opens in place; the action row opens the one Run's reader.
    expect(screen.queryByRole("dialog", { name: "Run details" })).toBeNull();
    const scoutRow = element<HTMLButtonElement>(view, '.chat__live [data-action="act-0"]');
    flush(() => fireEvent.click(scoutRow));
    const page = await waitFor(() => screen.getByRole("dialog", { name: "Run details" }));
    expect(page.getAttribute("data-run-details")).toBe(runs[0]);
    expect(page.textContent).not.toContain("Write file");
    const back = page.querySelector<HTMLButtonElement>(".run-details__close");
    if (!back) throw new Error("no reader Close");
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(view.baseElement.querySelector(".run-details")).toBeNull());
    record("neha.action.finished", {
      run: runs[0],
      step: 1,
      action: "act-0",
      status: "succeeded",
    });
    await waitFor(() =>
      expect(
        element(view, '.chat__live [data-action="act-0"] .activity__mark').getAttribute(
          "aria-label",
        ),
      ).toBe("Succeeded"),
    );
    record("neha.approval.requested", {
      approval: "a-scout",
      chat: "g1",
      run: runs[0],
      bot: "b1",
      action: "act-next",
      step: 2,
      tool: "shell",
      summary: "printf approved",
      reason: "rule",
    });
    await waitFor(() => expect(element(view, ".chat__live").textContent).toContain("Quill"));
    expect(element(view, ".chat__live").textContent).not.toContain("Scout");
    expect(element(view, ".chat__stream").closest("[inert]")).toBeNull();
  });

  it("keeps another member's Group Run at coarse state for an observer", async () => {
    const started = groupMessage("gm1", "@Scout check logs", "user", "u3");
    started.runs = ["r8"];
    const view = await openGroup([started], {
      ...groupFixture(),
      status: "working",
      active_runs: [{ run: "r8", bot: "b1", status: "running" }],
    });
    space.runs.r8 = { status: "running" };
    space.statuses.g1 = "working";
    space.activeRuns.g1 = "r8";
    record("neha.run.started", { chat: "g1", run: "r8", bot: "b1" });
    record("neha.action.started", {
      run: "r8",
      step: 1,
      action: "a1",
      tool: "shell",
      arguments: { command: "cat secret.txt" },
    });
    await waitFor(() => expect(view.container.querySelector(".chat__live .activity")).toBeTruthy());
    const live = element(view, ".chat__live");
    expect(live.textContent).toContain("Scout");
    expect(live.querySelector("button.activity__head")).toBeNull();
    expect(live.querySelector(".activity__head")?.tagName).toBe("DIV");
    expect(live.querySelector(".activity__panel")).toBeNull();
    expect(live.querySelector(".activity__view-full")).toBeNull();
    expect(live.querySelector(".activity__flow")).toBeNull();
    expect(live.textContent).not.toContain("secret.txt");
    expect(live.querySelector(".activity__title")?.textContent).toBe("Thinking…");
  });

  it("keeps the viewer's opened Group activity across another member's new Message", async () => {
    const request = groupMessage("gm-own-keep", "please work", "user", "u1");
    request.run = "r1";
    request.runs = ["r1"];
    space.runs.r1 = { status: "running" };
    const view = await openGroup([request], {
      ...groupFixture(),
      status: "working",
      active_runs: [{ run: "r1", bot: "b1", status: "running" }],
    });
    space.statuses.g1 = "working";
    space.activeRuns.g1 = "r1";
    record("neha.run.started", { chat: "g1", run: "r1", bot: "b1" });
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "a1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector(".chat__live .activity")).toBeTruthy(),
    );
    const head = () => element<HTMLButtonElement>(view, ".chat__live .activity__head");
    flush(() => fireEvent.click(head()));
    expect(head().getAttribute("aria-expanded")).toBe("true");
    expect(view.baseElement.querySelector(".chat__live .activity__panel")).toBeTruthy();

    // Another member's Group Message is not the viewer's next send: the opened
    // list and its Run stay where the viewer left them.
    record(
      "neha.message.added",
      {
        chat: "g1",
        message: "gm-other-keep",
        text: "Another member wrote this.",
        file: null,
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
        reply_to: null,
      },
      { kind: "user", id: "u3" },
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-message="gm-other-keep"]')).toBeTruthy(),
    );
    expect(head().getAttribute("aria-expanded")).toBe("true");
    expect(view.baseElement.querySelector(".chat__live .activity__panel")).toBeTruthy();

    // Completing freezes the opened list; another member's later Message still
    // leaves the completed row in place.
    space.runs.r1 = { status: "succeeded" };
    space.activeRuns.g1 = null;
    space.statuses.g1 = "idle";
    space.groups = space.groups.map((known) =>
      known.id === "g1" ? { ...known, status: "idle", active_runs: [] } : known,
    );
    record("neha.run.finished", { run: "r1", status: "succeeded", reply: null, usage: null });
    await waitFor(() =>
      expect(view.baseElement.querySelector(".chat__live .activity--completed")).toBeTruthy(),
    );
    record(
      "neha.message.added",
      {
        chat: "g1",
        message: "gm-other-keep-2",
        text: "One more from another member.",
        file: null,
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
        reply_to: null,
      },
      { kind: "user", id: "u3" },
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-message="gm-other-keep-2"]')).toBeTruthy(),
    );
    expect(view.baseElement.querySelector(".chat__live .activity--completed")).toBeTruthy();
    expect(view.baseElement.querySelector(".chat__live .activity__panel")).toBeTruthy();
    expect(head().getAttribute("aria-expanded")).toBe("true");
  });

  it("clears the viewer's opened Group activity when the viewer sends the next Message", async () => {
    const request = groupMessage("gm-own-clear", "please work", "user", "u1");
    request.run = "r1";
    request.runs = ["r1"];
    space.runs.r1 = { status: "running" };
    const view = await openGroup([request], {
      ...groupFixture(),
      status: "working",
      active_runs: [{ run: "r1", bot: "b1", status: "running" }],
    });
    space.statuses.g1 = "working";
    space.activeRuns.g1 = "r1";
    record("neha.run.started", { chat: "g1", run: "r1", bot: "b1" });
    record("neha.action.started", {
      run: "r1",
      step: 1,
      action: "a1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector(".chat__live .activity")).toBeTruthy(),
    );
    const head = () => element<HTMLButtonElement>(view, ".chat__live .activity__head");
    flush(() => fireEvent.click(head()));
    expect(head().getAttribute("aria-expanded")).toBe("true");

    space.runs.r1 = { status: "succeeded" };
    space.activeRuns.g1 = null;
    space.statuses.g1 = "idle";
    space.groups = space.groups.map((known) =>
      known.id === "g1" ? { ...known, status: "idle", active_runs: [] } : known,
    );
    record("neha.run.finished", { run: "r1", status: "succeeded", reply: null, usage: null });
    await waitFor(() =>
      expect(view.baseElement.querySelector(".chat__live .activity--completed")).toBeTruthy(),
    );

    record(
      "neha.message.added",
      {
        chat: "g1",
        message: "gm-mine-clear",
        text: "My next question.",
        file: null,
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
        reply_to: null,
      },
      { kind: "user", id: "u1" },
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-message="gm-mine-clear"]')).toBeTruthy(),
    );
    await waitFor(() => expect(view.baseElement.querySelector(".chat__live")).toBeNull());
    expect(view.baseElement.querySelector(".activity--completed")).toBeNull();
  });

  it("moves a Group's background Subagent to Waiting while it asks", async () => {
    const group: Group = {
      ...groupFixture(),
      background: [{ subagent: "s1", title: "Research", status: "running", run: "sub1" }],
    };
    const view = await openGroup([], group);
    await waitFor(() => expect(view.baseElement.textContent).toContain("Research · Working"));

    record("neha.approval.requested", {
      approval: "a1",
      run: "sub1",
      bot: "b1",
      chat: "g1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "shell: printf hi",
      reason: "rule",
    });
    await waitFor(() => expect(view.baseElement.textContent).toContain("Research · Waiting"));

    record("neha.approval.decided", { approval: "a1", run: "sub1", decided: true, allow: true });
    await waitFor(() => expect(view.baseElement.textContent).toContain("Research · Working"));
  });

  it("keeps a Group Chat's Files as the original cards without single-Chat groups", async () => {
    space.files.push(
      fileOf({ id: "gf1", chat: "g1", name: "一.pdf", media_type: "application/pdf", size: 2048 }),
      fileOf({ id: "gf2", chat: "g1", name: "二.pdf", media_type: "application/pdf", size: 2048 }),
      fileOf({ id: "gf3", chat: "g1", name: "三.pdf", media_type: "application/pdf", size: 2048 }),
      fileOf({ id: "gf4", chat: "g1", name: "四.pdf", media_type: "application/pdf", size: 2048 }),
    );
    const base = groupMessage("gm-files", "", "bot", "b1");
    const message: Message = {
      ...base,
      files: ["gf1", "gf2", "gf3", "gf4"],
      file: "gf1",
    };
    const view = await openGroup([message]);
    await waitFor(() => expect(view.baseElement.querySelectorAll(".file-card")).toHaveLength(4));
    expect(view.baseElement.querySelector(".message-docs")).toBeNull();
    expect(view.baseElement.querySelector(".message-docs__head")).toBeNull();
    expect(view.baseElement.querySelector(".message-docs__row")).toBeNull();
    for (const file of view.baseElement.querySelectorAll<HTMLElement>(".file-card__download")) {
      expect(file.getAttribute("href")).toMatch(/^\/api\/files\/gf[1-4]$/);
    }
  });

  it("names the sole subscribed Bot in the Group composer placeholder", async () => {
    const soloSubscribedGroup: Group = {
      ...groupFixture(),
      members: [
        { member: { kind: "user", id: "u1" }, added_by: "u1", role: "manage" },
        {
          member: { kind: "bot", id: "b1" },
          added_by: "u1",
          role: "post",
          subscription: "new_threads",
        },
      ],
    };
    await openGroup([], soloSubscribedGroup);
    const input = await waitFor(() => screen.getByRole("combobox", { name: "Message Scout…" }));
    expect(input.getAttribute("placeholder")).toBe("Message Scout…");
  });

  it("keeps the generic Group composer placeholder when not a sole subscribed Bot", async () => {
    const mentionsOnlyGroup: Group = {
      ...groupFixture(),
      members: [
        { member: { kind: "user", id: "u1" }, added_by: "u1", role: "manage" },
        {
          member: { kind: "bot", id: "b1" },
          added_by: "u1",
          role: "post",
          subscription: "mentions",
        },
      ],
    };
    await openGroup([], mentionsOnlyGroup);
    const input = await waitFor(() => screen.getByRole("combobox", { name: "Message…" }));
    expect(input.getAttribute("placeholder")).toBe("Message…");
  });

  it("keeps an in-flight Thread upload alive across Thread close/reopen but aborts it when leaving the Group", async () => {
    let capturedSignal: AbortSignal | undefined;
    let rejectUpload: ((reason?: unknown) => void) | undefined;
    vi.spyOn(api, "uploadFile").mockImplementation(
      (_chat, _file, _name, _type, options) =>
        new Promise<FileSummary>((_resolve, reject) => {
          capturedSignal = options?.signal;
          rejectUpload = reject;
          options?.signal?.addEventListener("abort", () => {
            reject(new DOMException("Aborted", "AbortError"));
          });
        }),
    );

    const view = await openGroup([groupMessage("gm-root", "Start thread", "user", "u3")]);
    openThreadFromStream(view, "gm-root");
    const threadPane = await waitFor(() => screen.getByRole("region", { name: "Start thread" }));

    const picked = new File(["thread-payload"], "clip.txt", { type: "text/plain" });
    const fileInput = threadPane.querySelector<HTMLInputElement>('input[type="file"]');
    if (!fileInput) throw new Error("no Thread file input");
    flush(() =>
      fireEvent.change(fileInput, {
        target: { files: [picked] },
      }),
    );
    await waitFor(() => expect(within(threadPane).getByText("clip.txt")).toBeTruthy());
    const form = threadPane.querySelector<HTMLFormElement>("form");
    if (!form) throw new Error("no Thread composer form");
    fireEvent.submit(form);
    await waitFor(() => expect(capturedSignal).toBeDefined());
    expect(capturedSignal?.aborted).toBe(false);

    // Closing and reopening the Thread inside the same Group keeps the upload alive.
    flush(() => fireEvent.click(within(threadPane).getByRole("button", { name: "Close Thread" })));
    await waitFor(() => expect(screen.queryByRole("region", { name: "Start thread" })).toBeNull());
    expect(capturedSignal?.aborted).toBe(false);

    openThreadFromStream(view, "gm-root");
    await waitFor(() => expect(screen.getByRole("region", { name: "Start thread" })).toBeTruthy());
    expect(capturedSignal?.aborted).toBe(false);

    // Switching away from the Group aborts the in-flight Thread upload.
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(capturedSignal?.aborted).toBe(true));
    rejectUpload?.();
  });
});
