// Focused slice tests for Roster rendering, row states, Primary Bot peek,
// New/Account menus, the Settings gear, Get the app dialog, and mobile New Bot
// sheet — mounted directly on `<Roster />` with `createFakeSpace()` and semantic
// queries.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createStore, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  AttentionEntry,
  BoardTaskOutcome,
  Chat,
  Commands,
  DeploymentConfig,
  Group,
  SummonAttentionItem,
  TaskRequestAttentionItem,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { projectAttentionGroups } from "@/shared/lib/domain";
import { timeOfDay } from "@/shared/lib/format";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import { boardOf, deploymentConfigOf } from "@/test/builders";
import { createFakeSpace, type FakeSpaceInstance } from "@/test/fakeSpace";
import Roster from "./Roster";
import { type FlatRosterProps, rosterPorts } from "./Roster.testkit";

async function drain() {
  for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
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

function approvalEntry(chat: Chat, botName: string, run: string, summary: string): AttentionEntry {
  return {
    kind: "approval",
    approval: {
      approval: `a-${run}`,
      run,
      bot: chat.bot,
      chat: chat.id,
      action: `act-${run}`,
      step: 1,
      tool: "shell",
      summary,
      reason: "first_use_local",
      rule: null,
    },
    conversation: chat,
    bot: chat.bot,
    botName,
    get detail() {
      return `${t("tool.shell")} · ${summary}`;
    },
  };
}

function credentialEntry(chat: Chat, botName: string, run: string, label: string): AttentionEntry {
  return {
    kind: "credential",
    request: {
      request: `v-${run}`,
      run,
      chat: chat.id,
      bot: chat.bot,
      kind: "secret",
      name: "site-api-key",
      label,
      purpose: "Sign in to the site.",
      replace: null,
      saved: false,
      declined: false,
    },
    conversation: chat,
    bot: chat.bot,
    botName,
    detail: label,
  };
}

function mountRoster(
  overrides: Partial<FlatRosterProps> = {},
  options: { width?: number; deployment?: Partial<DeploymentConfig> | null } = {},
) {
  const fake: FakeSpaceInstance = createFakeSpace();
  const { space } = fake;
  const commands = fake.createCommands() as unknown as Commands;
  stubMatchMedia({ width: options.width ?? 1024, theme: "light" });

  const defaultDeployment =
    options.deployment === null
      ? null
      : deploymentConfigOf({
          deployment_mode: "standalone",
          address_mode: "single_origin",
          ...options.deployment,
        });

  const onChat = vi.fn((chat: Chat) => {
    setState((draft) => {
      draft.activeChat = chat;
      draft.activeGroup = null;
    });
  });
  const onGroup = vi.fn((group: Group) => {
    setState((draft) => {
      draft.activeGroup = group;
      draft.activeChat = null;
    });
  });
  const onSettings = vi.fn();
  const onSignOut = vi.fn();
  const onDetails = vi.fn();
  const onDelete = vi.fn();
  const onCreateGroup = vi.fn(async () => null);
  const onCreateBoard = vi.fn();
  const onCreateBot = vi.fn(async (name: string) => {
    try {
      await commands.command("bot_create", { name });
      return null;
    } catch (error) {
      return error instanceof Error ? error.message : String(error);
    }
  });

  const [state, setState] = createStore<FlatRosterProps>({
    account: space.account as Account,
    bots: [space.bot],
    users: space.users,
    chats: [space.chat],
    groups: [],
    activeChat: space.chat,
    activeGroup: null,
    previews: {},
    statuses: {},
    progress: {},
    unread: {},
    attention: [],
    workspaceFailed: false,
    readFailed: false,
    onRetryWorkspace: vi.fn(),
    computers: space.computers,
    models: space.models,
    providers: space.providers,
    canCreateBot: true,
    mobile: (options.width ?? 1024) < 768,
    collapsed: false,
    commands,
    deployment: defaultDeployment,
    onDetails,
    onDelete,
    onCreateBot,
    onCreateGroup,
    onCreateBoard,
    onChat,
    onGroup,
    onStart: vi.fn(),
    onNameBot: vi.fn(),
    onSearch: vi.fn(),
    searchOpen: false,
    newBotRequest: 0,
    onSettings,
    onSignOut,
    notificationBusy: () => false,
    notificationMuted: () => false,
    onNotificationMute: async () => true,
    ...overrides,
  });

  const ports = rosterPorts(state);
  const view = render(() => <Roster {...ports} />);
  flush();

  return {
    fake,
    space,
    commands,
    state,
    setState,
    view,
    spies: {
      onChat,
      onGroup,
      onSettings,
      onSignOut,
      onDetails,
      onDelete,
      onCreateBot,
    },
  };
}

function botRow(container: ParentNode, id: string): HTMLButtonElement {
  const found = container.querySelector<HTMLButtonElement>(`[data-bot-row="${id}"]`);
  if (!found) throw new Error(`no bot row ${id}`);
  return found;
}

function groupItem(container: ParentNode, id: string): HTMLElement {
  const found = container.querySelector<HTMLElement>(`[data-group-item="${id}"]`);
  if (!found) throw new Error(`no group item ${id}`);
  return found;
}

function botStateText(row: HTMLElement): string {
  return row.querySelector("[data-roster-state]")?.textContent ?? "";
}

function avatarElement(row: HTMLElement): HTMLElement {
  const found = row.querySelector<HTMLElement>("[data-avatar-engine]");
  if (!found) throw new Error("no BotAvatar inside row");
  return found;
}

function onDocumentKeyDown(event: KeyboardEvent) {
  if (event.key === "Escape" && !event.defaultPrevented && closeShortcutLayer()) {
    event.preventDefault();
  }
}

beforeEach(() => {
  localStorage.clear();
  document.addEventListener("keydown", onDocumentKeyDown);
});

afterEach(() => {
  document.removeEventListener("keydown", onDocumentKeyDown);
  cleanup();
  forgetShortcutLayers();
  document.body.replaceChildren();
  flush(() => setLocale("en-US"));
  localStorage.clear();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("Roster chrome, menus, and navigation", () => {
  it("names the avatar and opens the New menu from the plus", async () => {
    const { view } = mountRoster();
    const accountTrigger = within(view.container).getByRole("button", {
      name: "Account menu for Ada",
    });
    expect(accountTrigger).toBeTruthy();

    const plus = within(view.container).getByRole("button", { name: "New" });
    expect(plus.getAttribute("aria-haspopup")).toBe("menu");
    flush(() => fireEvent.click(plus));

    const menu = await waitFor(() => within(document.body).getByRole("menu", { name: "New" }));
    const items = within(menu).getAllByRole("menuitem");
    expect(items[0]?.textContent?.trim()).toBe("New Bot");
    expect(items[1]?.textContent).toContain("New Group");
    expect(items[1]?.textContent).toContain("Discussion, Handoffs, and shared Canvas");
    expect(items[2]?.textContent).toContain("New Board");
    expect(items[2]?.textContent).toContain("Parallel Tasks, Canvas, and Library");

    const newBot = items[0] as HTMLButtonElement;
    expect(newBot.getAttribute("aria-keyshortcuts")).toBe("Meta+Alt+N Control+Alt+N");
    flush(() => fireEvent.keyDown(newBot, { key: "Escape" }));
    await waitFor(() => expect(plus.getAttribute("aria-expanded")).toBe("false"));
    await waitFor(() => expect(document.activeElement).toBe(plus));
  });

  it("keeps language and device push controls out of the roster", async () => {
    const { view, spies } = mountRoster();
    const aside = view.container.querySelector("aside");
    const foot = view.container.querySelector("footer");
    if (!aside || !foot) throw new Error("missing roster aside or footer");

    expect(within(aside).queryByRole("button", { name: /language/i })).toBeNull();
    expect(within(aside).queryByRole("button", { name: "Notifications" })).toBeNull();
    expect(within(foot).getByRole("button", { name: "Account menu for Ada" })).toBeTruthy();
    expect(within(foot).getAllByRole("button")).toHaveLength(3);
    expect(within(foot).getByRole("button", { name: "Get the app" })).toBeTruthy();
    const settings = within(foot).getByRole("button", { name: "Settings" });
    expect(settings.querySelector("svg use")?.getAttribute("href")).toBe("/sprite.svg#i-gear");
    expect(settings.textContent?.trim()).toBe("");
    flush(() => fireEvent.click(settings));
    expect(spies.onSettings).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("menu", { name: "Workspace navigation" })).toBeNull();
  });

  it("names the Settings entry in the reader's language", async () => {
    const { view } = mountRoster();
    flush(() => setLocale("zh-CN"));
    const settings = within(view.container).getByRole("button", { name: "设置" });
    expect(settings.getAttribute("title")).toBeNull();
    expect(settings.querySelector("svg use")?.getAttribute("href")).toBe("/sprite.svg#i-gear");
  });

  it("keeps one roster menu open at a time", async () => {
    const { view } = mountRoster();
    const plus = within(view.container).getByRole("button", { name: "New" });
    const account = within(view.container).getByRole("button", { name: "Account menu for Ada" });
    const menuCount = () => screen.queryAllByRole("menu").length;

    flush(() => fireEvent.click(plus));
    await waitFor(() => expect(menuCount()).toBe(1));
    fireEvent.pointerDown(account);
    flush(() => fireEvent.click(account));
    await waitFor(() => expect(screen.queryByRole("menu", { name: "New" })).toBeNull());
    expect(plus.getAttribute("aria-expanded")).toBe("false");
    await waitFor(() => expect(account.getAttribute("aria-expanded")).toBe("true"));
    expect(menuCount()).toBe(1);

    fireEvent.pointerDown(plus);
    flush(() => fireEvent.click(plus));
    await waitFor(() => expect(screen.getByRole("menu", { name: "New" })).toBeTruthy());
    expect(account.getAttribute("aria-expanded")).toBe("false");
    await waitFor(() => expect(menuCount()).toBe(1));
    flush(() => fireEvent.keyDown(document.activeElement ?? document, { key: "Escape" }));
    await waitFor(() => expect(menuCount()).toBe(0));
  });

  it("keeps the Settings gear reachable from the folded roster", async () => {
    const { view, spies } = mountRoster({ collapsed: true });
    const aside = view.container.querySelector("aside");
    expect(aside?.classList.contains("roster--collapsed")).toBe(true);
    const settings = within(view.container).getByRole("button", { name: "Settings" });
    expect(settings.querySelector("svg use")?.getAttribute("href")).toBe("/sprite.svg#i-gear");
    expect(settings.getAttribute("title")).toBeNull();
    expect(settings.getAttribute("aria-current")).toBeNull();
    expect(settings.getAttribute("aria-haspopup")).toBeNull();
    flush(() => fireEvent.click(settings));
    expect(spies.onSettings).toHaveBeenCalledTimes(1);
    expect(aside?.classList.contains("roster--collapsed")).toBe(true);
  });

  it("opens Settings directly from a Solo Local account that cannot sign out", async () => {
    const onOpenAccountSettings = vi.fn();
    const { view } = mountRoster({
      soloLocal: true,
      lockedOutIfSignedOut: true,
      onOpenAccountSettings,
    });
    const account = within(view.container).getByRole("button", {
      name: "Account menu for Ada",
    });
    expect(account.getAttribute("aria-haspopup")).toBeNull();
    expect(account.getAttribute("aria-expanded")).toBeNull();
    expect(account.querySelector('svg use[href$="i-chevron-up"]')).toBeNull();
    flush(() => fireEvent.click(account));
    expect(onOpenAccountSettings).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("menu")).toBeNull();
  });
});

describe("Roster Bot rows, states, and Primary Bot peek", () => {
  it("lists every Bot in record order, with its picture and its latest Message", async () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const { view, spies } = mountRoster({
      bots: [space.bot, space.otherBot],
      chats: [space.chat, space.otherChat],
      activeChat: space.chat,
      previews: {
        h2: {
          text: "The report is ready.",
          at: "2026-01-01T09:30:00.000Z",
          file: false,
          card: false,
        },
      },
    });

    expect(
      within(view.container).getByRole("navigation", { name: "Primary navigation" }),
    ).toBeTruthy();
    const rows = [...view.container.querySelectorAll<HTMLButtonElement>("[data-bot-row]")];
    expect(rows.map((row) => row.dataset.botRow)).toEqual(["b1", "b2"]);
    expect(rows.every((row) => row.querySelector("[data-avatar-engine]") !== null)).toBe(true);

    const scout = botRow(view.container, "b1");
    const quill = botRow(view.container, "b2");
    expect(quill.textContent).toContain("The report is ready.");
    expect(quill.textContent).toContain(timeOfDay("2026-01-01T09:30:00.000Z"));
    expect(scout.textContent).toContain("Start a Chat with Scout");
    expect(scout.getAttribute("aria-current")).toBe("page");
    expect(quill.getAttribute("aria-current")).toBeNull();

    flush(() => fireEvent.click(quill));
    expect(spies.onChat).toHaveBeenCalledWith(space.otherChat, undefined);
    await waitFor(() => expect(quill.getAttribute("aria-current")).toBe("page"));
  });

  it("uses the Owner/Admin quota wording in a Bot preview", () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const raw =
      "I could not answer: your monthly Space Model spending limit is reached ($1.00 / $2.00, resets 2026-12-01); ask a Space Admin to adjust your limit or switch a private Bot to a Personal Model";
    flush(() => setLocale("zh-CN"));
    const { view } = mountRoster({
      bots: [space.bot],
      chats: [space.chat],
      activeChat: space.chat,
      previews: {
        [space.chat.id]: {
          text: raw,
          at: "2026-01-01T09:30:00.000Z",
          file: false,
          card: false,
        },
      },
    });
    const scout = botRow(view.container, "b1");
    expect(scout.textContent).toContain(t("chat.failure.quota.member_limit_admin"));
    expect(scout.textContent).not.toContain("联系 Space 管理员");
  });

  it("protects the Primary Bot in its row menu and offers no Primary switch", async () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const primary = { ...space.bot, primary: true };
    const { view } = mountRoster({
      bots: [primary, space.otherBot],
      chats: [space.chat, space.otherChat],
      activeChat: space.chat,
    });
    const labels = () =>
      screen.getAllByRole("menuitem").map((item) => item.textContent?.trim() ?? "");

    flush(() => fireEvent.contextMenu(botRow(view.container, "b1"), { button: 2 }));
    await waitFor(() => expect(document.querySelector("[data-bot-menu-panel]")).toBeTruthy());
    expect(labels()).toContain("Bot settings");
    expect(labels()).not.toContain("Set as Primary Bot");
    expect(labels().some((label) => label.startsWith("Delete"))).toBe(false);
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(document.querySelector("[data-bot-menu-panel]")).toBeNull());

    flush(() => fireEvent.contextMenu(botRow(view.container, "b2"), { button: 2 }));
    await waitFor(() => expect(document.querySelector("[data-bot-menu-panel]")).toBeTruthy());
    expect(labels()).toContain("Delete Quill");
    expect(labels()).not.toContain("Set as Primary Bot");
    expect(botRow(view.container, "b1").querySelector("[data-primary-bot]")).toBeTruthy();
  });

  it("keeps the … row action focus-reachable on a phone and opens the bottom sheet on a long press", async () => {
    const { view } = mountRoster({ mobile: true }, { width: 390 });
    const row = botRow(view.container, "b1");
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
      expect(document.querySelector("[data-bot-menu-panel]")).toBeNull();

      vi.advanceTimersByTime(1);
      await drain();
      const sheet = document.querySelector<HTMLElement>("[data-bot-menu-panel]");
      if (!sheet) throw new Error("missing bot menu sheet");
      expect(sheet.classList.contains("roster-sheet")).toBe(true);
      expect(sheet.classList.contains("popover--sheet")).toBe(true);
      expect(sheet.previousElementSibling?.classList.contains("popover-scrim")).toBe(true);
      expect(sheet.dataset.botMenuPanel).toBe("b1");
      expect(sheet.querySelector('[role="presentation"]')?.textContent).toContain("Scout");
      expect(
        within(sheet)
          .getAllByRole("menuitem")
          .map((item) => item.textContent?.trim()),
      ).toContain("Bot settings");
    } finally {
      vi.useRealTimers();
    }
  });

  it("lists Groups below Chats in one scrolling list without tab semantics", () => {
    const { view } = mountRoster({ groups: [groupFixture()] });
    expect(botRow(view.container, "b1")).toBeTruthy();
    expect(groupItem(view.container, "g1").textContent).toContain("Launch");
    expect(screen.queryByRole("tablist")).toBeNull();
    expect(screen.queryByRole("tab")).toBeNull();

    flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "New" })));
    const items = screen.getAllByRole("menuitem").map((item) => item.textContent?.trim());
    expect(items[0]).toBe("New Bot");
    expect(items[1]).toContain("New Group");
    expect(items[2]).toContain("New Board");
  });

  it("separates a two-member Group pair with the 2px cutout", () => {
    const pair = groupFixture();
    pair.members = [{ member: { kind: "user", id: "u1" } }, { member: { kind: "user", id: "u2" } }];
    const { view } = mountRoster({ groups: [pair] });
    const row = groupItem(view.container, "g1");
    const pictures = row.querySelector<HTMLElement>('button [aria-hidden="true"]');
    if (!pictures) throw new Error("missing Group MemberPictures");
    expect(pictures.classList.contains("member-pictures--pair")).toBe(true);
    const tiles = [...pictures.children];
    expect(tiles).toHaveLength(2);
    expect(tiles.map((tile) => tile.textContent)).toEqual(["A", "G"]);
  });

  it("keeps one line under the name: a state replaces the preview", () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const { view, setState } = mountRoster({
      bots: [space.bot, space.otherBot],
      chats: [space.chat, space.otherChat],
      activeChat: space.chat,
      statuses: { h2: "working" },
    });

    const working = botRow(view.container, "b2");
    expect(botStateText(working)).toBe("Working");
    expect(working.textContent).not.toContain("Start a Chat with Quill");

    const idle = botRow(view.container, "b1");
    expect(botStateText(idle)).toBe("");
    expect(idle.textContent).toContain("Start a Chat with Scout");

    flush(() =>
      setState((draft) => {
        draft.statuses = { h2: "idle" };
      }),
    );
    expect(botStateText(working)).toBe("");
    expect(working.textContent).toContain("Start a Chat with Quill");
  });

  it("shows Waiting over Working over Unread, and the reason the row waits", () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const { view, setState } = mountRoster({
      bots: [space.bot, space.otherBot],
      chats: [space.chat, space.otherChat],
      activeChat: space.chat,
      statuses: { h2: "working" },
    });

    const quill = () => botRow(view.container, "b2");
    expect(botStateText(quill())).toBe("Working");
    expect(avatarElement(quill()).className).toContain("bav--working");
    expect(avatarElement(quill()).className).toContain("bav--md");

    // Unread + Working: Working keeps the status line while the avatar carries unread.
    flush(() => {
      setState((draft) => {
        draft.unread = { h2: true };
        draft.previews = {
          h2: {
            text: "an answer",
            at: "2026-01-01T09:30:00.000Z",
            file: false,
            card: false,
          },
        };
      });
    });
    expect(botStateText(quill())).toBe("Working");
    expect(avatarElement(quill()).className).toContain("bav--unread");

    // Waiting outranks both and names what waits.
    flush(() => {
      setState((draft) => {
        draft.statuses = { h2: "waiting" };
        draft.attention = [approvalEntry(space.otherChat, "Quill", "r2", "printf hi > a.txt")];
      });
    });
    expect(botStateText(quill())).toBe("Waiting on you: Shell command · printf hi > a.txt");
    expect(avatarElement(quill()).className).toContain("bav--waiting");

    // Run ends: only unread remains, showing preview + unread dot.
    flush(() => {
      setState((draft) => {
        draft.statuses = { h2: "idle" };
        draft.attention = [];
      });
    });
    expect(botStateText(quill())).toBe("");
    expect(quill().getAttribute("data-unread")).toBe("true");
    expect(quill().textContent).toContain("an answer");
    expect(avatarElement(quill()).className).toContain("bav--unread");
    expect(avatarElement(quill()).querySelector("span:last-child")).toBeTruthy();
  });

  it("carries the waiting state from the attention list", () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const { view, setState } = mountRoster({
      bots: [space.bot],
      chats: [space.chat],
      activeChat: space.chat,
    });
    flush(() =>
      setState((draft) => {
        draft.attention = [approvalEntry(space.chat, "Scout", "r2", "printf hi > a.txt")];
      }),
    );
    const scout = botRow(view.container, "b1");
    expect(botStateText(scout)).toBe("Waiting on you: Shell command · printf hi > a.txt");
    expect(avatarElement(scout).className).toContain("bav--waiting");
  });

  it("shows the unified waiting summary on Group rows without mirroring it on the Bot row", () => {
    const summon: SummonAttentionItem = {
      summon: "s1",
      message: "m1",
      conversation: "g1",
      conversation_kind: "group",
      thread: "t1",
      bot: "b1",
      run: "r1",
      kind: "decision",
      reason: "Pick a rollout",
      users: [],
      tasks: [],
      waiting_on: "u1",
      created_at: "2026-01-01T09:00:00.000Z",
      seq: "1",
    };
    const taskRequest: TaskRequestAttentionItem = {
      task: "tk1",
      board: "g1",
      conversation_kind: "group",
      board_name: "Launch",
      thread: "t2",
      title: "Sync files",
      kind: "failed",
      state: "in_progress",
      reason: "Network down",
      bot: "b1",
      waiting_on: "u1",
      created_at: "2026-01-01T09:00:00.000Z",
      seq: "2",
    };
    const { view, setState } = mountRoster({
      groups: [groupFixture()],
      attentionSummons: [summon],
      attentionTaskRequests: [taskRequest],
    });
    const groupRow = groupItem(view.container, "g1");
    expect(groupRow.textContent).toContain("2 pending");
    expect(groupRow.querySelector("[data-roster-dot]")?.getAttribute("data-roster-dot")).toBe(
      "waiting",
    );
    const bot = botRow(view.container, "b1");
    expect(botStateText(bot)).toBe("");
    expect(bot.querySelector("[data-roster-dot]")).toBeNull();

    flush(() =>
      setState((draft) => {
        draft.attentionTaskRequests = [];
      }),
    );
    expect(groupRow.textContent).toContain("@you · Decision");
    expect(groupRow.querySelector("[data-roster-dot]")?.getAttribute("data-roster-dot")).toBe(
      "waiting",
    );
    expect(view.container.querySelector("[data-attention-inbox]")).toBeTruthy();
    expect(view.container.querySelector("[data-attention-count]")?.textContent).toBe("1");
  });

  it("shows a Board waiting summary and keeps muted rows readable without a dot or inbox entry", () => {
    const request: TaskRequestAttentionItem = {
      task: "tk1",
      board: "board1",
      conversation_kind: "board",
      board_name: "Launch Board",
      thread: "t1",
      title: "Sync files",
      kind: "failed",
      state: "in_progress",
      reason: "Network down",
      bot: "b1",
      waiting_on: "u1",
      created_at: "2026-01-01T09:00:00.000Z",
      seq: "1",
    };
    const { view } = mountRoster({
      boards: [boardOf({ board: "board1", name: "Launch Board" })],
      attentionTaskRequests: [request],
    });
    const boardRow = view.container.querySelector<HTMLElement>('[data-board-row="board1"]');
    if (!boardRow) throw new Error("no board row");
    expect(boardRow.textContent).toContain("Failed");
    expect(boardRow.querySelector("[data-roster-dot]")?.getAttribute("data-roster-dot")).toBe(
      "danger",
    );

    cleanup();
    document.body.replaceChildren();
    const muted = mountRoster({
      groups: [groupFixture()],
      waitingRequests: 0,
      attentionSummons: [
        {
          summon: "s1",
          message: "m1",
          conversation: "g1",
          conversation_kind: "group",
          thread: "t1",
          bot: "b1",
          run: "r1",
          kind: "decision",
          reason: "Pick",
          users: [],
          tasks: [],
          waiting_on: "u1",
          created_at: "2026-01-01T09:00:00.000Z",
          seq: "1",
        },
      ],
      notificationMuted: (scope) => scope.kind === "group" && scope.group === "g1",
    });
    const mutedRow = groupItem(muted.view.container, "g1");
    expect(mutedRow.querySelector("button")?.classList.contains("is-muted")).toBe(true);
    expect(mutedRow.textContent).toContain("@you · Decision");
    expect(mutedRow.querySelector("[data-roster-muted]")).toBeTruthy();
    expect(mutedRow.querySelector("[data-roster-dot]")).toBeNull();
    expect(muted.view.container.querySelector("[data-attention-inbox]")).toBeNull();
  });

  it("hides the Inbox when the Space is muted and waitingRequests is omitted", () => {
    const { view } = mountRoster({
      groups: [groupFixture()],
      attentionSummons: [
        {
          summon: "s1",
          message: "m1",
          conversation: "g1",
          conversation_kind: "group",
          thread: "t1",
          bot: "b1",
          run: "r1",
          kind: "decision",
          reason: "Pick",
          users: [],
          tasks: [],
          waiting_on: "u1",
          created_at: "2026-01-01T09:00:00.000Z",
          seq: "1",
        },
      ],
      notificationMuted: (scope) => scope.kind === "space",
    });
    expect(view.container.querySelector("[data-attention-inbox]")).toBeNull();
    expect(view.container.querySelector("[data-attention-count]")).toBeNull();
  });

  it("lights a Bot row for a soft summon in its own private Chat only", () => {
    const fake = createFakeSpace();
    const space = fake.space;
    const chatSummon: SummonAttentionItem = {
      summon: "s-chat",
      message: "m-chat",
      conversation: "h1",
      conversation_kind: "chat",
      thread: null,
      bot: "b1",
      run: "r1",
      kind: "decision",
      reason: "Pick a rollout",
      users: [],
      tasks: [],
      waiting_on: "u1",
      created_at: "2026-01-01T09:00:00.000Z",
      seq: "1",
    };
    const groupSummon: SummonAttentionItem = {
      ...chatSummon,
      summon: "s-group",
      conversation: "g1",
      conversation_kind: "group",
      thread: "t1",
      bot: "b2",
    };
    const { view } = mountRoster({
      bots: [space.bot, space.otherBot],
      chats: [space.chat, space.otherChat],
      activeChat: space.chat,
      groups: [groupFixture()],
      attentionSummons: [chatSummon, groupSummon],
    });
    const scout = botRow(view.container, "b1");
    expect(botStateText(scout)).toContain("Pick a rollout");
    expect(avatarElement(scout).className).toContain("bav--waiting");
    expect(avatarElement(scout).querySelector(":scope > span")).toBeTruthy();
    const other = botRow(view.container, "b2");
    expect(botStateText(other)).toBe("");
    expect(avatarElement(other).querySelector(":scope > span")).toBeNull();
  });

  it("applies a Space mute to Bot, Group, and Board rows and hides the Inbox even for retryable failures", () => {
    const fake = createFakeSpace();
    const space = fake.space;
    const board = boardOf({ board: "board1", name: "Launch Board" });
    const outcome: BoardTaskOutcome = {
      board: "board1",
      board_name: "Launch Board",
      task: "t-fail",
      thread: "th1",
      title: "Retry me",
      state: "failed",
      result_hint: "Connection interrupted",
      files: [],
      pages: [],
      at: "2026-01-01T09:00:00.000Z",
      seq: "10",
    };
    const { view } = mountRoster({
      bots: [space.bot, space.otherBot],
      chats: [space.chat, space.otherChat],
      activeChat: space.chat,
      groups: [groupFixture()],
      boards: [board],
      attentionSummons: [
        {
          summon: "s-chat",
          message: "m-chat",
          conversation: "h1",
          conversation_kind: "chat",
          thread: null,
          bot: "b1",
          run: "r1",
          kind: "decision",
          reason: "Pick a rollout",
          users: [],
          tasks: [],
          waiting_on: "u1",
          created_at: "2026-01-01T09:00:00.000Z",
          seq: "1",
        },
        {
          summon: "s-group",
          message: "m-group",
          conversation: "g1",
          conversation_kind: "group",
          thread: "t1",
          bot: "b1",
          run: "r2",
          kind: "decision",
          reason: "Pick",
          users: [],
          tasks: [],
          waiting_on: "u1",
          created_at: "2026-01-01T09:00:00.000Z",
          seq: "2",
        },
      ],
      attentionTaskRequests: [
        {
          task: "t-board",
          board: "board1",
          conversation_kind: "board",
          board_name: "Launch Board",
          thread: "th2",
          title: "Board task",
          kind: "failed",
          state: "in_progress",
          reason: "Network down",
          bot: "b1",
          waiting_on: "u1",
          created_at: "2026-01-01T09:00:00.000Z",
          seq: "3",
        },
      ],
      attentionGroups: projectAttentionGroups({
        entries: [],
        summons: [],
        taskRequests: [],
        outcomes: [outcome],
        boards: [board],
        groups: [],
        account: space.account as Account,
      }),
      notificationMuted: (scope) => scope.kind === "space",
      waitingRequests: 0,
    });

    const bot = botRow(view.container, "b1");
    expect(bot.classList.contains("is-muted")).toBe(true);
    expect(avatarElement(bot).querySelector(":scope > span")).toBeNull();
    expect(bot.querySelector('[role="img"][aria-label="Notifications muted"]')).toBeTruthy();
    const groupRow = groupItem(view.container, "g1");
    expect(groupRow.querySelector("button")?.classList.contains("is-muted")).toBe(true);
    expect(groupRow.querySelector("[data-roster-dot]")).toBeNull();
    expect(groupRow.querySelector('[role="img"][aria-label="Notifications muted"]')).toBeTruthy();
    const boardRow = view.container.querySelector<HTMLElement>('[data-board-row="board1"]');
    if (!boardRow) throw new Error("no board row");
    expect(boardRow.classList.contains("is-muted")).toBe(true);
    expect(boardRow.querySelector("[data-roster-dot]")).toBeNull();
    expect(boardRow.querySelector('[role="img"][aria-label="Notifications muted"]')).toBeTruthy();
    expect(view.container.querySelector("[data-attention-inbox]")).toBeNull();
  });

  it("gives the owner's Primary Bot working motion from the running tone, even while unread or drafting", () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const primary = { ...space.bot, primary: true };
    const { view, setState } = mountRoster({
      bots: [primary, space.otherBot],
      chats: [space.chat, space.otherChat],
      activeChat: space.chat,
      statuses: { h1: "working", h2: "working" },
    });
    const primaryRow = botRow(view.container, "b1");
    const ordinaryRow = botRow(view.container, "b2");
    expect(avatarElement(primaryRow).getAttribute("data-avatar-motion")).toBe("roster-work");
    expect(avatarElement(primaryRow).className).toContain("bav--working");
    // Only the owner's Primary Bot is a moving stage; an ordinary working row stays still.
    expect(avatarElement(ordinaryRow).getAttribute("data-avatar-motion")).toBeNull();
    expect(avatarElement(ordinaryRow).className).toContain("bav--working");

    // Unread + progress keep the working motion and the unread corner dot.
    flush(() =>
      setState((draft) => {
        draft.unread = { h1: true };
        draft.progress = { h1: { done: 1, total: 3 } };
      }),
    );
    expect(botStateText(primaryRow)).toBe("Working 1/3");
    expect(primaryRow.querySelector('[data-roster-state="working"]')).toBeTruthy();
    expect(avatarElement(primaryRow).className).toContain("bav--unread");
    expect(avatarElement(primaryRow).getAttribute("data-avatar-motion")).toBe("roster-work");

    // A draft replaces only the text line; the running fact keeps the motion.
    flush(() =>
      setState((draft) => {
        draft.drafts = { h1: "half typed" };
      }),
    );
    expect(primaryRow.textContent).toContain("half typed");
    expect(avatarElement(primaryRow).getAttribute("data-avatar-motion")).toBe("roster-work");
  });

  it("drops the Primary Bot's working motion when waiting takes over", () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const primary = { ...space.bot, primary: true };
    const { view, setState } = mountRoster({
      bots: [primary],
      chats: [space.chat],
      activeChat: space.chat,
      statuses: { h1: "working" },
    });
    const row = botRow(view.container, "b1");
    expect(avatarElement(row).getAttribute("data-avatar-motion")).toBe("roster-work");

    flush(() =>
      setState((draft) => {
        draft.statuses = { h1: "waiting" };
        draft.attention = [approvalEntry(space.chat, "Scout", "r2", "printf hi > a.txt")];
      }),
    );
    expect(botStateText(row)).toContain("Waiting");
    expect(avatarElement(row).getAttribute("data-avatar-motion")).toBeNull();
    expect(avatarElement(row).className).toContain("bav--waiting");
  });

  it("does not request working motion while the connection is uncertain", () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const primary = { ...space.bot, primary: true };
    const { view } = mountRoster({
      bots: [primary],
      chats: [space.chat],
      activeChat: space.chat,
      statuses: { h1: "working" },
      connectionUncertain: true,
    });
    const uncertainRow = botRow(view.container, "b1");
    expect(avatarElement(uncertainRow).getAttribute("data-avatar-motion")).toBeNull();
    expect(uncertainRow.querySelector('[data-roster-state="working"]')).toBeNull();
  });

  it("does not request working motion for a background preview with the same working text", () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const primary = { ...space.bot, primary: true };
    const backgroundChat = {
      ...space.chat,
      background: [{ subagent: "s1", title: "Research", status: "running", run: "sub1" }],
    } as Chat;
    const { view } = mountRoster({
      bots: [primary],
      chats: [backgroundChat],
      activeChat: space.chat,
      statuses: { h1: "idle" },
    });
    const backgroundRow = botRow(view.container, "b1");
    expect(backgroundRow.textContent).toContain("Working");
    expect(backgroundRow.querySelector("[data-roster-state]")).toBeNull();
    expect(avatarElement(backgroundRow).getAttribute("data-avatar-motion")).toBeNull();
  });

  it("does not request working motion for a non-owner Primary Bot", () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const foreignPrimary = { ...space.otherBot, primary: true, owner: "u2" };
    const { view } = mountRoster({
      bots: [foreignPrimary],
      chats: [space.otherChat],
      activeChat: space.otherChat,
      statuses: { h2: "working" },
    });
    expect(
      avatarElement(botRow(view.container, "b2")).getAttribute("data-avatar-motion"),
    ).toBeNull();
  });

  it("does not request working motion in a collapsed rail", () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const primary = { ...space.bot, primary: true };
    const { view } = mountRoster({
      bots: [primary],
      chats: [space.chat],
      activeChat: space.chat,
      statuses: { h1: "working" },
      collapsed: true,
    });
    expect(
      avatarElement(botRow(view.container, "b1")).getAttribute("data-avatar-motion"),
    ).toBeNull();
  });

  it("names a waiting credential request in the row", () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const { view, setState } = mountRoster({
      bots: [space.bot, space.otherBot],
      chats: [space.chat, space.otherChat],
      activeChat: space.chat,
      statuses: { h2: "waiting" },
      attention: [credentialEntry(space.otherChat, "Quill", "r2", "Site API key")],
    });
    const quill = () => botRow(view.container, "b2");
    expect(botStateText(quill())).toBe("Waiting on you: Site API key");

    flush(() => {
      setState((draft) => {
        draft.attention = [];
        draft.statuses = { h2: "working" };
      });
    });
    expect(botStateText(quill())).toBe("Working");
  });

  it("names the state in the reader's language", () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const { view } = mountRoster({
      bots: [space.bot, space.otherBot],
      chats: [space.chat, space.otherChat],
      activeChat: space.chat,
      statuses: { h2: "waiting" },
      attention: [approvalEntry(space.otherChat, "Quill", "r2", "printf hi > a.txt")],
    });
    flush(() => setLocale("zh-CN"));
    expect(botStateText(botRow(view.container, "b2"))).toBe("在等你：终端命令 · printf hi > a.txt");
    expect(botRow(view.container, "b1").textContent).toContain("和 Scout 打个招呼");
  });

  it("previews the Primary Bot beside its card without leaving the Chat", async () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const primary = { ...space.otherBot, primary: true };
    const { view, spies } = mountRoster({
      bots: [primary, space.bot],
      chats: [space.otherChat, space.chat],
      activeChat: space.chat,
      previews: {
        h2: {
          text: "The report is ready.",
          at: "2026-01-01T09:30:00.000Z",
          file: false,
          card: false,
        },
      },
    });

    const primaryItem = view.container.querySelector<HTMLElement>('[data-bot-item="b2"]');
    const primaryRow = botRow(view.container, "b2");
    if (!primaryItem) throw new Error("missing primary bot item");

    // Reverse Tab can reach More before the main button without opening peek.
    const more = within(primaryItem).getByRole("button", { name: "Actions for Quill" });
    flush(() => more.focus());
    expect(document.activeElement).toBe(more);
    expect(screen.queryByRole("dialog", { name: "Quill" })).toBeNull();

    // Keyboard focus reveals the preview immediately without switching Chats.
    flush(() => primaryRow.focus());
    const peek = await waitFor(() => screen.getByRole("dialog", { name: "Quill" }));
    expect(peek.textContent).toContain("Quill");
    expect(peek.textContent).toContain("The report is ready.");
    expect(botRow(view.container, "b1").getAttribute("aria-current")).toBe("page");
    expect(primaryRow.getAttribute("aria-current")).toBeNull();

    // Escape from inside the preview restores focus to the anchor row.
    const openChatBtn = within(peek).getByRole("button", { name: "Open Chat with Quill" });
    flush(() => openChatBtn.focus());
    flush(() => fireEvent.keyDown(openChatBtn, { key: "Escape" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Quill" })).toBeNull());
    expect(document.activeElement).toBe(primaryRow);

    // Tab steps into the portaled preview; Shift+Tab returns; Tab off last control closes it.
    await Promise.resolve();
    primaryRow.blur();
    flush(() => primaryRow.focus());
    const reopened = await waitFor(() => screen.getByRole("dialog", { name: "Quill" }));
    flush(() => fireEvent.keyDown(primaryRow, { key: "Tab" }));
    const peekBody = within(reopened).getByRole("button", { name: "Open Chat with Quill" });
    expect(document.activeElement).toBe(peekBody);
    flush(() => fireEvent.keyDown(peekBody, { key: "Tab", shiftKey: true }));
    expect(document.activeElement).toBe(primaryRow);
    flush(() => peekBody.focus());
    const peekMore = within(reopened).getByRole("button", { name: "Actions for Quill" });
    flush(() => peekMore.focus());
    expect(document.activeElement).toBe(peekMore);
    flush(() => fireEvent.keyDown(peekMore, { key: "Tab" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Quill" })).toBeNull());
    expect(document.activeElement).toBe(primaryRow);
    await Promise.resolve();

    // Scrolling the roster list closes the preview.
    primaryRow.blur();
    flush(() => primaryRow.focus());
    await waitFor(() => expect(screen.getByRole("dialog", { name: "Quill" })).toBeTruthy());
    const list = within(view.container).getByRole("navigation", {
      name: "Primary navigation",
    }).firstElementChild as HTMLElement;
    flush(() => fireEvent.scroll(list));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Quill" })).toBeNull());

    // Hover waits for a settle before showing.
    primaryRow.blur();
    flush(() => fireEvent.pointerEnter(primaryItem, { pointerType: "mouse" }));
    expect(screen.queryByRole("dialog", { name: "Quill" })).toBeNull();
    const hovered = await waitFor(() => screen.getByRole("dialog", { name: "Quill" }));

    // Clicking the preview body opens the Primary Bot's Chat.
    flush(() =>
      fireEvent.click(within(hovered).getByRole("button", { name: "Open Chat with Quill" })),
    );
    expect(spies.onChat).toHaveBeenCalledWith(space.otherChat, undefined);
    await waitFor(() => expect(primaryRow.getAttribute("aria-current")).toBe("page"));

    // While the Primary Bot's Chat is active, focusing it shows no preview.
    primaryRow.blur();
    flush(() => primaryRow.focus());
    await drain();
    expect(screen.queryByRole("dialog", { name: "Quill" })).toBeNull();
  });

  it("keeps a waiting Primary Bot's state visible under its name", () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const primary = { ...space.bot, primary: true };
    const { view } = mountRoster({
      bots: [primary],
      chats: [space.chat],
      activeChat: space.chat,
      statuses: { h1: "waiting" },
      attention: [approvalEntry(space.chat, "Scout", "r1", "printf hi > a.txt")],
    });
    const card = botRow(view.container, "b1");
    expect(card.classList.contains("roster__row--primary")).toBe(true);
    const state = card.querySelector<HTMLElement>('[data-roster-state="waiting"]');
    if (!state) throw new Error("the Primary Bot card names no state");
    expect(state.textContent).toContain("Waiting");
    expect(state.classList.contains("sr-only")).toBe(false);
    expect(card.textContent).not.toContain("Start a Chat with Scout");
  });
});

describe("Roster account menu, Get the app, and mobile New Bot sheet", () => {
  it("closes the account menu with Escape and gives focus back to its button", async () => {
    const { view } = mountRoster();
    const trigger = within(view.container).getByRole("button", { name: "Account menu for Ada" });
    flush(() => fireEvent.click(trigger));

    const menu = await waitFor(() => screen.getByRole("menu", { name: "Account menu" }));
    expect(menu.textContent).toContain("Ada");
    expect(menu.textContent).toContain("Space Owner");
    expect(trigger.getAttribute("aria-expanded")).toBe("true");

    const items = within(menu).getAllByRole("menuitem");
    const first = items[0] as HTMLElement;
    const second = items[1] as HTMLElement;
    await waitFor(() => expect(document.activeElement).toBe(first));
    flush(() => fireEvent.keyDown(first, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(second);
    flush(() => fireEvent.keyDown(second, { key: "ArrowUp" }));
    expect(document.activeElement).toBe(first);

    flush(() => fireEvent.keyDown(first, { key: "Escape" }));
    await waitFor(() => expect(screen.queryByRole("menu", { name: "Account menu" })).toBeNull());
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(document.activeElement).toBe(trigger);
  });

  it("closes the account menu on a press outside it", async () => {
    const { view } = mountRoster();
    const trigger = within(view.container).getByRole("button", { name: "Account menu for Ada" });
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(screen.getByRole("menu", { name: "Account menu" })).toBeTruthy());

    fireEvent.pointerDown(document.body);
    await waitFor(() => expect(screen.queryByRole("menu", { name: "Account menu" })).toBeNull());
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
  });

  it("dismisses the menu when keyboard focus moves on to the Chat list controls", async () => {
    const { view } = mountRoster();
    const trigger = within(view.container).getByRole("button", { name: "Account menu for Ada" });
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.activeElement?.getAttribute("role")).toBe("menuitem"));

    const next = within(view.container).getByRole("button", { name: "New" });
    next.focus();
    await waitFor(() => expect(trigger.getAttribute("aria-expanded")).toBe("false"));
    expect(document.activeElement).toBe(next);
  });

  it("keeps a Local Space's account menu to Get the app and Sign out", async () => {
    const { view } = mountRoster(
      { consoleLinks: null },
      { deployment: { deployment_mode: "local", address_mode: "single_origin" } },
    );
    flush(() =>
      fireEvent.click(within(view.container).getByRole("button", { name: "Account menu for Ada" })),
    );
    const menu = await waitFor(() => screen.getByRole("menu", { name: "Account menu" }));
    expect(
      within(menu)
        .getAllByRole("menuitem")
        .map((item) => item.textContent?.trim()),
    ).toEqual(["Get the app", "Sign out"]);
  });

  it("offers Get the app above Sign out when the Deployment serves an installer", async () => {
    const { view } = mountRoster(
      {},
      {
        deployment: {
          client_downloads: {
            source: "hosted",
            releases_url: "https://neha.test/downloads/releases",
            macos_arm64: "https://neha.test/downloads/Neha-2026.12.1-mac-arm64.dmg",
          },
        },
      },
    );
    const accountTrigger = within(view.container).getByRole("button", {
      name: "Account menu for Ada",
    });
    flush(() => fireEvent.click(accountTrigger));
    const menu = await waitFor(() => screen.getByRole("menu", { name: "Account menu" }));
    const labels = within(menu)
      .getAllByRole("menuitem")
      .map((item) => item.textContent?.trim() ?? "");
    expect(labels.indexOf("Get the app")).toBe(0);
    expect(labels.indexOf("Get the app")).toBe(labels.indexOf("Sign out") - 1);
    expect(screen.queryByRole("dialog")).toBeNull();

    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "Get the app" })));
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    await waitFor(() => expect(screen.queryByRole("menu", { name: "Account menu" })).toBeNull());
    expect(
      dialog.querySelector<HTMLAnchorElement>(
        'a[href="https://neha.test/downloads/Neha-2026.12.1-mac-arm64.dmg"]',
      ),
    ).toBeTruthy();

    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    // The ambient desktop footer icon opens the same shared Get the app dialog.
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Get the app" })));
    await waitFor(() => expect(screen.getByRole("dialog")).toBeTruthy());
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close" })));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("keeps the account menu without Get the app when the Deployment offers nothing to install", async () => {
    const { view } = mountRoster({}, { deployment: { client_downloads_disabled: true } });
    flush(() =>
      fireEvent.click(within(view.container).getByRole("button", { name: "Account menu for Ada" })),
    );
    const menu = await waitFor(() => screen.getByRole("menu", { name: "Account menu" }));
    expect(
      within(menu)
        .getAllByRole("menuitem")
        .map((item) => item.textContent?.trim()),
    ).not.toContain("Get the app");
  });

  it("keeps the New Bot sheet while its create is on its way", async () => {
    const { view, space } = mountRoster(
      { bots: [], chats: [], activeChat: null, mobile: true },
      { width: 390 },
    );
    const plus = within(view.container).getByRole("button", { name: "New" });
    flush(() => fireEvent.click(plus));
    flush(() => fireEvent.click(screen.getByRole("menuitem", { name: "New Bot" })));

    const sheet = await waitFor(() => screen.getByRole("dialog", { name: "New Bot" }));
    const nameInput = within(sheet).getByRole<HTMLInputElement>("textbox", { name: "Name" });
    const createBtn = within(sheet).getByRole<HTMLButtonElement>("button", { name: "Create Bot" });
    flush(() => fireEvent.input(nameInput, { target: { value: "Nova" } }));
    await waitFor(() => expect(createBtn.disabled).toBe(false));

    space.refuse.bot_create = new ProtocolError("failed_precondition", "connect a Provider first");
    space.holdCreates();
    flush(() => fireEvent.click(createBtn));
    await waitFor(() => expect(space.asked).toContain("bot_create"));

    vi.useFakeTimers();
    try {
      fireEvent.keyDown(document, { key: "Escape" });
      await vi.advanceTimersByTimeAsync(50);
    } finally {
      vi.useRealTimers();
    }
    expect(screen.getByRole("dialog", { name: "New Bot" })).toBeTruthy();

    space.releaseCreates();
    await waitFor(() => expect(within(sheet).getByRole("alert")).toBeTruthy());

    fireEvent.keyDown(document, { key: "Escape" });
    const confirmation = await screen.findByRole("alertdialog");
    expect(nameInput.value).toBe("Nova");
    flush(() => fireEvent.click(within(confirmation).getByRole("button", { name: "Discard" })));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "New Bot" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(view.container).getByRole("button", { name: "New" }),
      ),
    );
  });
});
