// Cross-surface shell coordination for the roster: startup Primary Bot routing
// and Cmd+1 shortcuts, deep links, mobile draft handoff, attention/record races,
// Bot overview return, Account menu -> Settings/Sign out, Plugins navigation,
// and single-selection synchronization across Workspace surfaces.
import { fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Group } from "@/shared/api";
import { t } from "@/shared/i18n";
import { serveFiles, space } from "@/test/fakeSpace";
import {
  button,
  drain,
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

function botOf(chatId: string) {
  return chatId === "h1" ? "b1" : chatId === "h2" ? "b2" : "b3";
}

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

function rowState(view: View, name: string): string {
  return rosterRow(view, name).querySelector("[data-roster-state]")?.textContent ?? "";
}

function rowIds(view: View): string[] {
  return rosterRows(view).map(
    (row) => row.getAttribute("data-bot-row") ?? row.getAttribute("data-group-row") ?? "",
  );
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

describe("App roster shell coordination", () => {
  it("pins and marks the Primary Bot, opens it first, and uses that order for shortcuts", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.otherBot.id;
    const view = renderApp();

    await waitFor(() => expect(chatHeaderButton(view, "Quill")).toBeTruthy());
    expect(rowIds(view)).toEqual(["b2", "b1"]);
    expect(rosterRow(view, "Quill").querySelector("[data-primary-bot]")?.textContent).toBe(
      "Primary",
    );
    expect(rosterRow(view, "Scout").querySelector("[data-primary-bot]")).toBeNull();

    // The numbered shortcut reads the same order as the roster.
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    flush(() => fireEvent.keyDown(document, { key: "1", metaKey: true }));
    await waitFor(() => expect(chatHeaderButton(view, "Quill")).toBeTruthy());
    await drain();
  });

  it("opens a linked Chat before the Primary Bot default", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.otherBot.id;
    history.replaceState({}, "", "/?chat=h1");
    const view = renderApp();

    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    expect(rowIds(view)).toEqual(["b2", "b1"]);
    await drain();
  });

  it("shows a phone Chat's draft in its roster row", async () => {
    history.replaceState(null, "");
    mobile();
    space.chats = [space.chat, space.otherChat];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());

    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    const input = await waitFor(() => {
      const found = view.container.querySelector<HTMLTextAreaElement>("form textarea");
      if (!found || found.disabled) throw new Error("composer textarea not ready");
      return found;
    });
    flush(() =>
      fireEvent.input(input, {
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
      await waitFor(() => expect(chatHeaderButton(view, "Launch")).toBeTruthy());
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

    const row = rosterRow(view, "Launch");
    const pictures = row.querySelector<HTMLElement>('[aria-hidden="true"]');
    if (!pictures) throw new Error("missing Group composite pictures");
    expect(pictures.classList.contains("member-pictures--tiles")).toBe(true);
    const botAvatars = pictures.querySelectorAll("[data-avatar-engine]");
    expect(botAvatars).toHaveLength(2);
    const userTiles = [...pictures.children].filter(
      (child) => !child.hasAttribute("data-avatar-engine"),
    );
    expect(userTiles.map((tile) => tile.textContent)).toEqual(["A", "G"]);
    expect(row.textContent).toContain("Launch");

    flush(() => fireEvent.click(row));
    const headerButton = await waitFor(() => chatHeaderButton(view, "Launch"));
    const headerPictures = headerButton.querySelector<HTMLElement>('[aria-hidden="true"]');
    if (!headerPictures) throw new Error("missing header composite pictures");
    expect(headerPictures.classList.contains("member-pictures--sm")).toBe(true);
    expect(headerPictures.classList.contains("member-pictures--tiles")).toBe(true);
    await drain();
  });

  it("opens the Chat a Bot names when this page has not read it yet", async () => {
    space.extraBots = [space.thirdBot];
    const view = await openChat();
    expect(rowIds(view)).toEqual(["b1", "b3"]);
    expect(rosterRow(view, "Sage").textContent).toContain("Start a Chat");
    expect(rosterRow(view, "Sage").textContent).not.toContain("Start a Chat with Sage");

    flush(() => fireEvent.click(rosterRow(view, "Sage")));
    await waitFor(() => expect(chatHeaderButton(view, "Sage")).toBeTruthy());
    expect(space.asked).toContain("chat_read");
    await waitFor(() =>
      expect(rosterRow(view, "Sage").textContent).toContain("Start a Chat with Sage"),
    );
    await drain();
  });

  it("keeps a started Chat in the page's list so its row stops offering to start it", async () => {
    space.extraBots = [space.thirdBot];
    const view = await openChat();
    expect(rosterRow(view, "Sage").textContent).not.toContain("Start a Chat with Sage");

    flush(() => fireEvent.click(rosterRow(view, "Sage")));
    await waitFor(() => expect(chatHeaderButton(view, "Sage")).toBeTruthy());

    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    await waitFor(() =>
      expect(rosterRow(view, "Sage").textContent).toContain("Start a Chat with Sage"),
    );
  });

  it("says a Chat waits from the attention list before its status does", async () => {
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
      record("neha.run.finished", {
        run: "r9",
        status: "denied",
        reply: null,
        usage: null,
        error: null,
      });
      space.releaseApprovals();

      await waitFor(() => expect(rosterRow(view, "Quill")).toBeTruthy());
      await waitFor(() =>
        expect(rowState(view, "Quill")).toBe("Waiting on you: Shell command · printf hi > a.txt"),
      );
      const avatar = rosterRow(view, "Quill").querySelector("[data-avatar-engine]");
      expect(avatar?.className).toContain("bav--waiting");
    } finally {
      space.releaseApprovals();
    }
  });

  it("leaves no attention destination in the shell", async () => {
    waitingIn("h2", "r2", "shell", "printf hi > a.txt");
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();

    expect(maybeButton(view, "Needs attention")).toBeNull();
    expect(rowState(view, "Quill")).toContain("Waiting on you");
    flush(() => fireEvent.click(rosterRow(view, "Quill")));
    await waitFor(() => expect(document.activeElement?.getAttribute("data-approval")).toBe("a-r2"));
    await drain();
  });

  it("keeps the Chat header's waiting pill and takes the reader to the card", async () => {
    waitingIn("h1", "r1", "shell", "printf hi > a.txt");
    const view = await openChat();
    await waitFor(() => expect(view.getByRole("button", { name: "Approval needed" })).toBeTruthy());

    const scrolled: string[] = [];
    const hadScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = function scrollIntoView() {
      scrolled.push(this.getAttribute("data-approval") ?? "");
    };
    try {
      fireEvent.click(view.getByRole("button", { name: "Approval needed" }));
      await waitFor(() => expect(scrolled).toEqual(["a-r1"]));
    } finally {
      Element.prototype.scrollIntoView = hadScroll;
    }
    await drain();
  });

  it("returns from the Bot overview to the same Chat", async () => {
    const view = await openChat();
    const header = chatHeaderButton(view, "Scout");
    fireEvent.click(header);
    const closeOverview = await waitFor(() =>
      within(view.baseElement).getByRole("button", { name: t("chat.sidebar.close") }),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-bot-profile]")?.textContent).toContain("Scout"),
    );
    fireEvent.click(closeOverview);
    await waitFor(() =>
      expect(
        within(view.baseElement).queryByRole("button", { name: t("chat.sidebar.close") }),
      ).toBeNull(),
    );
    expect(chatHeaderButton(view, "Scout")).toBeTruthy();
  });

  it("opens Settings from the account menu and signs out from it", async () => {
    serveFiles();
    const view = await openChat();
    await openSettingsSurface(view);
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: /Close/ })));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    flush(() =>
      fireEvent.click(within(view.container).getByRole("button", { name: "Account menu for Ada" })),
    );
    const menu = await waitFor(() => screen.getByRole("menu", { name: "Account menu" }));
    const items = within(menu).getAllByRole("menuitem");
    expect(items.map((item) => item.textContent?.trim())).toEqual([
      "Account & security",
      "Your Spaces",
      "Administration",
      "Settings",
      "Get the app",
      "Sign out",
    ]);
    const hrefOf = (label: string) => {
      const item = items.find((known) => known.textContent?.trim() === label);
      if (!(item instanceof HTMLAnchorElement)) throw new Error(`no ${label} Console link`);
      return item.getAttribute("href");
    };
    expect(hrefOf("Account & security")).toBe(`${location.origin}/console/account`);
    expect(hrefOf("Your Spaces")).toBe(`${location.origin}/console/spaces`);
    expect(hrefOf("Administration")).toBe(`${location.origin}/console/admin`);
    fireEvent.click(button(view, "Sign out"));
    await waitFor(() =>
      expect(within(view.baseElement).getByRole("button", { name: /Sign in/i })).toBeTruthy(),
    );
  });

  it("opens the unified Plugins page on Discover and reaches Added", async () => {
    const view = await openChat();
    await chooseWorkspace(view, "Plugins");
    await waitFor(() =>
      expect(
        within(view.baseElement).getByRole("heading", { level: 1, name: "Plugins" }),
      ).toBeTruthy(),
    );
    expect(workspaceTrigger(view).getAttribute("aria-current")).toBe("page");
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="discover"]')).toBeTruthy(),
    );

    const addedTab = view.baseElement.querySelector<HTMLElement>(
      '[data-plugins-tab-button="added"]',
    );
    if (!addedTab) throw new Error("missing Added tab button");
    fireEvent.click(addedTab);
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );

    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="discover"]')).toBeTruthy(),
    );
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() =>
      expect(
        within(view.baseElement).queryByRole("heading", { level: 1, name: "Plugins" }),
      ).toBeNull(),
    );
  });

  it("keeps one selected row when a workspace view replaces the Chat", async () => {
    space.chats = [space.chat, space.otherChat];
    space.groups = [groupFixture()];
    const view = await openChat();
    const selected = () =>
      Array.from(view.baseElement.querySelectorAll<HTMLElement>('[aria-current="page"]'));
    expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBe("page");
    expect(selected()).toHaveLength(1);

    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await waitFor(() => expect(chatHeaderButton(view, "Launch")).toBeTruthy());
    expect(rosterRow(view, "Launch").getAttribute("aria-current")).toBe("page");
    expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBeNull();

    await chooseWorkspace(view, "Plugins");
    await waitFor(() =>
      expect(
        within(view.baseElement).getByRole("heading", { level: 1, name: "Plugins" }),
      ).toBeTruthy(),
    );
    expect(selected()).toHaveLength(1);
    expect(workspaceTrigger(view).getAttribute("aria-current")).toBe("page");
    expect(workspaceTrigger(view).classList.contains("is-active")).toBe(true);
    expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBeNull();
    expect(rosterRow(view, "Scout").classList.contains("is-active")).toBe(false);
    expect(rosterRow(view, "Launch").getAttribute("aria-current")).toBeNull();

    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBe("page");
    await chooseWorkspace(view, "Boards");
    await waitFor(() =>
      expect(
        within(view.baseElement).getByRole("heading", { level: 1, name: "Boards" }),
      ).toBeTruthy(),
    );
    expect(selected()).toHaveLength(1);
    expect(workspaceTrigger(view).getAttribute("aria-current")).toBe("page");
    await openWorkspace(view);
    expect(workspaceItem(view, "Boards").classList.contains("is-active")).toBe(true);
    flush(() => fireEvent.keyDown(workspaceItem(view, "Boards"), { key: "Escape" }));
    await waitFor(() =>
      expect(screen.queryByRole("menu", { name: "Workspace navigation" })).toBeNull(),
    );
    expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBeNull();

    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(chatHeaderButton(view, "Scout")).toBeTruthy());
    await chooseWorkspace(view, "All Tasks");
    await waitFor(() => expect(view.baseElement.querySelector("[data-all-tasks]")).toBeTruthy());
    expect(selected()).toHaveLength(1);
    expect(workspaceTrigger(view).getAttribute("aria-current")).toBe("page");
    await openWorkspace(view);
    expect(workspaceItem(view, "All Tasks").classList.contains("is-active")).toBe(true);
    flush(() => fireEvent.keyDown(workspaceItem(view, "All Tasks"), { key: "Escape" }));
    await waitFor(() =>
      expect(screen.queryByRole("menu", { name: "Workspace navigation" })).toBeNull(),
    );
    expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBeNull();

    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() => expect(rosterRow(view, "Scout").getAttribute("aria-current")).toBe("page"));
    await drain();
  });
});
