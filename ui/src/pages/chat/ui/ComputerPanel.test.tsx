import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  AutomationView,
  Bot,
  BotActiveRunsResult,
  Chat,
  ChatStatus,
  Commands,
  Computer,
  Message,
  RunActivity,
  RunListItem,
  ToolAction,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { dateTimeLabel, dayLabel, timeOfDay } from "@/shared/lib/format";
import { botUsageOf, runListItem } from "@/test/builders";
import type { ActiveWorkController } from "../model/activeWork";
import type { AutomationState } from "../model/automation";
import type { ScreenState } from "../model/screen";
import ComputerPanel from "./ComputerPanel";
import { preloadScreenPanel } from "./preloadScreenPanel";
import type { SidebarScheduleProps } from "./SidebarSchedule";

// The preload is a chunk download, not the panel's own work: the tests check
// when the panel asks for it, and leave the download to the browser.
vi.mock("./preloadScreenPanel", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./preloadScreenPanel")>()),
  preloadScreenPanel: vi.fn(),
}));

const bot: Bot = {
  id: "b1",
  owner: "u1",
  name: "Scout",
  computer: "p1",
  chat: "h1",
  created: "2026-01-01T00:00:00.000Z",
  access: { kind: "owner_only" },
  manage_bots: false,
  full_access: false,
  grants: [],
  read_grants: [],
  computer_access: {},
  thinking: null,
  model: null,
  response_mode: "mentions",
  usage: botUsageOf(),
  skills: [],
  mcps: [],
};

const computer: Computer = {
  id: "p1",
  owner: "u1",
  kind: "local",
  online: true,
  working_dir: "/work",
  name: "Studio Laptop",
  sharing: "exclusive",
  space: false,
  screen: false,
  app_control: false,
  permissions: [],
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: false,
  supports_cwd: false,
  path_style: "posix",
};

// The other Local Computers a Computer Grant lets this Bot use: one with a
// screen to watch and one without, both owned by the same User.
const grantedComputer: Computer = {
  ...computer,
  id: "p2",
  name: "Kitchen PC",
  working_dir: "/home/me/work",
  online: false,
};

const otherGrantedComputer: Computer = {
  ...computer,
  id: "p3",
  name: "Lab Box",
  working_dir: "/srv/work",
  online: true,
};

// The SSH Computer the Space signs in to itself: no Screen, and a connection
// state of its own.
const sshComputer: Computer = {
  ...computer,
  id: "p4",
  kind: "ssh",
  name: "Build Box",
  working_dir: "/srv/app",
  supports_grants: false,
  supports_full_access: false,
  supports_cwd: true,
  ssh: {
    host: "build.example.com",
    port: 2222,
    username: "ada",
    host_key_fingerprint: "SHA256:abc",
    auth_kind: "private_key",
    read_only: false,
  },
  ssh_status: "ready",
};

const grantedBot: Bot = { ...bot, granted_computers: ["p2", "p3"] };

// The activity a Bot's Run reports: one action, on the Computer it names. The
// action's target travels with the record's `ActionStarted.computer`.
function activityAt(computerId: string | null): RunActivity {
  return {
    run: "r1",
    step: 1,
    actions: [
      {
        action: "a1",
        step: 1,
        tool: "shell",
        server: null,
        status: "running",
        error: null,
        image: null,
        computer: computerId,
      } as ToolAction,
    ],
    plan: [],
    files: [],
    error: null,
    usage: null,
  };
}

// One Message the Chat's loaded page holds, so a last Run can name the exact
// request that started it.
function requestMessage(overrides: Partial<Message> = {}): Message {
  return {
    id: "m1",
    chat: "h1",
    author: { kind: "user", id: "u1" },
    acting: null,
    text: "Check the invitation",
    file: null,
    at: "2026-12-20T01:19:00.000Z",
    seq: "1",
    run: null,
    ...overrides,
  };
}

function runCommands(entry: RunListItem): Commands {
  return {
    command: vi.fn(async (name: string) => {
      if (name === "run_list") return { runs: [entry] };
      return { subagents: [] };
    }),
  } as unknown as Commands;
}

function machineRows(container: HTMLElement): HTMLElement[] {
  return [...container.querySelectorAll<HTMLElement>(".computer__machine-row")];
}

function machineRow(container: HTMLElement, id: string): HTMLElement {
  return element<HTMLElement>(container, `.computer__machine-row[data-computer="${id}"]`);
}

function view(
  overrides: Partial<Computer> = {},
  localComputerId?: string | null,
  shownBot: Bot = bot,
  options: {
    commands?: Commands;
    screenOpen?: boolean;
    screenState?: ScreenState | null;
    status?: ChatStatus;
    connectionUncertain?: boolean;
    accountId?: string;
    viewerIsAdmin?: boolean;
    activity?: RunActivity | null;
    computers?: Computer[];
    localAppControlEnabled?: boolean;
    schedule?: SidebarScheduleProps;
    onOpenRun?: (run: string, trigger: HTMLElement) => void;
    onOpenPlan?: (run: string, trigger: HTMLElement) => void;
    groupIds?: string[];
    messages?: readonly Message[];
    activeWork?: ActiveWorkController;
    onOpenActiveWork?: (trigger: HTMLElement) => void;
  } = {},
) {
  const onWatch = vi.fn();
  const commands =
    options.commands ??
    ({
      command: vi.fn(async () => ({ subagents: [] })),
    } as unknown as Commands);
  const rendered = render(() => (
    <ComputerPanel
      bot={shownBot}
      computer={{ ...computer, ...overrides }}
      accountId={options.accountId ?? "u1"}
      viewerIsAdmin={options.viewerIsAdmin}
      commands={commands}
      conversationId="h1"
      messages={options.messages}
      computers={options.computers}
      localComputerId={localComputerId}
      localAppControlEnabled={options.localAppControlEnabled}
      status={options.status ?? "idle"}
      connectionUncertain={options.connectionUncertain}
      activity={options.activity ?? null}
      screenOpen={options.screenOpen}
      screenState={options.screenState}
      schedule={options.schedule}
      onWatch={onWatch}
      onOpenRun={options.onOpenRun}
      onOpenPlan={options.onOpenPlan}
      groupIds={options.groupIds}
      activeWork={options.activeWork}
      onOpenActiveWork={options.onOpenActiveWork}
    />
  ));
  return { ...rendered, onWatch, commands };
}

function permissionRows(container: HTMLElement): string[][] {
  return [...container.querySelectorAll(".computer__permissions .computer__fact")].map((row) => [
    row.querySelector("dt")?.textContent ?? "",
    row.querySelector(".computer__permission-state")?.textContent ?? "",
  ]);
}

