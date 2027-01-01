// The solo Primary Bot home: the three-state derivation, the 1a stage and
// dock, the 1b hero, desktop 1a, state precedence, and the shared row menu.
import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createStore, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  AttentionEntry,
  BoardView,
  Bot,
  Chat,
  Commands,
  Computer,
  Group,
  Preview,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { timeOfDay } from "@/shared/lib/format";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import { deploymentConfigOf } from "@/test/builders";
import { createFakeSpace, type FakeSpaceInstance } from "@/test/fakeSpace";
import Roster from "./Roster";
import { type FlatRosterProps, rosterPorts } from "./Roster.testkit";

function groupFixture(overrides: Partial<Group> = {}): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }],
    status: "idle",
    active_runs: [],
    ...overrides,
  };
}

function boardFixture(overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: "board1",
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

function approvalEntry(chat: Chat, overrides: Partial<AttentionEntry> = {}): AttentionEntry {
  return {
    kind: "approval",
    approval: {
      approval: "a1",
      run: "r1",
      bot: chat.bot,
      chat: chat.id,
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi",
      reason: "first_use_local",
      rule: null,
    },
    conversation: chat,
    bot: chat.bot,
    botName: "Scout",
    detail: "printf hi",
    ...overrides,
  } as AttentionEntry;
}

function mountSolo(
  overrides: Partial<FlatRosterProps> = {},
  options: { mobile?: boolean; account?: Account; width?: number } = {},
) {
  const fake: FakeSpaceInstance = createFakeSpace();
  const { space } = fake;
  const commands = fake.createCommands() as unknown as Commands;
  const mobile = options.mobile ?? true;
  stubMatchMedia({ width: options.width ?? (mobile ? 390 : 1024), theme: "light" });
  const primary: Bot = { ...space.bot, primary: true };
  const onChat = vi.fn();
  const onGroup = vi.fn();
  const onWrite = vi.fn();
  const onStart = vi.fn();
  const onOpenModelsSettings = vi.fn();
  const onOpenPersonalModelsSettings = vi.fn();
  const [state, setState] = createStore<FlatRosterProps>({
    account: options.account ?? (space.account as Account),
    bots: [primary],
    users: space.users,
    chats: [space.chat],
    groups: [],
    boards: [],
    archivedBoards: [],
    activeChat: null,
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
    mobile,
    collapsed: false,
    commands,
    deployment: deploymentConfigOf({
      deployment_mode: "standalone",
      address_mode: "single_origin",
    }),
    onDetails: vi.fn(),
    onDelete: vi.fn(),
    onCreateBot: vi.fn(async () => null),
    onChat,
    onGroup,
    onWrite,
    onStart,
    onNameBot: vi.fn(),
    onSearch: vi.fn(),
    searchOpen: false,
    newBotRequest: 0,
    onSettings: vi.fn(),
    onOpenModelsSettings,
    onOpenPersonalModelsSettings,
    onSignOut: vi.fn(),
    notificationBusy: () => false,
    notificationMuted: () => false,
    onNotificationMute: async () => true,
    ...overrides,
  });
  const view = render(() => <Roster {...rosterPorts(state)} />);
  flush();
  return {
    fake,
    space,
    primary,
    view,
    state,
    setState,
    spies: {
      onChat,
      onGroup,
      onWrite,
      onStart,
      onOpenModelsSettings,
      onOpenPersonalModelsSettings,
    },
  };
}

function aside(view: ReturnType<typeof render>): HTMLElement {
  const found = view.container.querySelector<HTMLElement>("aside#bot-roster");
  if (!found) throw new Error("no roster aside");
  return found;
}

function ancestorWithClass(element: Element, className: string): HTMLElement | null {
  for (let node = element.parentElement; node !== null; node = node.parentElement) {
    if (node.classList.contains(className)) return node;
  }
  return null;
}

function avatarOf(row: Element): HTMLElement {
  const found = row.querySelector<HTMLElement>("[data-avatar-engine]");
  if (!found) throw new Error("no avatar in row");
  return found;
}

function stage(view: ReturnType<typeof render>, name = "Scout"): HTMLButtonElement {
  return within(aside(view)).getByRole<HTMLButtonElement>("button", {
    name: `${t("roster.openChat")} · ${name}`,
  });
}

function primaryRow(view: ReturnType<typeof render>): HTMLButtonElement | null {
  return aside(view).querySelector<HTMLButtonElement>('[data-bot-row="b1"]');
}

function soloStatus(view: ReturnType<typeof render>): HTMLElement | null {
  return aside(view).querySelector<HTMLElement>("[data-solo-state]");
}

function dockEntry(view: ReturnType<typeof render>): HTMLButtonElement | null {
  return aside(view).querySelector<HTMLButtonElement>("[data-solo-entry]");
}

function setupButton(view: ReturnType<typeof render>): HTMLButtonElement | null {
  return aside(view).querySelector<HTMLButtonElement>("[data-solo-setup]");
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

describe("the solo home's three states", () => {
  it("shows the phone 1a canvas, lane, stage, and write dock for one owned Primary Bot", () => {
    const { view, primary } = mountSolo({ previews: { h1: null } });
    expect(aside(view).classList.contains("roster--solo-primary")).toBe(true);
    expect(aside(view).classList.contains("roster--solo-with-containers")).toBe(false);
    const canvas = ancestorWithClass(stage(view), "roster__solo-canvas");
    expect(canvas).toBeTruthy();
    expect(ancestorWithClass(stage(view), "roster__solo-lane")).toBeTruthy();
    const entry = dockEntry(view);
    expect(entry).toBeTruthy();
    expect(ancestorWithClass(entry!, "roster__solo-dock")).toBeTruthy();
    expect(entry?.textContent).toContain(t("chat.placeholder", { name: primary.name }));
    expect(entry?.getAttribute("contenteditable")).toBeNull();
    expect(entry?.tagName).toBe("BUTTON");
    expect(avatarOf(stage(view))).toBeTruthy();
    expect(stage(view).textContent).toContain(primary.name);
  });

  it("moves to phone 1b when an active or archived Group or Board exists, without the dock", () => {
    const activeGroup = mountSolo({ groups: [groupFixture()] });
    expect(aside(activeGroup.view).classList.contains("roster--solo-with-containers")).toBe(true);
    expect(aside(activeGroup.view).classList.contains("roster--solo-primary")).toBe(false);
    expect(dockEntry(activeGroup.view)).toBeNull();
    expect(ancestorWithClass(stage(activeGroup.view), "roster__solo-lane")).toBeTruthy();
    const groupRow = activeGroup.view.container.querySelector('[data-group-row="g1"]');
    expect(groupRow).toBeTruthy();
    expect(ancestorWithClass(groupRow!, "roster__entries")).toBeTruthy();
    cleanup();

    const archivedGroup = mountSolo({ groups: [groupFixture({ archived: true })] });
    expect(aside(archivedGroup.view).classList.contains("roster--solo-with-containers")).toBe(true);
    cleanup();

    const board = mountSolo({ boards: [boardFixture()] });
    expect(aside(board.view).classList.contains("roster--solo-with-containers")).toBe(true);
    cleanup();

    const archivedBoard = mountSolo({
      archivedBoards: [boardFixture({ archived: true })],
    });
    expect(aside(archivedBoard.view).classList.contains("roster--solo-with-containers")).toBe(true);
  });

  it("returns to the v2 roster when a second Bot arrives and leaves when the last one goes", () => {
    const { view, setState, space, primary } = mountSolo();
    expect(aside(view).classList.contains("roster--solo-primary")).toBe(true);

    flush(() => {
      setState((draft) => {
        draft.bots = [primary, { ...space.otherBot }];
        draft.chats = [space.chat, space.otherChat];
      });
    });
    expect(aside(view).classList.contains("roster--solo-primary")).toBe(false);
    expect(aside(view).classList.contains("roster--solo-with-containers")).toBe(false);
    expect(ancestorWithClass(primaryRow(view)!, "roster__solo-canvas")).toBeNull();
    expect(aside(view).querySelectorAll("[data-bot-row]")).toHaveLength(2);

    flush(() => {
      setState((draft) => {
        draft.bots = [primary];
        draft.chats = [space.chat];
      });
    });
    expect(aside(view).classList.contains("roster--solo-primary")).toBe(true);
    expect(ancestorWithClass(primaryRow(view)!, "roster__solo-canvas")).toBeTruthy();
  });

  it("does not treat a shared Bot push as solo, and falls back when the shared Bot leaves", () => {
    const { view, setState, space, primary } = mountSolo();
    flush(() => {
      setState((draft) => {
        draft.bots = [primary, space.sharedBot];
      });
    });
    expect(aside(view).classList.contains("roster--solo-primary")).toBe(false);
    expect(aside(view).querySelectorAll("[data-bot-row]").length).toBeGreaterThanOrEqual(2);

    flush(() =>
      setState((draft) => {
        draft.bots = [primary];
      }),
    );
    expect(aside(view).classList.contains("roster--solo-primary")).toBe(true);
  });

  it("keeps the 1b hero through archive and returns to 1a after the last container goes", () => {
    const { view, setState } = mountSolo();
    flush(() =>
      setState((draft) => {
        draft.groups = [groupFixture()];
      }),
    );
    expect(aside(view).classList.contains("roster--solo-with-containers")).toBe(true);

    flush(() =>
      setState((draft) => {
        draft.groups = [groupFixture({ archived: true })];
      }),
    );
    expect(aside(view).classList.contains("roster--solo-with-containers")).toBe(true);

    flush(() =>
      setState((draft) => {
        draft.groups = [];
      }),
    );
    expect(aside(view).classList.contains("roster--solo-primary")).toBe(true);

    flush(() =>
      setState((draft) => {
        draft.boards = [boardFixture()];
      }),
    );
    expect(aside(view).classList.contains("roster--solo-with-containers")).toBe(true);

    flush(() => {
      setState((draft) => {
        draft.boards = [];
        draft.archivedBoards = [boardFixture({ archived: true })];
      });
    });
    expect(aside(view).classList.contains("roster--solo-with-containers")).toBe(true);

    flush(() =>
      setState((draft) => {
        draft.archivedBoards = [];
      }),
    );
    expect(aside(view).classList.contains("roster--solo-primary")).toBe(true);
  });

  it("treats unknown container data, a failed read, and the collapsed rail as not solo", () => {
    const unknown = mountSolo({ groups: undefined, boards: undefined, archivedBoards: undefined });
    expect(aside(unknown.view).classList.contains("roster--solo-primary")).toBe(false);
    expect(aside(unknown.view).classList.contains("roster--solo-with-containers")).toBe(false);
    cleanup();

    const failed = mountSolo({ readFailed: true });
    expect(aside(failed.view).classList.contains("roster--solo-primary")).toBe(false);
    expect(within(aside(failed.view)).getByRole("button", { name: t("boot.retry") })).toBeTruthy();
    cleanup();

    const collapsed = mountSolo({}, { mobile: false });
    collapsed.setState((draft) => {
      draft.collapsed = true;
    });
    flush();
    expect(aside(collapsed.view).classList.contains("roster--solo-primary")).toBe(false);
  });

  it("does not enter solo when a retained unusable Chat or a Primary owned by someone else exists", () => {
    const retained = mountSolo();
    flush(() =>
      retained.setState((draft) => {
        draft.chats = [{ ...retained.space.chat, bot_usable: false }];
      }),
    );
    expect(aside(retained.view).classList.contains("roster--solo-primary")).toBe(false);
    expect(aside(retained.view).classList.contains("roster--solo-with-containers")).toBe(false);
    expect(dockEntry(retained.view)).toBeNull();
    cleanup();

    const foreign = mountSolo();
    flush(() =>
      foreign.setState((draft) => {
        draft.bots = [{ ...foreign.space.bot, primary: true, owner: "u2" }];
      }),
    );
    expect(aside(foreign.view).classList.contains("roster--solo-primary")).toBe(false);
    expect(aside(foreign.view).classList.contains("roster--solo-with-containers")).toBe(false);
    expect(dockEntry(foreign.view)).toBeNull();
  });

  it("uses desktop 1a without a dock, and keeps desktop 1b/2 on the v2 list", () => {
    const desktop = mountSolo({}, { mobile: false, width: 1024 });
    expect(aside(desktop.view).classList.contains("roster--solo-primary")).toBe(true);
    expect(ancestorWithClass(stage(desktop.view), "roster__solo-canvas")).toBeTruthy();
    expect(dockEntry(desktop.view)).toBeNull();
    expect(setupButton(desktop.view)).toBeNull();
    cleanup();

    const containers = mountSolo({ groups: [groupFixture()] }, { mobile: false, width: 1024 });
    expect(aside(containers.view).classList.contains("roster--solo-primary")).toBe(false);
    expect(aside(containers.view).classList.contains("roster--solo-with-containers")).toBe(false);
    expect(ancestorWithClass(primaryRow(containers.view)!, "roster__solo-canvas")).toBeNull();
    expect(containers.view.container.querySelector('[data-group-row="g1"]')).toBeTruthy();
    cleanup();

    const two = mountSolo({}, { mobile: false, width: 1024 });
    flush(() => {
      two.setState((draft) => {
        draft.bots = [two.primary, { ...two.space.otherBot }];
        draft.chats = [two.space.chat, two.space.otherChat];
      });
    });
    expect(aside(two.view).classList.contains("roster--solo-primary")).toBe(false);
    expect(aside(two.view).querySelectorAll("[data-bot-row]")).toHaveLength(2);
  });
});

describe("the solo stage's one status and the dock's send gate", () => {
  it("shows the mapped waiting reason, keeps the warning dot, and opens the waiting card", () => {
    const fake = createFakeSpace();
    const entry = approvalEntry(fake.space.chat);
    const { view, space, spies } = mountSolo({ attention: [entry], previews: { h1: null } });
    const row = stage(view);
    const status = soloStatus(view);
    expect(status?.getAttribute("data-solo-state")).toBe("waiting");
    expect(status?.getAttribute("data-roster-state")).toBe("waiting");
    expect(status?.textContent).toBe(t("chat.waiting"));
    expect(avatarOf(row).classList.contains("bav--waiting")).toBe(true);
    expect(view.container.querySelector("[data-attention-inbox]")).toBeTruthy();
    // The dock stays the ordinary write entry, not an orange waiting mark.
    expect(dockEntry(view)?.textContent).toContain(t("chat.placeholder", { name: "Scout" }));
    flush(() => fireEvent.click(row));
    expect(spies.onChat).toHaveBeenCalledTimes(1);
    expect(spies.onChat).toHaveBeenCalledWith(space.chat, entry);
    expect(spies.onWrite).not.toHaveBeenCalled();
  });

  it("lets a real wait outrank a draft on the stage while the dock still echoes the draft", () => {
    const fake = createFakeSpace();
    const entry = approvalEntry(fake.space.chat);
    const { view, spies } = mountSolo({
      attention: [entry],
      drafts: { h1: "Draft text" },
      previews: { h1: null },
    });
    const status = soloStatus(view);
    expect(status?.getAttribute("data-solo-state")).toBe("waiting");
    expect(status?.textContent).toBe(t("chat.waiting"));
    expect(dockEntry(view)?.textContent).toContain(t("roster.draftPrefix"));
    expect(dockEntry(view)?.textContent).toContain("Draft text");
    flush(() => fireEvent.click(dockEntry(view)!));
    expect(spies.onWrite).toHaveBeenCalledTimes(1);
  });

  it.each([
    ["question", "chat.waiting.question"],
    ["credential", "chat.waiting.credential"],
    ["control_request", "chat.waiting.controlRequest"],
  ] as const)("maps a %s wait to its own solo copy", (kind, key) => {
    const fake = createFakeSpace();
    const chat = fake.space.chat;
    const entry =
      kind === "question"
        ? ({
            kind,
            question: { question: "q1", decision: null },
            conversation: chat,
            bot: chat.bot,
            botName: "Scout",
            detail: "Pick one",
          } as unknown as AttentionEntry)
        : kind === "credential"
          ? ({
              kind,
              request: {
                request: "v1",
                run: "r1",
                chat: chat.id,
                bot: chat.bot,
                kind: "secret",
                name: "site-key",
                label: "Site key",
                purpose: "Sign in",
                replace: null,
                saved: false,
                declined: false,
              },
              conversation: chat,
              bot: chat.bot,
              botName: "Scout",
              detail: "Site key",
            } as unknown as AttentionEntry)
          : ({
              kind,
              run: "r1",
              wait: { kind: "control_request", text: "Take the screen" },
              conversation: chat,
              bot: chat.bot,
              botName: "Scout",
              detail: "Take the screen",
            } as unknown as AttentionEntry);
    const { view } = mountSolo({ attention: [entry], previews: { h1: null } });
    expect(soloStatus(view)?.textContent).toBe(t(key));
    expect(soloStatus(view)?.getAttribute("data-solo-state")).toBe("waiting");
  });

  it("orders Draft over Running and Unread, echoes the draft in the dock, and opens writing once", () => {
    const { view, primary, spies } = mountSolo({
      drafts: { h1: "**Finish** the note" },
      statuses: { h1: "working" },
      progress: { h1: { done: 2, total: 4 } },
      unread: { h1: true },
      previews: {
        h1: { text: "Latest reply", at: "2026-01-01T09:30:00.000Z", file: false, card: false },
      },
    });
    const status = soloStatus(view);
    expect(status?.getAttribute("data-solo-state")).toBe("draft");
    expect(status?.textContent).toContain(t("roster.draftPrefix"));
    expect(status?.textContent).toContain("Finish the note");
    expect(view.container.querySelector("[data-roster-draft]")).toBeTruthy();
    // Draft outranks unread, so the avatar keeps no unread dot.
    expect(avatarOf(stage(view)).classList.contains("bav--unread")).toBe(false);
    expect(stage(view).classList.contains("is-unread")).toBe(false);
    const entry = dockEntry(view);
    expect(entry?.textContent).toContain(t("roster.draftPrefix"));
    expect(entry?.textContent).toContain("Finish the note");
    flush(() => fireEvent.click(entry!));
    expect(spies.onWrite).toHaveBeenCalledTimes(1);
    expect(spies.onWrite).toHaveBeenCalledWith(primary);
    expect(spies.onChat).not.toHaveBeenCalled();
  });

  it("shows trusted plan steps in the running line, handles the English singular, and keeps an unread corner", () => {
    const running = mountSolo({
      statuses: { h1: "working" },
      progress: { h1: { done: 2, total: 4 } },
      unread: { h1: true },
    });
    expect(soloStatus(running.view)?.getAttribute("data-solo-state")).toBe("running");
    expect(soloStatus(running.view)?.textContent).toBe(
      t("roster.solo.workingSteps", { done: 2, total: 4 }),
    );
    const runningClip = soloStatus(running.view)?.querySelector("span");
    expect(runningClip?.classList.contains("roster__solo-clip")).toBe(true);
    expect(runningClip?.textContent).toBe(t("roster.solo.workingSteps", { done: 2, total: 4 }));
    expect(soloStatus(running.view)?.classList.contains("roster__state--working")).toBe(true);
    expect(avatarOf(stage(running.view)).classList.contains("bav--unread")).toBe(true);
    cleanup();

    const one = mountSolo({
      statuses: { h1: "working" },
      progress: { h1: { done: 1, total: 1 } },
    });
    expect(soloStatus(one.view)?.textContent).toBe(
      t("roster.solo.workingSteps.one", { done: 1, total: 1 }),
    );
    expect(soloStatus(one.view)?.textContent).toBe("Working · 1/1 step");
    cleanup();

    const noProgress = mountSolo({ statuses: { h1: "working" } });
    expect(soloStatus(noProgress.view)?.textContent).toBe(t("group.directory.working"));
    cleanup();

    const zeroDone = mountSolo({
      statuses: { h1: "working" },
      progress: { h1: { done: 0, total: 4 } },
    });
    expect(soloStatus(zeroDone.view)?.textContent).toBe(t("group.directory.working"));
    cleanup();

    const uncertain = mountSolo({
      statuses: { h1: "working" },
      connectionUncertain: true,
      unread: { h1: true },
      previews: {
        h1: { text: "Latest reply", at: "2026-01-01T09:30:00.000Z", file: false, card: false },
      },
    });
    expect(soloStatus(uncertain.view)?.getAttribute("data-solo-state")).toBe("unread");
    expect(soloStatus(uncertain.view)?.classList.contains("roster__state--working")).toBe(false);
  });

  it("aligns the solo working motion with the running tone, not background text or an uncertain connection", () => {
    const working = mountSolo({ statuses: { h1: "working" }, previews: { h1: null } });
    expect(soloStatus(working.view)?.getAttribute("data-solo-state")).toBe("running");
    expect(avatarOf(stage(working.view)).getAttribute("data-avatar-motion")).toBe("roster-work");
    cleanup();

    const fake = createFakeSpace();
    const backgroundChat = {
      ...fake.space.chat,
      background: [{ subagent: "s1", title: "Research", status: "running", run: "sub1" }],
    } as Chat;
    const background = mountSolo({
      chats: [backgroundChat],
      statuses: {},
      previews: { h1: null },
    });
    expect(soloStatus(background.view)?.getAttribute("data-solo-state")).toBe("running");
    expect(avatarOf(stage(background.view)).getAttribute("data-avatar-motion")).toBeNull();
    cleanup();

    const uncertain = mountSolo({
      statuses: { h1: "working" },
      connectionUncertain: true,
      previews: { h1: null },
    });
    expect(soloStatus(uncertain.view)?.getAttribute("data-solo-state")).not.toBe("running");
    expect(avatarOf(stage(uncertain.view)).getAttribute("data-avatar-motion")).toBeNull();
  });

  it("shows an unread reply with time, reports unread to screen readers, and mutes the dot", () => {
    const previews: Record<string, Preview> = {
      h1: { text: "Latest reply", at: "2026-01-01T09:30:00.000Z", file: false, card: false },
    };
    const { view, primary } = mountSolo({ unread: { h1: true }, previews });
    const status = soloStatus(view);
    expect(status?.getAttribute("data-solo-state")).toBe("unread");
    expect(status?.textContent).toContain("Latest reply");
    expect(within(status!).getByText(timeOfDay("2026-01-01T09:30:00.000Z"))).toBeTruthy();
    expect(avatarOf(stage(view)).classList.contains("bav--unread")).toBe(true);
    expect(stage(view).getAttribute("aria-label")).toBe(
      `${t("roster.openChat")} · ${primary.name}`,
    );
    expect(stage(view).getAttribute("aria-description")).toContain(t("group.directory.unread"));
    cleanup();

    const muted = mountSolo({
      unread: { h1: true },
      previews,
      notificationMuted: (scope) => scope.kind === "bot",
    });
    expect(stage(muted.view).classList.contains("is-muted")).toBe(true);
    expect(avatarOf(stage(muted.view)).classList.contains("bav--unread")).toBe(true);
  });

  it("separates the model text priority from the dock's send gate", () => {
    const admin = mountSolo(
      {
        models: [],
        providers: [],
        drafts: { h1: "Draft text" },
        previews: { h1: null },
      },
      { account: { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } },
    );
    // Draft outranks the model text, but the dock cannot send: it opens Models.
    expect(soloStatus(admin.view)?.getAttribute("data-solo-state")).toBe("draft");
    expect(dockEntry(admin.view)).toBeNull();
    const setup = setupButton(admin.view);
    expect(setup?.textContent).toBe(t("chat.onboarding.openModels"));
    expect(setup?.classList.contains("roster__solo-setup")).toBe(true);
    flush(() => fireEvent.click(setup!));
    expect(admin.spies.onOpenModelsSettings).toHaveBeenCalledTimes(1);
    expect(admin.spies.onOpenPersonalModelsSettings).not.toHaveBeenCalled();
    // The avatar still opens the Chat and its in-chat onboarding.
    flush(() => fireEvent.click(stage(admin.view)));
    expect(admin.spies.onChat).toHaveBeenCalledTimes(1);
    cleanup();

    const modelOnly = mountSolo({ models: [], providers: [], previews: { h1: null } });
    const status = soloStatus(modelOnly.view);
    expect(status?.getAttribute("data-solo-state")).toBe("model");
    expect(status?.textContent).toBe(t("chat.onboarding.resumeTitle"));
    expect(status?.getAttribute("data-roster-state")).toBeNull();
    expect(avatarOf(stage(modelOnly.view)).classList.contains("bav--waiting")).toBe(true);
    expect(modelOnly.view.container.querySelector("[data-attention-inbox]")).toBeNull();
    expect(setupButton(modelOnly.view)?.textContent).toBe(t("chat.onboarding.openModels"));
    cleanup();

    const unavailable = mountSolo({
      models: [],
      providers: [
        { id: "v1", protocol: "chat_completions", base_url: "http://provider", vendor: null },
      ],
      previews: { h1: null },
    });
    expect(soloStatus(unavailable.view)?.getAttribute("data-solo-state")).toBe("model");
    cleanup();

    const member = mountSolo(
      {
        models: [],
        providers: [],
        previews: { h1: null },
        allowPersonalProviders: true,
      },
      { account: { id: "u1", display_name: "Ada", is_admin: false, role: "member" } },
    );
    const personalSetup = setupButton(member.view);
    expect(personalSetup).toBeTruthy();
    flush(() => fireEvent.click(personalSetup!));
    expect(member.spies.onOpenPersonalModelsSettings).toHaveBeenCalledTimes(1);
    expect(member.spies.onOpenModelsSettings).not.toHaveBeenCalled();
    cleanup();

    const blockedMember = mountSolo(
      {
        models: [],
        providers: [],
        previews: { h1: null },
        allowPersonalProviders: false,
      },
      { account: { id: "u1", display_name: "Ada", is_admin: false, role: "member" } },
    );
    expect(setupButton(blockedMember.view)).toBeNull();
    expect(dockEntry(blockedMember.view)).toBeNull();
    cleanup();

    // While the catalog is unknown, the model is not called not-ready.
    const loading = mountSolo({
      models: undefined,
      providers: undefined,
      previews: { h1: null },
    });
    expect(soloStatus(loading.view)?.getAttribute("data-solo-state")).toBe("idle");
    expect(setupButton(loading.view)).toBeNull();
    expect(dockEntry(loading.view)).toBeTruthy();
  });

  it("shows local computer offline without disabling the stage, but not hosted or uncertain", () => {
    const fake = createFakeSpace();
    const local = { ...fake.space.computer, online: false };
    const { view } = mountSolo({
      computers: [local],
      previews: { h1: null },
    });
    const status = soloStatus(view);
    expect(status?.getAttribute("data-solo-state")).toBe("offline");
    expect(status?.textContent).toBe(t("roster.solo.localComputerOffline"));
    const offlineClip = status?.querySelector("span");
    expect(offlineClip?.classList.contains("roster__solo-clip")).toBe(true);
    expect(offlineClip?.textContent).toBe(t("roster.solo.localComputerOffline"));
    expect(status?.querySelector("svg")).toBeTruthy();
    expect(avatarOf(stage(view)).classList.contains("bav--waiting")).toBe(false);
    expect(dockEntry(view)).toBeTruthy();
    expect(stage(view).disabled).toBe(false);
    cleanup();

    const hosted = mountSolo({
      computers: [{ ...local, kind: "hosted", online: false, asleep: true }],
      previews: { h1: null },
    });
    expect(soloStatus(hosted.view)?.getAttribute("data-solo-state")).toBe("idle");
    cleanup();

    const online = mountSolo({
      computers: [{ ...local, online: true }],
      previews: { h1: null },
    });
    expect(soloStatus(online.view)?.getAttribute("data-solo-state")).toBe("idle");
    cleanup();

    const uncertain = mountSolo({
      computers: [local],
      connectionUncertain: true,
      previews: { h1: null },
    });
    expect(soloStatus(uncertain.view)?.getAttribute("data-solo-state")).toBe("idle");
  });

  it("greets a confirmed empty Chat, but never mistakes a pending or failed preview for one", () => {
    const empty = mountSolo({ previews: { h1: null } });
    const greeting = soloStatus(empty.view);
    expect(greeting?.getAttribute("data-solo-state")).toBe("idle");
    expect(greeting?.getAttribute("data-solo-greeting")).toBe("true");
    expect(greeting?.textContent).toBe(t("chat.empty.greeting"));
    expect(within(greeting!).queryByText(timeOfDay("2026-01-01T09:30:00.000Z"))).toBeNull();
    cleanup();

    const pending = mountSolo({ previews: {} });
    expect(soloStatus(pending.view)?.getAttribute("data-solo-greeting")).toBeNull();
    expect(soloStatus(pending.view)?.textContent).toBe(t("roster.startChat", { name: "Scout" }));
    cleanup();

    const failed = mountSolo({ previews: { h1: { error: true } } });
    expect(soloStatus(failed.view)?.getAttribute("data-solo-greeting")).toBeNull();
    expect(soloStatus(failed.view)?.textContent).toBe(t("roster.openChat"));
    cleanup();

    const readFailed = mountSolo({ previews: { h1: null }, readFailed: true });
    expect(readFailed.view.container.querySelector("[data-solo-state]")).toBeNull();
    cleanup();

    const previews: Record<string, Preview> = {
      h1: { text: "Latest reply", at: "2026-01-01T09:30:00.000Z", file: false, card: false },
    };
    const history = mountSolo({ previews });
    const idle = soloStatus(history.view);
    expect(idle?.getAttribute("data-solo-state")).toBe("idle");
    expect(idle?.getAttribute("data-solo-greeting")).toBeNull();
    expect(idle?.textContent).toContain("Latest reply");
    expect(within(idle!).getByText(timeOfDay("2026-01-01T09:30:00.000Z"))).toBeTruthy();
  });
});

describe("the solo stage's shared gestures and accessible name", () => {
  it("opens the Chat on a tap, and keeps long press, right click, and keyboard menus", async () => {
    const { view, space, spies } = mountSolo({ previews: { h1: null } });
    const row = stage(view);
    flush(() => fireEvent.click(row));
    expect(spies.onChat).toHaveBeenCalledWith(space.chat, undefined);
    expect(spies.onWrite).not.toHaveBeenCalled();

    // Right click opens the shared row menu and Escape returns focus to the stage.
    flush(() => fireEvent.contextMenu(row, { button: 2 }));
    await waitFor(() => expect(document.querySelector("[data-bot-menu-panel]")).toBeTruthy());
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(document.querySelector("[data-bot-menu-panel]")).toBeNull());
    expect(document.activeElement).toBe(row);

    // Shift+F10/ContextMenu key opens the same menu.
    flush(() => fireEvent.keyDown(row, { key: "ContextMenu" }));
    await waitFor(() => expect(document.querySelector("[data-bot-menu-panel]")).toBeTruthy());
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(document.querySelector("[data-bot-menu-panel]")).toBeNull());
    expect(document.activeElement).toBe(row);

    // A 500ms touch press opens the sheet without activating the Chat.
    spies.onChat.mockClear();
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
      await Promise.resolve();
      expect(document.querySelector("[data-bot-menu-panel]")).toBeNull();
      vi.advanceTimersByTime(1);
      for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
      const sheet = document.querySelector<HTMLElement>("[data-bot-menu-panel]");
      expect(sheet).toBeTruthy();
      expect(sheet?.classList.contains("roster-sheet")).toBe(true);
      expect(spies.onChat).not.toHaveBeenCalled();
      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      await waitFor(() => expect(document.querySelector("[data-bot-menu-panel]")).toBeNull());
      expect(document.activeElement).toBe(row);
    } finally {
      vi.useRealTimers();
    }
  });

  it("names the stage with Open Chat and the Bot, and describes the current status", () => {
    const { view, primary } = mountSolo({
      unread: { h1: true },
      previews: {
        h1: { text: "Latest reply", at: "2026-01-01T09:30:00.000Z", file: false, card: false },
      },
    });
    const row = stage(view);
    expect(row.getAttribute("aria-label")).toBe(`${t("roster.openChat")} · ${primary.name}`);
    expect(row.getAttribute("aria-description")).toContain("Latest reply");
    expect(row.getAttribute("aria-keyshortcuts")).toBe("ContextMenu Shift+F10");
    expect(within(row).getByText(t("roster.primary")).classList.contains("sr-only")).toBe(true);
  });
});
