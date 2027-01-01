// Focused slice tests for action Card navigation (`createAppNavigation` +
// `createRoute` + `ActionBarCard` + `LibraryPage`): Account settings/Console
// routing, Plugins tabs / add_url / focus / busy-read cancellation, held
// Board/Group navigation cancellation, Automations/Board/Group targets, and
// Remote Access desktop bridge coordination — zero CSS class selectors.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, createStore, flush, Loading, Show } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createAppNavigation } from "@/app/model/navigation";
import { createRoute, type RouteChat } from "@/app/model/route";
import { emptyShellState, type ShellState } from "@/app/model/store";
import type { TaskCardController } from "@/app/model/taskCard";
import { type ChatState, type createChatRuntime, emptyChatState } from "@/pages/chat";
import {
  clearPendingPluginAddUrl,
  clearPendingPluginFocus,
  LibraryPage,
  pendingPluginAddUrl,
  pendingPluginFocus,
} from "@/pages/library";
import { emptySettingsState, type SettingsState } from "@/pages/settings";
import type { Account, BoardView, Card, Commands, DeploymentConfig, Group } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { t } from "@/shared/i18n";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { browserLocation } from "@/shared/lib/navigation";
import { stubMatchMedia } from "@/test/browserEnv";
import { deploymentConfigOf } from "@/test/builders";
import { createFakeSpace, type FakeSpace, urlPluginPreview } from "@/test/fakeSpace";
import ActionBarCard from "@/widgets/answer-cards/ui/ActionBarCard";

const boardId = "0190a5b0-0000-7000-8000-000000000001";
const groupId = "0190a5b0-0000-7000-8000-000000000002";

const activeDisposes: (() => void)[] = [];

beforeEach(() => {
  stubMatchMedia({ width: 1024, theme: "light" });
  clearPendingPluginAddUrl();
  clearPendingPluginFocus();
});