function element<T extends Element>(container: HTMLElement, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

function scheduleProps(standing: Partial<AutomationState> = {}): SidebarScheduleProps {
  return {
    standing: {
      supported: true,
      spacePaused: false,
      botId: "b1",
      rows: [],
      loaded: true,
      loading: false,
      error: null,
      busy: null,
      history: {},
      historyLoading: {},
      historyErrors: {},
      ...standing,
    },
    onLoad: vi.fn(),
    onCreate: vi.fn(),
    onManage: vi.fn(),
    onBot: vi.fn(),
  };
}

afterEach(() => {
  cleanup();
  Reflect.deleteProperty(navigator, "clipboard");
  vi.restoreAllMocks();
  flush(() => setLocale("en-US"));
});

beforeEach(() => {
  vi.mocked(preloadScreenPanel).mockClear();
});

describe("ComputerPanel screen capability", () => {
  it("shows the Hosted screen row and its Chat entry copy", () => {
    const screen = view({ kind: "hosted", screen: true });
    const row = machineRow(screen.container, "p1");
    const action = element<HTMLButtonElement>(row, "button.computer__machine-head--action");
    expect(action.textContent).toContain("Open screen");
    expect(action.textContent).toContain("Studio Laptop");
    expect(action.textContent).toContain("Awake");
    expect(screen.container.querySelector(".computer__permissions")).toBeNull();
  });

  it("opens the Screen from the machine row and drops the action while it is open", () => {
    const preview = view({ kind: "hosted", screen: true });
    const action = element<HTMLButtonElement>(
      preview.container,
      "button.computer__machine-head--action",
    );
    expect(action.querySelector(".icon")).toBeTruthy();
    fireEvent.click(action);
    expect(preview.onWatch).toHaveBeenCalledTimes(1);

    // One Computer shows one screen: with the Screen open, the static preview
    // is gone instead of sitting beside it.
    const open = view({ kind: "hosted", screen: true }, undefined, bot, {
      screenOpen: true,
      screenState: "live",
    });
    expect(open.container.querySelector("button.computer__machine-head--action")).toBeNull();
    expect(
      machineRow(open.container, "p1").querySelector(".computer__machine-note")?.textContent,
    ).toBe("Screen is open");
    expect(open.container.querySelector(".computer__note")).toBeNull();
  });

  it("states the open screen's real phase and hides it when the panel is closed", () => {
    const cases: [ScreenState | null | undefined, string][] = [
      ["starting", "Screen is starting…"],
      ["live", "Screen is open"],
      ["failed", "Screen unavailable"],
      ["closed", "Screen ended"],
      [null, "Screen is starting…"],
      [undefined, "Screen is starting…"],
    ];
    for (const [screenState, expected] of cases) {
      const panel = view({ kind: "hosted", screen: true }, undefined, bot, {
        screenOpen: true,
        screenState,
      });
      const note = within(machineRow(panel.container, "p1")).getByText(expected);
      // The row's note stays neutral ink even when the screen failed: the
      // Screen header already carries the failure mark.
      expect(note.className).toBe("computer__machine-note");
      panel.unmount();
    }

    // With the Screen closed the row returns to its preview action even if a
    // stale phase is passed; a live phase is not shown outside an open panel.
    const preview = view({ kind: "hosted", screen: true }, undefined, bot, {
      screenOpen: false,
      screenState: "live",
    });
    expect(
      within(machineRow(preview.container, "p1")).getByRole("button", { name: /Open screen/ }),
    ).toBeTruthy();
  });

  it("shows a Local screen capability without offering remote screen sharing", () => {
    const screen = view({ kind: "local", screen: true, supports_local_viewing: true });
    const row = machineRow(screen.container, "p1");
    expect(row.querySelector(".computer__machine-name")?.textContent).toBe("Studio Laptop");
    expect(row.querySelector(".computer__machine-state")?.textContent).toContain("Online");
    expect(row.querySelector(".computer__machine-note")?.textContent).toBe(
      "This Computer reports a local screen.",
    );
    expect(row.querySelector(".computer__watch")).toBeNull();
    // Details keep the record and why the screen stays out of this Chat.
    expect(screen.container.querySelector(".computer__facts")?.textContent).toContain(
      "This Computer reports a local screen.",
    );
    expect(screen.container.querySelector(".computer__note")?.textContent).toContain(
      "Screen viewing is read-only",
    );
    expect(screen.container.textContent).not.toContain("Take control");
  });

  it("keeps this machine's Local screen status-only and names its viewers", () => {
    const screen = view(
      { kind: "local", screen: true, supports_local_viewing: true, screen_viewers: 2 },
      "p1",
    );
    const row = machineRow(screen.container, "p1");
    expect(row.querySelector(".computer__machine-name")?.textContent).toBe("Studio Laptop");
    expect(row.querySelector(".computer__machine-state")?.textContent).toContain("Online");
    expect(row.querySelector(".computer__machine-note")?.textContent).toBe(
      "This computer's screen stays on this device.",
    );
    expect(screen.container.querySelector(".computer__facts")?.textContent).toContain(
      "This computer's screen stays on this device.",
    );
    expect(screen.container.querySelector(".computer__note")?.textContent).toContain(
      "Screen viewing is read-only.",
    );
    expect(screen.container.querySelector(".computer__viewers")?.textContent).toBe(
      "Being watched by 2 people",
    );
    expect(screen.container.querySelector(".computer__watch")).toBeNull();
    expect(screen.container.querySelector(".screen")).toBeNull();
  });

  it("offers the owner a remote read-only Watch without opening it in the card", () => {
    const screen = view(
      { kind: "local", screen: true, supports_local_viewing: true, screen_viewers: 1 },
      null,
    );
    // A screen this browser can open keeps the row's explanation and the
    // Watch control beneath it.
    expect(
      machineRow(screen.container, "p1").querySelector(".computer__machine-note")?.textContent,
    ).toBe("This Computer reports a local screen.");
    const watch = screen.container.querySelector<HTMLButtonElement>(".computer__watch");
    expect(watch?.textContent).toContain("Watch");
    expect(screen.container.querySelector(".computer__viewers")?.textContent).toBe(
      "Being watched by 1 person",
    );
    expect(screen.container.querySelector(".screen")).toBeNull();
    if (!watch) throw new Error("no Watch control");
    fireEvent.click(watch);
    expect(screen.onWatch).toHaveBeenCalledTimes(1);
    expect(screen.container.textContent).not.toContain("Take control");
  });

  it("offers no Local Watch to another User or while the Computer is offline", () => {
    const otherOwner = view(
      { kind: "local", screen: true, supports_local_viewing: true, owner: "u2" },
      null,
    );
    expect(otherOwner.container.querySelector(".computer__watch")).toBeNull();
    const otherBotOwner = view(
      { kind: "local", screen: true, supports_local_viewing: true },
      null,
      { ...bot, owner: "u2" },
    );
    expect(otherBotOwner.container.querySelector(".computer__watch")).toBeNull();
    const offline = view(
      { kind: "local", screen: true, supports_local_viewing: true, online: false },
      null,
    );
    expect(offline.container.querySelector(".computer__watch")).toBeNull();
  });

  it("shows an unavailable Local screen in the row and explains it in Details", () => {
    const screen = view({ kind: "local", screen: false });
    const row = machineRow(screen.container, "p1");
    expect(row.querySelector(".computer__machine-name")?.textContent).toBe("Studio Laptop");
    expect(row.querySelector(".computer__machine-state")?.textContent).toContain("Online");
    expect(row.querySelector(".computer__machine-note")?.textContent).toBe(
      "The local screen is unavailable.",
    );
    expect(screen.container.querySelector(".computer__facts")?.textContent).toContain(
      "The local screen is unavailable",
    );
    expect(screen.container.querySelector(".computer__note")).toBeNull();
  });

  it("shows Local app control readiness and its owner-only access", () => {
    const screen = view({ kind: "local", app_control: true }, undefined, bot, {
      localAppControlEnabled: true,
    });
    const apps = screen.container.querySelector(".computer__apps");
    expect(apps?.textContent).toContain("App control");
    expect(apps?.textContent).toContain("Available");
    expect(apps?.textContent).toContain("Owner only");
    expect(screen.container.querySelector(".screen")).toBeNull();
  });

  it("shows unavailable Local app control and hides the section for Hosted", () => {
    const local = view({ kind: "local", app_control: false }, undefined, bot, {
      localAppControlEnabled: true,
    });
    expect(local.container.querySelector(".computer__apps")?.textContent).toContain("Unavailable");
    const hosted = view({ kind: "hosted", app_control: true }, undefined, bot, {
      localAppControlEnabled: true,
    });
    expect(hosted.container.querySelector(".computer__apps")).toBeNull();
  });

  it("hides Local app control until the local_app_control experimental feature is enabled", () => {
    const screen = view({ kind: "local", app_control: true });
    expect(screen.container.querySelector(".computer__apps")).toBeNull();
  });

  it("renders reported permission states without turning unknown into granted", () => {
    const screen = view({
      kind: "local",
      screen: true,
      permissions: [
        { kind: "accessibility", state: "granted" },
        { kind: "screen_recording", state: "denied" },
        { kind: "atspi", state: "unknown" },
        { kind: "portal_screencast", state: "unknown" },
        { kind: "future_permission", state: "future_state" },
      ],
    });
    expect(permissionRows(screen.container)).toEqual([
      ["Accessibility", "Granted"],
      ["Screen Recording", "Denied"],
      ["AT-SPI", "Unknown"],
      ["Screen Capture Portal", "Unknown"],
      ["Screen access", "Unknown"],
    ]);

    flush(() => setLocale("zh-CN"));
    expect(permissionRows(screen.container)).toEqual([
      ["辅助功能", "已授权"],
      ["屏幕录制", "已拒绝"],
      ["AT-SPI", "未知"],
      ["桌面录制", "未知"],
      ["屏幕访问", "未知"],
    ]);
  });

  it("offers permission guidance only on denied permissions of the owner's online Local Computer", async () => {
    const platform = vi.spyOn(window.navigator, "platform", "get").mockReturnValue("MacIntel");
    const command = vi.fn(async () => ({ message: "opened" }));
    const screen = view(
      {
        kind: "local",
        online: true,
        path_style: "posix",
        permissions: [
          { kind: "accessibility", state: "denied" },
          { kind: "screen_recording", state: "denied" },
          { kind: "atspi", state: "denied" },
        ],
      },
      null,
      bot,
      { commands: { command } as unknown as Commands },
    );
    const rows = [...screen.container.querySelectorAll(".computer__permissions .computer__fact")];
    expect(rows).toHaveLength(3);
    expect(screen.container.textContent).not.toContain("The desktop is locked or inactive");
    expect(rows[0]?.querySelectorAll("button")).toHaveLength(2);
    expect(rows[1]?.querySelectorAll("button")).toHaveLength(2);
    expect(rows[2]?.querySelectorAll("button")).toHaveLength(0);
    const request = rows[0]?.querySelector<HTMLButtonElement>(
      ".computer__permission-action:not(:last-child)",
    );
    if (!request) throw new Error("no request permission button");
    fireEvent.click(request);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("computer_permission_request", {
        computer: "p1",
        permission: "accessibility",
        open_settings: false,
      }),
    );
    await waitFor(() =>
      expect(
        screen.container.querySelector(".computer__permissions [role='status']")?.textContent,
      ).toContain("Permission guide opened"),
    );
    const settings = rows[1]?.querySelector<HTMLButtonElement>(
      ".computer__permission-action:last-child",
    );
    if (!settings) throw new Error("no open settings button");
    fireEvent.click(settings);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("computer_permission_request", {
        computer: "p1",
        permission: "screen_recording",
        open_settings: true,
      }),
    );
    await waitFor(() =>
      expect(
        screen.container.querySelector(".computer__permissions [role='status']")?.textContent,
      ).toContain(
        "Permission settings opened. If access does not take effect right away, restart Neha.",
      ),
    );

    // macOS and Linux target Computers never see the Windows-only hint, even
    // when viewed from a Windows browser.
    platform.mockReturnValue("Win32");
    const mac = view(
      {
        kind: "local",
        online: true,
        path_style: "posix",
        sandboxed: false,
        permissions: [{ kind: "accessibility", state: "denied" }],
      },
      null,
      bot,
      { commands: { command } as unknown as Commands },
    );
    expect(mac.container.textContent).not.toContain("The desktop is locked or inactive");
    platform.mockRestore();

    // Another account, an offline Computer, or an SSH/Hosted kind gets no guide.
    for (const denied of [
      view(
        { kind: "local", online: true, permissions: [{ kind: "accessibility", state: "denied" }] },
        null,
        bot,
        { accountId: "u2" },
      ),
      view({
        kind: "local",
        online: false,
        permissions: [{ kind: "accessibility", state: "denied" }],
      }),
      view({
        kind: "ssh",
        permissions: [{ kind: "accessibility", state: "denied" }],
      }),
    ]) {
      expect(denied.container.querySelector(".computer__permission-action")).toBeNull();
    }
  });

  it("shows a locked Windows desktop session without permission buttons", () => {
    const screen = view({
      kind: "local",
      online: true,
      path_style: "windows",
      permissions: [{ kind: "accessibility", state: "denied" }],
    });
    expect(permissionRows(screen.container)).toEqual([["Desktop session", "Locked"]]);
    expect(screen.queryByRole("button", { name: "Request permission" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Open settings" })).toBeNull();
    expect(screen.container.textContent).toContain(
      "The desktop is locked or inactive; commands and files still work.",
    );

    const unlocked = view({
      kind: "local",
      online: true,
      path_style: "windows",
      permissions: [{ kind: "desktop_session", state: "unlocked" }],
    });
    expect(permissionRows(unlocked.container)).toEqual([["Desktop session", "Active"]]);
    expect(unlocked.container.textContent).not.toContain("The desktop is locked or inactive");
  });
});

describe("ComputerPanel Local update states", () => {
  afterEach(() => {
    localStorage.clear();
  });

  it("names each blocking update state and the true offline reason instead of a missing screen", () => {
    for (const [status, word, reason] of [
      [
        "update_required",
        "Needs update",
        "Neha on this computer needs an update before it can connect.",
      ],
      ["space_outdated", "Space needs update", "Neha on this computer is newer than this Space."],
      ["updating", "Updating", "An update is being applied to this computer."],
    ] as const) {
      const panel = view({
        online: false,
        screen: false,
        update_status: status,
        update_target_version: "2099.12.99",
        update_target_build_id: "build-secret-424242",
      });
      const row = machineRow(panel.container, "p1");
      expect(row.querySelector(".computer__machine-state-text")?.textContent).toBe(word);
      expect(row.querySelector(".computer__machine-note")?.textContent).toBe(reason);
      expect(panel.container.textContent).not.toContain("The local screen is unavailable.");
      expect(panel.container.textContent).not.toContain("2099.12.99");
      expect(panel.container.textContent).not.toContain("build-secret-424242");
      const dot = row.querySelector(".computer__status-dot");
      expect(dot?.classList.contains("computer__status-dot--danger")).toBe(status !== "updating");
      expect(dot?.classList.contains("computer__status-dot--online")).toBe(false);
      cleanup();
    }

    const offline = view({ online: false, screen: false });
    const offlineRow = machineRow(offline.container, "p1");
    expect(offlineRow.querySelector(".computer__machine-state-text")?.textContent).toBe("Offline");
    expect(offlineRow.querySelector(".computer__machine-note")?.textContent).toBe(
      "Not connected to the Space.",
    );
    expect(offline.container.textContent).not.toContain("The local screen is unavailable.");
  });

  it("gives a granted Local Computer the same update word and reason", () => {
    const blocked: Computer = {
      ...grantedComputer,
      update_status: "update_required",
      update_target_version: "2099.12.99",
    };
    const panel = view(
      {},
      null,
      { ...bot, granted_computers: ["p2"] },
      {
        computers: [computer, blocked],
      },
    );
    const row = machineRow(panel.container, "p2");
    expect(row.querySelector(".computer__machine-state-text")?.textContent).toBe("Needs update");
    expect(row.querySelector(".computer__machine-note")?.textContent).toBe(
      "Neha on this computer needs an update before it can connect.",
    );
    expect(
      row
        .querySelector(".computer__status-dot")
        ?.classList.contains("computer__status-dot--danger"),
    ).toBe(true);
    expect(row.textContent).not.toContain("The local screen is unavailable.");
    expect(
      panel.container.querySelector('.computer__target-details[data-computer="p2"]')?.textContent,
    ).not.toContain("The local screen is unavailable.");
    expect(panel.container.textContent).not.toContain("2099.12.99");
  });

  it("keeps an online Computer with an available update green and names the missing capabilities", () => {
    const panel = view({
      online: true,
      screen: false,
      update_status: "update_available",
      update_target_version: "2099.12.99",
      update_target_build_id: "build-secret-424242",
      missing_capabilities: ["computer_mcp", "workspace_management", "append_file"],
    });
    const row = machineRow(panel.container, "p1");
    expect(row.querySelector(".computer__machine-state-text")?.textContent).toBe("Online");
    expect(
      row
        .querySelector(".computer__status-dot")
        ?.classList.contains("computer__status-dot--online"),
    ).toBe(true);
    expect(row.querySelector(".computer__machine-note")?.textContent).toBe(
      "Update available. Computer MCP, working-directory changes, appending files unavailable until this computer updates.",
    );
    expect(panel.container.textContent).toContain("Unavailable until update");
    expect(panel.container.textContent).toContain(
      "Computer MCP, working-directory changes, appending files",
    );
    // The hint names what waits for the update, never an internal version.
    expect(panel.container.textContent).not.toContain("2099.12.99");
    expect(panel.container.textContent).not.toContain("build-secret-424242");
  });

  it("hides only one available-update hint per Computer, target version, and build", () => {
    const panel = view({
      online: true,
      screen: false,
      update_status: "update_available",
      update_target_version: "v9.9.9",
      update_target_build_id: "build-1",
    });
    const ignore = element<HTMLButtonElement>(panel.container, ".computer__update-ignore");
    expect(ignore.textContent).toBe("Ignore this update");
    fireEvent.click(ignore);
    flush();
    expect(
      machineRow(panel.container, "p1").querySelector(".computer__machine-note")?.textContent,
    ).toBe("The local screen is unavailable.");
    expect(panel.container.querySelector(".computer__update-ignore")).toBeNull();
    const stored = Object.keys(localStorage).filter((key) =>
      key.startsWith("neha.computerUpdate.ignored"),
    );
    expect(stored).toHaveLength(1);
    expect(stored[0]).toContain("p1");

    // Ignoring an available update also hides its Update button and policy control.
    const actionable = view({
      online: true,
      screen: false,
      update_status: "update_available",
      update_capability: { kind: "one_click" },
      update_policy: "ask",
      update_target_version: "v9.9.10",
      update_target_build_id: "build-2",
    });
    expect(within(actionable.container).getByRole("button", { name: "Update" })).toBeTruthy();
    fireEvent.click(element<HTMLButtonElement>(actionable.container, ".computer__update-ignore"));
    flush();
    expect(within(actionable.container).queryByRole("button", { name: "Update" })).toBeNull();
    expect(actionable.container.querySelector(".computer-update-policy")).toBeNull();

    // A Local Computer on the update-only maintenance channel (`online: false`,
    // `update_status: "update_required"`, live `one_click` capability) still
    // offers the one-click Update button so stale machines can recover remotely.
    const maintenance = view({
      online: false,
      screen: false,
      update_status: "update_required",
      update_capability: { kind: "one_click" },
    });
    expect(within(maintenance.container).getByRole("button", { name: "Update" })).toBeTruthy();

    // A new target version or build is a new update message.
    for (const target of [
      { update_target_version: "v10.0.0", update_target_build_id: "build-1" },
      { update_target_version: "v9.9.9", update_target_build_id: "build-2" },
    ]) {
      const next = view({
        online: true,
        screen: false,
        update_status: "update_available",
        ...target,
      });
      expect(
        machineRow(next.container, "p1").querySelector(".computer__machine-note")?.textContent,
      ).toContain("An update is available for this computer.");
      expect(next.container.querySelector(".computer__update-ignore")).toBeTruthy();
      cleanup();
    }

    // UpdateRequired is never hidden, even when the same target was ignored.
    localStorage.clear();
    const available = view({
      online: true,
      screen: false,
      update_status: "update_available",
      update_target_version: "v9.9.9",
    });
    fireEvent.click(element<HTMLButtonElement>(available.container, ".computer__update-ignore"));
    flush();
    const required = view({
      online: false,
      screen: false,
      update_status: "update_required",
      update_target_version: "v9.9.9",
    });
    const row = machineRow(required.container, "p1");
    expect(row.querySelector(".computer__machine-state-text")?.textContent).toBe("Needs update");
    expect(row.querySelector(".computer__machine-note")?.textContent).toBe(
      "Neha on this computer needs an update before it can connect.",
    );
    expect(required.container.querySelector(".computer__update-ignore")).toBeNull();
  });

  it("aligns the update words, reasons, and capability names in Chinese", () => {
    flush(() => setLocale("zh-CN"));
    const required = view({
      online: false,
      screen: false,
      update_status: "update_required",
      update_target_version: "2099.12.99",
    });
    expect(
      machineRow(required.container, "p1").querySelector(".computer__machine-state-text")
        ?.textContent,
    ).toBe("需要更新");
    expect(
      machineRow(required.container, "p1").querySelector(".computer__machine-note")?.textContent,
    ).toBe("这台电脑上的 Neha 需要更新后才能连接。");
    expect(required.container.textContent).not.toContain("2099.12.99");

    const outdated = view({ online: false, screen: false, update_status: "space_outdated" });
    expect(
      machineRow(outdated.container, "p1").querySelector(".computer__machine-state-text")
        ?.textContent,
    ).toBe("需要更新 Space");
    expect(
      machineRow(outdated.container, "p1").querySelector(".computer__machine-note")?.textContent,
    ).toBe("这台电脑的 Neha 版本高于当前 Space。");

    const available = view({
      online: true,
      screen: false,
      update_status: "update_available",
      missing_capabilities: ["computer_mcp", "append_file"],
    });
    expect(
      machineRow(available.container, "p1").querySelector(".computer__machine-state-text")
        ?.textContent,
    ).toBe("在线");
    expect(
      machineRow(available.container, "p1").querySelector(".computer__machine-note")?.textContent,
    ).toBe("有可用更新。更新后才能使用：电脑 MCP、追加文件。");
    expect(available.container.querySelector(".computer__update-ignore")?.textContent).toBe(
      "不再提示",
    );
    cleanup();
  });
});

// A pointer or a keyboard on a screen entry is the moment to warm the Screen
// panel's chunk: the press that follows then mounts it from memory.
// A Local Computer's owner starts its update from the panel and reads each
// stage the Space reports until the update ends; the panel reads the same
// `computer_list` the page reads, once a second and no longer than a minute.
describe("ComputerPanel one-click update", () => {
  afterEach(() => {
    localStorage.clear();
    vi.useRealTimers();
  });

  const available: Partial<Computer> = {
    online: true,
    update_status: "update_available",
    update_capability: { kind: "one_click" },
    update_policy: "ask",
  };
  const updating = (progress: Computer["update_progress"]): Computer => ({
    ...computer,
    ...available,
    update_status: "updating",
    update_progress: progress,
  });

  // A Space that answers the two update commands and serves a scripted
  // `computer_list`: each read takes the next view, and the last one repeats.
  function updateSpace(script: {
    apply?: Computer | Error;
    policy?: Computer | Error;
    reads?: Computer[];
  }) {
    const reads = [...(script.reads ?? [])];
    let last: Computer | undefined;
    const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
      if (name === "computer_apply_update") {
        if (script.apply instanceof Error) throw script.apply;
        return script.apply;
      }
      if (name === "computer_set_update_policy") {
        if (script.policy instanceof Error) throw script.policy;
        return script.policy ?? { ...computer, ...available, ...args };
      }
      if (name === "computer_list") {
        const next = reads.shift() ?? last;
        last = next;
        return next ? [next] : [];
      }
      return { subagents: [] };
    });
    return { command } as unknown as Commands;
  }
  const listOf = (commands: Commands) =>
    (commands as unknown as { command: ReturnType<typeof vi.fn> }).command.mock.calls.filter(
      (call: unknown[]) => call[0] === "computer_list",
    ).length;

  it("starts the owner's update and follows its stages until the computer is up to date", async () => {
    vi.useFakeTimers();
    const commands = updateSpace({
      apply: updating({ stage: "queued" }),
      reads: [
        updating({ stage: "downloading", progress_pct: 42 }),
        updating({ stage: "installing" }),
        { ...computer, update_status: "up_to_date" },
      ],
    });
    const panel = view(available, null, bot, { commands });
    const row = machineRow(panel.container, "p1");
    expect(within(row).getByRole("button", { name: "Update" })).toBeTruthy();
    fireEvent.click(within(row).getByRole("button", { name: "Update" }));
    await Promise.resolve();
    await Promise.resolve();
    expect(commands.command).toHaveBeenCalledWith("computer_apply_update", { computer: "p1" });
    // The button gives way to the live stage; a second update cannot start.
    expect(within(row).queryByRole("button", { name: "Update" })).toBeNull();
    expect(row.querySelector(".computer__machine-state-text")?.textContent).toBe("Updating");
    expect(row.querySelector(".computer-update-controls__progress")?.textContent).toBe(
      "Waiting to start the update.",
    );

    await vi.advanceTimersByTimeAsync(1_000);
    expect(row.querySelector(".computer-update-controls__progress")?.textContent).toBe(
      "Downloading the update. 42%",
    );
    await vi.advanceTimersByTimeAsync(1_000);
    expect(row.querySelector(".computer-update-controls__progress")?.textContent).toBe(
      "Installing the update.",
    );
    await vi.advanceTimersByTimeAsync(1_000);
    // The page's own view still says an update waits; the follow's last read
    // says the machine is current, so the panel believes the follow.
    expect(panel.container.textContent).toContain("Neha on this computer is up to date.");
    expect(row.querySelector(".computer__machine-state-text")?.textContent).toBe("Online");
    expect(within(panel.container).queryByRole("button", { name: "Update" })).toBeNull();
    // The follow ended with the terminal read, and the page was never shown a
    // version, a build, or a stage the Space did not report.
    expect(listOf(commands)).toBe(3);
    await vi.advanceTimersByTimeAsync(5_000);
    expect(listOf(commands)).toBe(3);
    expect(panel.container.textContent).not.toContain("2099");
  });

  it("offers a newer update after the previous follow succeeded", async () => {
    vi.useFakeTimers();
    const first: Computer = {
      ...computer,
      ...available,
      update_target_version: "2099.12.1",
    };
    const commands = updateSpace({
      apply: { ...first, update_status: "updating", update_progress: { stage: "queued" } },
      reads: [{ ...first, update_status: "up_to_date" }],
    });
    const [current, setCurrent] = createSignal(first);
    const panel = render(() => (
      <ComputerPanel
        bot={bot}
        computer={current()}
        accountId="u1"
        commands={commands}
        conversationId="h1"
        status="idle"
        activity={null}
        onWatch={() => undefined}
      />
    ));
    fireEvent.click(within(panel.container).getByRole("button", { name: "Update" }));
    await Promise.resolve();
    await Promise.resolve();
    await vi.advanceTimersByTimeAsync(1_000);
    expect(panel.container.textContent).toContain("Neha on this computer is up to date.");

    // The list now offers a different target. The previous follow's current
    // view must not hide it or keep showing the previous success as current.
    setCurrent({ ...first, update_target_version: "2099.12.2" });
    flush();
    const row = machineRow(panel.container, "p1");
    expect(within(row).getByRole("button", { name: "Update" })).toBeTruthy();
    expect(row.querySelector(".computer__machine-state-text")?.textContent).toBe("Online");
    expect(row.textContent).not.toContain("Neha on this computer is up to date.");
  });

  it("reports a failed or rolled-back update honestly and keeps the update available", async () => {
    vi.useFakeTimers();
    const commands = updateSpace({
      apply: updating({ stage: "queued" }),
      reads: [
        {
          ...computer,
          ...available,
          update_progress: { stage: "failed", message: "digest mismatch at /usr/local/bin/neha" },
        },
      ],
    });
    const panel = view(available, null, bot, { commands });
    fireEvent.click(within(panel.container).getByRole("button", { name: "Update" }));
    await Promise.resolve();
    await Promise.resolve();
    await vi.advanceTimersByTimeAsync(1_000);
    const row = machineRow(panel.container, "p1");
    expect(row.querySelector('[role="alert"]')?.textContent).toBe(
      "The update failed. Neha on this computer was not replaced. digest mismatch at",
    );
    // A failed update is no success: the machine still needs it, and the
    // owner can try again.
    expect(panel.container.textContent).not.toContain("is up to date");
    expect(row.querySelector(".computer__machine-state-text")?.textContent).toBe("Online");
    expect(within(row).getByRole("button", { name: "Update" })).toBeTruthy();
    expect(listOf(commands)).toBe(1);
  });

  it("reports when the follow budget ends and accepts a later completion", async () => {
    vi.useFakeTimers();
    const commands = updateSpace({
      apply: updating({ stage: "waiting_for_idle" }),
      reads: [updating({ stage: "waiting_for_idle" })],
    });
    const [current, setCurrent] = createSignal<Computer>({ ...computer, ...available });
    const panel = render(() => (
      <ComputerPanel
        bot={bot}
        computer={current()}
        accountId="u1"
        commands={commands}
        conversationId="h1"
        status="idle"
        activity={null}
        onWatch={() => undefined}
      />
    ));
    fireEvent.click(within(panel.container).getByRole("button", { name: "Update" }));
    await Promise.resolve();
    await Promise.resolve();
    const row = machineRow(panel.container, "p1");
    expect(row.querySelector(".computer-update-controls__progress")?.textContent).toBe(
      "Waiting for the work running on this computer to finish.",
    );
    await vi.advanceTimersByTimeAsync(59_000);
    expect(listOf(commands)).toBe(59);
    await vi.advanceTimersByTimeAsync(1_000);
    // A minute of reading ends the follow; the update itself is not claimed
    // finished, and the machine still reads as updating.
    expect(panel.container.textContent).toContain(
      "The update has started. This page stopped following it after a minute; check back later.",
    );
    expect(row.querySelector(".computer__machine-state-text")?.textContent).toBe("Updating");
    expect(listOf(commands)).toBe(60);
    await vi.advanceTimersByTimeAsync(10_000);
    expect(listOf(commands)).toBe(60);

    // A later list read is authoritative even though this page stopped polling.
    setCurrent({ ...computer, update_status: "up_to_date" });
    flush();
    expect(panel.container.textContent).not.toContain("This page stopped following it");
    expect(
      machineRow(panel.container, "p1").querySelector(".computer__machine-state-text")?.textContent,
    ).toBe("Online");
  });

  it("names why a machine can only be updated by hand and copies only a command that works there", () => {
    const cases = [
      ["package_manager", "installed by the operating system's software manager", false],
      ["read_only_binary", "a folder its process cannot write", true],
      ["dev_build", "a development build", false],
      ["unsupported_platform", "has no self-update path", false],
      ["legacy_daemon", "too old to receive updates from the Space", false],
    ] as const;
    for (const [reason, expected, hasCommand] of cases) {
      const panel = view({
        ...available,
        update_status: "update_required",
        update_capability: { kind: "manual_only", reason },
      });
      const row = machineRow(panel.container, "p1");
      expect(row.textContent).toContain(expected);
      expect(within(row).queryByRole("button", { name: "Update" })).toBeNull();
      // A daemon too old for remote updates ships no update command; a
      // package manager, a development build, and an unsupported platform
      // update by hand without one.
      expect(row.textContent?.includes("neha update")).toBe(hasCommand);
      expect(row.textContent?.includes("daemon")).toBe(false);
      cleanup();
    }
    const readOnly = view({
      ...available,
      update_status: "update_required",
      update_capability: { kind: "manual_only", reason: "read_only_binary" },
    });
    const row = machineRow(readOnly.container, "p1");
    expect(row.textContent).toContain(
      "Make the folder containing Neha writable, stop the Neha process if it is running, then run this command.",
    );
    expect(row.textContent).toContain("The CLI also refuses while the folder is read-only.");
    expect(row.querySelector("code")?.textContent).toBe("neha update");
  });

  it("switches the owner's update policy, shows the choice while it is written, and reports a refusal", async () => {
    const policy = { ...computer, ...available, update_policy: "auto" as const };
    const commands = updateSpace({ policy });
    const panel = view(available, null, bot, { commands });
    const row = machineRow(panel.container, "p1");
    const pressed = () =>
      [...row.querySelectorAll<HTMLButtonElement>(".segmented__item")]
        .filter((button) => button.getAttribute("aria-pressed") === "true")
        .map((button) => button.textContent);
    expect(pressed()).toEqual(["Ask me first"]);
    expect(row.textContent).toContain("You start each update yourself.");
    fireEvent.click(within(row).getByRole("button", { name: "Update automatically" }));
    await Promise.resolve();
    await Promise.resolve();
    expect(commands.command).toHaveBeenCalledWith("computer_set_update_policy", {
      computer: "p1",
      policy: "auto",
    });
    expect(pressed()).toEqual(["Update automatically"]);
    expect(row.textContent).toContain("The Space updates this computer when it is idle");

    const refused = updateSpace({ policy: new Error("no such Computer") });
    const next = view(available, null, bot, { commands: refused });
    const nextRow = machineRow(next.container, "p1");
    fireEvent.click(within(nextRow).getByRole("button", { name: "Update automatically" }));
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    expect(nextRow.textContent).toContain("The update policy could not be changed.");
    expect(
      [...nextRow.querySelectorAll<HTMLButtonElement>(".segmented__item")]
        .filter((button) => button.getAttribute("aria-pressed") === "true")
        .map((button) => button.textContent),
    ).toEqual(["Ask me first"]);
  });

  it("keeps the update controls and the policy from another User", () => {
    const commands = updateSpace({});
    const panel = view({ ...available, update_status: "update_required" }, null, bot, {
      commands,
      accountId: "u2",
    });
    expect(within(panel.container).queryByRole("button", { name: "Update" })).toBeNull();
    expect(panel.container.querySelector(".segmented")).toBeNull();
    expect(panel.container.querySelector(".computer-update-controls")).toBeNull();
    expect(panel.container.textContent).not.toContain("Ask me first");
    expect(commands.command).not.toHaveBeenCalledWith("computer_apply_update", expect.anything());
  });

  it("names the stage of an update it did not start", () => {
    const panel = view({
      ...available,
      update_status: "updating",
      update_progress: { stage: "downloading", progress_pct: 42 },
    });
    const row = machineRow(panel.container, "p1");
    expect(row.querySelector(".computer__machine-state-text")?.textContent).toBe("Updating");
    expect(row.querySelector(".computer__machine-note")?.textContent).toBe(
      "Downloading the update. 42%",
    );
    expect(within(row).queryByRole("button", { name: "Update" })).toBeNull();
    expect(
      row
        .querySelector(".computer__status-dot")
        ?.classList.contains("computer__status-dot--danger"),
    ).toBe(false);
    expect(panel.container.textContent).not.toContain("An update is being applied");
  });

  it("shows live progress and a meter for a Desktop update tracked by the Space", () => {
    const panel = view({
      ...available,
      update_status: "updating",
      update_capability: { kind: "desktop_app" },
      update_progress: { stage: "downloading", progress_pct: 42 },
    });
    const row = machineRow(panel.container, "p1");
    const meter = within(row).getByRole("progressbar", { name: "Updating" });
    expect(meter.getAttribute("aria-valuenow")).toBe("42");
    expect(meter.getAttribute("aria-valuetext")).toBe("Downloading the update. 42%");
  });

  it("shows a Desktop handoff after the Space restores the Computer's normal status", () => {
    const panel = view({
      online: true,
      update_status: "up_to_date",
      update_capability: { kind: "desktop_app" },
      update_progress: {
        stage: "installing",
        message: "the update was handed to the Desktop shell; check the app for its outcome",
      },
    });
    const row = machineRow(panel.container, "p1");
    expect(row.querySelector(".computer-update-controls__result")?.textContent).toBe(
      "This computer runs an older Desktop app, so the update was only pre-downloaded. On that computer, choose Restart to Update from the menu bar or tray to finish this upgrade; future updates will then finish automatically.",
    );
    expect(row.textContent).not.toContain("Neha on this computer is up to date.");
    expect(within(row).queryByRole("button", { name: "Update" })).toBeNull();
  });

  it("keeps update_required copy truthful after a Desktop handoff and renders updateHint when screen is offered", () => {
    const handedOffRequired = view({
      online: false,
      screen: false,
      update_status: "update_required",
      update_capability: { kind: "desktop_app" },
      update_progress: {
        stage: "installing",
        message: "handed off to Desktop",
      },
    });
    const row = machineRow(handedOffRequired.container, "p1");
    expect(row.querySelector(".computer__machine-note")?.textContent).toBe(
      "Neha on this computer needs an update before it can connect.",
    );
    expect(within(row).getByRole("button", { name: "Update" })).toBeTruthy();

    const withScreen = view({
      online: true,
      screen: true,
      supports_local_viewing: true,
      update_status: "update_available",
      update_capability: { kind: "one_click" },
      missing_capabilities: ["document_engine"],
    });
    const screenRow = machineRow(withScreen.container, "p1");
    expect(screenRow.querySelector(".computer__machine-note")?.textContent).toContain(
      "document tools",
    );
  });

  it("shows the Space's reason when it refuses to start the update", async () => {
    const commands = updateSpace({
      apply: new Error("this Space has no update package for this Computer's platform"),
    });
    const panel = view(available, null, bot, { commands });
    fireEvent.click(within(panel.container).getByRole("button", { name: "Update" }));
    await Promise.resolve();
    await Promise.resolve();
    await Promise.resolve();
    const row = machineRow(panel.container, "p1");
    expect(row.querySelector('[role="alert"]')?.textContent).toBe(
      "The update could not be started. this Space has no update package for this Computer's platform",
    );
    // The refusal is closed and the control is offered again.
    fireEvent.click(within(row).getByRole("button", { name: "Close" }));
    flush();
    expect(row.querySelector('[role="alert"]')).toBeNull();
    expect(within(row).getByRole("button", { name: "Update" })).toBeTruthy();
  });
});

