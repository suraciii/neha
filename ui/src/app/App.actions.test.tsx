// Every navigation target an action Card can name, the startup landing and
// action deep links, and the two Card kinds in the Chat timeline.

import { fireEvent, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { pendingPluginAddUrl, pendingPluginFocus } from "@/pages/library";
import type { BoardView, Card, Group, Message, TaskView, ThreadSummary } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { api } from "@/shared/http";
import { t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import { space, urlPluginPreview } from "@/test/fakeSpace";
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
  await waitFor(() => expect(view.container.querySelector(".action-bar")).toBeTruthy());
  return view;
}

function clickAction(view: View) {
  const bar = element<HTMLElement>(view, ".action-bar");
  const open = bar.querySelector<HTMLButtonElement>("button");
  if (!open) throw new Error("no action button");
  flush(() => fireEvent.click(open));
}

function desktopBridge(openRemoteAccess: () => Promise<{ ok: boolean }>) {
  Object.defineProperty(window, "nehaDesktop", {
    configurable: true,
    value: {
      openSpaces: vi.fn(async () => ({ ok: true })),
      openYourSpaces: vi.fn(async () => ({ ok: true })),
      hostedRoot: vi.fn(async () => null),
      getSpaceLabel: vi.fn(async () => null),
      onSpaceAttention: vi.fn(() => () => {}),
      spaceOpenRemoteAccess: openRemoteAccess,
    },
  });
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

    await waitFor(() => expect(view.container.querySelector(".invitation-card")).toBeTruthy());
    expect(view.container.querySelector(".action-bar")?.textContent).toContain("Open Models");
    expect(view.container.querySelector(".card-placeholder")?.textContent).toContain(
      "This card cannot be shown.",
    );
    expect(view.container.textContent).not.toContain("never-shown");
    await waitFor(() =>
      expect(view.container.querySelector(".invitation-card__status")?.textContent).toBe("Pending"),
    );
    expect(view.container.textContent).toContain(
      "Invite to collaborate on the Board “Launch Board”",
    );

    flush(() => record("neha.invitation.changed", {}));
    await waitFor(() => expect(status).toHaveBeenCalledTimes(2));
    await waitFor(() =>
      expect(view.container.querySelector(".invitation-card__status")?.textContent).toBe("Used"),
    );
    expect(view.container.querySelector(".invitation-card .invitation-card__actions")).toBeNull();
  });
});

