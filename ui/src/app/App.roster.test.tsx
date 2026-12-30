// What the roster lists and what each row says: every Bot the User owns, in
// record order, with the state its Chat is in. The roster is the shell's only
// navigation, so this is also where the Bot page, the Plugins row and the
// account menu are reached from.
import { fireEvent, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { PANE_WIDTH_STORAGE_KEY } from "@/app/shell/paneWidths";
import type { Group } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { timeOfDay } from "@/shared/lib/format";
import { serveFiles, space } from "@/test/fakeSpace";
import {
  button,
  drain,
  element,
  maybeButton,
  mobile,
  openChat,
  openSettingsSurface,
  record,
  renderApp,
  rosterRow,
  rosterRows,
  useView,
  type View,
} from "@/test/view";
import { chooseWorkspace, openWorkspace, workspaceItem, workspaceTrigger } from "@/test/workspace";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

// The Bot that owns a Chat.
function botOf(chatId: string) {
  return chatId === "h1" ? "b1" : chatId === "h2" ? "b2" : "b3";
}

// An approval the Space holds for a Chat, which it answers when asked.
function waitingIn(
  chatId: string,
  run: string,
  tool: string,
  summary: string,
  approval = `a-${run}`,
) {
  space.statuses[chatId] = "waiting";
  space.activeRuns[chatId] = run;
  space.runs[run] = { status: "waiting", approval };
  space.approvals.push({
    approval,
    run,
    bot: botOf(chatId),
    chat: chatId,
    action: `act-${run}`,
    step: 1,
    tool,
    summary,
    reason: "first_use_local",
  });
}

// An approval the record asks for, in any Chat.
function asksApproval(chatId: string, run: string, tool: string, summary: string) {
  record("neha.approval.requested", {
    approval: `a-${run}`,
    run,
    bot: botOf(chatId),
    chat: chatId,
    acting: "u1",
    action: `act-${run}`,
    step: 1,
    call: "c1",
    tool,
    arguments: { command: "printf hi > a.txt" },
    summary,
    reason: "first_use_local",
    rule: null,
  });
}

// A credential request the Space holds for a Chat.
function waitingCredentialIn(chatId: string, run: string, label = "Site API key") {
  space.statuses[chatId] = "waiting";
  space.activeRuns[chatId] = run;
  space.runs[run] = { status: "waiting" };
  space.vaultRequests.push({
    request: `v-${run}`,
    run,
    chat: chatId,
    bot: botOf(chatId),
    kind: "secret",
    name: "site-api-key",
    label,
    purpose: "Sign in to the site.",
    replace: null,
    saved: false,
    declined: false,
  });
}

// The state one roster row says, or an empty string when it names none.
function rowState(view: View, name: string): string {
  return rosterRow(view, name).querySelector(".roster__state")?.textContent ?? "";
}

// What one roster row says for its latest Message.
function rowPreview(view: View, name: string): string {
  return rosterRow(view, name).querySelector(".roster__preview")?.textContent ?? "";
}

// The names the roster lists, in order.
function rowNames(view: View): (string | undefined)[] {
  return rosterRows(view).map((row) => row.querySelector(".roster__name")?.textContent);
}

function groupFixture(): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }],
    status: "idle",
    active_runs: [],
  };
}