describe("ComputerPanel screen preload", () => {
  it("warms the chunk from the preview card's pointer and focus", () => {
    const preview = view({ kind: "hosted", screen: true });
    const frame = element<HTMLButtonElement>(
      preview.container,
      "button.computer__machine-head--action",
    );
    fireEvent(frame, new Event("pointerenter"));
    expect(preloadScreenPanel).toHaveBeenCalledTimes(1);
    frame.focus();
    expect(preloadScreenPanel).toHaveBeenCalledTimes(2);
    // The warm-up is not the open: the reader still presses to see the Screen.
    expect(preview.onWatch).not.toHaveBeenCalled();
  });

  it("warms the chunk from the remote Local Watch control", () => {
    const local = view(
      { kind: "local", screen: true, supports_local_viewing: true, screen_viewers: 1 },
      null,
    );
    const watch = element<HTMLButtonElement>(local.container, ".computer__watch");
    fireEvent(watch, new Event("pointerenter"));
    expect(preloadScreenPanel).toHaveBeenCalledTimes(1);
    watch.focus();
    expect(preloadScreenPanel).toHaveBeenCalledTimes(2);
    expect(local.onWatch).not.toHaveBeenCalled();
  });

  it("offers nothing to warm for this device's own Local screen", () => {
    const here = view({ kind: "local", screen: true, supports_local_viewing: true }, "p1");
    expect(here.container.querySelector(".computer__machine-head--action")).toBeNull();
    expect(here.container.querySelector(".computer__watch")).toBeNull();
    expect(preloadScreenPanel).not.toHaveBeenCalled();

    // A Local screen this browser may not watch is unavailable to it too.
    const unwatchable = view({ kind: "local", screen: true }, null);
    expect(unwatchable.container.querySelector(".computer__watch")).toBeNull();
    expect(preloadScreenPanel).not.toHaveBeenCalled();
  });
});