describe("action Card navigation", () => {
  it("opens a Settings section and the Computers add flow", async () => {
    const view = await openActionInChat(
      { kind: "settings", section: "computers", add: true },
      "Add a computer",
    );
    clickAction(view);
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeTruthy());
    await waitFor(() =>
      expect(element(view, ".settings__pane").getAttribute("aria-label")).toBe(
        t("settings.section.computers"),
      ),
    );
    await waitFor(() => expect(view.baseElement.querySelector(".computers-add")).toBeTruthy());
    expect(space.asked).toContain("computer_list");
  });

  it("opens Local Account settings in Settings and Hosted Account in the Console", async () => {
    space.messages = [
      messageWith(actionCard({ kind: "settings", section: "account" }, "Open Account")),
    ];
    const local = renderApp({
      deployment: {
        deployment_mode: "local",
        address_mode: "single_origin",
        require_email: false,
      },
    });
    await waitFor(() => expect(local.container.querySelector(".action-bar")).toBeTruthy());
    clickAction(local);
    await waitFor(() =>
      expect(element(local, ".settings__pane").getAttribute("aria-label")).toBe(
        "Account & security",
      ),
    );
    local.unmount();

    space.hosted = true;
    space.yourSpacesUrl = "https://neha.test";
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    space.messages = [
      messageWith(actionCard({ kind: "settings", section: "account" }, "Open Account")),
    ];
    const hosted = renderApp();
    await waitFor(() => expect(hosted.container.querySelector(".action-bar")).toBeTruthy());
    clickAction(hosted);
    await waitFor(() => expect(assign).toHaveBeenCalledWith("https://neha.test/console/account"));
  });

  it("opens Plugins on the requested tab", async () => {
    const discover = await openActionInChat({ kind: "plugins", tab: "discover" }, "Find plugins");
    clickAction(discover);
    await waitFor(() =>
      expect(discover.baseElement.querySelector('[data-plugins-tab="discover"]')).toBeTruthy(),
    );
    discover.unmount();

    const added = await openActionInChat({ kind: "plugins", tab: "added" }, "See plugins");
    clickAction(added);
    await waitFor(() =>
      expect(added.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );
  });

  it.each([
    { name: "Alpha", slug: "alpha" },
    { name: "My Team Server For AlphaPilot Production", slug: "my-team-server-for-alphapilo" },
    { name: "量化交易", slug: undefined },
  ])("previews an Admin's add_url for $name without installing it", async ({ name, slug }) => {
    const url = "https://mcp.example.com/@alpha/mcp";
    space.urlPreviews[url] = urlPluginPreview({ plugin: { url, name: slug ?? "alpha" } });
    const view = await openActionInChat({ kind: "plugins", add_url: url, name }, "Connect Alpha");
    expect(view.container.querySelector("[data-action-url]")?.textContent).toBe(url);
    clickAction(view);

    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="discover"]')).toBeTruthy(),
    );
    await waitFor(() => expect(space.asked).toContain("plugin_preview_url"));
    expect(space.frames.find((frame) => frame.name === "plugin_preview_url")?.args).toStrictEqual({
      url,
      ...(slug === undefined ? {} : { name: slug }),
      from_public_directory: false,
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    expect(space.asked).not.toContain("plugin_install_url");
    expect(space.asked).not.toContain("mcp_add");
    expect(space.asked).not.toContain("bot_mcp_enable");
    expect(pendingPluginAddUrl()).toBeNull();
  });

  it("normalizes a Member's add_url name to a slug and previews it without writing", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.users = [{ id: "u1", display_name: "Ada", role: "member", authenticator: false }];
    const url = "https://mcp.example.com/team/mcp";
    const view = await openActionInChat(
      { kind: "plugins", add_url: url, name: "My Team Server" },
      "Connect the team server",
    );
    clickAction(view);

    await waitFor(() => expect(space.asked).toContain("mcp_preview_url"));
    expect(space.frames.find((frame) => frame.name === "mcp_preview_url")?.args).toEqual({
      url,
      name: "my-team-server",
      from_public_directory: false,
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-personal-mcp-preview]")).toBeTruthy(),
    );
    expect(space.asked).not.toContain("mcp_add");
    expect(space.asked).not.toContain("plugin_install_url");
    expect(space.asked).not.toContain("bot_mcp_enable");
    expect(pendingPluginAddUrl()).toBeNull();
  });

  it.each(["Admin", "Member"])(
    "shows the disabled-URL banner without probing (%s)",
    async (role) => {
      if (role === "Member") {
        space.account.is_admin = false;
        space.account.role = "member";
      }
      space.browse = { ...space.browse, allow_custom_mcp_urls: false };
      const view = await openActionInChat(
        { kind: "plugins", add_url: "https://mcp.example.com/mcp" },
        "Connect the server",
      );
      clickAction(view);

      await waitFor(() =>
        expect(view.baseElement.querySelector('[role="alert"]')?.textContent).toContain(
          "Custom MCP URLs are turned off by this deployment.",
        ),
      );
      expect(space.asked).not.toContain("plugin_preview_url");
      expect(space.asked).not.toContain("plugin_install_url");
      expect(space.asked).not.toContain("mcp_preview_url");
      expect(space.asked).not.toContain("mcp_add");
      expect(
        view.baseElement.querySelector("[data-package-detail], [data-personal-mcp-preview]"),
      ).toBeNull();
      expect(pendingPluginAddUrl()).toBeNull();
    },
  );

  it("clears pendingPluginAddUrl when leaving Plugins before busy reads finish", async () => {
    const release = space.holdCommand("plugin_list");
    const url = "https://mcp.example.com/deferred/mcp";
    const view = await openActionInChat(
      { kind: "plugins", add_url: url, name: "Deferred" },
      "Connect Deferred",
    );
    try {
      clickAction(view);
      await waitFor(() => expect(space.holds.plugin_list).toHaveLength(0));
      const dialog = await waitFor(() => screen.getByRole("dialog"));
      expect(pendingPluginAddUrl()?.url).toBe(url);

      const close = within(dialog).getByRole("button", { name: /close/i });
      flush(() => fireEvent.click(close));
      await waitFor(() => expect(pendingPluginAddUrl()).toBeNull());
    } finally {
      release();
    }
    await waitFor(() => expect(space.asked).toContain("plugin_list"));
    expect(space.asked).not.toContain("plugin_preview_url");
    expect(pendingPluginAddUrl()).toBeNull();
  });

  it("focuses a plugin after the library finishes its busy reads", async () => {
    const release = space.holdCommand("plugin_list");
    const view = await openActionInChat(
      { kind: "plugins", plugin: "g1" },
      "Open the Reports plugin",
    );
    try {
      clickAction(view);
      await waitFor(() => expect(space.holds.plugin_list).toHaveLength(0));
      await waitFor(() => expect(document.querySelector(".library-frame")).toBeTruthy());
      expect(space.frames.some((frame) => frame.name === "plugin_detail")).toBe(false);
    } finally {
      release();
    }
    await waitFor(() =>
      expect(space.frames.find((frame) => frame.name === "plugin_detail")?.args).toEqual({
        plugin: "g1",
      }),
    );
    await waitFor(() => expect(document.querySelector('[data-package-detail="g1"]')).toBeTruthy());
  });

  it("falls through to plugin detail when the directory read fails", async () => {
    space.refuse.plugin_browse = new ProtocolError("unavailable", "browse failed");
    const view = await openActionInChat({ kind: "plugins", plugin: "ghost" }, "Open the plugin");
    try {
      clickAction(view);
      await waitFor(() =>
        expect(
          space.frames.some(
            (frame) =>
              frame.name === "plugin_detail" &&
              (frame.args as { plugin?: string } | undefined)?.plugin === "ghost",
          ),
        ).toBe(true),
      );
      expect(pendingPluginFocus()).toEqual([]);
    } finally {
      delete space.refuse.plugin_browse;
    }
  });

  it("carries the Chat Bot into Plugins from an action Card, auto-enables in a multi-Bot Space, and returns to Chat", async () => {
    space.chats = [space.chat, space.otherChat];
    const view = await openActionInChat({ kind: "plugins", plugin: "context7" }, "Open Context7");
    clickAction(view);
    await waitFor(() =>
      expect(document.querySelector('[data-package-detail="preview"]')).toBeTruthy(),
    );
    // Built-in preview installs in 1 click (no ConfirmDialog) and auto-enables
    // for Scout even though the user owns two Bots.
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
    // Returning to Chat leaves the composer untouched without injecting a draft prompt.
    const composer = view.getByRole("textbox") as HTMLTextAreaElement;
    expect(composer.value).toBe("");
  });

  it("drops a held Board read when a newer destination opens first", async () => {
    space.boards = [boardFixture()];
    const releaseList = space.holdCommand("board_list");
    const releaseShow = space.holdCommand("board_show");
    space.messages = [
      messageWith(actionCard({ kind: "board", board_id: boardId, open: "view" }, "Open Board"), {
        id: "m-board",
        seq: "1",
      }),
      messageWith(actionCard({ kind: "automations" }, "Open Automations"), {
        id: "m-auto",
        seq: "2",
      }),
    ];
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelectorAll(".action-bar")).toHaveLength(2));
    try {
      const buttons = [...view.container.querySelectorAll<HTMLButtonElement>(".action-bar button")];
      const [boardButton, autoButton] = buttons;
      if (!boardButton || !autoButton) throw new Error("no action buttons");
      flush(() => fireEvent.click(boardButton));
      await waitFor(() => expect(space.holds.board_show).toHaveLength(0));
      flush(() => fireEvent.click(autoButton));
      await waitFor(() => expect(view.baseElement.querySelector(".automations-page")).toBeTruthy());
      releaseShow();
      await waitFor(() =>
        expect(space.frames.some((frame) => frame.name === "board_show")).toBe(true),
      );
      flush();
      expect(view.baseElement.querySelector(".board-view")).toBeNull();
      expect(view.baseElement.querySelector(".automations-page")).toBeTruthy();
    } finally {
      releaseShow();
      releaseList();
    }
  });

  it("drops a held Group selection and Members request when the reader moves away", async () => {
    space.groups = [groupFixture()];
    const view = await openActionInChat(
      { kind: "group", group_id: groupId, open: "members" },
      "Open Members",
    );
    const release = space.holdCommand("conversation_read");
    try {
      clickAction(view);
      await waitFor(() => expect(space.holds.conversation_read).toHaveLength(0));
      flush(() => fireEvent.click(rosterRow(view, "Scout")));
      await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
      release();
      await waitFor(() =>
        expect(space.frames.some((frame) => frame.name === "conversation_read")).toBe(true),
      );
      flush();
      expect(view.container.querySelector(".group-sheet")).toBeNull();
      expect(element(view, ".chat__name-text").textContent).toBe("Scout");
    } finally {
      release();
    }
  });

  it("opens the Automations surface", async () => {
    const view = await openActionInChat({ kind: "automations" }, "Open Automations");
    clickAction(view);
    await waitFor(() => expect(view.baseElement.querySelector(".automations-page")).toBeTruthy());
  });

  it("opens a Board view target and its share target", async () => {
    space.boards = [boardFixture()];
    const view = await openActionInChat(
      { kind: "board", board_id: boardId, open: "view" },
      "Open the Board",
    );
    clickAction(view);
    await waitFor(() =>
      expect(element(view, ".board-view [data-board-scope-trigger]").textContent).toContain(
        "Launch Board",
      ),
    );
    expect(document.querySelector(".board-settings")).toBeNull();

    // The Board is already open now; a new share request still opens its sheet.
    view.unmount();
    const share = await openActionInChat(
      { kind: "board", board_id: boardId, open: "share" },
      "Share the Board",
    );
    clickAction(share);
    await waitFor(() =>
      expect(element(share, ".board-view [data-board-scope-trigger]").textContent).toContain(
        "Launch Board",
      ),
    );
    await waitFor(() => expect(document.querySelector(".board-settings")).toBeTruthy());
    expect(space.boards.length).toBe(1);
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
    await waitFor(() => expect(view.container.querySelector(".board-lanes__card")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".board-lanes__card")));
    await waitFor(() => expect(document.querySelector(".task-dialog")).toBeTruthy());

    await waitFor(() => expect(document.querySelector(".task-dialog .action-bar")).toBeTruthy());
    const actionButton = document.querySelector<HTMLButtonElement>(
      ".task-dialog .action-bar button",
    );
    if (actionButton === null) throw new Error("no action button in the Task card");
    flush(() => fireEvent.click(actionButton));
    await waitFor(() => expect(document.querySelector(".board-settings")).toBeTruthy());
    // The Task card closes before the Board settings sheet opens.
    expect(document.querySelector(".task-dialog")).toBeNull();

    // Closing the sheet keeps it closed; reopening the Card asks for a new one.
    const close = document.querySelector<HTMLButtonElement>(".board-settings .dialog__close");
    if (!close) throw new Error("no close control on the Board settings sheet");
    flush(() => fireEvent.click(close));
    await waitFor(() => expect(document.querySelector(".board-settings")).toBeNull());
    await Promise.resolve();
    flush();
    expect(document.querySelector(".board-settings")).toBeNull();
    flush(() => fireEvent.click(element(view, ".board-lanes__card")));
    await waitFor(() => expect(document.querySelector(".task-dialog .action-bar")).toBeTruthy());
    const again = document.querySelector<HTMLButtonElement>(".task-dialog .action-bar button");
    if (again === null) throw new Error("no action button after reopening the Task card");
    expect(again.disabled).toBe(false);
    flush(() => fireEvent.click(again));
    await waitFor(() => expect(document.querySelector(".board-settings")).toBeTruthy());
  });

  it("selects a Group and opens its Members sheet, even when the Group is already active", async () => {
    space.groups = [groupFixture()];
    const view = await openActionInChat(
      { kind: "group", group_id: groupId, open: "members" },
      "Open Members",
    );
    clickAction(view);
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Design"),
    );
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeTruthy());
    expect(document.querySelector(".group-sheet")?.textContent).toContain("Group members");
    expect(document.querySelector(".group-sheet")?.textContent).toContain("Design");
  });

  it("opens Members for a Group whose Chat is already on screen", async () => {
    space.groups = [groupFixture()];
    space.groupMessages = [
      messageWith(
        actionCard({ kind: "group", group_id: groupId, open: "members" }, "Open Members"),
        {
          id: "gm-card",
          chat: groupId,
          seq: "1",
        },
      ),
    ];
    const view = await openChat();
    flush(() => fireEvent.click(rosterRow(view, "Design")));
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Design"),
    );
    await waitFor(() => expect(view.container.querySelector(".action-bar")).toBeTruthy());
    expect(document.querySelector(".group-sheet")).toBeNull();
    clickAction(view);
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeTruthy());
  });

  it("opens a Group view without opening its Members sheet", async () => {
    space.groups = [groupFixture()];
    const view = await openActionInChat(
      { kind: "group", group_id: groupId, open: "view" },
      "Open the Group",
    );
    clickAction(view);
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Design"),
    );
    expect(document.querySelector(".group-sheet")).toBeNull();
  });

  it("shows an honest hint for Remote Access without a desktop shell", async () => {
    const view = await openActionInChat({ kind: "remote_access" }, "Remote Access");
    clickAction(view);
    await waitFor(() =>
      expect(view.container.querySelector(".action-bar__notice")?.textContent).toBe(
        t("action.remoteAccess.desktopOnly"),
      ),
    );
  });

  it("opens Remote Access through the desktop bridge and re-enables after success", async () => {
    const view = await openActionInChat({ kind: "remote_access" }, "Remote Access");
    const openRemoteAccess = vi.fn(async () => ({ ok: true }));
    desktopBridge(openRemoteAccess);
    clickAction(view);
    await waitFor(() => expect(openRemoteAccess).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(view.container.querySelector<HTMLButtonElement>(".action-bar button")?.disabled).toBe(
        false,
      ),
    );
    expect(view.container.querySelector(".action-bar__notice")).toBeNull();
  });

  it("treats a refused Remote Access answer as the desktop-only reminder", async () => {
    const view = await openActionInChat({ kind: "remote_access" }, "Remote Access");
    const openRemoteAccess = vi.fn(async () => ({ ok: false }));
    desktopBridge(openRemoteAccess);
    clickAction(view);
    await waitFor(() =>
      expect(view.container.querySelector(".action-bar__notice")?.textContent).toBe(
        t("action.remoteAccess.desktopOnly"),
      ),
    );
    expect(openRemoteAccess).toHaveBeenCalledTimes(1);
    const button = view.container.querySelector<HTMLButtonElement>(".action-bar button");
    if (!button) throw new Error("no action button");
    await waitFor(() => expect(button.disabled).toBe(false));
    flush(() => fireEvent.click(button));
    await waitFor(() => expect(openRemoteAccess).toHaveBeenCalledTimes(2));
  });

  it("treats a rejected Remote Access call as the desktop-only reminder", async () => {
    const view = await openActionInChat({ kind: "remote_access" }, "Remote Access");
    const openRemoteAccess = vi.fn(async () => {
      throw new Error("IPC refused");
    });
    desktopBridge(openRemoteAccess);
    clickAction(view);
    await waitFor(() =>
      expect(view.container.querySelector(".action-bar__notice")?.textContent).toBe(
        t("action.remoteAccess.desktopOnly"),
      ),
    );
    expect(openRemoteAccess).toHaveBeenCalledTimes(1);
  });

  it("shares one pending Remote Access call across Cards", async () => {
    let resolveRemote!: (answer: { ok: boolean }) => void;
    space.messages = [
      messageWith(actionCard({ kind: "remote_access" }, "Remote One"), { id: "m-r1", seq: "1" }),
      messageWith(actionCard({ kind: "remote_access" }, "Remote Two"), { id: "m-r2", seq: "2" }),
    ];
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelectorAll(".action-bar")).toHaveLength(2));
    const openRemoteAccess = vi.fn(
      () =>
        new Promise<{ ok: boolean }>((resolve) => {
          resolveRemote = resolve;
        }),
    );
    desktopBridge(openRemoteAccess);
    const buttons = [...view.container.querySelectorAll<HTMLButtonElement>(".action-bar button")];
    const [first, second] = buttons;
    if (!first || !second) throw new Error("no action buttons");
    flush(() => fireEvent.click(first));
    await waitFor(() => expect(openRemoteAccess).toHaveBeenCalledTimes(1));
    flush(() => fireEvent.click(second));
    await waitFor(() => expect(second.disabled).toBe(true));
    expect(openRemoteAccess).toHaveBeenCalledTimes(1);
    resolveRemote({ ok: false });
    await waitFor(() => expect(document.querySelectorAll(".action-bar__notice")).toHaveLength(2));
    expect(
      [...document.querySelectorAll(".action-bar__notice")].map((node) => node.textContent),
    ).toEqual([t("action.remoteAccess.desktopOnly"), t("action.remoteAccess.desktopOnly")]);
    await waitFor(() => expect(buttons.every((button) => !button.disabled)).toBe(true));
  });
});