describe("App roster", () => {
  it("names the avatar and opens the New menu from the plus", async () => {
    const view = await openChat();
    expect(element(view, ".roster__account").getAttribute("aria-label")).toBe(
      "Account menu for Ada",
    );
    const plus = element<HTMLButtonElement>(view, ".roster__head .roster__new");
    expect(plus.getAttribute("aria-label")).toBe("New");
    expect(plus.getAttribute("aria-haspopup")).toBe("menu");
    flush(() => fireEvent.click(plus));
    const items = [...view.baseElement.querySelectorAll('[role="menuitem"]')].map((item) =>
      item.textContent?.trim(),
    );
    expect(items[0]).toBe("New Bot");
    expect(items[1]).toContain("New Group");
    expect(items[1]).toContain("Discussion, Handoffs, and shared Canvas");
    expect(items[2]).toContain("New Board");
    expect(items[2]).toContain("Parallel Tasks, Canvas, and Library");
    const newBot = element<HTMLButtonElement>(view, '[role="menuitem"]');
    expect(newBot.getAttribute("aria-keyshortcuts")).toBe("Meta+Alt+N Control+Alt+N");
    // Escape closes the menu and gives the focus back to the plus.
    flush(() => fireEvent.keyDown(newBot, { key: "Escape" }));
    await waitFor(() => expect(plus.getAttribute("aria-expanded")).toBe("false"));
    await waitFor(() => expect(document.activeElement).toBe(plus));
  });

  it("keeps language and device push controls out of the roster", async () => {
    const view = await openChat();
    const foot = element(view, ".roster__foot");
    expect(view.baseElement.querySelector(".roster .locale-switch")).toBeNull();
    expect(view.baseElement.querySelector(".roster .notify")).toBeNull();
    expect(foot.querySelector('button[aria-label="Notifications"]')).toBeNull();
    // The desktop browser footer holds account, the ambient Get the app icon,
    // and one Workspace entry, not a row of views.
    expect(foot.querySelector(".roster__account")).toBeTruthy();
    expect(foot.querySelectorAll("button").length).toBe(3);
    expect(foot.querySelector('button[aria-label="Get the app"]')).toBeTruthy();
    expect(workspaceTrigger(view).getAttribute("aria-label")).toBe("Workspace navigation");
    expect(workspaceTrigger(view).querySelector(".badge")).toBeNull();

    await openWorkspace(view);
    expect(
      [...element(view, ".roster__launcher").querySelectorAll("[role='menuitem']")].map((item) =>
        item.textContent?.trim(),
      ),
    ).toEqual(["Boards", "All Tasks", "Automations", "Plugins"]);
  });

  // The icon one element draws, as the sprite symbol it names.
  function glyphOf(root: Element, selector: string): string | null | undefined {
    return root.querySelector(`${selector} use`)?.getAttribute("href");
  }

  // The Escape the open surface reads, sent from wherever the keyboard is.
  function pressEscape(): void {
    flush(() => fireEvent.keyDown(document.activeElement ?? document, { key: "Escape" }));
  }

  it("names the Workspace entry and lists its destinations in one column", async () => {
    const view = await openChat();
    const trigger = workspaceTrigger(view);
    // The entry keeps only the stacked-layers mark visible on desktop, carries
    // a compact label for touch viewports, and names itself through its
    // accessible label and custom tooltip.
    expect(trigger.querySelector(".roster__apps-label")?.textContent).toBe("Workspace");
    expect(trigger.querySelector(".roster__apps-label")?.getAttribute("aria-hidden")).toBe("true");
    expect(trigger.getAttribute("aria-label")).toBe("Workspace navigation");
    expect(trigger.getAttribute("title")).toBeNull();
    expect(glyphOf(trigger, ".roster__apps-mark")).toBe("/sprite.svg#i-layers");

    const panel = await openWorkspace(view);
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    // One column of shared menu rows, read top to bottom, each with its own
    // icon: no destination shares the entry's mark or another row's.
    const rows = [...panel.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
    expect(rows.map((row) => row.textContent?.trim())).toEqual([
      "Boards",
      "All Tasks",
      "Automations",
      "Plugins",
    ]);
    const glyphs = rows.map((row) => glyphOf(row, ".icon"));
    expect(glyphs).toEqual([
      "/sprite.svg#i-kanban",
      "/sprite.svg#i-tasks",
      "/sprite.svg#i-routine",
      "/sprite.svg#i-extension",
    ]);
    expect(new Set(["/sprite.svg#i-layers", ...glyphs]).size).toBe(5);
    // Each destination is a direct row of the panel in the shared menu
    // grammar; the 2×2 launcher's tiles are gone.
    expect(
      rows.every(
        (row) => row.parentElement === panel && row.classList.contains("action-menu__item"),
      ),
    ).toBe(true);
    expect(view.baseElement.querySelector(".roster__work, .roster__plugins")).toBeNull();
    expect(panel.getAttribute("role")).toBe("menu");
    expect(panel.getAttribute("aria-label")).toBe("Workspace navigation");
    await drain();
  });

  it("names the Workspace entry in the reader's language", async () => {
    const view = await openChat();
    flush(() => setLocale("zh-CN"));
    const trigger = workspaceTrigger(view);
    expect(trigger.querySelector(".roster__apps-label")?.textContent).toBe("工作区");
    expect(trigger.getAttribute("aria-label")).toBe("工作区导航");
    const panel = await openWorkspace(view);
    expect(panel.getAttribute("aria-label")).toBe("工作区导航");
    expect(
      [...panel.querySelectorAll("[role='menuitem']")].map((item) => item.textContent?.trim()),
    ).toEqual(["看板", "全部任务", "自动化", "插件"]);
    flush(() => setLocale("en-US"));
    await drain();
  });

  it("lists every Bot in record order, with its picture and its latest Message", async () => {
    space.chats = [space.chat, space.otherChat];
    space.otherMessages.push({
      id: "m2",
      chat: "h2",
      author: { kind: "bot", id: "b2" },
      acting: "u1",
      text: "The report is ready.",
      at: "2026-01-01T09:30:00.000Z",
      seq: "2",
      run: null,
      file: null,
    });
    const view = await openChat();

    // The roster is the client's primary navigation landmark.
    expect(view.baseElement.querySelector('nav[aria-label="Primary navigation"]')).toBeTruthy();
    // Every Bot the Space lists has a row, in the order the record keeps them.
    expect(rowNames(view)).toEqual(["Scout", "Quill"]);
    // Each row carries the Bot's own picture.
    expect(rosterRows(view).every((row) => row.querySelector(".bav") !== null)).toBe(true);
    // One row says the latest Message and the time it landed; the other has no
    // Message yet and offers to start the Chat.
    await waitFor(() => expect(rowPreview(view, "Quill")).toBe("The report is ready."));
    await waitFor(() =>
      expect(rosterRow(view, "Quill").querySelector(".roster__time")?.textContent).toBe(
        timeOfDay("2026-01-01T09:30:00.000Z"),
      ),
    );
    expect(rowPreview(view, "Scout")).toBe("Start a Chat with Scout");
    // The row of the Chat on screen reads as the current one.
    expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBe("page");
    expect(rosterRow(view, "Quill").getAttribute("aria-current")).toBeNull();

    // A row opens the Chat its Bot names.
    flush(() => fireEvent.click(rosterRow(view, "Quill")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    await waitFor(() => expect(rosterRow(view, "Quill").getAttribute("aria-current")).toBe("page"));
    await drain();
  });

  it("pins and marks the Primary Bot, opens it first, and uses that order for shortcuts", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.otherBot.id;
    const view = renderApp();

    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    expect(rowNames(view)).toEqual(["Quill", "Scout"]);
    expect(rosterRow(view, "Quill").querySelector("[data-primary-bot]")?.textContent).toBe(
      "Primary",
    );
    expect(rosterRow(view, "Scout").querySelector("[data-primary-bot]")).toBeNull();

    // The numbered shortcut reads the same order as the roster.
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    flush(() => fireEvent.keyDown(document, { key: "1", metaKey: true }));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    await drain();
  });

  it("protects the Primary Bot in its row menu and offers no Primary switch", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.bot.id;
    const view = await openChat();
    const labels = () =>
      Array.from(view.baseElement.querySelectorAll('[role="menuitem"]')).map(
        (item) => item.textContent?.trim() ?? "",
      );

    // The Primary Bot has no Delete action and no Bot switches the Primary seat.
    flush(() => fireEvent.contextMenu(rosterRow(view, "Scout"), { button: 2 }));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeTruthy(),
    );
    expect(labels()).toContain("Bot settings");
    expect(labels()).not.toContain("Set as Primary Bot");
    expect(labels().some((label) => label.startsWith("Delete"))).toBe(false);
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeNull());

    // An ordinary Bot keeps its Delete action and offers no Primary switch.
    flush(() => fireEvent.contextMenu(rosterRow(view, "Quill"), { button: 2 }));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeTruthy(),
    );
    expect(labels()).toContain("Delete Quill");
    expect(labels()).not.toContain("Set as Primary Bot");
    await waitFor(() =>
      expect(rosterRow(view, "Scout").querySelector("[data-primary-bot]")).toBeTruthy(),
    );
    expect(space.frames.filter((frame) => frame.name === "user_primary_bot_set")).toHaveLength(0);
    await drain();
  });

  it("opens a linked Chat before the Primary Bot default", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.otherBot.id;
    history.replaceState({}, "", "/?chat=h1");
    const view = renderApp();

    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    expect(rowNames(view)).toEqual(["Quill", "Scout"]);
    await drain();
  });

  it("keeps the … row action focus-reachable on a phone and opens the bottom sheet on a long press", async () => {
    mobile();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());

    const row = rosterRow(view, "Scout");
    expect(row.parentElement?.querySelector("button[data-bot-menu]")).toBeTruthy();

    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      const press = new MouseEvent("pointerdown", { bubbles: true, clientX: 20, clientY: 20 });
      Object.defineProperties(press, {
        pointerId: { value: 1 },
        pointerType: { value: "touch" },
        isPrimary: { value: true },
      });
      fireEvent(row, press);
      vi.advanceTimersByTime(499);
      await drain();
      expect(view.baseElement.querySelector("[data-bot-menu-panel]")).toBeNull();

      vi.advanceTimersByTime(1);
      await drain();
      const sheet = element<HTMLElement>(view, "[data-bot-menu-panel]");
      expect(sheet.classList.contains("roster-sheet")).toBe(true);
      expect(sheet.classList.contains("popover--sheet")).toBe(true);
      expect(sheet.previousElementSibling?.classList.contains("popover-scrim")).toBe(true);
      expect(sheet.dataset.botMenuPanel).toBe(space.bot.id);
      expect(sheet.querySelector('[role="presentation"]')?.textContent).toContain("Scout");
      expect(
        [...sheet.querySelectorAll<HTMLElement>('[role="menuitem"]')].map((item) =>
          item.textContent?.trim(),
        ),
      ).toContain("Bot settings");
    } finally {
      vi.useRealTimers();
    }
    await drain();
  });

  it("shows a phone Chat's draft in its roster row", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [space.chat, space.otherChat];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());

    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    const field = () => view.container.querySelector<HTMLTextAreaElement>("form textarea");
    await waitFor(() => expect(field()).toBeTruthy());
    await waitFor(() => expect(field()?.disabled).toBe(false));
    flush(() =>
      fireEvent.input(field()!, {
        target: { value: "**Finish** the note\nnext" },
      }),
    );
    flush(() => fireEvent.click(button(view, "Back to Chats")));

    const row = rosterRow(view, "Scout");
    await waitFor(() =>
      expect(row.querySelector("[data-roster-draft]")?.textContent).toBe("Draft: "),
    );
    expect(row.textContent).toContain("Draft: Finish the note next");
    await drain();
  });

  it("lists Groups below Chats in one scrolling list without tab semantics", async () => {
    space.groups = [groupFixture()];
    const view = await openChat();

    expect(rowNames(view)).toEqual(["Scout", "Launch"]);
    expect(view.baseElement.querySelector("[role='tablist']")).toBeNull();
    expect(view.baseElement.querySelector("[role='tab']")).toBeNull();
    // New Group is an item of the plus's New menu, not a row of its own.
    expect(view.baseElement.querySelector(".roster__new-group")).toBeNull();
    flush(() => fireEvent.click(element(view, ".roster__new")));
    const items = [...view.baseElement.querySelectorAll('[role="menuitem"]')].map((item) =>
      item.textContent?.trim(),
    );
    expect(items[0]).toBe("New Bot");
    expect(items[1]).toContain("New Group");
    expect(items[2]).toContain("New Board");
  });

  it("scrolls the active Group row into view when a deep link opens it", async () => {
    space.groups = [groupFixture()];
    const scrolled: Element[] = [];
    const hadScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView() {
      scrolled.push(this);
    };
    history.replaceState({}, "", "/?chat=g1");
    try {
      const view = renderApp();
      await waitFor(() =>
        expect(element(view, ".chat__name--group").textContent).toContain("Launch"),
      );
      await waitFor(() => expect(scrolled).toContain(rosterRow(view, "Launch")));
      expect(rosterRow(view, "Launch").getAttribute("aria-current")).toBe("page");
      expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBeNull();
    } finally {
      Element.prototype.scrollIntoView = hadScroll;
      history.replaceState({}, "", "/");
    }
  });

  it("draws a Group's members as one fixed composite on the Bot picture's axis", async () => {
    space.chats = [space.chat, space.otherChat];
    const group = groupFixture();
    group.members = [
      { member: { kind: "user", id: "u1" } },
      { member: { kind: "user", id: "u2" } },
      { member: { kind: "bot", id: space.bot.id } },
      { member: { kind: "bot", id: space.otherBot.id } },
    ];
    space.groups = [group];
    const view = await openChat();

    // Four members fill the 2x2 mosaic: the Users by one initial each, so no
    // two initials collide, and the Bots by their own d20 pictures.
    const pictures = element(view, ".roster__row--group .member-pictures");
    expect(pictures.classList.contains("member-pictures--tiles")).toBe(true);
    expect(
      [...pictures.querySelectorAll(":scope > .avatar")].map((tile) => tile.textContent),
    ).toEqual(["A", "G"]);
    expect(pictures.querySelectorAll(":scope > .bav")).toHaveLength(2);
    // The Group's name keeps the row's room beside the bounded composite.
    expect(rosterRow(view, "Launch").querySelector(".roster__name")?.textContent).toBe("Launch");

    // The Chat header shows the same composite at the header picture's size.
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch"),
    );
    const header = element(view, ".chat__name--group .member-pictures");
    expect(header.classList.contains("member-pictures--sm")).toBe(true);
    expect(header.classList.contains("member-pictures--tiles")).toBe(true);
    await drain();
  });

  it("separates a two-member Group pair with the 2px cutout", async () => {
    const pair = groupFixture();
    pair.members = [{ member: { kind: "user", id: "u1" } }, { member: { kind: "user", id: "u2" } }];
    space.groups = [pair];
    const view = await openChat();

    const pairPictures = element(view, ".roster__row--group .member-pictures");
    expect(pairPictures.classList.contains("member-pictures--pair")).toBe(true);
    expect(pairPictures.querySelectorAll(":scope > .avatar")).toHaveLength(2);
    expect(
      [...pairPictures.querySelectorAll(":scope > .avatar")].map((tile) => tile.textContent),
    ).toEqual(["A", "G"]);
    await drain();
  });

  it("keeps one line under the name: a state replaces the preview", async () => {
    // The row keeps its two-line anatomy: the line under the name is the
    // Chat's one state when it has one, and the latest Message otherwise. A
    // row that stacked both would grow past the reference's height.
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();
    record("neha.run.started", { chat: "h2", run: "r2", bot: "b2", command: "c2", message: "m2" });

    await waitFor(() =>
      expect(rosterRow(view, "Quill").querySelector(".roster__state")).toBeTruthy(),
    );
    const working = rosterRow(view, "Quill");
    expect(working.querySelector(".roster__preview")).toBeNull();

    // The idle row beside it carries the preview, not a state.
    const idle = rosterRow(view, "Scout");
    expect(idle.querySelector(".roster__preview")).toBeTruthy();
    expect(idle.querySelector(".roster__state")).toBeNull();

    // The Run ends, so the state line goes and the preview line returns.
    record("neha.run.finished", { run: "r2", status: "succeeded", reply: null, usage: null });
    await waitFor(() =>
      expect(rosterRow(view, "Quill").querySelector(".roster__state")).toBeNull(),
    );
    expect(rosterRow(view, "Quill").querySelector(".roster__preview")).toBeTruthy();
    await drain();
  });

  it("opens the Chat a Bot names when this page has not read it yet", async () => {
    // The roster lists a Bot whose Chat this page does not carry: the Space
    // still names the Chat, so the row offers to start it and the read opens it.
    space.extraBots = [space.thirdBot];
    const view = await openChat();
    expect(rowNames(view)).toEqual(["Scout", "Sage"]);
    expect(rowPreview(view, "Sage")).toBe("Start a Chat");

    flush(() => fireEvent.click(rosterRow(view, "Sage")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Sage"));
    expect(space.asked).toContain("chat_read");
    // The read named the Chat, so the row now opens it as any other.
    await waitFor(() => expect(rowPreview(view, "Sage")).toBe("Start a Chat with Sage"));
    await drain();
  });

  it("keeps a started Chat in the page's list so its row stops offering to start it", async () => {
    space.extraBots = [space.thirdBot];
    const view = await openChat();
    expect(rowPreview(view, "Sage")).toBe("Start a Chat");

    // Starting the Chat the Bot names opens it.
    flush(() => fireEvent.click(rosterRow(view, "Sage")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Sage"));

    // Another Chat takes the screen. The started one is in the roster's list now,
    // so its row offers to open it, not to start it again.
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    await waitFor(() => expect(rowPreview(view, "Sage")).toBe("Start a Chat with Sage"));
  });

  it("shows Waiting over Working over Unread, and the reason the row waits", async () => {
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();

    // The other Bot starts a Run, and its row says so; the row's picture takes
    // the component's medium default, the roster size.
    record("neha.run.started", { chat: "h2", run: "r2", bot: "b2", command: "c2", message: "m2" });
    await waitFor(() => expect(rowState(view, "Quill")).toBe("Working"));
    expect(rosterRow(view, "Quill").querySelector(".bav")?.className).toContain("bav--working");
    expect(rosterRow(view, "Quill").querySelector(".bav")?.className).toContain("bav--md");

    // A Bot Message lands there while the reader is in another Chat: the
    // activity is unread *and* the Run still works. Working keeps its status
    // line while the avatar carries the unread dot.
    record("neha.message.added", {
      chat: "h2",
      message: "m9",
      text: "an answer",
      file: null,
      run: null,
    });
    await waitFor(() =>
      expect(rosterRow(view, "Quill").querySelector(".roster__time")?.textContent).toBeTruthy(),
    );
    expect(rowState(view, "Quill")).toBe("Working");
    expect(rosterRow(view, "Quill").querySelector(".bav")?.className).toContain("bav--unread");

    // The record then asks for an approval there: Waiting outranks both, and
    // the row names what waits.
    asksApproval("h2", "r2", "shell", "printf hi > a.txt");
    await waitFor(() =>
      expect(rowState(view, "Quill")).toBe("Waiting on you: Shell command · printf hi > a.txt"),
    );
    expect(rosterRow(view, "Quill").querySelector(".bav")?.className).toContain("bav--waiting");

    // The Run ends, the wait is gone, and only the unread activity is left: the
    // row keeps the real message preview while marking the row and avatar unread.
    record("neha.run.finished", { run: "r2", status: "succeeded", reply: null, usage: null });
    await waitFor(() => expect(rowState(view, "Quill")).toBe(""));
    expect(rosterRow(view, "Quill").getAttribute("data-unread")).toBe("true");
    expect(rosterRow(view, "Quill").querySelector(".roster__preview")?.textContent).toBe(
      "an answer",
    );
    const picture = rosterRow(view, "Quill").querySelector(".bav");
    expect(picture?.className).toContain("bav--unread");
    expect(picture?.querySelector(".bav__dot")).toBeTruthy();
  });

  it("says a Chat waits from the attention list before its status does", async () => {
    // The record's approval list can answer late with an approval whose Run the
    // page already heard end: the Run projection is not put back to waiting, so
    // only the attention entry says the Chat still waits.
    space.chats = [space.chat, space.otherChat];
    space.approvals.push({
      approval: "a-r9",
      run: "r9",
      bot: "b2",
      chat: "h2",
      action: "act-r9",
      step: 1,
      tool: "shell",
      summary: "printf hi > a.txt",
      reason: "first_use_local",
      rule: null,
    });
    space.holdApprovals();
    try {
      const view = renderApp();
      await waitFor(() => expect(space.handlers).not.toBeNull());
      // The Run ends before the held approval list answers, so the answer is
      // the older word and does not put its Run back to waiting.
      record("neha.run.finished", {
        run: "r9",
        status: "denied",
        reply: null,
        usage: null,
        error: null,
      });
      space.releaseApprovals();

      await waitFor(() => expect(element(view, ".roster__row")).toBeTruthy());
      await waitFor(() =>
        expect(rowState(view, "Quill")).toBe("Waiting on you: Shell command · printf hi > a.txt"),
      );
      const avatar = rosterRow(view, "Quill").querySelector(".bav");
      expect(avatar?.className).toContain("bav--waiting");
    } finally {
      space.releaseApprovals();
    }
  });

  it("carries the waiting state from the attention list", async () => {
    const view = await openChat();
    // An approval the record asks for in the Chat behind this one.
    asksApproval("h1", "r2", "shell", "printf hi > a.txt");
    await waitFor(() =>
      expect(rowState(view, "Scout")).toBe("Waiting on you: Shell command · printf hi > a.txt"),
    );
    // The waiting state stands on the picture too.
    expect(rosterRow(view, "Scout").querySelector(".bav")?.className).toContain("bav--waiting");
  });

  it("names a waiting credential request in the row", async () => {
    waitingCredentialIn("h2", "r2");
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();
    await waitFor(() => expect(rowState(view, "Quill")).toBe("Waiting on you: Site API key"));
    // Answering it clears the row's wait.
    space.vaultRequests = space.vaultRequests.map((request) => ({
      ...request,
      declined: true,
    }));
    record("neha.vault.declined", { request: "v-r2", run: "r2", chat: "h2", bot: "b2" });
    // The decline releases the Run rather than failing it, so the row stops
    // naming the wait and follows the work that resumed.
    await waitFor(() => expect(rowState(view, "Quill")).toBe("Working"));
  });

  it("leaves no attention destination in the shell", async () => {
    waitingIn("h2", "r2", "shell", "printf hi > a.txt");
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();

    // There is no icon rail, no attention panel, and no control that names a
    // Needs attention destination: the wait shows on the roster row instead.
    expect(view.baseElement.querySelector(".rail")).toBeNull();
    expect(view.baseElement.querySelector(".attention")).toBeNull();
    expect(view.baseElement.querySelector(".attention__row")).toBeNull();
    expect(maybeButton(view, "Needs attention")).toBeNull();
    expect(rowState(view, "Quill")).toContain("Waiting on you");
    flush(() => fireEvent.click(rosterRow(view, "Quill")));
    await waitFor(() => expect(document.activeElement?.getAttribute("data-approval")).toBe("a-r2"));
    await drain();
  });

  it("keeps the Chat header's waiting pill and takes the reader to the card", async () => {
    waitingIn("h1", "r1", "shell", "printf hi > a.txt");
    const view = await openChat();
    // The Chat on screen waits, and its header still says so.
    await waitFor(() => expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy());

    const scrolled: string[] = [];
    const hadScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView() {
      scrolled.push(this.getAttribute("data-approval") ?? "");
    };
    try {
      // The pill is the way to the card that asks.
      fireEvent.click(view.getByRole("button", { name: "Approval needed" }));
      await waitFor(() => expect(scrolled).toEqual(["a-r1"]));
    } finally {
      Element.prototype.scrollIntoView = hadScroll;
    }
    await drain();
  });

  it("returns from the Bot overview to the same Chat", async () => {
    const view = await openChat();
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    fireEvent.click(element(view, ".chat__name"));
    await waitFor(() => expect(element(view, ".computer__bot-name").textContent).toBe("Scout"));
    fireEvent.click(element(view, ".computer__close"));
    await waitFor(() => expect(view.container.querySelector(".computer")).toBeNull());
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
  });

  it("closes the account menu with Escape and gives focus back to its button", async () => {
    const view = await openChat();
    const trigger = element<HTMLButtonElement>(view, ".roster__account");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(element(view, ".action-menu")).toBeTruthy());
    expect(element(view, ".action-menu__name").textContent).toBe("Ada");
    expect(element(view, ".action-menu__role").textContent).toBe("Space Owner");
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    expect(element(view, ".action-menu").getAttribute("role")).toBe("menu");

    // Opening the menu puts the reader on its first item; the arrows move
    // between its items and wrap around.
    const items = [...view.baseElement.querySelectorAll<HTMLElement>(".action-menu__item")];
    const first = items[0];
    const second = items[1];
    if (!first || !second) throw new Error("the account menu does not hold its items");
    await waitFor(() => expect(document.activeElement).toBe(first));
    flush(() => fireEvent.keyDown(first, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(second);
    flush(() => fireEvent.keyDown(second, { key: "ArrowUp" }));
    expect(document.activeElement).toBe(first);

    // Escape closes it and gives focus back to the control that opened it.
    flush(() => fireEvent.keyDown(first, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector(".action-menu")).toBeNull());
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(document.activeElement).toBe(trigger);
  });

  it("closes the account menu on a press outside it", async () => {
    const view = await openChat();
    const trigger = element<HTMLButtonElement>(view, ".roster__account");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(element(view, ".action-menu")).toBeTruthy());

    fireEvent.pointerDown(document.body);
    await waitFor(() => expect(view.baseElement.querySelector(".action-menu")).toBeNull());
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
  });

  it("dismisses the menu when keyboard focus moves on to the Chat list controls", async () => {
    const view = await openChat();
    const trigger = element<HTMLButtonElement>(view, ".roster__account");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.activeElement?.getAttribute("role")).toBe("menuitem"));
    const next = element<HTMLButtonElement>(view, ".roster__new");
    next.focus();
    await waitFor(() => expect(trigger.getAttribute("aria-expanded")).toBe("false"));
    expect(document.activeElement).toBe(next);
  });

  it("opens Settings from the account menu and signs out from it", async () => {
    serveFiles();
    const view = await openChat();
    await openSettingsSurface(view);
    await waitFor(() => expect(element(view, ".settings__nav")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());

    // A Hosted Space's account menu links to the Console pages and opens the
    // shared Settings dialog as "Settings"; the Account has left Settings.
    flush(() => fireEvent.click(element(view, ".roster__account")));
    const items = Array.from(view.baseElement.querySelectorAll<HTMLElement>(".action-menu__item"));
    // An N-1 fallback names the official releases page, so the entry is here
    // even when the Deployment serves no installer of its own.
    expect(items.map((item) => item.textContent)).toEqual([
      "Account & security",
      "Your Spaces",
      "Administration",
      "Settings",
      "Get the app",
      "Sign out",
    ]);
    const hrefOf = (label: string) => {
      const item = items.find((known) => known.textContent === label);
      if (!(item instanceof HTMLAnchorElement)) throw new Error(`no ${label} Console link`);
      return item.getAttribute("href");
    };
    expect(hrefOf("Account & security")).toBe(`${location.origin}/console/account`);
    expect(hrefOf("Your Spaces")).toBe(`${location.origin}/console/spaces`);
    expect(hrefOf("Administration")).toBe(`${location.origin}/console/admin`);
    fireEvent.click(button(view, "Sign out"));
    await waitFor(() => expect(element(view, ".auth")).toBeTruthy());
  });

  it("keeps a Local Space's account menu to Settings and Sign out", async () => {
    const view = renderApp({
      deployment: { deployment_mode: "local", address_mode: "single_origin" },
    });
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".roster__account")));
    await waitFor(() => expect(view.baseElement.querySelector(".action-menu")).toBeTruthy());

    // A Local Deployment has no Console: the menu keeps the Space's own
    // Settings and Sign out, with the Local label. The Get the app entry stays
    // because the official releases page is always somewhere to send a reader.
    expect(
      Array.from(view.baseElement.querySelectorAll<HTMLElement>(".action-menu__item")).map(
        (item) => item.textContent,
      ),
    ).toEqual(["Settings", "Get the app", "Sign out"]);
  });

  it("offers Get the app under Settings and above Sign out when the Deployment serves an installer", async () => {
    // A Single-origin Space reads its download plan from the Control Plane config.
    const view = renderApp({
      deployment: {
        client_downloads: {
          source: "hosted",
          releases_url: "https://neha.test/downloads/releases",
          macos_arm64: "https://neha.test/downloads/Neha-2026.12.1-mac-arm64.dmg",
        },
      },
    });
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".roster__account")));
    await waitFor(() => expect(view.baseElement.querySelector(".action-menu")).toBeTruthy());

    const labels = Array.from(
      view.baseElement.querySelectorAll<HTMLElement>(".action-menu__item"),
    ).map((item) => item.textContent ?? "");
    expect(labels.indexOf("Get the app")).toBe(labels.indexOf("Settings") + 1);
    expect(labels.indexOf("Get the app")).toBe(labels.indexOf("Sign out") - 1);
    expect(document.body.querySelector('[role="dialog"]')).toBeNull();

    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Get the app" })));
    await waitFor(() => expect(document.body.querySelector('[role="dialog"]')).toBeTruthy());
    // The menu closes before the shared dialog opens, with the installer it named.
    await waitFor(() => expect(view.baseElement.querySelector(".action-menu")).toBeNull());
    expect(
      document.body.querySelector<HTMLAnchorElement>(
        'a[href="https://neha.test/downloads/Neha-2026.12.1-mac-arm64.dmg"]',
      ),
    ).toBeTruthy();
    flush(() =>
      fireEvent.click(
        document.body.querySelector<HTMLButtonElement>(".dialog__close") as HTMLButtonElement,
      ),
    );
    await waitFor(() => expect(document.body.querySelector('[role="dialog"]')).toBeNull());

    // The ambient desktop footer icon opens the same shared Get the app dialog.
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Get the app" })));
    await waitFor(() => expect(screen.getByRole("dialog")).toBeTruthy());
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close" })));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("keeps the account menu without Get the app when the Deployment offers nothing to install", async () => {
    // Downloads off on plain HTTP: no installer, and no page to install either.
    const view = renderApp({ deployment: { client_downloads_disabled: true } });
    await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".roster__account")));
    await waitFor(() => expect(view.baseElement.querySelector(".action-menu")).toBeTruthy());
    expect(
      Array.from(view.baseElement.querySelectorAll<HTMLElement>(".action-menu__item")).map(
        (item) => item.textContent,
      ),
    ).not.toContain("Get the app");
  });

  it("opens the unified Plugins page on Discover and reaches Added", async () => {
    const view = await openChat();
    await chooseWorkspace(view, "Plugins");
    await waitFor(() => expect(element(view, ".library__head h1").textContent).toBe("Plugins"));
    // The closed launcher hands its selected mark to the Workspace entry.
    expect(workspaceTrigger(view).getAttribute("aria-current")).toBe("page");
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="discover"]')).toBeTruthy(),
    );

    fireEvent.click(element(view, '[data-plugins-tab-button="added"]'));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );

    // Escape walks back through management and then dismisses the directory.
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(element(view, '[data-plugins-tab="discover"]')).toBeTruthy());
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(view.baseElement.querySelector(".library-frame")).toBeNull());
  });

  it("names the state in the reader's language", async () => {
    waitingIn("h2", "r2", "shell", "printf hi > a.txt");
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();
    flush(() => setLocale("zh-CN"));
    expect(rowState(view, "Quill")).toBe("在等你：终端命令 · printf hi > a.txt");
    expect(rowPreview(view, "Scout")).toBe("和 Scout 打个招呼");
    flush(() => setLocale("en-US"));
    await drain();
  });

  it("keeps one selected row when a workspace view replaces the Chat", async () => {
    space.chats = [space.chat, space.otherChat];
    space.groups = [groupFixture()];
    const view = await openChat();
    const selected = () =>
      Array.from(view.baseElement.querySelectorAll<HTMLElement>('[aria-current="page"]'));
    expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBe("page");
    expect(selected()).toHaveLength(1);

    // A Group takes the mark while its Conversation is the one on screen.
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch"),
    );
    expect(rosterRow(view, "Launch").getAttribute("aria-current")).toBe("page");
    expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBeNull();

    // Plugins owns the main area: the Chat row goes quiet and the account row's
    // one Workspace entry carries the selected mark.
    await chooseWorkspace(view, "Plugins");
    await waitFor(() => expect(element(view, ".library")).toBeTruthy());
    expect(selected()).toHaveLength(1);
    expect(workspaceTrigger(view).getAttribute("aria-current")).toBe("page");
    expect(workspaceTrigger(view).classList.contains("is-active")).toBe(true);
    expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBeNull();
    expect(rosterRow(view, "Scout").classList.contains("is-active")).toBe(false);
    expect(rosterRow(view, "Launch").getAttribute("aria-current")).toBeNull();

    // Plugins is a modal over the main area, so the menu's own selected row is
    // read on the views below that keep the roster in reach. Choosing the Chat
    // again restores its row, then Boards takes the mark.
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBe("page");
    await chooseWorkspace(view, "Boards");
    await waitFor(() => expect(element(view, ".boards-page")).toBeTruthy());
    expect(selected()).toHaveLength(1);
    expect(workspaceTrigger(view).getAttribute("aria-current")).toBe("page");
    await openWorkspace(view);
    expect(workspaceItem(view, "Boards").classList.contains("is-active")).toBe(true);
    flush(() => fireEvent.keyDown(workspaceItem(view, "Boards"), { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector(".roster__launcher")).toBeNull());
    expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBeNull();

    // All Tasks follows the same rule.
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    await chooseWorkspace(view, "All Tasks");
    await waitFor(() => expect(element(view, ".boards-page")).toBeTruthy());
    expect(selected()).toHaveLength(1);
    expect(workspaceTrigger(view).getAttribute("aria-current")).toBe("page");
    await openWorkspace(view);
    expect(workspaceItem(view, "All Tasks").classList.contains("is-active")).toBe(true);
    flush(() => fireEvent.keyDown(workspaceItem(view, "All Tasks"), { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector(".roster__launcher")).toBeNull());
    expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBeNull();

    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBe("page"));
    await drain();
  });

  it("walks the Workspace menu one row at a time and returns its focus", async () => {
    const view = await openChat();
    const trigger = workspaceTrigger(view);
    await openWorkspace(view);
    const rows = ["Boards", "All Tasks", "Automations", "Plugins"].map((label) =>
      workspaceItem(view, label),
    );
    const focused = () => document.activeElement as HTMLElement;
    const press = (key: string) => flush(() => fireEvent.keyDown(focused(), { key }));
    // Opening lands on the first row.
    await waitFor(() => expect(document.activeElement).toBe(rows[0]));

    // Down and up move to the next row and the one before, never skipping one
    // as the 2×2 launcher did, and wrap at both ends.
    press("ArrowDown");
    expect(focused()).toBe(rows[1]);
    press("ArrowDown");
    expect(focused()).toBe(rows[2]);
    press("ArrowUp");
    expect(focused()).toBe(rows[1]);
    press("End");
    expect(focused()).toBe(rows[3]);
    press("ArrowDown");
    expect(focused()).toBe(rows[0]);
    press("ArrowUp");
    expect(focused()).toBe(rows[3]);
    press("Home");
    expect(focused()).toBe(rows[0]);

    // Tab leaves the menu for the control after the trigger, closing it on the
    // way rather than trapping the keyboard in a portaled panel.
    press("Tab");
    await waitFor(() => expect(view.baseElement.querySelector(".roster__launcher")).toBeNull());
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(focused()).not.toBe(document.body);

    // Escape closes the reopened menu and gives the trigger the keyboard back.
    await openWorkspace(view);
    await waitFor(() => expect(focused()).toBe(workspaceItem(view, "Boards")));
    press("Escape");
    await waitFor(() => expect(view.baseElement.querySelector(".roster__launcher")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
  });

  it("marks the Workspace view on screen apart from the keyboard focus", async () => {
    const view = await openChat();
    const trigger = workspaceTrigger(view);
    expect(trigger.getAttribute("aria-current")).toBeNull();
    expect(trigger.classList.contains("is-active")).toBe(false);

    await chooseWorkspace(view, "Boards");
    await waitFor(() => expect(element(view, ".boards-page")).toBeTruthy());
    // The entry carries the selected mark while its view is on screen, in the
    // tree and in its painted state.
    expect(trigger.getAttribute("aria-current")).toBe("page");
    expect(trigger.classList.contains("is-active")).toBe(true);

    // In the open menu the row on screen is the selected one while the
    // keyboard moves on to another row: selection and focus are two states.
    await openWorkspace(view);
    const boards = workspaceItem(view, "Boards");
    const tasks = workspaceItem(view, "All Tasks");
    expect(boards.getAttribute("aria-current")).toBe("page");
    expect(boards.classList.contains("is-active")).toBe(true);
    await waitFor(() => expect(document.activeElement).toBe(boards));
    flush(() => fireEvent.keyDown(boards, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(tasks);
    expect(tasks.getAttribute("aria-current")).toBeNull();
    expect(tasks.classList.contains("is-active")).toBe(false);
    expect(boards.classList.contains("is-active")).toBe(true);
    pressEscape();
    await waitFor(() => expect(view.baseElement.querySelector(".roster__launcher")).toBeNull());

    // Back in the Chat, the entry gives the mark up to the Chat's row.
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBe("page"));
    expect(trigger.getAttribute("aria-current")).toBeNull();
    expect(trigger.classList.contains("is-active")).toBe(false);
    await drain();
  });

  it("keeps one roster menu open at a time", async () => {
    const view = await openChat();
    const workspace = workspaceTrigger(view);
    const account = element<HTMLButtonElement>(view, ".roster__account");
    const menus = () => view.baseElement.querySelectorAll('[role="menu"]').length;

    // Pressing the account entry while the Workspace menu is open closes that
    // menu first; the account menu is then the only one on screen.
    await openWorkspace(view);
    expect(menus()).toBe(1);
    fireEvent.pointerDown(account);
    flush(() => fireEvent.click(account));
    await waitFor(() => expect(view.baseElement.querySelector(".roster__launcher")).toBeNull());
    expect(workspace.getAttribute("aria-expanded")).toBe("false");
    await waitFor(() => expect(account.getAttribute("aria-expanded")).toBe("true"));
    expect(menus()).toBe(1);

    // The same holds the other way round.
    fireEvent.pointerDown(workspace);
    flush(() => fireEvent.click(workspace));
    await waitFor(() => expect(view.baseElement.querySelector(".roster__launcher")).toBeTruthy());
    expect(account.getAttribute("aria-expanded")).toBe("false");
    await waitFor(() => expect(menus()).toBe(1));
    pressEscape();
    await waitFor(() => expect(menus()).toBe(0));
  });

  it("keeps the Workspace entry reachable from the folded roster", async () => {
    // A reader who folded the roster to the avatar rail opens it as they left
    // it.
    localStorage.setItem(PANE_WIDTH_STORAGE_KEY, JSON.stringify({ rosterCollapsed: true }));
    const view = await openChat();
    expect(element(view, ".roster").classList.contains("roster--collapsed")).toBe(true);
    const trigger = workspaceTrigger(view);
    // The rail paints the mark alone, so the control still names itself.
    expect(glyphOf(trigger, ".roster__apps-mark")).toBe("/sprite.svg#i-layers");
    expect(trigger.getAttribute("aria-label")).toBe("Workspace navigation");
    expect(trigger.getAttribute("title")).toBeNull();

    // It opens the same menu, and a chosen row still reaches its page.
    await chooseWorkspace(view, "Boards");
    await waitFor(() => expect(element(view, ".boards-page")).toBeTruthy());
    expect(trigger.getAttribute("aria-current")).toBe("page");
    // A view opened from the rail does not unfold it.
    expect(element(view, ".roster").classList.contains("roster--collapsed")).toBe(true);
    await drain();
  });

  it("previews the Primary Bot beside its card without leaving the Chat", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.otherBot.id;
    space.otherMessages.push({
      id: "m2",
      chat: "h2",
      author: { kind: "bot", id: "b2" },
      acting: "u1",
      text: "The report is ready.",
      at: "2026-01-01T09:30:00.000Z",
      seq: "2",
      run: null,
      file: null,
    });
    const view = renderApp();
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));

    // Another Chat is on screen, so the Primary Bot's latest Message has more
    // room beside its 96px card.
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    const primary = view.container.querySelector<HTMLElement>(
      `[data-bot-item="${space.otherBot.id}"]`,
    );
    const primaryRow = primary?.querySelector<HTMLButtonElement>(".roster__row--primary");
    if (!primary || !primaryRow) throw new Error("no Primary Bot card");

    // Reverse Tab can reach More before the main button. It stays mounted.
    const more = element<HTMLButtonElement>(view, ".roster__item--primary .roster__row-more");
    flush(() => more.focus());
    expect(document.activeElement).toBe(more);
    expect(view.baseElement.querySelector(".roster__peek")).toBeNull();

    // A keyboard focus reveals the preview at once.
    flush(() => primaryRow.focus());
    await waitFor(() => expect(element(view, ".roster__peek")).toBeTruthy());
    const peek = element(view, ".roster__peek");
    expect(peek.textContent).toContain("Quill");
    expect(peek.textContent).toContain("The report is ready.");
    // The preview is a look, not a switch: the Chat behind it stays put.
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBe("page");
    expect(rosterRow(view, "Quill").getAttribute("aria-current")).toBeNull();

    // Escape from inside the preview restores the anchor, not the document body.
    const previewButton = element<HTMLButtonElement>(view, ".roster__peek-body");
    flush(() => previewButton.focus());
    flush(() => fireEvent.keyDown(previewButton, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector(".roster__peek")).toBeNull());
    expect(document.activeElement).toBe(primaryRow);
    expect(element(view, ".chat__name-text").textContent).toBe("Scout");

    // Tab from the row steps into the portaled preview; Shift+Tab from its
    // first control returns to the row, and Tab off its last control closes
    // the preview and leaves the keyboard where the reader started.
    await Promise.resolve();
    primaryRow.blur();
    flush(() => primaryRow.focus());
    await waitFor(() => expect(element(view, ".roster__peek")).toBeTruthy());
    flush(() => fireEvent.keyDown(primaryRow, { key: "Tab" }));
    const peekBody = element<HTMLButtonElement>(view, ".roster__peek-body");
    expect(document.activeElement).toBe(peekBody);
    flush(() => fireEvent.keyDown(peekBody, { key: "Tab", shiftKey: true }));
    expect(document.activeElement).toBe(primaryRow);
    flush(() => peekBody.focus());
    const peekMore = element<HTMLButtonElement>(view, ".roster__peek-more");
    flush(() => peekMore.focus());
    expect(document.activeElement).toBe(peekMore);
    flush(() => fireEvent.keyDown(peekMore, { key: "Tab" }));
    await waitFor(() => expect(view.baseElement.querySelector(".roster__peek")).toBeNull());
    expect(document.activeElement).toBe(primaryRow);
    // The programmatic return settles before the reader's next Tab.
    await Promise.resolve();

    // Scrolling the roster closes it too.
    primaryRow.blur();
    flush(() => primaryRow.focus());
    await waitFor(() => expect(element(view, ".roster__peek")).toBeTruthy());
    flush(() => fireEvent.scroll(element(view, ".roster__list")));
    await waitFor(() => expect(view.baseElement.querySelector(".roster__peek")).toBeNull());

    // Hover waits for a settle before it shows.
    primaryRow.blur();
    flush(() => fireEvent.pointerEnter(primary, { pointerType: "mouse" }));
    expect(view.baseElement.querySelector(".roster__peek")).toBeNull();
    await waitFor(() => expect(element(view, ".roster__peek")).toBeTruthy());

    // The preview body opens the Primary Bot's Chat.
    flush(() => fireEvent.click(element(view, ".roster__peek-body")));
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));

    // The Primary Bot's own Chat is on screen: no preview repeats what the
    // reader already sees.
    primaryRow.blur();
    flush(() => primaryRow.focus());
    await drain();
    expect(view.baseElement.querySelector(".roster__peek")).toBeNull();
    await drain();
  });

  it("keeps a waiting Primary Bot's state visible under its name", async () => {
    space.primaryBot = space.bot.id;
    waitingIn("h1", "r1", "shell", "printf hi > a.txt");
    const view = await openChat();
    const card = rosterRow(view, "Scout");
    expect(card.classList.contains("roster__row--primary")).toBe(true);
    const state = await waitFor(() => {
      const found = card.querySelector(".roster__state");
      if (!found) throw new Error("the Primary Bot card names no state");
      return found;
    });
    expect(state.textContent).toContain("Waiting");
    // The state is the card's visible second line, never a screen-reader-only
    // note that a sighted reader would have to hover to discover.
    expect(state.classList.contains("sr-only")).toBe(false);
    expect(card.querySelector(".roster__preview")).toBeNull();
    await drain();
  });
});