describe("ComputerPanel activity and details", () => {
  it("shows current work before the computers only while the Chat has work", () => {
    const idle = view();
    expect(idle.container.querySelector(".computer__work")).toBeNull();

    const working = view({}, null, bot, {
      status: "working",
      activity: activityAt("p1"),
    });
    const work = element<HTMLElement>(working.container, ".computer__work");
    const machine = element(working.container, ".computer__machine");
    expect(element(work, ".computer__ongoing-title").textContent).toBe("Working");
    expect(element(work, ".computer__ongoing-sub").textContent).toBe("Working on Studio Laptop…");
    expect(work.compareDocumentPosition(machine) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("keeps one machine row for an idle Computer and the same row while a Run works", () => {
    const idle = view();
    const row = machineRow(idle.container, "p1");
    expect(row.querySelector(".computer__machine-name")?.textContent).toBe("Studio Laptop");
    expect(row.querySelector(".computer__machine-state")?.textContent).toContain("Online");
    expect(row.querySelector(".computer__machine-note")?.textContent).toBe(
      "The local screen is unavailable.",
    );
    // The details the row leads to keep the record.
    expect(element(idle.container, ".computer__facts").textContent).toContain("Working directory");

    // A live Run adds the work row above the same machine row.
    const working = view({}, null, bot, { status: "working", activity: activityAt("p1") });
    const workingRow = machineRow(working.container, "p1");
    expect(workingRow.querySelector(".computer__machine-note")?.textContent).toBe(
      "The local screen is unavailable.",
    );
    expect(working.container.querySelector(".computer__work")).toBeTruthy();
  });

  it("stops claiming live work while the connection is uncertain", () => {
    const command = vi.fn(async () => ({ subagents: [] }));
    const uncertain = view({}, null, bot, {
      status: "working",
      activity: activityAt("p1"),
      connectionUncertain: true,
      commands: { command } as unknown as Commands,
    });
    expect(uncertain.container.querySelector(".computer__work")).toBeNull();
    expect(uncertain.container.querySelector(".computer__ongoing-title")).toBeNull();
    expect(command).not.toHaveBeenCalledWith("run_list", expect.anything());

    const failed = view({}, null, bot, {
      status: "failed",
      activity: activityAt("p1"),
      connectionUncertain: true,
    });
    expect(failed.container.querySelector(".computer__work")).toBeTruthy();
    expect(element(failed.container, ".computer__ongoing-title").textContent).toBe("Failed");
  });

  it("keeps a compact work summary and opens the plan quick look from it", () => {
    const onOpenPlan = vi.fn();
    const onOpenRun = vi.fn();
    const activity: RunActivity = {
      run: "r1",
      step: 4,
      actions: [
        {
          action: "a1",
          step: 4,
          tool: "shell",
          server: null,
          status: "running",
          error: null,
          image: null,
        } as ToolAction,
      ],
      plan: [
        { title: "Read the folder", state: "done" },
        { title: "Summarize the interviews", state: "doing" },
        { title: "Send the brief", state: "pending" },
      ],
      files: [],
      error: null,
      usage: null,
    };
    const working = view({}, null, bot, { status: "working", activity, onOpenPlan, onOpenRun });
    const work = element<HTMLElement>(working.container, ".computer__work");
    expect(element(work, ".computer__ongoing-title").textContent).toBe("Summarize the interviews");
    expect(element(work, ".computer__ongoing-sub").textContent).toBe("Working on Studio Laptop…");
    // The work section is one compact summary: no persistent progress bar and
    // no per-step list before the reader asks for the plan.
    expect(work.querySelector(".computer__progress")).toBeNull();
    expect(work.querySelector(".computer__bar")).toBeNull();
    expect(work.querySelector(".computer__count")).toBeNull();
    expect(work.querySelector(".computer__plan")).toBeNull();
    expect(work.textContent).not.toContain("Send the brief");
    expect(work.textContent).not.toContain("shell");
    expect(work.textContent).not.toContain("Step");

    const row = element<HTMLButtonElement>(work, "button.computer__ongoing");
    fireEvent.click(row);
    expect(onOpenPlan).toHaveBeenCalledExactlyOnceWith("r1", row);
    expect(onOpenRun).not.toHaveBeenCalled();
  });

  it("keeps the Run entry when the work has no plan, is waiting, or failed", () => {
    const onOpenPlan = vi.fn();
    const onOpenRun = vi.fn();
    const planned = {
      ...activityAt("p1"),
      plan: [{ title: "Search mail", state: "doing" as const }],
    };
    const noPlan = view({}, null, bot, {
      status: "working",
      activity: activityAt("p1"),
      onOpenPlan,
      onOpenRun,
    });
    fireEvent.click(element<HTMLButtonElement>(noPlan.container, "button.computer__ongoing"));
    expect(onOpenPlan).not.toHaveBeenCalled();
    expect(onOpenRun).toHaveBeenCalledTimes(1);

    for (const status of ["waiting", "failed"] as const) {
      const other = view({}, null, bot, { status, activity: planned, onOpenPlan, onOpenRun });
      fireEvent.click(element<HTMLButtonElement>(other.container, "button.computer__ongoing"));
    }
    expect(onOpenPlan).not.toHaveBeenCalled();
    expect(onOpenRun).toHaveBeenCalledTimes(3);
  });

  it("places scheduled tasks after the computers and before the low-frequency details", () => {
    const panel = view({}, null, bot, { schedule: scheduleProps() });
    const schedule = element(panel.container, ".computer__schedule");
    const machine = element(panel.container, ".computer__machine");
    const details = element(panel.container, "details.computer__more");
    expect(
      machine.compareDocumentPosition(schedule) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      schedule.compareDocumentPosition(details) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(schedule.textContent).toContain("New automation");

    // A Group's panel or a standalone panel has no schedule read, so the
    // section is absent rather than rendered empty.
    expect(view().container.querySelector(".computer__schedule")).toBeNull();
  });

  it("opens Automations from the schedule preview's manage entry", () => {
    const work: AutomationView = {
      work: "w1",
      bot: "b1",
      conversation: "h1",
      creator: "someone-else",
      name: "Collect interviews",
      trigger: { kind: "schedule", weekly: { weekdays: ["fri"], time: "17:00" } },
      prompt: "Collect the interviews",
      time_zone: "UTC",
      paused: false,
      done: false,
      next_due: "2026-12-18T17:00:00.000Z",
      failures: 0,
      webhook_secret_configured: false,
      webhook_queued_count: 0,
      seq: "1",
    };
    // The panel's preview never offers per-row pause; it hands the reader to
    // the one Automations management page.
    const schedule = scheduleProps({ rows: [work] });
    const panel = view({}, null, bot, { accountId: "u2", schedule });
    expect(panel.container.querySelector(".computer__schedule input[role='switch']")).toBeNull();
    expect(panel.container.querySelector(".computer__schedule-summary")?.textContent).toBe(
      "1 active",
    );
    const manage = [...panel.container.querySelectorAll<HTMLButtonElement>("button")].find(
      (candidate) => candidate.textContent?.trim() === "Manage in Automations",
    );
    if (!manage) throw new Error("no Manage in Automations action");
    fireEvent.click(manage);
    expect(schedule.onManage).toHaveBeenCalledTimes(1);
  });

  it("keeps the record facts and Workspace folded in the shared disclosure", () => {
    const panel = view({});
    const details = element<HTMLDetailsElement>(panel.container, "details.computer__more");
    expect(details.open).toBe(false);
    expect(element(details, "summary").textContent).toContain("Details");
    expect(element(details, ".computer__facts").textContent).toContain("Working directory");
    expect(element(details, ".computer__workspace .copyable-value__action")).toBeTruthy();
    // The row above the fold already names the machine and its real state.
    expect(element(panel.container, ".computer__machine-state").textContent).toContain("Online");
    fireEvent.click(element(details, "summary"));
    flush();
    expect(details.open).toBe(true);
  });

  it("opens the Run from the current-work row", () => {
    const onOpenRun = vi.fn();
    const activity: RunActivity = {
      ...activityAt("p1"),
      run: "r9",
      plan: [{ title: "Search mail", state: "doing" }],
    };
    const panel = view({}, null, bot, { status: "working", activity, onOpenRun });
    const row = element<HTMLButtonElement>(panel.container, "button.computer__ongoing");
    expect(element(row, ".computer__ongoing-title").textContent).toBe("Search mail");
    expect(row.querySelector(".computer__ongoing-mark")?.getAttribute("data-status")).toBe(
      "running",
    );
    fireEvent.click(row);
    expect(onOpenRun).toHaveBeenCalledTimes(1);
    expect(onOpenRun.mock.calls[0]?.[0]).toBe("r9");
    expect(onOpenRun.mock.calls[0]?.[1]).toBe(row);

    // Without an opener the row states the work without claiming an action.
    const closed = view({}, null, bot, { status: "working", activity });
    expect(closed.container.querySelector("button.computer__ongoing")).toBeNull();
    expect(element(closed.container, ".computer__ongoing-title").textContent).toBe("Search mail");
  });

  it("shows the Bot's last Run with a meaningful title while idle and opens it", async () => {
    const started = "2026-12-20T01:19:00.000Z";
    vi.useFakeTimers({ toFake: ["Date"], now: new Date(started) });
    try {
      const onOpenRun = vi.fn();
      const panel = view({}, null, bot, {
        commands: runCommands(
          runListItem({ run: "r7", title: "Weekly report", started_at: started }),
        ),
        onOpenRun,
        messages: [requestMessage({ id: "m1", text: "**Check** the invitations" })],
      });
      const row = await waitFor(() =>
        element<HTMLButtonElement>(panel.container, "button.computer__ongoing"),
      );
      expect(element(panel.container, ".computer__work-title").textContent).toBe(
        "Most recent work",
      );
      expect(element(row, ".computer__ongoing-title").textContent).toBe("Weekly report");
      expect(
        element<HTMLTimeElement>(row, ".computer__ongoing-sub time").getAttribute("datetime"),
      ).toBe(started);
      expect(element(row, ".computer__ongoing-sub").textContent).toBe(
        `Chat · Completed · ${timeOfDay(started)} (${dateTimeLabel(started)})`,
      );
      expect(panel.container.querySelector(".computer__work")?.textContent).not.toContain(
        "Check the invitations",
      );
      fireEvent.click(row);
      expect(onOpenRun).toHaveBeenCalledExactlyOnceWith("r7", row);
    } finally {
      vi.useRealTimers();
    }
  });

  it("names an untitled last Run by the exact request Message from this Chat", async () => {
    const started = "2026-12-20T01:19:00.000Z";
    vi.useFakeTimers({ toFake: ["Date"], now: new Date(started) });
    try {
      const onOpenRun = vi.fn();
      const panel = view({}, null, bot, {
        commands: runCommands(
          runListItem({
            run: "r11",
            message: "m-request",
            title: undefined,
            started_at: started,
            duration_ms: 90,
          }),
        ),
        onOpenRun,
        messages: [
          requestMessage({ id: "m-newer", text: "A newer message" }),
          requestMessage({
            id: "m-request",
            text: "**Which** invitation is the latest?\n\nPlease compare the two files.",
          }),
        ],
      });
      const row = await waitFor(() =>
        element<HTMLButtonElement>(panel.container, "button.computer__ongoing"),
      );
      expect(element(row, ".computer__ongoing-title").textContent).toBe(
        "Which invitation is the latest? Please compare the two files.",
      );
      expect(element(row, ".computer__ongoing-sub").textContent).toBe(
        `Chat · Completed · ${timeOfDay(started)} (${dateTimeLabel(started)})`,
      );
      expect(panel.container.querySelector(".computer__work")?.textContent).not.toContain(
        "A newer message",
      );
      fireEvent.click(row);
      expect(onOpenRun).toHaveBeenCalledExactlyOnceWith("r11", row);
    } finally {
      vi.useRealTimers();
    }
  });

  it("uses the last Run's status and short date without exposing a raw error", async () => {
    const started = "2026-06-18T12:00:00.000Z";
    vi.useFakeTimers({ toFake: ["Date"], now: new Date("2026-06-20T12:00:00.000Z") });
    try {
      const panel = view({}, null, bot, {
        commands: runCommands(
          runListItem({
            run: "r8",
            status: "failed",
            title: undefined,
            started_at: started,
            error: "the Provider timed out",
          }),
        ),
      });
      await waitFor(() =>
        expect(panel.container.querySelector(".computer__ongoing-title")?.textContent).toBe(
          "Failed",
        ),
      );
      expect(element(panel.container, ".computer__ongoing-sub").textContent).toBe(
        `Chat · ${dayLabel(started, "en-US")} (${dateTimeLabel(started)})`,
      );
      expect(panel.container.textContent).not.toContain("the Provider timed out");
    } finally {
      vi.useRealTimers();
    }
  });

  it("localizes a known failure and omits an untrusted background title", async () => {
    const started = "2026-12-20T01:19:00.000Z";
    vi.useFakeTimers({ toFake: ["Date"], now: new Date(started) });
    try {
      const panel = view({}, null, bot, {
        commands: runCommands(
          runListItem({
            run: "r12",
            origin: "subagent",
            title: "Subagent",
            status: "failed",
            started_at: started,
            error: "the Provider rejected the credential (HTTP 401): invalid API key",
          }),
        ),
      });
      const row = await waitFor(() => element<HTMLElement>(panel.container, ".computer__ongoing"));
      expect(element(row, ".computer__ongoing-title").textContent).toBe("Failed");
      expect(panel.container.textContent).not.toContain("Subagent");
      expect(element(row, ".computer__ongoing-sub").textContent).toContain(
        "The Provider rejected this Model's credential.",
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it("labels a budget-stopped Subagent as background work while a main Run keeps continue copy", async () => {
    const started = "2026-12-20T01:19:00.000Z";
    vi.useFakeTimers({ toFake: ["Date"], now: new Date(started) });
    try {
      const error =
        "I stopped this run at its next safe point because it reached its Action limit: actions used: 1000 (limit: 1000).";
      const subagentPanel = view({}, null, bot, {
        commands: runCommands(
          runListItem({
            run: "r13",
            origin: "subagent",
            title: "Subagent",
            status: "failed",
            started_at: started,
            error,
          }),
        ),
      });
      const subagentRow = await waitFor(() =>
        element<HTMLElement>(subagentPanel.container, ".computer__ongoing"),
      );
      const subagentSub = element(subagentRow, ".computer__ongoing-sub").textContent ?? "";
      expect(subagentSub).toContain(
        "This background work reached its single-run action limit (1000) and stopped automatically. The Bot has been notified to handle the next steps.",
      );
      expect(subagentSub).not.toContain("continue");
      expect(subagentPanel.container.textContent).not.toContain("Subagent");

      // A main Run keeps the reply "continue" copy.
      const mainPanel = view({}, null, bot, {
        commands: runCommands(
          runListItem({
            run: "r14",
            origin: "user",
            title: "Main work",
            status: "failed",
            started_at: started,
            error,
          }),
        ),
      });
      const mainRow = await waitFor(() =>
        element<HTMLElement>(mainPanel.container, ".computer__ongoing"),
      );
      expect(element(mainRow, ".computer__ongoing-sub").textContent).toContain(
        "Work stopped at the limit of 1000 steps. Reply “continue” to resume, or split the task and try again.",
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the status title instead of borrowing another Chat's or a Bot's Message", async () => {
    const cases: { run: Partial<RunListItem>; message: Message }[] = [
      // Last work belonged to another Chat: the current Chat's list is not a
      // preview of that Conversation, even when an id happens to match.
      {
        run: { chat: "h2" },
        message: requestMessage({ id: "m1", chat: "h2", text: "Another chat's request" }),
      },
      // An automatic Run's anchor is not a User request.
      {
        run: { origin: "automation" },
        message: requestMessage({ id: "m1", text: "An automatic instruction" }),
      },
      // The Message that matches the id is not authored by a User.
      {
        run: {},
        message: requestMessage({
          id: "m1",
          author: { kind: "bot", id: "b1" },
          text: "A Bot instruction",
        }),
      },
    ];
    for (const item of cases) {
      const panel = view({}, null, bot, {
        commands: runCommands(
          runListItem({
            run: "r12",
            title: undefined,
            status: "succeeded",
            ...item.run,
          }),
        ),
        messages: [item.message],
      });
      await waitFor(() =>
        expect(panel.container.querySelector(".computer__ongoing-title")?.textContent).toBe(
          "Completed",
        ),
      );
      expect(panel.container.querySelector(".computer__work")?.textContent).not.toContain(
        item.message.text,
      );
    }
  });

  it("names the last Run's origin, status, and short time without a raw error", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "run_list") {
        return {
          runs: [
            runListItem({
              run: "r9",
              bot: "b1",
              title: "Nightly check",
              origin: "automation",
              status: "failed",
              duration_ms: 2_000,
              started_at: "2026-12-20T01:19:00.000Z",
              error: "the Provider rejected the credential",
            }),
          ],
        };
      }
      return { subagents: [] };
    });
    const panel = view({}, null, bot, { commands: { command } as unknown as Commands });
    await waitFor(() =>
      expect(panel.container.querySelector(".computer__ongoing-sub")?.textContent).toMatch(
        /^Automation · Failed · /,
      ),
    );
    const sub = panel.container.querySelector(".computer__ongoing-sub")?.textContent ?? "";
    expect(sub).not.toContain("the Provider rejected the credential");
  });

  it("names a Group as the last Run's origin", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "run_list") {
        return {
          runs: [
            runListItem({
              run: "r10",
              bot: "b1",
              chat: "g1",
              title: "Group check",
              origin: "user",
              status: "succeeded",
            }),
          ],
        };
      }
      return { subagents: [] };
    });
    const panel = view({}, null, bot, {
      commands: { command } as unknown as Commands,
      groupIds: ["g1"],
    });
    await waitFor(() =>
      expect(panel.container.querySelector(".computer__ongoing-sub")?.textContent).toMatch(
        /^Group · Completed · /,
      ),
    );
  });

  it("renders one row per Computer even when two share a name", () => {
    const twin: Computer = {
      ...grantedComputer,
      id: "p2",
      name: "Studio Laptop",
      online: false,
    };
    const panel = view(
      {},
      null,
      { ...bot, granted_computers: ["p2"] },
      {
        computers: [computer, twin],
      },
    );
    const rows = machineRows(panel.container);
    expect(rows.map((row) => row.dataset.computer)).toEqual(["p1", "p2"]);
    expect(rows[0]?.querySelector(".computer__machine-tag")?.textContent).toBe("Home");
    expect(rows[1]?.querySelector(".computer__machine-tag")).toBeNull();
    // The connection word and the screen reason stay separate facts.
    expect(rows[0]?.querySelector(".computer__machine-state")?.textContent).toContain("Online");
    expect(rows[1]?.querySelector(".computer__machine-state")?.textContent).toContain("Offline");
    expect(rows[0]?.querySelector(".computer__machine-note")?.textContent).toBe(
      "The local screen is unavailable.",
    );
    expect(rows[1]?.querySelector(".computer__machine-note")?.textContent).toBe(
      "Not connected to the Space.",
    );
    expect(panel.container.querySelector(".computer__targets")).toBeNull();
  });

  it("offers Manage memory beside the schedule preview for every schedule read", () => {
    const work: AutomationView = {
      work: "w1",
      bot: "b1",
      conversation: "h1",
      creator: "u1",
      name: "Collect interviews",
      trigger: { kind: "schedule", weekly: { weekdays: ["fri"], time: "17:00" } },
      prompt: "Collect the interviews",
      time_zone: "UTC",
      paused: false,
      done: false,
      next_due: "2026-12-18T17:00:00.000Z",
      failures: 0,
      webhook_secret_configured: false,
      webhook_queued_count: 0,
      seq: "1",
    };
    const schedule = scheduleProps({ rows: [work] });
    const panel = view({}, null, bot, { schedule });
    const machine = element(panel.container, ".computer__machine");
    const memory = element<HTMLButtonElement>(panel.container, ".computer__memory");
    expect(machine.compareDocumentPosition(memory) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(memory.textContent).toBe("Manage memory");
    fireEvent.click(memory);
    expect(schedule.onBot).toHaveBeenCalledWith("memory");

    // The preview no longer carries Manage memory, so the panel always adds it.
    const empty = view({}, null, bot, { schedule: scheduleProps() });
    expect(empty.container.querySelector(".computer__memory")).toBeTruthy();
    expect(empty.container.textContent).toContain("Manage memory");
  });

  it("draws the Computer rows and the low-frequency entries on one surface each", () => {
    const panel = view({}, null, bot, { schedule: scheduleProps() });
    const machine = element<HTMLElement>(panel.container, ".computer__machine");
    const list = element<HTMLElement>(machine, "ul.computer__machines--card");
    expect(list.querySelectorAll(".computer__machine-row").length).toBeGreaterThan(0);
    // The group title stays outside the card.
    expect(element(machine, ".computer__section").contains(list)).toBe(false);

    const extras = element<HTMLElement>(panel.container, ".computer__extras");
    expect(extras.contains(element<HTMLElement>(panel.container, ".computer__memory"))).toBe(true);
    expect(extras.contains(element<HTMLElement>(panel.container, "details.computer__more"))).toBe(
      true,
    );
  });

  it("drops a late last-Run answer after switching Bots", async () => {
    let releaseFirst: (answer: { runs: RunListItem[] }) => void = () => {};
    const first = new Promise<{ runs: RunListItem[] }>((resolve) => {
      releaseFirst = resolve;
    });
    const command = vi.fn(async (name: string, args?: { bot?: string }) => {
      if (name === "run_list") {
        if (args?.bot === "b1") return await first;
        return { runs: [runListItem({ run: "r2", bot: "b2", title: "Quill work" })] };
      }
      return { subagents: [] };
    });
    const [shown, setShown] = createSignal<Bot>(bot);
    const panel = render(() => (
      <ComputerPanel
        bot={shown()}
        computer={computer}
        accountId="u1"
        commands={{ command } as unknown as Commands}
        conversationId="h1"
        status="idle"
        activity={null}
        onWatch={vi.fn()}
      />
    ));
    await waitFor(() => expect(command).toHaveBeenCalledWith("run_list", { bot: "b1", limit: 1 }));
    flush(() => setShown({ ...bot, id: "b2", name: "Quill" }));
    await waitFor(() =>
      expect(element(panel.container, ".computer__ongoing-title").textContent).toBe("Quill work"),
    );
    releaseFirst({ runs: [runListItem({ run: "r1", title: "Scout work" })] });
    await Promise.resolve();
    await Promise.resolve();
    flush();
    expect(element(panel.container, ".computer__ongoing-title").textContent).toBe("Quill work");
  });

  it("copies the Workspace from the disclosure", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    const panel = view({});
    const copy = element<HTMLButtonElement>(
      panel.container,
      ".computer__workspace .copyable-value__action",
    );
    fireEvent.click(copy);
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("/work"));
    await waitFor(() =>
      expect(copy.getAttribute("aria-label")).toBe("Working directory path copied"),
    );
  });
});

describe("ComputerPanel recent work and Hosted Compute", () => {
  it("hides stale step and plan progress when the Chat is idle", () => {
    const commands = { command: vi.fn(async () => ({ subagents: [] })) } as unknown as Commands;
    const panel = render(() => (
      <ComputerPanel
        bot={bot}
        computer={{ ...computer, kind: "hosted", screen: true, asleep: true }}
        accountId="u1"
        commands={commands}
        conversationId="h1"
        localComputerId={null}
        status="idle"
        activity={{
          run: "r-old",
          step: 25,
          actions: [],
          plan: [{ title: "Old step", state: "done" }],
          files: [],
          error: null,
          usage: null,
        }}
        onWatch={vi.fn()}
      />
    ));
    // An idle Chat has no work line to explain.
    expect(panel.container.querySelector(".computer__work")).toBeNull();
    expect(panel.container.querySelector(".computer__now")).toBeNull();
    expect(panel.container.querySelector(".computer__progress")).toBeNull();
  });

  it("shows the Hosted Compute rate, the awake time, and an idle Stop", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "computer_capabilities") {
        return {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 5,
          space_used: 0,
          always_on: false,
          compute_supported: true,
          compute_rate_micro_usd_per_hour: 60_000,
          compute_paused: false,
        };
      }
      if (name === "computer_stop") return { computer: { id: "p1" } };
      return { subagents: [] };
    });
    const panel = view(
      {
        ...computer,
        kind: "hosted",
        screen: true,
        awake_since: new Date(Date.now() - 14 * 60_000).toISOString(),
      },
      null,
      bot,
      { commands: { command } as unknown as Commands },
    );
    await waitFor(() => expect(panel.container.textContent).toContain("Hosted Compute: $0.06/hr"));
    expect(panel.container.textContent).toContain("Awake · 14m");

    fireEvent.click(panel.getByRole("button", { name: "Stop" }));
    fireEvent.click(
      await waitFor(() =>
        panel.getByRole<HTMLButtonElement>("button", { name: "Stop Studio Laptop?" }),
      ),
    );
    await waitFor(() => expect(command).toHaveBeenCalledWith("computer_stop", { computer: "p1" }));
  });

  it("shows a soft notice while usage drains the Computer", async () => {
    const panel = view({
      ...computer,
      kind: "hosted",
      screen: true,
      draining_reason: "Space credit exhausted",
    });
    await waitFor(() =>
      expect(panel.container.querySelector(".computer__drain")?.textContent).toContain(
        "sleeps within 60 seconds",
      ),
    );
  });
});