describe("startup landing and action links", () => {
  it("opens a Board named by a landing link and strips the query", async () => {
    space.boards = [boardFixture()];
    history.replaceState(null, "", `/?landing=board:${boardId}`);
    const view = renderApp();
    await waitFor(() =>
      expect(element(view, ".board-view [data-board-scope-trigger]").textContent).toContain(
        "Launch Board",
      ),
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
        expect(element(view, ".board-view [data-board-scope-trigger]").textContent).toContain(
          "Launch Board",
        ),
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
    await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
    expect(view.container.querySelector(".board-view")).toBeNull();
    expect(view.container.querySelector(".banner")).toBeNull();
    expect(location.search).toBe("");
  });

  it("opens a Group named by a landing link and strips the query", async () => {
    space.groups = [groupFixture()];
    history.replaceState(null, "", `/?landing=group:${groupId}`);
    const view = renderApp();
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Design"),
    );
    expect(location.search).toBe("");
  });

  it("stays quietly at the root for a missing Group landing", async () => {
    space.groups = [];
    history.replaceState(null, "", `/?landing=group:${groupId}`);
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
    expect(view.container.querySelector(".chat__name--group")).toBeNull();
    expect(location.search).toBe("");
  });

  it("opens an action deep link and keeps unrelated query parameters", async () => {
    history.replaceState(null, "", "/?auth=ok&action=automations");
    const view = renderApp();
    await waitFor(() => expect(view.baseElement.querySelector(".automations-page")).toBeTruthy());
    expect(location.search).toBe("?auth=ok");
  });

  it("opens an Automations action link and strips it once", async () => {
    history.replaceState(null, "", "/?action=automations");
    const view = renderApp();
    await waitFor(() => expect(view.baseElement.querySelector(".automations-page")).toBeTruthy());
    expect(location.search).toBe("");
  });

  it("ignores an invalid action link silently and strips it", async () => {
    history.replaceState(null, "", "/?action=shell:rm");
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
    expect(view.baseElement.querySelector(".settings")).toBeNull();
    expect(view.container.querySelector(".automations-page")).toBeNull();
    expect(location.search).toBe("");
  });

  it("opens a board landing that arrived with an auth parameter and keeps auth", async () => {
    space.boards = [boardFixture()];
    history.replaceState(null, "", `/?auth=ok&landing=board:${boardId}`);
    const view = renderApp();
    await waitFor(() =>
      expect(element(view, ".board-view [data-board-scope-trigger]").textContent).toContain(
        "Launch Board",
      ),
    );
    expect(location.search).toBe("?auth=ok");
  });

  it("opens a board landing carried through the /__auth handoff address", async () => {
    space.boards = [boardFixture()];
    history.replaceState(null, "", `/__auth?code=handoff-code&landing=board:${boardId}`);
    const view = renderApp();
    await waitFor(() =>
      expect(element(view, ".board-view [data-board-scope-trigger]").textContent).toContain(
        "Launch Board",
      ),
    );
    // The landing is consumed once; an unrelated handoff code stays as it was.
    expect(location.search).toBe("?code=handoff-code");
  });
});