afterEach(() => {
  while (activeDisposes.length > 0) {
    activeDisposes.pop()?.();
  }
  cleanup();
  forgetShortcutLayers();
  clearPendingPluginAddUrl();
  clearPendingPluginFocus();
  document.body.replaceChildren();
  Reflect.deleteProperty(window, "nehaDesktop");
  history.replaceState(null, "", "/");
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

interface ActionHarnessOptions {
  cards: Card[];
  setup?: (space: FakeSpace) => void;
  deployment?: DeploymentConfig | null;
  boards?: BoardView[];
  groups?: Group[];
  activeGroup?: Group | null;
  selectGroupDelay?: () => Promise<void>;
}

function mountActionSlice(options: ActionHarnessOptions) {
  const fake = createFakeSpace();
  const { space } = fake;
  options.setup?.(space);
  const commands = fake.createCommands() as unknown as Commands;

  const [deployment] = createSignal<DeploymentConfig | null>(
    options.deployment === undefined
      ? deploymentConfigOf({
          deployment_mode: "standalone",
          address_mode: "single_origin",
        })
      : options.deployment,
  );
  const [boards] = createSignal<BoardView[]>(options.boards ?? space.boards);
  const [chatState, setChatState] = createStore<ChatState>({
    ...emptyChatState(),
    bots: [space.bot],
    chats: [space.chat],
    groups: options.groups ?? space.groups,
    activeChat: options.activeGroup ? null : space.chat,
    activeGroup: options.activeGroup ?? null,
    computers: space.computers,
  });
  const [shellState] = createStore<ShellState>({
    ...emptyShellState(),
    account: space.account as Account,
    workspace: "ready",
    models: space.models,
    providers: space.providers,
  });
  const [settingsState] = createStore<SettingsState>(emptySettingsState());

  const selectGroup = vi.fn(async (group: Group) => {
    setChatState((draft) => {
      draft.activeGroup = group;
      draft.activeChat = null;
    });
    if (options.selectGroupDelay) {
      await options.selectGroupDelay();
    }
  });
  const refreshGroups = vi.fn(async () => {});

  const routeChat: RouteChat = {
    openBotChat: vi.fn(async () => {}),
    selectChat: vi.fn(async (chat) => {
      setChatState((draft) => {
        draft.activeChat = chat;
        draft.activeGroup = null;
      });
    }),
    selectGroup,
    selectPageBot: vi.fn(async () => {}),
    closeBotPage: vi.fn(),
    invalidateBotReads: vi.fn(),
    refreshComputers: vi.fn(async () => {}),
    backToList: vi.fn(),
    waitingBots: () => 0,
    pageBotId: () => null,
    setPageBotId: vi.fn(),
  };

  let route!: ReturnType<typeof createRoute>;
  let navigation!: ReturnType<typeof createAppNavigation>;

  const view = render(() => {
    route = createRoute({
      chat: () => routeChat,
      chatState,
      boards,
      hostedSpaceName: () => null,
      shell: shellState,
      allowPersonalProviders: () => true,
      soloLocal: () => false,
      ready: () => true,
    });
    navigation = createAppNavigation({
      commands,
      chatState,
      shellState,
      settingsState,
      route,
      chatRuntime: { ...routeChat, refreshGroups } as unknown as ReturnType<
        typeof createChatRuntime
      >,
      attentionEntries: () => [],
      openBoardInbox: vi.fn(),
      boardInboxOpen: () => false,
      allBoards: boards,
      taskCard: {
        state: () => null,
        open: vi.fn(),
        closeThen: vi.fn(async (run) => run()),
      } as unknown as TaskCardController,
      runDetails: { reset: vi.fn() },
      deployment,
      setScreenOpen: vi.fn(),
      setPendingDeleteBot: vi.fn(),
    });
    activeDisposes.push(() => navigation.dispose());

    return (
      <div>
        <div data-action-list>
          {options.cards.map((card, index) => (
            <div data-card-slot={String(index)}>
              <ActionBarCard card={card} onOpen={(target) => navigation.openActionTarget(target)} />
            </div>
          ))}
        </div>
        <Show when={route.settingsOpen() && route.settingsSection() === "plugins"}>
          <div role="dialog" aria-label="Plugins">
            <button type="button" onClick={() => route.closeSettings()}>
              Close Settings
            </button>
            <Loading fallback={null}>
              <LibraryPage
                commands={commands}
                section={navigation.librarySection}
                tab={route.pluginsTab}
                setTab={route.selectPluginsTab}
                mobile={false}
                account={() => shellState.account as Account}
                isAdmin={() => shellState.account?.is_admin === true}
                bots={() => chatState.bots}
                setBots={(next) =>
                  setChatState((draft) => {
                    draft.bots = next;
                  })
                }
                members={space.users.length}
                events={route.libraryEvents}
                openings={route.libraryOpenings}
              />
            </Loading>
          </div>
        </Show>
      </div>
    );
  });

  flush();
  return {
    fake,
    space,
    commands,
    view,
    route,
    navigation,
    chatState,
    setChatState,
    selectGroup,
    refreshGroups,
  };
}

describe("Shell action Card navigation slice", () => {
  it("opens Local Account settings in Settings and Hosted Account in the Console", async () => {
    const local = mountActionSlice({
      cards: [actionCard({ kind: "settings", section: "account" }, "Open Account")],
      deployment: deploymentConfigOf({
        deployment_mode: "local",
        address_mode: "single_origin",
        require_email: false,
      }),
    });
    flush(() =>
      fireEvent.click(within(local.view.container).getByRole("button", { name: "Open" })),
    );
    await waitFor(() => expect(local.route.settingsOpen()).toBe(true));
    expect(local.route.settingsSection()).toBe("account");
    local.view.unmount();

    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const hosted = mountActionSlice({
      cards: [actionCard({ kind: "settings", section: "account" }, "Open Account")],
      deployment: deploymentConfigOf({
        ux_mode: "multi",
        address_mode: "subdomain",
        deployment_mode: "standalone",
        root_origin: "https://neha.test",
      }),
    });
    flush(() =>
      fireEvent.click(within(hosted.view.container).getByRole("button", { name: "Open" })),
    );
    await waitFor(() => expect(assign).toHaveBeenCalledWith("https://neha.test/console/account"));
  });

  it("opens Plugins on the requested tab", async () => {
    const discover = mountActionSlice({
      cards: [actionCard({ kind: "plugins", tab: "discover" }, "Find plugins")],
    });
    flush(() =>
      fireEvent.click(within(discover.view.container).getByRole("button", { name: "Open" })),
    );
    await waitFor(() =>
      expect(document.body.querySelector('[data-plugins-tab="discover"]')).toBeTruthy(),
    );
    discover.view.unmount();

    const added = mountActionSlice({
      cards: [actionCard({ kind: "plugins", tab: "added" }, "See plugins")],
    });
    flush(() =>
      fireEvent.click(within(added.view.container).getByRole("button", { name: "Open" })),
    );
    await waitFor(() =>
      expect(document.body.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );
  });

  it.each([
    { name: "Alpha", slug: "alpha" },
    { name: "My Team Server For AlphaPilot Production", slug: "my-team-server-for-alphapilo" },
    { name: "量化交易", slug: undefined },
  ])("previews an Admin's add_url for $name without installing it", async ({ name, slug }) => {
    const url = "https://mcp.example.com/@alpha/mcp";
    const { space, view } = mountActionSlice({
      cards: [actionCard({ kind: "plugins", add_url: url, name }, "Connect Alpha")],
      setup: (s) => {
        s.urlPreviews[url] = urlPluginPreview({ plugin: { url, name: slug ?? "alpha" } });
      },
    });
    expect(view.container.querySelector("[data-action-url]")?.textContent).toBe(url);
    flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "Open" })));

    await waitFor(() =>
      expect(document.body.querySelector('[data-plugins-tab="discover"]')).toBeTruthy(),
    );
    await waitFor(() => expect(space.asked).toContain("plugin_preview_url"));
    expect(space.frames.find((frame) => frame.name === "plugin_preview_url")?.args).toStrictEqual({
      url,
      ...(slug === undefined ? {} : { name: slug }),
      from_public_directory: false,
    });
    await waitFor(() => expect(document.body.querySelector("[data-package-detail]")).toBeTruthy());
    expect(space.asked).not.toContain("plugin_install_url");
    expect(space.asked).not.toContain("mcp_add");
    expect(space.asked).not.toContain("bot_mcp_enable");
    expect(pendingPluginAddUrl()).toBeNull();
  });

  it("normalizes a Member's add_url name to a slug and previews it without writing", async () => {
    const url = "https://mcp.example.com/team/mcp";
    const { space, view } = mountActionSlice({
      cards: [
        actionCard(
          { kind: "plugins", add_url: url, name: "My Team Server" },
          "Connect the team server",
        ),
      ],
      setup: (s) => {
        s.account.is_admin = false;
        s.account.role = "member";
        s.users = [{ id: "u1", display_name: "Ada", role: "member", authenticator: false }];
      },
    });
    flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "Open" })));

    await waitFor(() => expect(space.asked).toContain("mcp_preview_url"));
    expect(space.frames.find((frame) => frame.name === "mcp_preview_url")?.args).toEqual({
      url,
      name: "my-team-server",
      from_public_directory: false,
    });
    await waitFor(() =>
      expect(document.body.querySelector("[data-personal-mcp-preview]")).toBeTruthy(),
    );
    expect(space.asked).not.toContain("mcp_add");
    expect(space.asked).not.toContain("plugin_install_url");
    expect(space.asked).not.toContain("bot_mcp_enable");
    expect(pendingPluginAddUrl()).toBeNull();
  });

  it.each(["Admin", "Member"])(
    "shows the disabled-URL banner without probing (%s)",
    async (role) => {
      const { space, view } = mountActionSlice({
        cards: [
          actionCard(
            { kind: "plugins", add_url: "https://mcp.example.com/mcp" },
            "Connect the server",
          ),
        ],
        setup: (s) => {
          if (role === "Member") {
            s.account.is_admin = false;
            s.account.role = "member";
          }
          s.browse = { ...s.browse, allow_custom_mcp_urls: false };
        },
      });
      flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "Open" })));

      await waitFor(() =>
        expect(
          screen
            .getAllByRole("alert")
            .some((node) =>
              node.textContent?.includes("Custom MCP URLs are turned off by this deployment."),
            ),
        ).toBe(true),
      );
      expect(space.asked).not.toContain("plugin_preview_url");
      expect(space.asked).not.toContain("plugin_install_url");
      expect(space.asked).not.toContain("mcp_preview_url");
      expect(space.asked).not.toContain("mcp_add");
      expect(
        document.body.querySelector("[data-package-detail], [data-personal-mcp-preview]"),
      ).toBeNull();
      expect(pendingPluginAddUrl()).toBeNull();
    },
  );

  it("clears pendingPluginAddUrl when leaving Plugins before busy reads finish", async () => {
    const url = "https://mcp.example.com/deferred/mcp";
    let release!: () => void;
    const { space, view } = mountActionSlice({
      cards: [actionCard({ kind: "plugins", add_url: url, name: "Deferred" }, "Connect Deferred")],
      setup: (s) => {
        release = s.holdCommand("plugin_list");
      },
    });
    try {
      flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "Open" })));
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
    let release!: () => void;
    const { space, view } = mountActionSlice({
      cards: [actionCard({ kind: "plugins", plugin: "g1" }, "Open the Reports plugin")],
      setup: (s) => {
        release = s.holdCommand("plugin_list");
      },
    });
    try {
      flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "Open" })));
      await waitFor(() => expect(space.holds.plugin_list).toHaveLength(0));
      await waitFor(() => expect(screen.getByRole("dialog")).toBeTruthy());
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
    const { space, view } = mountActionSlice({
      cards: [actionCard({ kind: "plugins", plugin: "ghost" }, "Open the plugin")],
      setup: (s) => {
        s.refuse.plugin_browse = new ProtocolError("unavailable", "browse failed");
      },
    });
    flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "Open" })));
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
  });

  it("drops a held Board read when a newer destination opens first", async () => {
    let releaseShow!: () => void;
    const { space, view, route } = mountActionSlice({
      cards: [
        actionCard({ kind: "board", board_id: boardId, open: "view" }, "Open Board"),
        actionCard({ kind: "automations" }, "Open Automations"),
      ],
      boards: [],
      setup: (s) => {
        s.boards = [boardFixture()];
        releaseShow = s.holdCommand("board_show");
      },
    });
    try {
      const buttons = within(view.container).getAllByRole("button", { name: "Open" });
      const [boardButton, autoButton] = buttons;
      if (!boardButton || !autoButton) throw new Error("missing action buttons");
      flush(() => fireEvent.click(boardButton));
      await waitFor(() => expect(space.holds.board_show).toHaveLength(0));
      flush(() => fireEvent.click(autoButton));
      await waitFor(() => expect(route.settingsSection()).toBe("automations"));
      releaseShow();
      await waitFor(() =>
        expect(space.frames.some((frame) => frame.name === "board_show")).toBe(true),
      );
      flush();
      expect(route.settingsOpen()).toBe(true);
      expect(route.settingsSection()).toBe("automations");
      expect(route.view()).toBe("chats");
      expect(route.board()).toBeNull();
    } finally {
      releaseShow();
    }
  });

  it("drops a held Group selection and Members request when the reader moves away", async () => {
    let releaseSelect!: () => void;
    const pendingSelect = new Promise<void>((resolve) => {
      releaseSelect = resolve;
    });
    const { space, view, route, selectGroup, setChatState } = mountActionSlice({
      cards: [actionCard({ kind: "group", group_id: groupId, open: "members" }, "Open Members")],
      groups: [groupFixture()],
      selectGroupDelay: () => pendingSelect,
    });
    try {
      flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "Open" })));
      await waitFor(() => expect(selectGroup).toHaveBeenCalledTimes(1));
      expect(route.view()).toBe("chats");
      flush(() =>
        setChatState((draft) => {
          draft.activeChat = space.chat;
          draft.activeGroup = null;
        }),
      );
      releaseSelect();
      await Promise.resolve();
      flush();
      expect(route.groupMembersRequest()).toBeNull();
    } finally {
      releaseSelect();
    }
  });

  it("opens the Automations surface", async () => {
    const { view, route } = mountActionSlice({
      cards: [actionCard({ kind: "automations" }, "Open Automations")],
    });
    flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "Open" })));
    await waitFor(() => expect(route.settingsOpen()).toBe(true));
    expect(route.settingsSection()).toBe("automations");
  });

  it("opens a Board view target and its share target", async () => {
    const board = boardFixture();
    const viewOnly = mountActionSlice({
      cards: [actionCard({ kind: "board", board_id: boardId, open: "view" }, "Open the Board")],
      boards: [board],
    });
    flush(() =>
      fireEvent.click(within(viewOnly.view.container).getByRole("button", { name: "Open" })),
    );
    await waitFor(() => expect(viewOnly.route.view()).toBe("board"));
    expect(viewOnly.route.board()).toBe(boardId);
    expect(viewOnly.route.boardFocus()?.openShare).not.toBe(true);
    viewOnly.view.unmount();

    const share = mountActionSlice({
      cards: [actionCard({ kind: "board", board_id: boardId, open: "share" }, "Share the Board")],
      boards: [board],
    });
    flush(() =>
      fireEvent.click(within(share.view.container).getByRole("button", { name: "Open" })),
    );
    await waitFor(() => expect(share.route.view()).toBe("board"));
    expect(share.route.board()).toBe(boardId);
    expect(share.route.boardFocus()?.openShare).toBe(true);
  });

  it("selects a Group and opens its Members sheet, even when the Group is already active", async () => {
    const { view, route, selectGroup } = mountActionSlice({
      cards: [actionCard({ kind: "group", group_id: groupId, open: "members" }, "Open Members")],
      groups: [groupFixture()],
    });
    flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "Open" })));
    await waitFor(() => expect(selectGroup).toHaveBeenCalled());
    await waitFor(() => expect(route.groupMembersRequest()?.group).toBe(groupId));
  });

  it("opens Members for a Group whose Chat is already on screen", async () => {
    const group = groupFixture();
    const { view, route } = mountActionSlice({
      cards: [actionCard({ kind: "group", group_id: groupId, open: "members" }, "Open Members")],
      groups: [group],
      activeGroup: group,
    });
    expect(route.groupMembersRequest()).toBeNull();
    flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "Open" })));
    await waitFor(() => expect(route.groupMembersRequest()?.group).toBe(groupId));
  });

  it("opens a Group view without opening its Members sheet", async () => {
    const { view, route, selectGroup } = mountActionSlice({
      cards: [actionCard({ kind: "group", group_id: groupId, open: "view" }, "Open the Group")],
      groups: [groupFixture()],
    });
    flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "Open" })));
    await waitFor(() => expect(selectGroup).toHaveBeenCalled());
    expect(route.groupMembersRequest()).toBeNull();
  });

  it("opens a Thread from an archived Group when group_list omits it and refresh fails", async () => {
    const archived = groupFixture({ id: "g-archived", name: "Archive", archived: true });
    const { navigation, selectGroup, refreshGroups } = mountActionSlice({
      cards: [],
      groups: [],
      setup: (space) => {
        space.groups.push(archived);
      },
    });
    refreshGroups.mockRejectedValueOnce(new Error("offline"));
    await navigation.openGroupThreadTarget(archived.id, "thread-archived");
    expect(refreshGroups).toHaveBeenCalledTimes(1);
    expect(selectGroup).toHaveBeenCalledTimes(1);
    expect(selectGroup.mock.calls[0]?.[0]).toEqual(archived);
  });

  it("shows an honest hint for Remote Access without a desktop shell", async () => {
    const { view } = mountActionSlice({
      cards: [actionCard({ kind: "remote_access" }, "Remote Access")],
    });
    flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "Open" })));
    await waitFor(() =>
      expect(within(view.container).getByRole("status").textContent).toBe(
        t("action.remoteAccess.desktopOnly"),
      ),
    );
  });

  it("opens Remote Access through the desktop bridge and re-enables after success", async () => {
    const { view } = mountActionSlice({
      cards: [actionCard({ kind: "remote_access" }, "Remote Access")],
    });
    const openRemoteAccess = vi.fn(async () => ({ ok: true }));
    desktopBridge(openRemoteAccess);
    const btn = within(view.container).getByRole<HTMLButtonElement>("button", { name: "Open" });
    flush(() => fireEvent.click(btn));
    await waitFor(() => expect(openRemoteAccess).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(btn.disabled).toBe(false));
    expect(within(view.container).queryByRole("status")).toBeNull();
  });

  it("treats a refused Remote Access answer as the desktop-only reminder", async () => {
    const { view } = mountActionSlice({
      cards: [actionCard({ kind: "remote_access" }, "Remote Access")],
    });
    const openRemoteAccess = vi.fn(async () => ({ ok: false }));
    desktopBridge(openRemoteAccess);
    const btn = within(view.container).getByRole<HTMLButtonElement>("button", { name: "Open" });
    flush(() => fireEvent.click(btn));
    await waitFor(() =>
      expect(within(view.container).getByRole("status").textContent).toBe(
        t("action.remoteAccess.desktopOnly"),
      ),
    );
    expect(openRemoteAccess).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(btn.disabled).toBe(false));
    flush(() => fireEvent.click(btn));
    await waitFor(() => expect(openRemoteAccess).toHaveBeenCalledTimes(2));
  });

  it("treats a rejected Remote Access call as the desktop-only reminder", async () => {
    const { view } = mountActionSlice({
      cards: [actionCard({ kind: "remote_access" }, "Remote Access")],
    });
    const openRemoteAccess = vi.fn(async () => {
      throw new Error("IPC refused");
    });
    desktopBridge(openRemoteAccess);
    flush(() => fireEvent.click(within(view.container).getByRole("button", { name: "Open" })));
    await waitFor(() =>
      expect(within(view.container).getByRole("status").textContent).toBe(
        t("action.remoteAccess.desktopOnly"),
      ),
    );
    expect(openRemoteAccess).toHaveBeenCalledTimes(1);
  });

  it("shares one pending Remote Access call across Cards", async () => {
    let resolveRemote!: (answer: { ok: boolean }) => void;
    const { view } = mountActionSlice({
      cards: [
        actionCard({ kind: "remote_access" }, "Remote One"),
        actionCard({ kind: "remote_access" }, "Remote Two"),
      ],
    });
    const openRemoteAccess = vi.fn(
      () =>
        new Promise<{ ok: boolean }>((resolve) => {
          resolveRemote = resolve;
        }),
    );
    desktopBridge(openRemoteAccess);
    const buttons = within(view.container).getAllByRole<HTMLButtonElement>("button", {
      name: "Open",
    });
    const [first, second] = buttons;
    if (!first || !second) throw new Error("missing action buttons");
    flush(() => fireEvent.click(first));
    await waitFor(() => expect(openRemoteAccess).toHaveBeenCalledTimes(1));
    flush(() => fireEvent.click(second));
    await waitFor(() => expect(second.disabled).toBe(true));
    expect(openRemoteAccess).toHaveBeenCalledTimes(1);

    resolveRemote({ ok: false });
    await waitFor(() => expect(within(view.container).getAllByRole("status")).toHaveLength(2));
    expect(
      within(view.container)
        .getAllByRole("status")
        .map((node) => node.textContent),
    ).toEqual([t("action.remoteAccess.desktopOnly"), t("action.remoteAccess.desktopOnly")]);
    await waitFor(() => expect(buttons.every((btn) => !btn.disabled)).toBe(true));
  });
});