// A worker-backed Hosted Computer bills its running time. The owner can stop
// it while the Chat is idle, and only on a Computer this Space actually bills.
describe("ComputerPanel Hosted Compute controls", () => {
  function hostedCommands(options: {
    alwaysOn?: boolean;
    computeSupported?: boolean;
    stop?: boolean;
  }) {
    const command = vi.fn(async (name: string) => {
      if (name === "computer_capabilities") {
        return {
          hosted_computers: true,
          limit: 3,
          used: 1,
          space_limit: 5,
          space_used: 1,
          always_on: options.alwaysOn ?? false,
          compute_supported: options.computeSupported ?? true,
          compute_rate_micro_usd_per_hour: 60_000,
          compute_paused: false,
        };
      }
      if (name === "computer_stop") return { computer: { id: "p1" } };
      return { subagents: [] };
    });
    return { command } as unknown as Commands;
  }

  it("offers the owner Stop only while the Chat is idle", async () => {
    const commands = hostedCommands({ stop: true });
    const working = view(
      { kind: "hosted", screen: true, online: true, awake_since: "2026-12-10T10:00:00Z" },
      null,
      bot,
      { commands, status: "working" },
    );
    // The Space refuses a Stop while a Run or watcher holds the Computer.
    await waitFor(() =>
      expect(working.container.textContent).toContain("Hosted Compute: $0.06/hr"),
    );
    expect(working.container.querySelector(".computer__stop")).toBeNull();

    const panel = view(
      { kind: "hosted", screen: true, online: true, awake_since: "2026-12-10T10:00:00Z" },
      null,
      bot,
      { commands },
    );
    const stop = await waitFor(() => {
      const found = panel.container.querySelector<HTMLButtonElement>(".computer__stop");
      expect(found).toBeTruthy();
      return found as HTMLButtonElement;
    });
    // The control takes the design system's compact button step.
    expect(stop.classList.contains("btn--sm")).toBe(true);
    fireEvent.click(stop);
    fireEvent.click(
      await waitFor(() =>
        panel.getByRole<HTMLButtonElement>("button", { name: "Stop Studio Laptop?" }),
      ),
    );
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("computer_stop", { computer: "p1" }),
    );
  });

  it("never reads a Local Computer as awake from the Space's Compute capability", () => {
    // A Local Computer is never billed, so it keeps the channel's online word
    // and the panel never reads the Space's Compute capability for it. A Space
    // that runs worker-backed Hosted Computers must not turn it into a Desktop.
    const commands = hostedCommands({});
    const panel = view({ kind: "local", screen: false, online: true }, null, bot, { commands });
    expect(panel.container.querySelector(".computer__facts")?.textContent).toContain("Online");
    expect(panel.container.textContent).not.toContain("Awake");
    expect(commands.command).not.toHaveBeenCalledWith("computer_capabilities");
  });

  it("offers no Stop to another User or on a Computer this Space does not bill", async () => {
    const otherUser = view({ kind: "hosted", online: true }, null, bot, {
      commands: hostedCommands({}),
      accountId: "u2",
    });
    expect(otherUser.container.querySelector(".computer__stop")).toBeNull();

    const alwaysOn = view({ kind: "hosted", online: true }, null, bot, {
      commands: hostedCommands({ alwaysOn: true }),
    });
    expect(alwaysOn.container.querySelector(".computer__stop")).toBeNull();

    // A Space without worker-backed Hosted Computers has no charge to stop,
    // even when the capability answer omits `always_on`.
    const noCompute = view({ kind: "hosted", online: true }, null, bot, {
      commands: hostedCommands({ computeSupported: false }),
    });
    expect(noCompute.container.querySelector(".computer__stop")).toBeNull();

    // A Local Computer never bills, whatever the Space capability says.
    const local = view({ kind: "local", online: true }, null, bot, {
      commands: hostedCommands({}),
    });
    expect(local.container.querySelector(".computer__stop")).toBeNull();
  });

  it("names the built-in Space Computer in the reader's language", () => {
    const panel = view({ kind: "hosted", screen: true, space: true, name: "Space Computer" });
    expect(
      machineRow(panel.container, "p1").querySelector(".computer__machine-name")?.textContent,
    ).toBe("Default Computer");
    expect(panel.container.querySelector(".computer__facts")?.textContent).toContain(
      "Default Computer",
    );
    expect(panel.container.textContent).not.toContain("Space Computer");
  });

  it("shows the server's draining reason instead of assuming usage ran out", () => {
    const panel = view(
      {
        kind: "hosted",
        screen: true,
        draining_reason: "Hosted Computers are paused by the Operator",
      },
      null,
      bot,
    );
    const drain = panel.container.querySelector(".computer__drain");
    expect(drain?.textContent).toContain("Hosted Computers are paused by the Operator");
    expect(drain?.textContent).toContain("files stay saved");
  });

  it("keeps Awake time current with a single interval", async () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(new Date("2026-12-10T10:14:00Z"));
      const panel = view(
        {
          kind: "hosted",
          screen: true,
          awake_since: "2026-12-10T10:00:00Z",
        },
        null,
        bot,
        { commands: hostedCommands({}) },
      );
      await Promise.resolve();
      flush();
      expect(panel.container.textContent).toContain("Awake · 14m");
      vi.advanceTimersByTime(60_000);
      flush();
      expect(panel.container.textContent).toContain("Awake · 15m");
    } finally {
      vi.useRealTimers();
    }
  });
});

// A Bot whose owner granted it another Local Computer shows one row per
// machine. The Run's live mark follows the machine its newest action names.
describe("ComputerPanel Computer targets", () => {
  function commands(): Commands {
    return { command: vi.fn(async () => ({ subagents: [] })) } as unknown as Commands;
  }

  it("shows one row for a single Computer with its Home marker", () => {
    const panel = view({}, null, bot);
    const rows = machineRows(panel.container);
    expect(rows).toHaveLength(1);
    expect(rows[0]?.dataset.computer).toBe("p1");
    expect(rows[0]?.querySelector(".computer__machine-tag")?.textContent).toBe("Home");
    expect(panel.container.querySelector(".computer__targets")).toBeNull();
  });

  it("shows the Home Computer and each granted Local Computer with its state", () => {
    const panel = view({}, null, grantedBot, {
      computers: [computer, grantedComputer, otherGrantedComputer],
    });
    const rows = machineRows(panel.container);
    expect(rows.map((row) => row.dataset.computer)).toEqual(["p1", "p2", "p3"]);
    expect(rows.map((row) => row.querySelector(".computer__machine-name")?.textContent)).toEqual([
      "Studio Laptop",
      "Kitchen PC",
      "Lab Box",
    ]);
    expect(rows[0]?.textContent).toContain("Online");
    expect(rows[0]?.querySelector(".computer__machine-tag")?.textContent).toBe("Home");
    expect(rows[1]?.textContent).toContain("Offline");
    expect(rows[2]?.textContent).toContain("Online");
    expect(panel.container.querySelector(".computer__targets")).toBeNull();
  });

  it("marks the granted Computer the in-flight Run acts on", () => {
    const panel = view({}, null, grantedBot, {
      computers: [computer, grantedComputer, otherGrantedComputer],
      status: "working",
      activity: activityAt("p2"),
    });
    const home = machineRow(panel.container, "p1");
    const acting = machineRow(panel.container, "p2");
    expect(acting.querySelector(".computer__machine-acting")?.textContent).toContain(
      "Working here",
    );
    expect(acting.querySelector(".computer__target-pulse")).toBeTruthy();
    expect(home.querySelector(".computer__machine-acting")).toBeNull();
    expect(acting.querySelector(".computer__machine-note")?.textContent).toBe(
      "Not connected to the Space.",
    );
    expect(panel.container.querySelector(".computer__watch")).toBeNull();
  });

  it("moves the live mark back to Home when the newest Computer action ran there", () => {
    const activity = activityAt("p2");
    activity.actions.push({
      action: "a2",
      step: 1,
      tool: "transfer_file",
      server: null,
      status: "running",
      error: null,
      image: null,
      computer: null,
    } as ToolAction);
    const panel = view({}, null, grantedBot, {
      computers: [computer, grantedComputer, otherGrantedComputer],
      status: "working",
      activity,
    });
    expect(
      machineRow(panel.container, "p1").querySelector(".computer__machine-acting"),
    ).not.toBeNull();
    expect(machineRow(panel.container, "p2").querySelector(".computer__machine-acting")).toBeNull();
  });

  it("moves the live mark when the Run moves between Computers", () => {
    const [activity, setActivity] = createSignal<RunActivity | null>(activityAt("p2"));
    const panel = render(() => (
      <ComputerPanel
        bot={grantedBot}
        computer={computer}
        computers={[computer, grantedComputer, otherGrantedComputer]}
        accountId="u1"
        commands={commands()}
        conversationId="h1"
        localComputerId={null}
        status="working"
        activity={activity()}
        onWatch={vi.fn()}
      />
    ));
    expect(
      machineRow(panel.container, "p2").querySelector(".computer__machine-acting"),
    ).not.toBeNull();
    expect(machineRow(panel.container, "p1").querySelector(".computer__machine-acting")).toBeNull();
    // The next action moves to another granted Computer: the live mark moves
    // with it and the other rows keep their own state.
    flush(() => setActivity(activityAt("p3")));
    expect(
      machineRow(panel.container, "p3").querySelector(".computer__machine-acting"),
    ).not.toBeNull();
    expect(machineRow(panel.container, "p2").querySelector(".computer__machine-acting")).toBeNull();
    expect(machineRows(panel.container)).toHaveLength(3);
  });

  it("explains why a granted Computer's own screen stays out of this Chat", () => {
    const watchable = {
      ...grantedComputer,
      screen: true,
      supports_local_viewing: true,
      online: true,
    };
    const panel = view({}, null, grantedBot, {
      computers: [computer, watchable],
      status: "working",
      activity: activityAt("p2"),
    });
    const row = machineRow(panel.container, "p2");
    expect(row.querySelector(".computer__machine-note")?.textContent).toBe(
      "This Chat cannot show this Computer's screen.",
    );
    expect(
      element(panel.container, '.computer__target-details[data-computer="p2"] .computer__note')
        .textContent,
    ).toBe(
      "The Screen in this Chat belongs to the Bot's Home Computer, so this Computer's screen is not shown here.",
    );
  });
});

describe("ComputerPanel Hosted queue state", () => {
  it("names a queued Hosted Computer instead of Setting up or offline", () => {
    const panel = view({
      kind: "hosted",
      space: true,
      online: false,
      asleep: false,
      starting: true,
      queued: true,
    });
    const row = machineRow(panel.container, "p1");
    expect(row.querySelector(".computer__machine-state")?.textContent).toContain(
      t("computer.state.queued"),
    );
    expect(row.textContent).not.toContain(t("computer.state.starting"));
    expect(row.textContent).not.toContain(t("chat.offline"));
  });
});

describe("ComputerPanel SSH Computers", () => {
  function statusWord(container: HTMLElement): string | undefined {
    return [...container.querySelectorAll(".computer__facts .computer__fact")]
      .find((fact) => fact.querySelector("dt")?.textContent === t("bot.computer.status"))
      ?.querySelector("dd")?.textContent;
  }

  it("names an SSH Computer's own state and never reads as loading", () => {
    const panel = view(sshComputer);
    expect(panel.container.textContent).not.toContain(t("chat.loading"));
    // The row names the SSH Computer and its real state; the details give the
    // reason it has no Screen, and the note explains that.
    const row = machineRow(panel.container, "p4");
    expect(row.querySelector(".computer__machine-name")?.textContent).toBe("Build Box");
    expect(row.querySelector(".computer__machine-state")?.textContent).toContain(
      t("computer.state.sshReady"),
    );
    expect(row.querySelector(".computer__machine-note")?.textContent).toBe(
      t("computer.panel.sshNoScreen"),
    );
    expect(panel.container.querySelector(".computer__facts")?.textContent).toContain(
      t("computer.panel.sshNoScreen"),
    );
    expect(panel.container.querySelector(".computer__note")?.textContent).toBe(
      t("computer.panel.sshNoScreenNote"),
    );
    expect(statusWord(panel.container)).toBe(t("computer.state.sshReady"));
    expect(panel.container.textContent).not.toContain(t("chat.offline"));
  });

  it("names a granted SSH Computer's kind and unreachable reason", () => {
    const sshGranted: Computer = {
      ...sshComputer,
      id: "p5",
      name: "Deploy Box",
      online: false,
      ssh_status: { unreachable: "connection refused" },
    };
    const grantedSsh = { ...bot, granted_computers: ["p5"] };
    const panel = view({}, null, grantedSsh, { computers: [computer, sshGranted] });
    const row = machineRow(panel.container, "p5");
    expect(row.querySelector(".computer__machine-state")?.textContent).toContain(
      t("computer.state.sshUnreachable"),
    );
    expect(row.textContent).toContain(
      t("computer.state.sshUnreachableWithReason", { reason: "connection refused" }),
    );
    // An unreachable machine still shows its explanation without opening Details.
    expect(row.querySelector(".computer__machine-note")?.textContent).toBe(
      t("computer.panel.sshNoScreen"),
    );
    expect(
      element(panel.container, '.computer__target-details[data-computer="p5"] .computer__facts')
        .textContent,
    ).toContain(t("chat.sshComputer"));
  });
});

describe("ComputerPanel Hosted start failure", () => {
  const failedHostedWithScreen: Computer = {
    ...computer,
    id: "h-screen",
    name: "Space Computer",
    kind: "hosted",
    space: true,
    online: false,
    screen: true,
    asleep: true,
    starting: false,
    start_failed: true,
  };

  it("shows Could not start and Retry wake on a screen-enabled Hosted Computer", () => {
    const onWatch = vi.fn();
    const panel = render(() => (
      <ComputerPanel
        bot={{ ...bot, computer: "h-screen" }}
        computer={failedHostedWithScreen}
        accountId="u1"
        commands={{ command: vi.fn(async () => ({ subagents: [] })) } as unknown as Commands}
        conversationId="c1"
        localComputerId={null}
        status="idle"
        activity={null}
        onWatch={onWatch}
      />
    ));
    const action = panel.container.querySelector<HTMLButtonElement>(
      "button.computer__machine-head--action",
    );
    expect(action).not.toBeNull();
    expect(action?.textContent).toContain(t("computer.state.startFailed"));
    expect(action?.textContent).toContain(t("computer.panel.retryWakeAction"));
    expect(action?.querySelector(".computer__status-dot--danger")).not.toBeNull();
    fireEvent.click(action as HTMLButtonElement);
    expect(onWatch).toHaveBeenCalledOnce();
  });

  it("offers Retry wake via computer_wake when a headless Hosted Computer fails to start", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "computer_capabilities") {
        return {
          compute_supported: true,
          compute_paused: false,
          always_on: false,
        };
      }
      return { subagents: [] };
    });
    const headlessFailed: Computer = {
      ...failedHostedWithScreen,
      id: "h-headless",
      screen: false,
    };
    const panel = render(() => (
      <ComputerPanel
        bot={{ ...bot, computer: "h-headless" }}
        computer={headlessFailed}
        accountId="u1"
        commands={{ command } as unknown as Commands}
        conversationId="c1"
        localComputerId={null}
        status="idle"
        activity={null}
        onWatch={vi.fn()}
      />
    ));
    expect(panel.container.textContent).toContain(t("computer.state.startFailed"));
    expect(panel.container.textContent).toContain(t("computer.panel.desktopStartFailed"));
    const retry = panel.getByRole("button", { name: t("computer.panel.retryWakeAction") });
    fireEvent.click(retry);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("computer_wake", { computer: "h-headless" }),
    );
  });

  it("hides headless Retry wake for non-owners and clears wakeFailed once the Computer starts", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "computer_capabilities") {
        return {
          compute_supported: true,
          compute_paused: false,
          always_on: false,
        };
      }
      if (name === "computer_wake") throw new Error("unavailable");
      return { subagents: [] };
    });
    const headlessFailed: Computer = {
      ...failedHostedWithScreen,
      id: "h-headless-2",
      owner: "u1",
      screen: false,
    };
    // Non-owner chatting with a shared Bot sees the failed status without a
    // Retry wake control that backend ownership would refuse.
    const nonOwner = render(() => (
      <ComputerPanel
        bot={{ ...bot, computer: "h-headless-2" }}
        computer={headlessFailed}
        accountId="u2"
        commands={{ command } as unknown as Commands}
        conversationId="c1"
        localComputerId={null}
        status="idle"
        activity={null}
        onWatch={vi.fn()}
      />
    ));
    expect(nonOwner.container.textContent).toContain(t("computer.state.startFailed"));
    expect(
      nonOwner.queryByRole("button", { name: t("computer.panel.retryWakeAction") }),
    ).toBeNull();
    cleanup();

    // Owner sees Retry wake; a failed wake alert clears once the Computer starts.
    const [current, setCurrent] = createSignal<Computer>(headlessFailed);
    const ownerView = render(() => (
      <ComputerPanel
        bot={{ ...bot, computer: "h-headless-2" }}
        computer={current()}
        accountId="u1"
        commands={{ command } as unknown as Commands}
        conversationId="c1"
        localComputerId={null}
        status="idle"
        activity={null}
        onWatch={vi.fn()}
      />
    ));
    fireEvent.click(ownerView.getByRole("button", { name: t("computer.panel.retryWakeAction") }));
    await waitFor(() =>
      expect(ownerView.container.textContent).toContain(t("computer.panel.wakeFailed")),
    );
    flush(() =>
      setCurrent({ ...headlessFailed, starting: true, asleep: false, start_failed: undefined }),
    );
    await waitFor(() =>
      expect(ownerView.container.textContent).not.toContain(t("computer.panel.wakeFailed")),
    );
  });
});

describe("ComputerPanel background processes", () => {
  type Session = {
    session_id: string;
    computer: string;
    bot: string;
    status: "running" | "exited";
    started_at?: string;
    exit_code?: number;
    can_inspect: boolean;
    can_stop: boolean;
    label?: string;
    command?: string;
    cwd?: string;
    pty?: boolean;
  };

  function session(overrides: Partial<Session> = {}): Session {
    return {
      session_id: "session-1",
      computer: "p1",
      bot: "b1",
      status: "running",
      started_at: new Date(Date.now() - 5 * 60_000).toISOString(),
      can_inspect: true,
      can_stop: true,
      label: "Dev server",
      command: "bun dev --port 4000",
      cwd: "/workspace/neha/ui",
      pty: true,
      ...overrides,
    };
  }

  async function openProcesses(container: HTMLElement, computer = "p1") {
    const trigger = await waitFor(() =>
      element<HTMLButtonElement>(machineRow(container, computer), "button.process-peek"),
    );
    fireEvent.click(trigger);
    return waitFor(() =>
      element<HTMLElement>(document.body, '.process-peek__dialog[role="dialog"]'),
    );
  }

  it("hides the section for a Computer with no process", async () => {
    const panel = view();
    await waitFor(() =>
      expect(panel.commands.command).toHaveBeenCalledWith("background_process_list", {
        computer: "p1",
      }),
    );
    expect(panel.container.querySelector("button.process-peek")).toBeNull();
  });

  it("renders running, ended, and redacted rows and stops a process after confirmation", async () => {
    const command = vi.fn(async (name: string, args?: { session_id?: string }) => {
      if (name === "subagent_list") return { subagents: [] };
      if (name === "background_process_list") {
        return {
          sessions: [
            session(),
            session({
              session_id: "session-2",
              label: undefined,
              command: "npm test",
              status: "exited",
              exit_code: 3,
              cwd: "/workspace/neha/api",
              pty: false,
            }),
            // A Computer's owner sees another User's process as its resource
            // line only: no label, command, directory, or terminal.
            session({
              session_id: "session-3",
              label: undefined,
              command: undefined,
              cwd: undefined,
              pty: undefined,
              can_inspect: false,
            }),
          ],
        };
      }
      if (name === "background_process_stop") {
        return { session_id: args?.session_id, stopped: true };
      }
      throw new Error(`unexpected command ${name}`);
    });
    const panel = view({}, null, bot, { commands: { command } as unknown as Commands });

    await waitFor(() => expect(panel.container.textContent).toContain("2 running"));
    expect(panel.container.textContent).not.toContain("Dev server");
    expect(panel.container.textContent).not.toContain("npm test");
    expect(panel.container.querySelector(".process-stop")).toBeNull();
    const section = await openProcesses(panel.container);
    expect(section.textContent).toContain("Studio Laptop");
    expect(section.textContent).toContain("Dev server");
    expect(section.querySelector("[data-session='session-2']")).toBeNull();
    fireEvent.click(element(section, ".process-peek__fold"));
    await waitFor(() => expect(section.textContent).toContain("Exit code 3"));

    const redacted = element<HTMLElement>(section, "[data-session='session-3']");
    expect(redacted.textContent).toContain("Another user's process");
    expect(redacted.querySelector(".process-cwd")).toBeNull();
    expect(redacted.querySelector(".process-icon")).toBeNull();

    fireEvent.click(element(section, "[data-session='session-1'] .process-peek__cell"));
    fireEvent.click(
      await waitFor(() => element(section, "[data-session='session-1'] .process-stop")),
    );
    const confirm = await waitFor(() => {
      const found = section.querySelector<HTMLButtonElement>(
        "[data-session='session-1'] .process-confirm-stop",
      );
      if (!found) throw new Error("the process stop did not arm");
      return found;
    });
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("background_process_stop", {
        computer: "p1",
        session_id: "session-1",
      }),
    );
    expect(command).not.toHaveBeenCalledWith("background_process_inspect", expect.anything());
  });

  it("names the background processes a Computer stop ends", async () => {
    const command = vi.fn(async (name: string, args?: { session_id?: string }) => {
      if (name === "subagent_list") return { subagents: [] };
      if (name === "computer_capabilities") {
        return {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 5,
          space_used: 0,
          always_on: false,
          compute_supported: true,
          compute_rate_micro_usd_per_hour: 0,
          compute_paused: false,
        };
      }
      if (name === "background_process_list") {
        return {
          sessions: [session({ session_id: "s1" }), session({ session_id: "s2", label: "Build" })],
        };
      }
      if (name === "computer_stop") return { computer: { id: "p1" } };
      throw new Error(`unexpected command ${name}`);
    });
    const panel = view({ kind: "hosted", screen: true, owner: "u1", online: true }, null, bot, {
      commands: { command } as unknown as Commands,
    });

    const stop = await waitFor(() => {
      const found = panel.container.querySelector<HTMLButtonElement>(".computer__stop");
      if (!found) throw new Error("no Computer stop control");
      return found;
    });
    fireEvent.click(stop);
    await waitFor(() =>
      expect(panel.container.textContent).toContain(
        "Stop Studio Laptop and 2 background processes?",
      ),
    );
    expect(panel.container.textContent).toContain(
      "The Hosted Computer sleeps, 2 background processes end, and its files and working directory stay saved.",
    );
  });

  it("keeps the Computer stop count live while the confirmation is open", async () => {
    let sessions = [session({ session_id: "s1" }), session({ session_id: "s2", label: "Build" })];
    const command = vi.fn(async (name: string) => {
      if (name === "subagent_list") return { subagents: [] };
      if (name === "computer_capabilities") {
        return {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 5,
          space_used: 0,
          always_on: false,
          compute_supported: true,
          compute_rate_micro_usd_per_hour: 60_000,
          compute_paused: false,
        };
      }
      if (name === "background_process_list") return { sessions };
      throw new Error(`unexpected command ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const panel = view({ kind: "hosted", screen: true, owner: "u1", online: true }, null, bot, {
      commands,
    });

    const stop = await waitFor(() => {
      const found = panel.container.querySelector<HTMLButtonElement>(".computer__stop");
      if (!found) throw new Error("no Computer stop control");
      return found;
    });
    fireEvent.click(stop);
    await waitFor(() =>
      expect(panel.container.textContent).toContain(
        "Stop Studio Laptop and 2 background processes?",
      ),
    );

    // One process ends while the question waits: the wake must move the count,
    // or the confirmation would promise a total the Computer no longer has.
    sessions = [session({ session_id: "s1" })];
    commands.onBackgroundProcessesChanged?.("p1");
    await waitFor(() =>
      expect(panel.container.textContent).toContain("Stop Studio Laptop and 1 background process?"),
    );
  });

  it("drops an armed Computer stop when the shown Computer changes", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "subagent_list") return { subagents: [] };
      if (name === "computer_capabilities") {
        return {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 5,
          space_used: 0,
          always_on: false,
          compute_supported: true,
          compute_rate_micro_usd_per_hour: 60_000,
          compute_paused: false,
        };
      }
      if (name === "background_process_list") return { sessions: [session({ session_id: "s1" })] };
      throw new Error(`unexpected command ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const shownComputer = (id: string, name: string): Computer => ({
      ...computer,
      id,
      name,
      kind: "hosted",
      screen: true,
      owner: "u1",
      online: true,
    });
    const [current, setCurrent] = createSignal(shownComputer("p1", "Work"));
    const panel = render(() => (
      <ComputerPanel
        bot={bot}
        computer={current()}
        accountId="u1"
        commands={commands}
        conversationId="h1"
        status="idle"
        activity={null}
        onWatch={vi.fn()}
      />
    ));

    fireEvent.click(
      await waitFor(() => element<HTMLButtonElement>(panel.container, ".computer__stop")),
    );
    await waitFor(() => expect(panel.container.querySelector(".inline-confirm")).not.toBeNull());

    setCurrent(shownComputer("p2", "Other"));
    flush();
    // The confirmation belongs to the Computer that was on screen; another
    // machine arrives unarmed rather than asking to stop the wrong one.
    await waitFor(() => expect(panel.container.querySelector(".inline-confirm")).toBeNull());
  });

  it("opens only the processes for the chosen Computer", async () => {
    const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
      if (name === "subagent_list") return { subagents: [] };
      if (name === "background_process_list") {
        if (args?.computer === "p1") {
          return { sessions: [session({ session_id: "home-1", label: "Dev server" })] };
        }
        if (args?.computer === "p3") {
          return {
            sessions: [session({ session_id: "lab-1", computer: "p3", label: "Lab build" })],
          };
        }
        return { sessions: [] };
      }
      throw new Error(`unexpected command ${name}`);
    });
    const panel = view({}, null, grantedBot, {
      computers: [computer, grantedComputer, otherGrantedComputer],
      commands: { command } as unknown as Commands,
    });
    const home = await openProcesses(panel.container);
    expect(home.textContent).toContain("Dev server");
    expect(home.textContent).not.toContain("Lab build");
    fireEvent.click(element(home, ".dialog__close"));
    await waitFor(() => expect(home.isConnected).toBe(false));
    const lab = await openProcesses(panel.container, "p3");
    expect(lab.textContent).toContain("Lab Box");
    expect(lab.textContent).toContain("Lab build");
    expect(lab.textContent).not.toContain("Dev server");
    expect(machineRow(panel.container, "p2").querySelector("button.process-peek")).toBeNull();
  });

  it("keeps an armed process Stop through new activity and a refresh of the same Computer", async () => {
    const command = vi.fn(async (name: string, args?: { computer?: string }) => {
      if (name === "subagent_list") return { subagents: [] };
      if (name === "background_process_list")
        return { sessions: args?.computer === "p1" ? [session()] : [] };
      throw new Error(`unexpected command ${name}`);
    });
    const [machine, setMachine] = createSignal(computer);
    const [activity, setActivity] = createSignal<RunActivity | null>(activityAt("p1"));
    const panel = render(() => (
      <ComputerPanel
        bot={grantedBot}
        computer={machine()}
        computers={[machine(), grantedComputer, otherGrantedComputer]}
        accountId="u1"
        commands={{ command } as unknown as Commands}
        conversationId="h1"
        status="working"
        activity={activity()}
        onWatch={vi.fn()}
      />
    ));
    const dialog = await openProcesses(panel.container);
    fireEvent.click(element(dialog, ".process-peek__cell"));
    fireEvent.click(await waitFor(() => element(dialog, ".process-stop")));
    await waitFor(() => expect(dialog.querySelector(".process-confirm-stop")).not.toBeNull());

    // A new activity for the same Computer stays on the same row without
    // unmounting or disarming its confirmation.
    flush(() => {
      setActivity(activityAt("p1"));
      setMachine({ ...computer, name: "Studio Mini" });
    });
    expect(dialog.isConnected).toBe(true);
    expect(dialog.querySelector(".process-peek__machine-name")?.textContent).toContain(
      "Studio Mini",
    );
    expect(dialog.querySelector(".process-confirm-stop")).not.toBeNull();
    expect(command).not.toHaveBeenCalledWith("background_process_inspect", expect.anything());
  });
});

describe("ComputerPanel about", () => {
  it("reads the Bot's description only when it has words", () => {
    const empty = view();
    expect(empty.container.querySelector("[data-bot-about]")).toBeNull();
    empty.unmount();

    // An empty or whitespace-only description leaves no block, and the working
    // instructions never fill in for it.
    const blank = view({}, undefined, { ...bot, description: "   ", instructions: "Be brief." });
    expect(blank.container.querySelector("[data-bot-about]")).toBeNull();
    blank.unmount();

    const described = view({}, undefined, { ...bot, description: "Compares prices." });
    const about = element<HTMLElement>(described.container, "[data-bot-about]");
    expect(about.textContent).toContain("About");
    expect(about.querySelector("[data-bot-about-text]")?.textContent).toBe("Compares prices.");
  });

  it("shows the Bot's work before its own words while a Run is on screen", async () => {
    const shown = view(
      {},
      undefined,
      { ...bot, description: "Compares prices." },
      { status: "working", activity: activityAt("p1") },
    );
    await waitFor(() => expect(shown.container.querySelector(".computer__work")).toBeTruthy());
    const work = element(shown.container, ".computer__work");
    const about = element(shown.container, "[data-bot-about]");
    expect(work.compareDocumentPosition(about) & Node.DOCUMENT_POSITION_FOLLOWING).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    );
  });

  // jsdom lays nothing out, so the clamp is simulated: the paragraph reports a
  // scroll height taller than its four-line client box exactly while it is
  // clamped, and the recorded observer lets a test deliver the width change a
  // real drag of the activity column makes.
  class RecordingResizeObserver {
    static instances: RecordingResizeObserver[] = [];
    observed: Element[] = [];
    disconnected = false;
    constructor(readonly callback: ResizeObserverCallback) {
      RecordingResizeObserver.instances.push(this);
    }
    observe(target: Element) {
      this.observed.push(target);
    }
    unobserve(target: Element) {
      this.observed = this.observed.filter((element) => element !== target);
    }
    disconnect() {
      this.disconnected = true;
      this.observed.length = 0;
    }
    report() {
      this.callback([], this as unknown as ResizeObserver);
    }
  }

  // The clamp state of one paragraph: a clamped box is four lines tall while
  // the text needs more, and an expanded one is as tall as its text.
  function clampLayout(text: HTMLElement, lines: number, lineHeight = 20): void {
    const full = lineHeight * lines;
    Object.defineProperty(text, "clientHeight", {
      configurable: true,
      get: () => (text.hasAttribute("data-expanded") ? full * 4 : full),
    });
    Object.defineProperty(text, "scrollHeight", {
      configurable: true,
      get: () => full * 4,
    });
  }

  function observeCount(): { constructed: number; observed: number } {
    return {
      constructed: RecordingResizeObserver.instances.length,
      observed: RecordingResizeObserver.instances.reduce(
        (count, instance) => count + instance.observed.length,
        0,
      ),
    };
  }

  it("watches the description's own box, so a column drag updates the four-line decision", async () => {
    RecordingResizeObserver.instances = [];
    vi.stubGlobal("ResizeObserver", RecordingResizeObserver);
    try {
      const view2 = view({}, undefined, { ...bot, description: "A long story. ".repeat(40) });
      const text = element<HTMLElement>(view2.container, "[data-bot-about-text]");
      clampLayout(text, 4);

      // The paragraph is observed, not merely constructed: the element only
      // exists once the ref callback runs.
      expect(observeCount()).toEqual({ constructed: 1, observed: 1 });
      expect(RecordingResizeObserver.instances[0]?.observed[0]).toBe(text);

      // A narrow column still clips the words, so the control appears.
      await waitFor(() =>
        expect(view2.container.querySelector("[data-bot-about-toggle]")).toBeTruthy(),
      );
      const toggle = () =>
        view2.container.querySelector<HTMLButtonElement>("[data-bot-about-toggle]");
      expect(toggle()?.textContent).toBe(t("bot.sidebar.about.more"));

      // The reader drags the column wider without touching the toggle: the
      // observer's report, not a window resize, takes the pointless control
      // away.
      const widen = () => {
        Object.defineProperty(text, "clientHeight", { configurable: true, get: () => 4000 });
      };
      const narrow = () => clampLayout(text, 4);
      widen();
      flush(() => RecordingResizeObserver.instances[0]?.report());
      await waitFor(() => expect(toggle()).toBeNull());

      // Dragging it narrow again brings the control back, so the decision
      // follows the column in both directions.
      narrow();
      flush(() => RecordingResizeObserver.instances[0]?.report());
      await waitFor(() => expect(toggle()).toBeTruthy());

      // The in-place expand still works, and stays expanded while the column
      // moves under it (a clamped paragraph is the only one measured).
      const control = toggle();
      if (!control) throw new Error("no expand control");
      flush(() => fireEvent.click(control));
      expect(control.getAttribute("aria-expanded")).toBe("true");
      expect(text.hasAttribute("data-expanded")).toBe(true);
      expect(control.textContent).toBe(t("bot.sidebar.about.less"));
      flush(() => RecordingResizeObserver.instances[0]?.report());
      expect(text.hasAttribute("data-expanded")).toBe(true);
    } finally {
      vi.unstubAllGlobals();
      RecordingResizeObserver.instances = [];
    }
  });

  it("keeps no expand control for a description that fits four lines", async () => {
    RecordingResizeObserver.instances = [];
    vi.stubGlobal("ResizeObserver", RecordingResizeObserver);
    try {
      const view2 = view({}, undefined, { ...bot, description: "Compares prices." });
      const text = element<HTMLElement>(view2.container, "[data-bot-about-text]");
      // The text fits: its scroll height is exactly its client box.
      Object.defineProperty(text, "clientHeight", { configurable: true, get: () => 20 });
      Object.defineProperty(text, "scrollHeight", { configurable: true, get: () => 20 });
      flush(() => RecordingResizeObserver.instances[0]?.report());
      expect(view2.container.querySelector("[data-bot-about-toggle]")).toBeNull();
    } finally {
      vi.unstubAllGlobals();
      RecordingResizeObserver.instances = [];
    }
  });

  it("puts the description and its expand row on one group card", async () => {
    RecordingResizeObserver.instances = [];
    vi.stubGlobal("ResizeObserver", RecordingResizeObserver);
    try {
      const view2 = view({}, undefined, { ...bot, description: "A long story. ".repeat(40) });
      const about = element<HTMLElement>(view2.container, "[data-bot-about]");
      const card = element<HTMLElement>(about, ".computer__about-card");
      const text = element<HTMLElement>(card, "[data-bot-about-text]");
      clampLayout(text, 4);
      // The group title names the card from outside it, like the Computer and
      // Memory groups around it.
      expect(card.contains(element<HTMLElement>(about, ".computer__work-title"))).toBe(false);

      await waitFor(() =>
        expect(view2.container.querySelector("[data-bot-about-toggle]")).toBeTruthy(),
      );
      const toggle = element<HTMLButtonElement>(card, "[data-bot-about-toggle]");
      expect(toggle.getAttribute("aria-controls")).toBe(text.id);
      expect(toggle.getAttribute("aria-expanded")).toBe("false");
      flush(() => fireEvent.click(toggle));
      expect(toggle.getAttribute("aria-expanded")).toBe("true");
      expect(toggle.textContent).toBe(t("bot.sidebar.about.less"));
    } finally {
      vi.unstubAllGlobals();
      RecordingResizeObserver.instances = [];
    }
  });

  it("releases the description's observer when the panel goes away", () => {
    RecordingResizeObserver.instances = [];
    vi.stubGlobal("ResizeObserver", RecordingResizeObserver);
    try {
      const view2 = view({}, undefined, { ...bot, description: "Compares prices." });
      const observer = RecordingResizeObserver.instances[0];
      if (!observer) throw new Error("no description observer");
      expect(observer.disconnected).toBe(false);
      view2.unmount();
      expect(observer.disconnected).toBe(true);
    } finally {
      vi.unstubAllGlobals();
      RecordingResizeObserver.instances = [];
    }
  });

  it("exports the conversation from the overview and reports desktop save or refusal", async () => {
    const saveChatExportAs = vi
      .fn()
      .mockResolvedValueOnce({ ok: true, path: "/Users/ada/Scout.md" })
      .mockResolvedValueOnce({ ok: true, canceled: true })
      .mockResolvedValueOnce({ ok: false, error: "Could not save file." });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: {
        openSpaces: () => {},
        saveChatExportAs,
      },
    });
    try {
      const rendered = view();
      const button = element<HTMLButtonElement>(rendered.container, "[data-bot-export]");

      fireEvent.click(button);
      await waitFor(() =>
        expect(rendered.container.querySelector("[data-bot-export-status]")?.textContent).toBe(
          "Exported to /Users/ada/Scout.md",
        ),
      );
      await waitFor(() => expect(button.disabled).toBe(false));
      expect(saveChatExportAs).toHaveBeenCalledWith("h1", "Scout.md");
      expect(rendered.container.querySelector("[data-bot-export-error]")).toBeNull();

      fireEvent.click(button);
      await waitFor(() => expect(saveChatExportAs).toHaveBeenCalledTimes(2));
      await waitFor(() => expect(button.disabled).toBe(false));
      expect(rendered.container.querySelector("[data-bot-export-status]")).toBeNull();
      expect(rendered.container.querySelector("[data-bot-export-error]")).toBeNull();

      fireEvent.click(button);
      await waitFor(() =>
        expect(rendered.container.querySelector("[data-bot-export-error]")?.textContent).toContain(
          "Could not save file.",
        ),
      );
      await waitFor(() => expect(button.disabled).toBe(false));
    } finally {
      Reflect.deleteProperty(window, "nehaDesktop");
    }
  });
});

function activeRun(overrides: Partial<RunListItem> = {}): RunListItem {
  return {
    run: "r1",
    chat: "h1",
    bot: "b1",
    message: "m1",
    origin: "user",
    status: "running",
    action_count: 0,
    has_reasoning: false,
    has_details: false,
    total_tokens: 0,
    ...overrides,
  };
}

function activeController(data: BotActiveRunsResult): ActiveWorkController {
  return {
    data: () => data,
    loading: () => false,
    error: () => null,
    refresh: async () => {},
    removeRun: () => {},
  };
}

function activeWork(overrides: Partial<BotActiveRunsResult> = {}): BotActiveRunsResult {
  return {
    bot: "b1",
    executing_main: 3,
    max_concurrent_runs_per_bot: 3,
    queued_main: 4,
    waiting_main: 1,
    opaque_busy_count: 0,
    runs: [],
    ...overrides,
  };
}

describe("ComputerPanel active work summary", () => {
  it("shows a compact summary card for parallel work and opens the worklist", () => {
    const onOpenActiveWork = vi.fn();
    const rendered = view({}, undefined, bot, {
      activeWork: activeController(
        activeWork({ executing_main: 2, queued_main: 0, waiting_main: 0 }),
      ),
      onOpenActiveWork,
    });
    const card = within(rendered.container).getByRole<HTMLButtonElement>("button", {
      name: /Running 2/,
    });
    expect(within(rendered.container).getByRole("img", { name: "Running 2" })).toBeTruthy();
    fireEvent.click(card);
    expect(onOpenActiveWork).toHaveBeenCalledWith(card);
  });

  it("adds the waiting clue and offline line to the full summary", () => {
    const data = activeWork({
      runs: [
        activeRun({
          run: "r-wait",
          status: "waiting",
          waiting_kind: "approval",
          title: "Refactor billing lock",
        }),
      ],
    });
    const onOpenActiveWork = vi.fn();
    const rendered = view({}, undefined, bot, {
      activeWork: activeController(data),
      onOpenActiveWork,
    });
    expect(
      within(rendered.container).getByRole("img", {
        name: "Waiting 1 · Running 3/3 · Queued 4",
      }),
    ).toBeTruthy();
    const clue = within(rendered.container).getByText("Refactor billing lock").parentElement;
    expect(clue?.querySelector("use")?.getAttribute("href")).toContain("i-shield");
    rendered.unmount();

    const offline = view({}, undefined, bot, {
      activeWork: activeController(data),
      connectionUncertain: true,
      onOpenActiveWork,
    });
    const offlineClue = within(offline.container).getByText("Offline").parentElement;
    expect(offlineClue?.querySelector("use")?.getAttribute("href")).toContain("i-wifi-off");
    expect(
      within(offline.container)
        .getByRole("img", { name: "Offline · Waiting 1 · Running 3/3 · Queued 4" })
        .classList.contains("active-counts--paused"),
    ).toBe(true);
    fireEvent.click(
      within(offline.container).getByRole("button", { name: /Waiting 1 · Running 3\/3/ }),
    );
    expect(onOpenActiveWork).toHaveBeenCalledTimes(1);
  });

  it("keeps a solo current Run as the ordinary single row", async () => {
    const onOpenRun = vi.fn();
    const rendered = view({}, undefined, bot, {
      status: "working",
      activity: {
        ...activityAt(null),
        plan: [{ title: "Drafting the outline", state: "doing" }],
      },
      activeWork: activeController(
        activeWork({
          executing_main: 1,
          queued_main: 0,
          waiting_main: 0,
          runs: [activeRun({ title: "Clarify permissions", started_at: "2026-01-01T10:00:00Z" })],
        }),
      ),
      onOpenRun,
    });
    expect(within(rendered.container).queryByRole("button", { name: /Running 1/ })).toBeNull();
    const row = within(rendered.container).getByRole<HTMLButtonElement>("button", {
      name: /Drafting the outline/,
    });
    fireEvent.click(row);
    expect(onOpenRun).toHaveBeenCalledWith("r1", row);
  });

  it("keeps the recent-work row when the Bot is idle and counts opaque work in the summary", async () => {
    const recent = runListItem({
      run: "r-recent",
      title: "Friday demo outline",
      status: "succeeded",
    });
    const idle = view({}, undefined, bot, {
      activeWork: activeController(
        activeWork({ executing_main: 0, queued_main: 0, waiting_main: 0 }),
      ),
      commands: runCommands(recent),
    });
    await waitFor(() =>
      expect(within(idle.container).getByText("Friday demo outline")).toBeTruthy(),
    );
    expect(within(idle.container).queryByText("Current work")).toBeNull();
    idle.unmount();

    const onOpenActiveWork = vi.fn();
    const opaque = view({}, undefined, bot, {
      activeWork: activeController(
        activeWork({
          executing_main: 1,
          queued_main: 0,
          waiting_main: 0,
          opaque_busy_count: 1,
        }),
      ),
      onOpenActiveWork,
    });
    expect(within(opaque.container).getByRole("img", { name: "Running 1" })).toBeTruthy();
    fireEvent.click(within(opaque.container).getByRole("button", { name: /Running 1/ }));
    expect(onOpenActiveWork).toHaveBeenCalledTimes(1);
  });

  it("localizes a recent Run's failure reason", async () => {
    flush(() => setLocale("zh-CN"));
    const raw = "The Model returned an empty reply.";
    const recent = runListItem({
      run: "r-failed-recent",
      title: "Friday demo outline",
      status: "failed",
      error: raw,
    });
    const rendered = view({}, undefined, bot, { commands: runCommands(recent) });
    await waitFor(() =>
      expect(within(rendered.container).getByText("Friday demo outline")).toBeTruthy(),
    );
    expect(rendered.container.textContent).toContain(t("chat.failure.empty_reply"));
    expect(rendered.container.textContent).not.toContain(raw);
  });

  it("uses the Owner/Admin quota wording for a recent Run failure", async () => {
    flush(() => setLocale("zh-CN"));
    const raw =
      "I could not answer: your monthly Space Model spending limit is reached ($1.00 / $2.00, resets 2026-12-01); ask a Space Admin to adjust your limit or switch a private Bot to a Personal Model";
    const recent = runListItem({
      run: "r-admin-recent",
      title: "Friday demo outline",
      status: "failed",
      error: raw,
    });
    const rendered = view({}, undefined, bot, {
      commands: runCommands(recent),
      viewerIsAdmin: true,
    });
    await waitFor(() =>
      expect(within(rendered.container).getByText("Friday demo outline")).toBeTruthy(),
    );
    expect(rendered.container.textContent).toContain(t("chat.failure.quota.member_limit_admin"));
    expect(rendered.container.textContent).not.toContain("联系 Space 管理员");
  });
});
