import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { type ComponentProps, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  Bot,
  Computer,
  ComputerMcpServerConfig,
  ComputerSshProbe,
  DeploymentConfig,
  LocalExecutionPolicy,
  ScreenGeometry,
  SshProbeResult,
  SshUpgradeJob,
} from "@/shared/api";
import { api, ProtocolError } from "@/shared/api";
import type { LocalComputerState } from "@/shared/desktop";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import { botUsageOf } from "@/test/fakeSpace";
import { requestComputerAdd, requestComputerDetail } from "../../model/route";
import type { DesktopCapability } from "../../model/store";
import ComputersSection from "./ComputersSection";
import { createComputersSectionState } from "./sectionState";

// The Add Computer page reads the browser's platform to pick the installer it
// offers; a test names the browser by its user agent and keeps every other
// browser answer live.
const client = vi.hoisted(() => ({ userAgent: "" }));
vi.mock("@/shared/lib/browser", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/browser")>();
  return {
    ...actual,
    currentClientEnvironment: () =>
      actual.clientEnvironmentFrom({
        userAgent: client.userAgent || navigator.userAgent,
        navigatorPlatform: /Macintosh/.test(client.userAgent) ? "MacIntel" : navigator.platform,
        maxTouchPoints: navigator.maxTouchPoints ?? 0,
        standalone: actual.isStandalone(),
        desktopShell: actual.isDesktopShell(),
      }),
  };
});

const MAC_SAFARI =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15";

type Props = ComponentProps<typeof ComputersSection>;
type Command = "onRevoke" | "onReset" | "onDelete" | "onStop";

const capability: DesktopCapability = {
  hosted_computers: true,
  limit: 3,
  used: 1,
  space_limit: 5,
  space_used: 1,
  always_on: false,
};

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

const bot: Bot = {
  id: "b1",
  owner: "u1",
  name: "Scout",
  computer: "c1",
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

function makeComputer(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "c1",
    owner: "u1",
    kind: "hosted",
    online: true,
    working_dir: "/workspace/work",
    name: "Work",
    sharing: "exclusive",
    space: false,
    screen: true,
    app_control: false,
    permissions: [],
    asleep: false,
    starting: false,
    supports_grants: true,
    supports_full_access: true,
    supports_cwd: true,
    path_style: "posix",
    sandboxed: true,
    ...overrides,
  };
}

function sshComputer(overrides: Partial<Computer> = {}): Computer {
  return makeComputer({
    kind: "ssh",
    screen: false,
    name: "Build",
    working_dir: "/srv/app",
    ssh: {
      host: "build.example.com",
      port: 2222,
      username: "deploy",
      host_key_fingerprint: "SHA256:recorded",
      auth_kind: "private_key",
      read_only: false,
    },
    ssh_status: "ready",
    ...overrides,
  });
}

function defaults(overrides: Partial<Props> = {}): Props {
  return {
    shown: true,
    state: createComputersSectionState(),
    computers: [],
    bots: [],
    account,
    computersCapability: { ...capability },
    status: "ready",
    onRefresh: async () => {},
    busy: false,
    onCreate: async () => true,
    onRename: async () => true,
    onOpenDesktop: () => {},
    onWake: async () => true,
    onStop: async () => true,
    onDelete: async () => true,
    onShare: async () => true,
    onReset: async () => true,
    onSetExecutionPolicy: async () => true,
    onSetComputerUpdatePolicy: async () => true,
    onApplyComputerUpdate: async () => null,
    onReadComputer: async () => null,
    onSetWorkspace: async () => ({ ok: true }),
    onGetMcpConfig: async () => ({ servers: [] }),
    onSetMcpConfig: async () => ({ servers: [] }),
    onSetScreenGeometry: async () => true,
    onRunningProcesses: async () => 0,
    onWatchProcessChanges: () => () => {},
    onAdd: async () => "c1",
    onRevoke: async () => true,
    onGrantBot: async () => true,
    onRevokeBotGrant: async () => true,
    onProbeSsh: async () => null,
    onCreateSsh: async () => true,
    onUpdateSsh: async () => true,
    onCreatePairToken: async () => ({ token: "t".repeat(43), expires_in: 600 }),
    onStartSshUpgrade: async () => "job-1",
    onSshUpgradeStatus: async () => null,
    onNote: () => {},
    ...overrides,
  };
}

// The Deployment answer the Add and pair pages read their download plan from.
function deploymentWith(
  plan: Pick<DeploymentConfig, "client_downloads" | "client_downloads_disabled">,
): DeploymentConfig {
  return {
    initialized: true,
    ux_mode: "single",
    address_mode: "single_origin",
    require_email: true,
    email_delivery: false,
    email_otp_enabled: false,
    registration_mode: "invite_only",
    default_space_quota: 0,
    passkey_enabled: false,
    default_space_id: "s1",
    root_origin: location.origin,
    domain: "example.test",
    password_login: true,
    external_providers: [],
    account: null,
    ...plan,
  };
}

function renderSection(overrides: Partial<Props> = {}) {
  const props = defaults(overrides);
  const view = render(() => <ComputersSection {...props} />);
  return { ...view, props };
}

function press(element: Element) {
  fireEvent.click(element);
  flush();
}

function openAdvanced(detail: HTMLElement) {
  const summary = detail.querySelector<HTMLElement>(".computer-advanced > summary");
  if (!summary) throw new Error("no Advanced fold");
  press(summary);
}

// The execution policy states its confirmed value on one row and shows the
// choice list only when the reader opens it.
function openPolicy(detail: HTMLElement) {
  const summary = detail.querySelector<HTMLElement>("details.computer-policy > summary");
  if (!summary) throw new Error("no execution-policy fold");
  press(summary);
}

function openDetail(view: { container: HTMLElement }, name: string) {
  if (document.querySelector(".action-menu")) closeShortcutLayer();
  const open = view.container.querySelector<HTMLElement>(".computers-detail");
  if (open?.textContent?.includes(name)) return open;
  if (open) {
    const back = view.container.querySelector<HTMLButtonElement>(".settings__back");
    if (!back) throw new Error("no detail Back control");
    press(back);
  }
  const row = [...view.container.querySelectorAll<HTMLButtonElement>(".computers-row")].find(
    (known) => known.textContent?.includes(name),
  );
  if (!row) throw new Error(`no Computer row for ${name}`);
  press(row);
  const detail = view.container.querySelector<HTMLElement>(".computers-detail");
  if (!detail) throw new Error(`detail for ${name} did not open`);
  return detail;
}

function backToList(view: { container: HTMLElement }) {
  const back = view.container.querySelector<HTMLButtonElement>(".settings__back");
  if (!back) throw new Error("no detail Back control");
  press(back);
}

function rowMenu(view: { container: HTMLElement }, name: string) {
  openDetail(view, name);
  const trigger = view.container.querySelector<HTMLButtonElement>(
    ".computers-detail [aria-haspopup='menu']",
  );
  if (!trigger) throw new Error(`no actions menu for ${name}`);
  // A portaled menu closes through the shell's single Escape dispatcher.
  if (document.querySelector(".action-menu")) closeShortcutLayer();
  press(trigger);
  return trigger;
}

function menuItem(_view: { container: HTMLElement }, name: string) {
  const menu = document.querySelector<HTMLElement>(".action-menu");
  if (!menu) throw new Error("no action menu");
  return within(menu).getByRole<HTMLButtonElement>("menuitem", { name });
}

// Adding a Computer is one page inside the section: the header action opens
// the choice, and the choice opens only the form it needs.
type SectionQueries = Pick<ReturnType<typeof renderSection>, "getByRole">;

function openAdd(view: SectionQueries) {
  press(view.getByRole("button", { name: "Add your own computer" }));
}

function chooseAdd(view: SectionQueries, name: string) {
  openAdd(view);
  press(view.getByRole("button", { name }));
}

function openHostedAdd(view: SectionQueries) {
  chooseAdd(view, "Create a Hosted Computer");
}

function openPairAdd(view: SectionQueries) {
  chooseAdd(view, "Pair via command line");
}

function openSshAdd(view: SectionQueries) {
  chooseAdd(view, "Connect over SSH");
}

function beginRename(view: { container: HTMLElement }, name: string) {
  rowMenu(view, name);
  press(menuItem(view, `Rename ${name}`));
}

function expandBot(view: SectionQueries, name: string) {
  press(view.getByRole("button", { name: `Show what ${name} can access` }));
}

function deferred<T>() {
  let resolve: ((value: T) => void) | undefined;
  const promise = new Promise<T>((finish) => {
    resolve = finish;
  });
  return { promise, resolve: (value: T) => resolve?.(value) };
}

function desktopBridge(overrides: Record<string, unknown> = {}) {
  const states: Array<(state: LocalComputerState) => void> = [];
  return {
    states,
    isLocalSpace: false,
    openSpaces: () => {},
    getSpaceLabel: async () => "Acme",
    hostedRoot: async () => null,
    openYourSpaces: async () => ({ ok: true }),
    onSpaceAttention: () => () => {},
    pairLocalComputer: async () => ({ ok: true, code: "ABCD2345" }),
    retryLocalComputer: async () => ({ ok: true }),
    localComputerStatus: async () => ({
      paired: false,
      online: false,
      phase: "offline",
      message: null,
    }),
    onLocalComputerState: (callback: (state: LocalComputerState) => void) => {
      states.push(callback);
      return () => {};
    },
    ...overrides,
  };
}

const destructiveCases: Array<{
  name: string;
  trigger: string;
  confirm: string;
  hint: string;
  command: Command;
  via: "menu" | "bottom";
  computers?: Computer[];
  done?: string;
}> = [
  {
    name: "Local revoke",
    trigger: "Remove from this Space",
    confirm: "Remove from this Space",
    hint: "After removal, this computer disconnects from the current Space; any Bot that ran on it needs another computer.",
    command: "onRevoke",
    via: "bottom",
    computers: [makeComputer({ kind: "local" })],
    done: "settings.computers.remove.done",
  },
  {
    name: "Hosted reset",
    trigger: "Reset working directory",
    confirm: "Reset Work?",
    hint: "This clears every Bot's directory in this Computer's working directory. Each Bot keeps its memory and Chats.",
    command: "onReset",
    via: "menu",
    computers: [makeComputer()],
    done: "settings.computers.reset.done",
  },
  {
    name: "Hosted Computer delete",
    trigger: "Delete",
    confirm: "Delete Work?",
    hint: "This removes the Hosted Computer and its files.",
    command: "onDelete",
    via: "bottom",
    computers: [makeComputer()],
    done: "settings.computers.hosted.delete.done",
  },
  {
    name: "owner Hosted Computer Stop",
    trigger: "Stop",
    confirm: "Stop Work?",
    hint: "Stops this Hosted Computer only when no run is active and no one is viewing its screen. Its files and working directory stay saved.",
    command: "onStop",
    via: "menu",
    computers: [makeComputer()],
  },
];

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  localStorage.clear();
  Reflect.deleteProperty(navigator, "clipboard");
  Reflect.deleteProperty(window, "nehaDesktop");
  vi.restoreAllMocks();
});

describe("ComputersSection confirmations", () => {
  it.each(destructiveCases)(
    "$name asks for inline confirmation before writing",
    async (testCase) => {
      const command = vi.fn(async () => true);
      const onNote = vi.fn();
      const view = renderSection({
        computers: testCase.computers ?? [],
        onNote,
        [testCase.command]: command,
      });
      const triggerName = `${testCase.trigger} Work`;
      openDetail(view, "Work");
      if (testCase.via === "menu") rowMenu(view, "Work");
      const trigger =
        testCase.via === "menu"
          ? menuItem(view, triggerName)
          : view.getByRole<HTMLButtonElement>("button", { name: triggerName });
      expect(trigger.textContent?.trim()).toBe(testCase.trigger);

      press(trigger);
      expect(command).not.toHaveBeenCalled();
      const cancel = view.getByRole("button", { name: "Cancel" });
      await waitFor(() => expect(document.activeElement).toBe(cancel));
      expect(view.getByText(testCase.hint)).toBeTruthy();

      press(cancel);
      await waitFor(() =>
        expect(document.activeElement).toBe(
          testCase.via === "menu"
            ? view.container.querySelector('[aria-haspopup="menu"]')
            : view.getByRole("button", { name: triggerName }),
        ),
      );
      expect(command).not.toHaveBeenCalled();

      if (testCase.via === "menu") rowMenu(view, "Work");
      press(
        testCase.via === "menu"
          ? menuItem(view, triggerName)
          : view.getByRole("button", { name: triggerName }),
      );
      press(view.getByRole("button", { name: testCase.confirm }));
      await waitFor(() => expect(command).toHaveBeenCalledWith("c1"));
      if (testCase.done) {
        await waitFor(() => expect(onNote).toHaveBeenCalledWith(testCase.done));
      }
      await waitFor(() =>
        expect(document.activeElement).toBe(
          testCase.via === "menu"
            ? view.container.querySelector('[aria-haspopup="menu"]')
            : view.getByRole("button", { name: triggerName }),
        ),
      );
    },
  );

  it("offers Wake alone for an asleep Desktop and Stop only for awake or starting Desktops", () => {
    const view = renderSection({
      computers: [
        makeComputer({ id: "awake", name: "Awake", online: true }),
        makeComputer({ id: "starting", name: "Starting", online: false, starting: true }),
        makeComputer({ id: "asleep", name: "Asleep", online: true, asleep: true }),
        makeComputer({ id: "offline", name: "Offline", online: false }),
      ],
    });
    const rows = view.container.querySelectorAll<HTMLElement>(".computers-row");
    expect(rows).toHaveLength(4);

    for (const [index, name, expected] of [
      [0, "Awake", "Stop Awake"],
      [1, "Starting", "Stop Starting"],
      [2, "Asleep", "Wake Asleep"],
      [3, "Offline", null],
    ] as const) {
      expect(rows[index]).toBeTruthy();
      rowMenu(view, name);
      const menu = document.querySelector<HTMLElement>(".action-menu");
      if (!menu) throw new Error(`no actions menu for ${name}`);
      if (expected) expect(within(menu).getByRole("menuitem", { name: expected })).toBeTruthy();
      else expect(within(menu).queryByRole("menuitem", { name: /Wake|Stop/ })).toBeNull();
    }
  });

  it("shows a restoring Workspace as a wait, neither asleep nor offline", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          id: "restoring",
          name: "Restoring",
          online: false,
          asleep: true,
          starting: false,
          restoring: true,
        }),
      ],
      computersCapability: { ...capability, compute_supported: true },
    });
    const row = view.container.querySelector<HTMLElement>(".computers-row");
    if (!row) throw new Error("no restoring Computer row");
    expect(row.textContent).toContain("Restoring working directory");
    expect(row.querySelector(".computer-state")?.className).toContain("is-wait");
    expect(row.textContent).not.toContain("Asleep");

    rowMenu(view, "Restoring");
    const menu = document.querySelector<HTMLElement>(".action-menu");
    if (!menu) throw new Error("no actions menu for Restoring");
    expect(within(menu).queryByRole("menuitem", { name: "Wake Restoring" })).toBeNull();
    expect(within(menu).getByRole("menuitem", { name: "Stop Restoring" })).toBeTruthy();
  });

  it("shows a queued Hosted Computer as waiting in line", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          id: "queued",
          name: "Queued",
          online: false,
          asleep: false,
          starting: true,
          queued: true,
        }),
      ],
      computersCapability: { ...capability, compute_supported: true },
    });
    const row = view.container.querySelector<HTMLElement>(".computers-row");
    if (!row) throw new Error("no queued Computer row");
    expect(row.textContent).toContain("Queued");
    expect(row.querySelector(".computer-state")?.className).toContain("is-wait");
    expect(row.textContent).not.toContain("Asleep");
    expect(row.textContent).not.toContain("Setting up");
  });

  it("shows the Default Computer first and offers only Wake and Stop in a worker-backed Space", () => {
    const awakeSince = new Date(Date.now() - 14 * 60_000).toISOString();
    const view = renderSection({
      computers: [
        makeComputer({ id: "c1", name: "Work" }),
        makeComputer({
          id: "space",
          name: "Space Computer",
          space: true,
          working_dir: "/workspace/default",
          awake_since: awakeSince,
        }),
      ],
      computersCapability: {
        ...capability,
        hosted_computers: false,
        compute_supported: true,
        compute_rate_micro_usd_per_hour: 60_000,
      },
    });
    const rows = [...view.container.querySelectorAll<HTMLElement>(".computers-row")];
    expect(rows).toHaveLength(2);
    expect(rows[0]?.textContent).toContain("Default Computer");
    expect(rows[0]?.textContent).toContain("Default");
    expect(rows[0]?.textContent).toContain("Awake · 14m");
    const detail = openDetail(view, "Default Computer");
    expect(detail.textContent).toContain("Hosted Compute: $0.06/hr");

    rowMenu(view, "Default Computer");
    const menu = document.querySelector<HTMLElement>(".action-menu");
    if (!menu) throw new Error("no Default Computer actions menu");
    expect(
      within(menu)
        .getAllByRole("menuitem")
        .map((item) => item.textContent?.trim()),
    ).toEqual(["Stop"]);
  });

  it("keeps the Default Computer hidden in a Space without a worker", () => {
    const view = renderSection({
      computers: [
        makeComputer({ id: "space", name: "Space Computer", space: true }),
        makeComputer({ id: "c1", name: "Work" }),
      ],
      computersCapability: { ...capability, hosted_computers: false, compute_supported: false },
    });
    const rows = [...view.container.querySelectorAll<HTMLElement>(".computers-row")];
    expect(rows).toHaveLength(1);
    expect(rows[0]?.textContent).toContain("Work");
    expect(rows[0]?.querySelector(".computers-row__name")?.textContent).toBe("Work");
  });

  it("shows each Computer's kind and sharing state on its list row", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          id: "hosted",
          kind: "hosted",
          name: "Space Computer",
          space: true,
          sharing: "shared",
        }),
        makeComputer({ id: "local", kind: "local", name: "Laptop", sharing: "exclusive" }),
        sshComputer({ id: "ssh", name: "Build", sharing: "shared" }),
      ],
    });
    const meta = (id: string) =>
      view.container.querySelector<HTMLElement>(
        `.computers-row[data-computer="${id}"] .computers-row__meta`,
      )?.textContent;
    expect(meta("hosted")).toBe("Hosted Computer · My Bots share it");
    expect(meta("local")).toBe("Local Computer · One Bot only");
    expect(meta("ssh")).toBe("SSH Computer · My Bots share it");
  });

  it("keeps a Local default Computer listed but not removable", () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ isLocalSpace: true }),
    });
    const view = renderSection({
      computers: [
        makeComputer({ id: "space-hosted", name: "Space Computer", space: true }),
        makeComputer({
          id: "space-local",
          kind: "local",
          space: true,
          name: "This computer",
          online: false,
        }),
        makeComputer({ id: "c1", name: "Work" }),
      ],
      computersCapability: { ...capability, hosted_computers: false, compute_supported: false },
    });
    const rows = [...view.container.querySelectorAll<HTMLElement>(".computers-row")];
    expect(rows).toHaveLength(2);
    expect(rows[0]?.querySelector(".computers-row__name")?.textContent).toBe("Default Computer");
    expect(rows[0]?.textContent).toContain("Offline");
    expect(rows[1]?.querySelector(".computers-row__name")?.textContent).toBe("Work");

    // This machine is the Local Space's execution environment: it has no
    // Remove action, unlike a Local Computer the owner added.
    openDetail(view, "Default Computer");
    expect(view.queryByRole("button", { name: /Remove from/ })).toBeNull();
  });

  it("lists this computer before its daemon pairs", () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ isLocalSpace: true }),
    });
    const machine = {
      ...makeComputer({
        id: "space-local",
        kind: "local",
        space: true,
        name: "This computer",
        online: false,
      }),
      paired: false,
    } as Computer;
    const view = renderSection({ computers: [machine] });
    const row = view.container.querySelector<HTMLElement>(".computers-row");
    expect(row?.textContent).toContain("This computer");
    expect(row?.textContent).toContain("Offline");
    openDetail(view, "Default Computer");
    expect(view.queryByRole("button", { name: /Remove from/ })).toBeNull();
  });

  it("lists an unpaired Local Space machine in a standalone browser tab", () => {
    const machine = {
      ...makeComputer({
        id: "space-local",
        kind: "local",
        space: true,
        name: "This computer",
        online: false,
      }),
      paired: false,
    } as Computer;
    const view = renderSection({ computers: [machine], isLocalDeployment: true });
    const row = view.container.querySelector<HTMLElement>(".computers-row");
    expect(row?.textContent).toContain("Default Computer");
    expect(row?.textContent).toContain("Offline");
  });

  it("keeps a Local screen capability out of Desktop state and open controls", () => {
    const onOpenDesktop = vi.fn();
    const view = renderSection({
      localAppControlEnabled: true,
      computers: [
        makeComputer({
          id: "local",
          name: "Local",
          kind: "local",
          screen: true,
          app_control: true,
          asleep: true,
          online: true,
          permissions: [
            { kind: "accessibility", state: "unknown" },
            { kind: "screen_recording", state: "denied" },
          ],
        }),
      ],
      bots: [{ ...bot, computer: "local" }],
      onOpenDesktop,
    });
    const row = openDetail(view, "Local");
    expect(row?.textContent).toContain("Online");
    expect(row?.textContent).not.toContain("Asleep");
    expect(row?.textContent).toContain("Some permissions denied");
    // The platform permissions stay behind the disclosure; the summary names
    // the state without pretending it decided file access.
    press(within(row as HTMLElement).getByRole("button", { name: /Device permissions/ }));
    expect(row?.textContent).toContain("Accessibility · Unknown");
    expect(row?.textContent).toContain("Screen Recording · Denied");
    expect(row?.textContent).toContain("App control · Available · Owner only");
    expect(
      within(row as HTMLElement).queryByRole("button", { name: "Open Hosted Computer Scout" }),
    ).toBeNull();
    expect(within(row as HTMLElement).queryByRole("button", { name: "Wake Local" })).toBeNull();
    expect(within(row as HTMLElement).queryByRole("button", { name: "Stop Local" })).toBeNull();
    expect(onOpenDesktop).not.toHaveBeenCalled();
  });

  it("requests permission guidance for a denied Local Computer permission", async () => {
    vi.spyOn(window.navigator, "platform", "get").mockReturnValue("Win32");
    const onRequestPermission = vi.fn(async () => "opened the permission guide");
    const view = renderSection({
      computers: [
        makeComputer({
          id: "local",
          name: "Local",
          kind: "local",
          screen: false,
          online: true,
          path_style: "windows",
          permissions: [
            { kind: "accessibility", state: "denied" },
            { kind: "screen_recording", state: "denied" },
            { kind: "atspi", state: "denied" },
          ],
        }),
      ],
      onRequestPermission,
    });
    const row = openDetail(view, "Local");
    press(within(row as HTMLElement).getByRole("button", { name: /Device permissions/ }));
    expect(row.textContent).toContain(
      "If permissions stay denied, sign in and keep the desktop active",
    );
    const requestButtons = within(row as HTMLElement).getAllByRole("button", {
      name: "Request permission",
    });
    expect(requestButtons).toHaveLength(2);
    fireEvent.click(requestButtons[0] as HTMLButtonElement);
    await waitFor(() =>
      expect(onRequestPermission).toHaveBeenCalledWith(
        expect.objectContaining({ id: "local" }),
        "accessibility",
        false,
      ),
    );
    await waitFor(() => expect(row.textContent).toContain("opened the permission guide"));
    const settingsButtons = within(row as HTMLElement).getAllByRole("button", {
      name: "Open settings",
    });
    expect(settingsButtons).toHaveLength(2);
    fireEvent.click(settingsButtons[1] as HTMLButtonElement);
    await waitFor(() =>
      expect(onRequestPermission).toHaveBeenCalledWith(
        expect.objectContaining({ id: "local" }),
        "screen_recording",
        true,
      ),
    );
  });

  it("shows the Windows permission hint from the target Computer's OS, not the viewer's", () => {
    const base = {
      id: "local",
      name: "Local",
      kind: "local" as const,
      screen: false,
      online: true,
      sandboxed: false,
      permissions: [{ kind: "accessibility", state: "denied" }],
    };
    const onRequestPermission = vi.fn(async () => "");
    const platform = vi.spyOn(window.navigator, "platform", "get").mockReturnValue("Win32");
    const agent = vi
      .spyOn(window.navigator, "userAgent", "get")
      .mockReturnValue("Mozilla/5.0 (Windows NT 10.0)");
    const openPermissions = (computer: Computer) => {
      const view = renderSection({ computers: [computer], onRequestPermission });
      const row = openDetail(view, "Local");
      press(within(row).getByRole("button", { name: /Device permissions/ }));
      return { view, row };
    };

    // A Windows browser inspecting a macOS/Linux Computer must not see the Windows hint.
    let rendered = openPermissions(makeComputer({ ...base, path_style: "posix" }));
    expect(rendered.row.textContent).not.toContain("If permissions stay denied");
    cleanup();

    // A macOS browser inspecting a Windows Computer still sees the Windows hint.
    platform.mockReturnValue("MacIntel");
    agent.mockReturnValue("Mozilla/5.0 (Macintosh)");
    rendered = openPermissions(makeComputer({ ...base, path_style: "windows" }));
    expect(rendered.row.textContent).toContain("If permissions stay denied");
    cleanup();

    // Older servers omitting path_style fall back to the viewer's platform.
    rendered = openPermissions(makeComputer({ ...base, path_style: undefined }));
    expect(rendered.row.textContent).not.toContain("If permissions stay denied");
    cleanup();

    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: { platform: "win32" },
    });
    rendered = openPermissions(makeComputer({ ...base, path_style: undefined }));
    expect(rendered.row.textContent).toContain("If permissions stay denied");
  });

  it("names a restart, not a reconnect, after opening permission settings or the guide", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: { platform: "win32" },
    });
    const onRequestPermission = vi.fn(async () => "");
    const view = renderSection({
      computers: [
        makeComputer({
          id: "local",
          name: "Local",
          kind: "local",
          screen: false,
          online: true,
          permissions: [
            { kind: "accessibility", state: "denied" },
            { kind: "screen_recording", state: "denied" },
          ],
        }),
      ],
      onRequestPermission,
    });
    const row = openDetail(view, "Local");
    press(within(row).getByRole("button", { name: /Device permissions/ }));
    fireEvent.click(
      within(row).getAllByRole("button", { name: "Request permission" })[0] as HTMLButtonElement,
    );
    await waitFor(() =>
      expect(row.textContent).toContain(
        "Permission guide opened. Grant access in System Settings; if it does not take effect right away, restart Neha.",
      ),
    );
    fireEvent.click(
      within(row).getAllByRole("button", { name: "Open settings" })[0] as HTMLButtonElement,
    );
    await waitFor(() =>
      expect(row.textContent).toContain(
        "Permission settings opened. If access does not take effect right away, restart Neha.",
      ),
    );
    expect(row.textContent).not.toContain("reconnect");
  });

  it("does not show app control for a Hosted Computer", () => {
    const view = renderSection({
      localAppControlEnabled: true,
      computers: [makeComputer({ app_control: true })],
    });
    expect(openDetail(view, "Work").textContent).not.toContain("App control");
  });

  it("hides Local app control status until the local_app_control experimental feature is enabled", () => {
    const view = renderSection({
      localAppControlEnabled: false,
      computers: [
        makeComputer({
          id: "local",
          name: "Local",
          kind: "local",
          app_control: true,
          online: true,
          permissions: [{ kind: "accessibility", state: "granted" }],
        }),
      ],
    });
    const row = openDetail(view, "Local");
    press(within(row as HTMLElement).getByRole("button", { name: /Device permissions/ }));
    expect(row?.textContent).toContain("Accessibility · Granted");
    expect(row?.textContent).not.toContain("App control");
  });

  it("shows a Computer's local MCP servers with state, tool count, and owner controls", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          name: "Studio",
          mcp_servers: [
            { name: "chrome-devtools", state: "running", tool_count: 3 },
            { name: "notes", state: "idle" },
            { name: "broken", state: "failed", tool_count: 0 },
          ],
        }),
      ],
    });
    const detail = openDetail(view, "Studio");
    const section = detail.querySelector<HTMLElement>(".computer-mcp");
    expect(section?.textContent).toContain("Computer MCP servers");
    expect(section?.textContent).not.toContain("Read-only");
    expect(section?.textContent).toContain("never receive a Space Vault credential");
    expect(section?.textContent).toContain("Changes apply right away");
    const rows = [...detail.querySelectorAll<HTMLElement>(".computer-mcp__row")];
    expect(rows.map((row) => row.textContent)).toEqual([
      expect.stringContaining("chrome-devtools"),
      expect.stringContaining("notes"),
      expect.stringContaining("broken"),
    ]);
    expect(rows[0]?.textContent).toContain("Running");
    expect(rows[0]?.textContent).toContain("3 tools");
    expect(rows[1]?.textContent).toContain("Idle");
    expect(rows[1]?.textContent).toContain("Tool count unavailable");
    expect(rows[2]?.textContent).toContain("Failed");
    expect(rows[2]?.textContent).toContain("0 tools");
    // The owner edits and removes servers here, and adds another one.
    expect(section).toBeTruthy();
    if (!section) throw new Error("no MCP section");
    expect(within(section).getByRole("button", { name: "Edit chrome-devtools" })).toBeTruthy();
    expect(within(section).getByRole("button", { name: "Remove notes" })).toBeTruthy();
    expect(within(section).getByRole("button", { name: "Add server" })).toBeTruthy();
    // The Advanced fold stays for the working directory, but the promoted
    // MCP table is never rendered a second time inside it.
    openAdvanced(detail);
    expect(detail.querySelector(".computer-advanced .computer-mcp")).toBeNull();
    expect(detail.querySelector('input[name="computer_workspace"]')).toBeNull();
    expect(detail.textContent).toContain("/workspace/work");
  });

  it("distinguishes an unknown MCP list from one known to be empty", () => {
    const unknown = renderSection({ computers: [makeComputer()] });
    const unknownDetail = openDetail(unknown, "Work");
    expect(unknownDetail.querySelector(".computer-mcp")).toBeNull();
    openAdvanced(unknownDetail);
    expect(unknownDetail.querySelector(".computer-mcp__unknown")?.textContent).toContain(
      "Not reported",
    );
    expect(unknownDetail.querySelector(".computer-mcp__empty")).toBeNull();
    cleanup();
    const view = renderSection({ computers: [makeComputer({ mcp_servers: [] })] });
    const detail = openDetail(view, "Work");
    expect(detail.querySelector(".computer-mcp")).toBeNull();
    openAdvanced(detail);
    expect(detail.querySelector(".computer-mcp__empty")?.textContent).toContain(
      "No Computer MCP servers are configured on this Computer.",
    );
    expect(detail.querySelector(".computer-mcp__unknown")).toBeNull();
    expect(detail.querySelector(".computer-mcp__row")).toBeNull();
    // An SSH Computer runs no local daemon, so it shows no MCP section.
    cleanup();
    const ssh = renderSection({ computers: [sshComputer()] });
    const sshDetail = openDetail(ssh, "Build");
    expect(sshDetail.querySelector(".computer-mcp")).toBeNull();
    // An SSH Computer keeps its remote directory and access behind Advanced.
    openAdvanced(sshDetail);
    expect(sshDetail.textContent).toContain("/srv/app");
    expect(sshDetail.textContent).toContain("Read-write");
  });

  it("shows why an unusable MCP configuration was refused without internal paths", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          mcp_servers: [],
          mcp_error:
            "mcp.json must be private to its owner (run `chmod 600 /home/ada/.neha/mcp.json`)",
        }),
      ],
    });
    const detail = openDetail(view, "Work");
    const error = detail.querySelector(".computer-mcp__error");
    expect(error?.getAttribute("role")).toBe("alert");
    expect(error?.textContent).toBe(
      "The Computer's MCP configuration was refused: the MCP configuration must be private to its owner",
    );
    expect(detail.textContent).not.toContain("mcp.json");
    expect(detail.textContent).not.toContain("/home/ada");
    expect(detail.textContent).not.toContain("chmod");
    expect(
      detail.querySelector(".computer-mcp__empty"),
      "an error hides the misleading 'no servers configured' message",
    ).toBeNull();
    openAdvanced(detail);
    expect(detail.querySelector(".computer-advanced .computer-mcp")).toBeNull();
    expect(within(detail).getByRole("button", { name: "Edit configuration" })).toBeTruthy();
  });

  it("adds a local MCP server from the detail page and shows the new list at once", async () => {
    const [computers, setComputers] = createSignal([
      makeComputer({ kind: "local", name: "Studio", mcp_servers: [] }),
    ]);
    const onGetMcpConfig = vi.fn(async () => ({ servers: [] }));
    const onSetMcpConfig = vi.fn(async (computer: Computer, servers: ComputerMcpServerConfig[]) => {
      setComputers((current) =>
        current.map((known) =>
          known.id === computer.id
            ? {
                ...known,
                mcp_servers: servers.map((server) => ({
                  name: server.name,
                  state: "idle" as const,
                })),
              }
            : known,
        ),
      );
      return { servers };
    });
    const props = defaults({ onGetMcpConfig, onSetMcpConfig });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Studio");
    expect(detail.querySelector(".computer-mcp")).toBeNull();
    openAdvanced(detail);
    fireEvent.click(within(detail).getByRole("button", { name: "Add server" }));
    await waitFor(() => expect(detail.querySelector('input[name="mcp_server_name"]')).toBeTruthy());
    const name = detail.querySelector<HTMLInputElement>('input[name="mcp_server_name"]');
    const command = detail.querySelector<HTMLInputElement>('input[name="mcp_server_command"]');
    const args = detail.querySelector<HTMLTextAreaElement>('textarea[name="mcp_server_args"]');
    if (!name || !command || !args) throw new Error("no MCP server form fields");
    flush(() => fireEvent.input(name, { target: { value: "tools" } }));
    flush(() => fireEvent.input(command, { target: { value: "node" } }));
    flush(() => fireEvent.input(args, { target: { value: "server.js" } }));
    fireEvent.click(within(detail).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(onSetMcpConfig).toHaveBeenCalledWith(expect.objectContaining({ id: "c1" }), [
        { name: "tools", command: "node", args: ["server.js"] },
      ]),
    );
    await waitFor(() => expect(detail.querySelector(".computer-mcp")).toBeTruthy());
    expect(detail.querySelector(".computer-mcp__row")?.textContent).toContain("tools");
    expect(detail.querySelector(".computer-mcp__empty")).toBeNull();
    // Promoting the newly configured table to the first screen keeps the saved
    // confirmation and returns focus to Add server.
    expect(detail.querySelector(".computer-mcp__status")?.textContent).toContain("Saved");
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(detail).getByRole("button", { name: "Add server" }),
      ),
    );
  });

  it("keeps the working directory editable across empty -> configured -> refused MCP states", async () => {
    const studio = () => makeComputer({ id: "c1", kind: "local", name: "Studio", mcp_servers: [] });
    const [computers, setComputers] = createSignal<Computer[]>([studio()]);
    const props = defaults();
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Studio");
    openAdvanced(detail);
    press(within(detail).getByRole("button", { name: "Change" }));
    const input = detail.querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    expect(detail.querySelector(".computer-working-dir__edit label")?.textContent).toBe(
      "Working directory",
    );
    flush(() => fireEvent.input(input, { target: { value: "/projects/new" } }));

    // The daemon reports its first server while the folder is being edited.
    // The MCP table earns the first screen, yet the same editor keeps the
    // reader's draft instead of being unmounted by the move.
    flush(() =>
      setComputers([
        makeComputer({
          id: "c1",
          kind: "local",
          name: "Studio",
          mcp_servers: [{ name: "alpha", state: "running", tool_count: 1 }],
        }),
      ]),
    );
    expect(detail.querySelector(".computer-mcp")?.textContent).toContain("alpha");
    expect(detail.querySelector('input[name="computer_workspace"]')).toBe(input);
    expect(input.value).toBe("/projects/new");
    // The promoted table is never rendered a second time inside the fold.
    expect(detail.querySelectorAll(".computer-mcp")).toHaveLength(1);

    // Next, the daemon rejects its MCP config while the workspace draft is
    // still open: the error replaces the list on the first screen without
    // unmounting the working directory input.
    flush(() =>
      setComputers([
        makeComputer({
          id: "c1",
          kind: "local",
          name: "Studio",
          mcp_servers: [],
          mcp_error: "duplicate server name",
        }),
      ]),
    );
    expect(detail.querySelector(".computer-mcp__error")?.textContent).toContain(
      "duplicate server name",
    );
    expect(detail.querySelector('input[name="computer_workspace"]')).toBe(input);
    expect(input.value).toBe("/projects/new");
    expect(detail.querySelectorAll(".computer-mcp")).toHaveLength(1);
  });

  it("ignores a late execution-policy response after switching to another Computer", async () => {
    let finishPolicy!: (saved: boolean) => void;
    const onSetExecutionPolicy = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          finishPolicy = resolve;
        }),
    );
    const onNote = vi.fn();
    const view = renderSection({
      computers: [
        makeComputer({ id: "c1", kind: "local", name: "Studio", execution_policy: "ask_first" }),
        makeComputer({ id: "c2", kind: "local", name: "Laptop", execution_policy: "ask_first" }),
      ],
      onSetExecutionPolicy,
      onNote,
    });
    const studio = openDetail(view, "Studio");
    const policySummary = studio.querySelector<HTMLElement>(".computer-policy > summary");
    if (!policySummary) throw new Error("no policy summary");
    flush(() => fireEvent.click(policySummary));
    const allow = studio.querySelector<HTMLInputElement>('input[value="allow"]');
    if (!allow) throw new Error("no allow radio");
    flush(() => fireEvent.click(allow));
    expect(onSetExecutionPolicy).toHaveBeenCalledTimes(1);

    // Leave Studio and open Laptop before Studio's write settles.
    press(within(studio).getByRole("button", { name: "Back to Computers" }));
    openDetail(view, "Laptop");
    onNote.mockClear();

    finishPolicy(true);
    await Promise.resolve();
    await Promise.resolve();
    expect(onNote).not.toHaveBeenCalled();
  });

  it("opens the Computer a navigation request names", async () => {
    requestComputerDetail("p9");
    const view = renderSection({
      computers: [
        makeComputer({ id: "c1", name: "Work" }),
        makeComputer({ id: "p9", kind: "local", name: "Laptop" }),
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelector('.computers-detail[data-computer="p9"]')).toBeTruthy(),
    );
    expect(view.container.querySelector(".computers-detail__name")?.textContent).toBe("Laptop");
  });

  it("lists a Bot's read & write and read-only paths on a Local Computer", () => {
    const view = renderSection({
      computers: [makeComputer({ id: "local", name: "Local", kind: "local", screen: false })],
      bots: [
        {
          ...bot,
          computer: "local",
          grants: ["/data/project"],
          read_grants: ["/data/reference"],
        },
      ],
    });
    const row = openDetail(view, "Local");
    expandBot(view, "Scout");
    expect(row?.textContent).toContain("Read & write: /data/project");
    expect(row?.textContent).toContain("Read-only: /data/reference");
  });

  it("keeps Stop unavailable for owner Computers in an always-on Space", () => {
    const view = renderSection({
      computers: [makeComputer()],
      computersCapability: { ...capability, always_on: true },
    });

    expect(view.queryByRole("button", { name: "Stop Work" })).toBeNull();
    expect(view.queryByRole("button", { name: "Stop Work?" })).toBeNull();
    expect(view.getByText("This Space keeps Hosted Computers awake; Stop is off.")).toBeTruthy();
  });

  it("keeps Space quotas and managed inventory out of Personal Computers", () => {
    const view = renderSection({ computers: [makeComputer()] });

    expect(view.queryByText("Hosted Computer quotas")).toBeNull();
    expect(view.queryByRole("button", { name: "Change quotas" })).toBeNull();
    expect(view.queryByText("Managed Computers")).toBeNull();
    expect(view.queryByRole("spinbutton", { name: "Per User" })).toBeNull();
    expect(view.queryByRole("spinbutton", { name: "Per Space" })).toBeNull();
  });

  it("shows only the per-User usage in the personal create form", () => {
    const state = createComputersSectionState();
    state.setComputerName("New");
    const view = renderSection({
      state,
      computersCapability: { ...capability, used: 1, limit: 3, space_used: 4, space_limit: 5 },
    });
    openHostedAdd(view);

    expect(view.getByText("1 of 3 Hosted Computers used")).toBeTruthy();
    expect(view.queryByText(/4 of 5/)).toBeNull();
    expect(view.queryByText("This Space has reached its Hosted Computer limit.")).toBeNull();
    expect(
      view.getByRole("button", { name: "Create Hosted Computer" }).hasAttribute("disabled"),
    ).toBe(false);
  });

  it("attributes a full personal quota to the User", () => {
    const state = createComputersSectionState();
    state.setComputerName("New");
    const view = renderSection({
      state,
      computersCapability: { ...capability, used: 3, limit: 3, space_used: 4, space_limit: 5 },
    });
    openHostedAdd(view);

    expect(view.getByText("3 of 3 Hosted Computers used")).toBeTruthy();
    expect(view.getByText("You have reached your Hosted Computer limit.")).toBeTruthy();
    expect(view.queryByText("This Space has reached its Hosted Computer limit.")).toBeNull();
    expect(
      view.getByRole("button", { name: "Create Hosted Computer" }).hasAttribute("disabled"),
    ).toBe(true);
  });

  it("attributes a full Space quota without showing Space usage", async () => {
    const state = createComputersSectionState();
    state.setComputerName("New");
    const onCreate = vi.fn(async () => true);
    const view = renderSection({
      state,
      onCreate,
      computersCapability: { ...capability, used: 1, limit: 3, space_used: 5, space_limit: 5 },
    });
    openHostedAdd(view);

    expect(view.getByText("1 of 3 Hosted Computers used")).toBeTruthy();
    expect(view.getByText("This Space has reached its Hosted Computer limit.")).toBeTruthy();
    expect(view.queryByText("You have reached your Hosted Computer limit.")).toBeNull();
    expect(view.queryByText(/5 of 5/)).toBeNull();
    expect(
      view.getByRole("button", { name: "Create Hosted Computer" }).hasAttribute("disabled"),
    ).toBe(true);
    const form = view.container.querySelector("form");
    if (!form) throw new Error("missing create Desktop form");
    fireEvent.submit(form);
    flush();
    expect(onCreate).not.toHaveBeenCalled();
  });

  it("keeps a failed reset armed and returns focus to Cancel", async () => {
    const onReset = vi.fn(async () => false);
    onReset.mockResolvedValueOnce(false).mockResolvedValueOnce(true);
    const onNote = vi.fn();
    const view = renderSection({ computers: [makeComputer()], onReset, onNote });
    rowMenu(view, "Work");
    const trigger = menuItem(view, "Reset working directory Work");

    press(trigger);
    press(view.getByRole("button", { name: "Reset Work?" }));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Cancel" })),
    );
    expect(onReset).toHaveBeenCalledTimes(1);
    expect(onNote).not.toHaveBeenCalledWith("settings.computers.reset.done");
    expect(view.getByRole("button", { name: "Reset Work?" })).toBeTruthy();

    press(view.getByRole("button", { name: "Reset Work?" }));
    await waitFor(() => expect(onReset).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.reset.done"));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector('[aria-haspopup="menu"]')),
    );
  });

  it("does not focus a Delete trigger whose row was removed", async () => {
    const [computers, setComputers] = createSignal([makeComputer()]);
    const onDelete = vi.fn(async () => {
      setComputers([]);
      return true;
    });
    const props = defaults({ onDelete });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openDetail(view, "Work");
    const trigger = view.getByRole<HTMLButtonElement>("button", { name: "Delete Work" });

    press(trigger);
    press(view.getByRole("button", { name: "Delete Work?" }));
    await waitFor(() => expect(view.container.querySelector(".computers-detail")).toBeNull());
    expect(onDelete).toHaveBeenCalledWith("c1");
    expect(trigger.isConnected).toBe(false);
    // Closing the menu returns focus to its trigger while it is still mounted;
    // the removed row never receives focus again once it is gone.
    expect(document.activeElement).not.toBe(trigger);
  });

  it("focuses the Rename field and returns focus on Cancel, Escape, and success", async () => {
    const onRename = vi.fn(async () => true);
    const view = renderSection({ computers: [makeComputer()], onRename });
    const menuTrigger = () =>
      view.container.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');

    beginRename(view, "Work");
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector('[name="computer_rename"]')),
    );
    press(view.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(document.activeElement).toBe(menuTrigger()));

    beginRename(view, "Work");
    const escaped = view.container.querySelector('[name="computer_rename"]');
    if (!escaped) throw new Error("no Rename field");
    fireEvent.keyDown(escaped, { key: "Escape" });
    await waitFor(() => expect(document.activeElement).toBe(menuTrigger()));

    beginRename(view, "Work");
    const input = view.container.querySelector<HTMLInputElement>('[name="computer_rename"]');
    if (!input) throw new Error("no Rename field");
    flush(() => fireEvent.input(input, { target: { value: "Renamed" } }));
    press(view.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onRename).toHaveBeenCalledWith("c1", "Renamed"));
    await waitFor(() => expect(document.activeElement).toBe(menuTrigger()));
  });

  it.each(["Cancel", "Save"])(
    "keeps Escape inside the Rename editor after Tab reaches %s",
    (name) => {
      const view = renderSection({ computers: [makeComputer()] });
      beginRename(view, "Work");
      const control = view.getByRole("button", { name });
      control.focus();
      const parent = vi.fn();
      document.addEventListener("keydown", parent);

      expect(fireEvent.keyDown(control, { key: "Escape" })).toBe(false);
      document.removeEventListener("keydown", parent);
      flush();
      expect(parent).not.toHaveBeenCalled();
      expect(view.container.querySelector('[name="computer_rename"]')).toBeNull();
      rowMenu(view, "Work");
      expect(menuItem(view, "Rename Work")).toBeTruthy();
    },
  );

  it("blocks Escape without cancelling while a Rename save is pending", async () => {
    const pending = deferred<boolean>();
    const onRename = vi.fn(() => pending.promise);
    const view = renderSection({ computers: [makeComputer()], onRename });
    beginRename(view, "Work");
    const input = view.container.querySelector<HTMLInputElement>('[name="computer_rename"]');
    if (!input) throw new Error("no Rename field");
    flush(() => fireEvent.input(input, { target: { value: "Submitted" } }));
    press(view.getByRole("button", { name: "Save" }));
    const parent = vi.fn();
    document.addEventListener("keydown", parent);
    const outside = document.createElement("button");
    document.body.appendChild(outside);
    outside.focus();

    expect(fireEvent.keyDown(outside, { key: "Escape" })).toBe(false);
    document.removeEventListener("keydown", parent);
    expect(parent).not.toHaveBeenCalled();
    expect(input.isConnected).toBe(true);
    pending.resolve(false);
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Save" }).hasAttribute("disabled")).toBe(false),
    );
    outside.remove();
  });

  it.each([true, false])(
    "keeps a newer Rename draft and outside focus after a slow save (%s)",
    async (saved) => {
      const pending = deferred<boolean>();
      const onRename = vi.fn(() => pending.promise);
      const view = renderSection({ computers: [makeComputer()], onRename });
      beginRename(view, "Work");
      const input = view.container.querySelector<HTMLInputElement>('[name="computer_rename"]');
      if (!input) throw new Error("no Rename field");
      flush(() => fireEvent.input(input, { target: { value: "Submitted" } }));
      press(view.getByRole("button", { name: "Save" }));
      flush(() => fireEvent.input(input, { target: { value: "Newer draft" } }));
      const outside = document.createElement("button");
      document.body.appendChild(outside);
      await waitFor(() => expect(document.activeElement).toBe(input));
      outside.focus();
      expect(document.activeElement).toBe(outside);

      pending.resolve(saved);
      await waitFor(() =>
        expect(view.getByRole("button", { name: "Save" }).hasAttribute("disabled")).toBe(false),
      );
      expect(onRename).toHaveBeenCalledWith("c1", "Submitted");
      expect(input.value).toBe("Newer draft");
      expect(input.isConnected).toBe(true);
      expect(document.activeElement).toBe(outside);
      outside.remove();
    },
  );

  it("keeps a refused Rename draft and returns focus to its field", async () => {
    const onRename = vi.fn(async () => false);
    const view = renderSection({ computers: [makeComputer()], onRename });
    beginRename(view, "Work");
    const input = view.container.querySelector<HTMLInputElement>('[name="computer_rename"]');
    if (!input) throw new Error("no Rename field");
    flush(() => fireEvent.input(input, { target: { value: "Draft" } }));
    press(view.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(onRename).toHaveBeenCalledWith("c1", "Draft"));
    await waitFor(() => expect(document.activeElement).toBe(input));
    expect((input as HTMLInputElement).value).toBe("Draft");
  });

  it("keeps the last rows beside a read error and retries the read", async () => {
    const onRefresh = vi.fn(async () => {});
    const view = renderSection({
      computers: [makeComputer()],
      status: "error",
      onRefresh,
    });

    expect(view.getByText("This could not be read.")).toBeTruthy();
    expect(view.getByText("Work")).toBeTruthy();
    press(view.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(onRefresh).toHaveBeenCalledTimes(1));
  });

  it.each([
    { status: "ready", empty: true },
    { status: "loading", empty: false },
    { status: "error", empty: false },
  ] as const)("shows the empty list only after a ready read ($status)", ({ status, empty }) => {
    const view = renderSection({ status });

    expect(view.queryByText("No Computer added yet") !== null).toBe(empty);
  });

  it("uses the common working label while a Computer write is busy", () => {
    const view = renderSection({ busy: true });
    openHostedAdd(view);

    expect(view.getAllByRole("button", { name: "Working…" })).toHaveLength(1);
  });

  it("guides a phone to the named Space on the desktop and copies the external address", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    const view = renderSection({
      mobile: true,
      spaceName: "Home",
      soloLocal: true,
      externalOrigin: "https://home.example.test",
    });
    openAdd(view);
    expect(view.getByRole("heading", { name: "Add your computer to “Home”" })).toBeTruthy();
    expect(view.queryByRole("button", { name: /Add this computer/ })).toBeNull();
    const download = view.getByText("Download Neha for desktop");
    expect(download.closest("details")?.open).toBe(false);
    press(view.getByText("Install and sign in"));
    expect(view.getByRole("link", { name: /Download Neha for desktop/ }).getAttribute("href")).toBe(
      "https://github.com/suraciii/neha/releases",
    );
    press(view.getByRole("button", { name: "Copy Space address" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("https://home.example.test"));
    expect(view.getByRole("button", { name: "Connect over SSH" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Pair via command line" })).toBeTruthy();
  });

  it("offers another device's new pairing without opening old or unrelated records", () => {
    const existing = makeComputer({ id: "old", name: "Old", kind: "local", paired: true });
    const [computers, setComputers] = createSignal<Computer[]>([existing]);
    const props = defaults({ mobile: true });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openAdd(view);
    flush(() =>
      setComputers([
        { ...existing, online: false },
        { ...existing, id: "other", name: "Other", owner: "u2" },
        { ...existing, id: "mine", name: "Studio", online: false },
      ]),
    );
    const added = view.getByRole("button", { name: /Open newly added computer/ });
    expect(added.textContent).toContain("Studio");
    press(added);
    expect(view.getByText("Reconnect Studio")).toBeTruthy();
  });

  it("uses the native pairing action instead of a desktop download on the Add page", () => {
    const bridge = desktopBridge();
    const pair = vi.fn(async () => ({ ok: false, cancelled: true }));
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: { ...bridge, pairLocalComputer: pair },
    });
    const view = renderSection({ spaceName: "Core Space" });
    openAdd(view);
    expect(view.queryByText("Download Neha for desktop")).toBeNull();
    press(view.getByRole("button", { name: "Add this computer to Core Space" }));
    expect(pair).toHaveBeenCalledTimes(1);
  });

  it("never sends a shell that can pair this machine to download it", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ localComputerId: async () => "mine" }),
    });
    const view = renderSection({
      computers: [makeComputer({ id: "mine", kind: "local", name: "Workstation", paired: true })],
      spaceName: "Core Space",
    });
    await waitFor(async () => {
      await Promise.resolve();
      flush();
    });
    openAdd(view);

    // The reader is inside the desktop shell, so the browser's install path
    // would tell them to download and sign in to the app already running.
    expect(view.queryByText("Download Neha for desktop")).toBeNull();
    expect(view.queryByText("Install and sign in")).toBeNull();
    expect(view.queryByRole("button", { name: /Add this computer/ })).toBeNull();
    // The other ways to add a Computer stay available.
    expect(view.getByRole("button", { name: "Pair via command line" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Connect over SSH" })).toBeTruthy();
  });

  it("opens this machine instead of asking to add it again", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ localComputerId: async () => "mine" }),
    });
    // The entry point's real order: an Action Card asks for the add flow, then
    // Settings mounts the section with the request already pending. The shell's
    // id answer arrives after that mount.
    requestComputerAdd();
    const view = renderSection({
      computers: [makeComputer({ id: "mine", kind: "local", name: "Workstation", paired: true })],
      spaceName: "Core Space",
    });

    await waitFor(async () => {
      await Promise.resolve();
      flush();
    });
    await waitFor(() =>
      expect(view.container.querySelector(".computers-detail")?.textContent).toContain(
        "Workstation",
      ),
    );
    // The page it used to reopen is gone: the Space already lists this machine.
    expect(view.container.querySelector(".computers-add")).toBeNull();
    expect(view.queryByText("Add your computer to \u201cCore Space\u201d")).toBeNull();
  });

  it("holds the add request until the Computer list lands", async () => {
    const id = deferred<string | null>();
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ localComputerId: () => id.promise }),
    });
    const mine = makeComputer({ id: "mine", kind: "local", name: "Workstation", paired: true });
    const [status, setStatus] = createSignal<Props["status"]>("loading");
    const [computers, setComputers] = createSignal<Computer[]>([]);
    const props = defaults({ spaceName: "Core Space" });
    requestComputerAdd();
    const view = render(() => (
      <ComputersSection {...props} status={status()} computers={computers()} />
    ));

    // The shell answers which Computer is this machine before the list lands,
    // and the list is still loading: neither can say it is already added, so
    // the one-shot request waits instead of reopening the add flow.
    id.resolve("mine");
    await waitFor(async () => {
      await Promise.resolve();
      flush();
    });
    expect(view.container.querySelector(".computers-add")).toBeNull();

    flush(() => {
      setComputers([mine]);
      setStatus("ready");
    });
    await waitFor(() =>
      expect(view.container.querySelector(".computers-detail")?.textContent).toContain(
        "Workstation",
      ),
    );
    expect(view.container.querySelector(".computers-add")).toBeNull();
  });

  it("does not hold a browser on the Computer list", async () => {
    // A browser has no shell that could name this machine, so waiting for the
    // list would delay the Add page for an answer it can never use.
    requestComputerAdd();
    const view = renderSection({ status: "loading", spaceName: "Core Space" });
    await waitFor(async () => {
      await Promise.resolve();
      flush();
    });
    expect(view.container.querySelector(".computers-add")).toBeTruthy();
  });

  it("opens the add flow at once for a shell too old to name this machine", async () => {
    // A Space bridge without `localComputerId` can never say which Computer is
    // this machine, so the list cannot change the answer and must not delay it.
    const bridge = desktopBridge();
    delete (bridge as { localComputerId?: unknown }).localComputerId;
    Object.defineProperty(window, "nehaDesktop", { configurable: true, value: bridge });
    requestComputerAdd();
    const view = renderSection({ status: "loading", spaceName: "Core Space" });
    await waitFor(async () => {
      await Promise.resolve();
      flush();
    });
    expect(view.container.querySelector(".computers-add")).toBeTruthy();
  });

  it("drops a held add request when the section leaves", async () => {
    const id = deferred<string | null>();
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ localComputerId: () => id.promise }),
    });
    const mine = makeComputer({ id: "mine", kind: "local", name: "Workstation", paired: true });
    requestComputerAdd();
    const first = renderSection({ computers: [], status: "loading", spaceName: "Core Space" });
    await waitFor(async () => {
      await Promise.resolve();
      flush();
    });
    expect(first.container.querySelector(".computers-add")).toBeNull();

    // Leaving Settings inside the hold window drops the request, so returning
    // later does not reopen a flow the reader never reached.
    first.unmount();
    id.resolve("mine");
    const second = renderSection({
      computers: [mine],
      status: "ready",
      spaceName: "Core Space",
    });
    await waitFor(async () => {
      await Promise.resolve();
      flush();
    });
    expect(second.container.querySelector(".computers-add")).toBeNull();
    expect(second.container.querySelector(".computers-detail")).toBeNull();
  });

  it("links the install fold and the command line to the Deployment's own releases page", () => {
    const releases = "https://neha.test/downloads/releases";
    const view = renderSection({
      externalOrigin: "https://home.example.test",
      deployment: deploymentWith({
        client_downloads: { source: "hosted", releases_url: releases },
      }),
    });
    openAdd(view);
    press(view.getByText("Install and sign in"));
    const download = view.getByRole("link", { name: /Download Neha for desktop/ });
    expect(download.getAttribute("href")).toBe(releases);
    // The releases page is HTML, so it opens beside Settings.
    expect(download.getAttribute("target")).toBe("_blank");
    expect(view.baseElement.querySelector('a[href*="github.com"]')).toBeNull();

    press(view.getByRole("button", { name: "Pair via command line" }));
    const cli = view.getByRole("link", { name: "Download Neha CLI" });
    expect(cli.getAttribute("href")).toBe(releases);
  });

  it("leaves no download link at all once the Operator turned downloads off", () => {
    const view = renderSection({
      externalOrigin: "https://home.example.test",
      deployment: deploymentWith({ client_downloads_disabled: true }),
    });
    openAdd(view);
    press(view.getByText("Install and sign in"));
    expect(view.queryByRole("link", { name: /Download Neha for desktop/ })).toBeNull();
    expect(view.baseElement.querySelector('a[href*="github.com"]')).toBeNull();
    // The Space address is still the way in for an app that is already installed.
    expect(view.getByRole("button", { name: "Copy Space address" })).toBeTruthy();

    press(view.getByRole("button", { name: "Pair via command line" }));
    expect(view.getByText("neha computer pair --space https://home.example.test")).toBeTruthy();
    expect(view.queryByRole("link", { name: "Download Neha CLI" })).toBeNull();
    expect(view.baseElement.querySelector('a[href*="github.com"]')).toBeNull();
  });

  it("offers a Mac the Deployment's installer and the way back into this Space", () => {
    client.userAgent = MAC_SAFARI;
    try {
      const view = renderSection({
        externalOrigin: "https://home.example.test",
        deployment: deploymentWith({
          client_downloads: {
            source: "hosted",
            releases_url: "https://neha.test/downloads/releases",
            macos_arm64: "https://neha.test/downloads/Neha-2026.12.1-mac-arm64.dmg",
            macos_x64: "https://neha.test/downloads/Neha-2026.12.1-mac-x64.dmg",
          },
        }),
      });
      openAdd(view);
      press(view.getByText("Install and sign in"));
      const silicon = view.getByRole("link", { name: "Apple Silicon version" });
      expect(silicon.getAttribute("href")).toBe(
        "https://neha.test/downloads/Neha-2026.12.1-mac-arm64.dmg",
      );
      // An installer is a plain link: no second, empty tab is left behind.
      expect(silicon.getAttribute("target")).toBeNull();
      expect(view.getByRole("link", { name: "Intel Mac version" }).getAttribute("href")).toBe(
        "https://neha.test/downloads/Neha-2026.12.1-mac-x64.dmg",
      );
      const open = view.getByRole("link", { name: "Open in the desktop app" });
      expect(open.getAttribute("href")).toBe(
        "neha://open?origin=https%3A%2F%2Fhome.example.test&action=add-computer",
      );
      expect(view.queryByText("Download Neha for desktop")).toBeNull();
    } finally {
      client.userAgent = "";
    }
  });

  it("sends a reader the Deployment cannot hand over to the other devices instead", async () => {
    client.userAgent = MAC_SAFARI;
    try {
      const view = renderSection({
        deployment: deploymentWith({
          client_downloads: {
            source: "hosted",
            macos_arm64: "https://neha.test/downloads/Neha-2026.12.1-mac-arm64.dmg",
          },
        }),
      });
      openAdd(view);
      press(view.getByText("Install and sign in"));
      expect(view.getByRole("link", { name: "Apple Silicon version" })).toBeTruthy();
      // A loopback page is no address for the desktop app, so the fold offers
      // the other devices the Deployment serves instead.
      expect(view.queryByRole("link", { name: "Open in the desktop app" })).toBeNull();
      press(view.getByRole("button", { name: "See other platforms" }));
      await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeTruthy());
      const dialog = view.baseElement.querySelector('[role="dialog"]');
      expect(
        dialog?.querySelector('a[href="https://neha.test/downloads/Neha-2026.12.1-mac-arm64.dmg"]'),
      ).toBeTruthy();
      expect(dialog?.textContent).toContain("Preview");
    } finally {
      client.userAgent = "";
    }
  });

  it("starts with a short code and makes the Linux service opt-in", async () => {
    const onCreatePairToken = vi.fn(async () => null),
      onAdd = vi.fn(async () => null);
    const view = renderSection({
      externalOrigin: "https://home.example.test",
      onAdd,
      onCreatePairToken,
    });
    openPairAdd(view);
    const cmd = "neha computer pair --space https://home.example.test";
    expect(view.getByText(cmd)).toBeTruthy();
    press(view.getByRole("checkbox", { name: /Linux background service/ }));
    expect(view.getByText(`${cmd} --install-service`)).toBeTruthy();
    expect(onCreatePairToken).not.toHaveBeenCalled();
    const code = view.getByRole("textbox", { name: /Code from the terminal/ });
    const add = view.getByRole<HTMLButtonElement>("button", { name: "Add computer" });
    flush(() => fireEvent.input(code, { target: { value: "ABCD-23456" } }));
    expect(add.disabled).toBe(true);
    expect(view.getByRole<HTMLInputElement>("textbox").value).toBe("");
    flush(() => fireEvent.input(code, { target: { value: "abcd 2345" } }));
    expect(onAdd).not.toHaveBeenCalled();
    press(add);
    await waitFor(() => expect(view.getByRole("alert").textContent).toContain("Check the code"));
    expect(onAdd).toHaveBeenCalledWith("ABCD-2345");
  });

  it("keeps the secret out of the command, copies it on demand and retires it at expiry", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    const token = "a".repeat(43);
    const onCreatePairToken = vi.fn(async () => ({ token, expires_in: 30 }));
    const view = renderSection({ externalOrigin: "https://home.example.test", onCreatePairToken });
    openPairAdd(view);
    press(view.getByRole("button", { name: "Use a one-time token" }));
    expect(onCreatePairToken).not.toHaveBeenCalled();
    press(view.getByRole("button", { name: "Generate pairing token" }));
    const copy = await view.findByRole("button", { name: "Copy pairing token" });
    expect(view.container.textContent).not.toContain(token);
    press(copy);
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(token));
    press(view.getByRole("button", { name: "Show pairing token" }));
    expect(view.getByText(token)).toBeTruthy();
    expect(
      view.getByText("neha computer pair --connect --space https://home.example.test"),
    ).toBeTruthy();
    vi.spyOn(Date, "now").mockReturnValue(Date.now() + 31000);
    flush(() => fireEvent(document, new Event("visibilitychange")));
    expect(view.queryByText(token)).toBeNull();
    expect(view.getByText("Expired")).toBeTruthy();
    expect(view.getByRole("button", { name: "Generate pairing token" })).toBeTruthy();
  });

  it("ignores a secret that arrives after leaving the method, preserving only the short code draft", async () => {
    type Token = { token: string; expires_in: number };
    let resolve!: (value: Token) => void;
    const promise = new Promise<Token>((done) => {
      resolve = done;
    });
    const view = renderSection({
      externalOrigin: "https://home.example.test",
      onCreatePairToken: () => promise,
    });
    openPairAdd(view);
    const code = view.getByRole("textbox");
    flush(() => fireEvent.input(code, { target: { value: "ABC" } }));
    press(view.getByRole("button", { name: "Use a one-time token" }));
    press(view.getByRole("button", { name: "Generate pairing token" }));
    press(view.getByRole("button", { name: "Enter a pairing code" }));
    expect(view.getByRole<HTMLInputElement>("textbox").value).toBe("ABC");
    press(view.getByRole("button", { name: "Use a one-time token" }));
    resolve({ token: "a".repeat(43), expires_in: 600 });
    await promise;
    flush();
    expect(view.queryByRole("button", { name: "Copy pairing token" })).toBeNull();
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: "Generate pairing token" }).disabled,
    ).toBe(false);
  });

  it("uses a Computer direct code, not a login code or another machine's loopback address", async () => {
    const pair = vi.spyOn(api, "directPair").mockRejectedValue(new Error("not enabled"));
    const view = renderSection({
      isLocalDeployment: true,
      externalOrigin: "https://neha-abc.localhost:8888",
    });
    openPairAdd(view);
    expect(view.getByText("neha computer pair --connect")).toBeTruthy();
    expect(view.container.textContent).not.toContain("localhost");
    expect(view.queryByRole("button", { name: "Use a one-time token" })).toBeNull();
    expect(pair).not.toHaveBeenCalled();
    press(view.getByRole("button", { name: "Generate direct code" }));
    await view.findByText("Direct access is not available for this Space.");
    expect(pair).toHaveBeenCalledWith(true);
    press(view.getByRole("button", { name: "Enter a pairing code" }));
    expect(view.getByRole("textbox")).toBeTruthy();
    expect(view.container.querySelector(".command-snippet")).toBeNull();
    expect(view.queryByRole("button", { name: "Use a one-time token" })).toBeNull();
  });

  it("opens the add flow once for a navigation request", async () => {
    requestComputerAdd();
    const view = renderSection();
    await waitFor(() => expect(view.container.querySelector(".computers-add")).toBeTruthy());
    // The choice stays open; a later render without a request starts at the list.
    view.unmount();
    const next = renderSection();
    expect(next.container.querySelector(".computers-add")).toBeNull();
  });

  it("reports Connected only after the shell finishes the transaction", async () => {
    const onAdd = vi.fn(async () => "c1");
    const onNote = vi.fn();
    const bridge = desktopBridge();
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const view = renderSection({ onAdd, onNote });

    press(view.getByRole("button", { name: /Add this computer/ }));
    await waitFor(() => expect(onAdd).toHaveBeenCalledWith("ABCD2345"));
    expect(view.getByRole("button", { name: /Connecting/ })).toBeTruthy();
    expect(view.queryByText("This computer is connected")).toBeNull();

    const notifyConnected = bridge.states[0];
    if (!notifyConnected) throw new Error("the section did not subscribe to shell state");
    notifyConnected({ phase: "connected" });
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.connect.done"));
    await waitFor(() =>
      expect(view.getByRole("status").textContent).toContain("This computer is connected."),
    );
    expect(view.queryByRole("button", { name: /Add this computer/ })).toBeNull();
  });

  it("keeps the same offline Computer after a failed daemon start until it connects", async () => {
    let pairedId: string | null = null;
    const bridge = desktopBridge({ localComputerId: async () => pairedId });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const [computers, setComputers] = createSignal<Computer[]>([]);
    const onAdd = vi.fn(async () => {
      pairedId = "paired";
      setComputers([
        makeComputer({
          id: "paired",
          kind: "local",
          name: "Desktop",
          online: false,
          paired: true,
        }),
      ]);
      return "paired";
    });
    const onNote = vi.fn();
    const props = defaults({ onAdd, onNote, spaceName: "Core Space" });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);

    expect(view.getByText("This computer")).toBeTruthy();
    expect(view.getByText("Space: Core Space")).toBeTruthy();
    expect(view.container.querySelector(".computer-setup__action-short")?.textContent).toBe(
      "Add this computer",
    );
    press(view.getByRole("button", { name: "Add this computer to Core Space" }));
    await waitFor(() => expect(onAdd).toHaveBeenCalledWith("ABCD2345"));
    expect(view.getByRole("button", { name: "Connecting…" })).toBeTruthy();

    const notify = bridge.states[0];
    if (!notify) throw new Error("the section did not subscribe to shell state");
    notify({ phase: "paired" });
    notify({ phase: "failed" });
    await waitFor(() => expect(view.container.querySelector(".computer-setup")).toBeNull());
    const row = view.container.querySelector<HTMLElement>(".computers-row");
    expect(row?.textContent).toContain("Desktop");
    expect(row?.textContent).toContain("This computer");
    expect(row?.textContent).toContain("Offline");
    expect(view.queryByRole("button", { name: /Add this computer/ })).toBeNull();
    expect(onNote).toHaveBeenCalledWith("settings.computers.add.done");
    expect(onNote).not.toHaveBeenCalledWith("settings.computers.connect.done");
    flush(() => setComputers((list) => list.map((c) => ({ ...c, online: true }))));
    notify({ phase: "connected" });
    await waitFor(() =>
      expect(view.container.querySelector('[data-computer="paired"]')?.textContent).toContain(
        "Online",
      ),
    );
    expect(onAdd).toHaveBeenCalledOnce();
    expect(onNote).toHaveBeenCalledWith("settings.computers.connect.done");
  });

  it("offers a fresh attempt if pairing failed before the Space approved it", async () => {
    const onAdd = vi.fn(async () => null);
    const bridge = desktopBridge({ localComputerId: async () => "not-in-this-account" });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const view = renderSection({ onAdd });

    press(view.getByRole("button", { name: /Add this computer/ }));
    await waitFor(() => expect(onAdd).toHaveBeenCalledWith("ABCD2345"));
    const notifyFailed = bridge.states[0];
    if (!notifyFailed) throw new Error("the section did not subscribe to shell state");
    notifyFailed({ phase: "failed" });
    await waitFor(() => expect(view.queryByRole("alert")).not.toBeNull());
    expect(view.queryByText("This computer is connected")).toBeNull();
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: /Add this computer/ }).disabled,
    ).toBe(false);
  });

  it("keeps the command fallback when no desktop shell is present", () => {
    const view = renderSection({ externalOrigin: "https://desk.example.test" });
    expect(view.queryByRole("button", { name: /Add this computer/ })).toBeNull();
    openPairAdd(view);
    expect(view.getByText("neha computer pair --space https://desk.example.test")).toBeTruthy();
  });

  it("keeps the command fallback in the Local Space when the shell cannot retry", () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ isLocalSpace: true, retryLocalComputer: undefined }),
    });
    const view = renderSection({ isLocalDeployment: true });

    expect(
      view.queryByRole("button", { name: /Add this computer|Connect this computer/ }),
    ).toBeNull();
    openPairAdd(view);
    expect(view.getByText("neha computer pair --connect")).toBeTruthy();
  });

  it("shows a failed automatic connection without offering a manual reconnect", async () => {
    const localComputerStatus = vi.fn(async () => ({
      paired: true,
      online: false,
      phase: "starting",
      message: "The Local Computer could not start.",
    }));
    const retryLocalComputer = vi.fn(async () => ({ ok: true }));
    const localComputerId = vi.fn(async () => "p1");
    const bridge = desktopBridge({
      isLocalSpace: true,
      localComputerStatus,
      retryLocalComputer,
      // A saved pairing record is not connectivity, so it must not show as
      // Connected or keep the retry away.
      localComputerId,
    });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const view = renderSection();

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("This computer cannot be reached."),
    );
    expect(view.queryByText("This computer is connected")).toBeNull();
    // A paired machine that is not online has no manual Reconnect: the shell
    // keeps trying and the page only names a real failure.
    expect(view.queryByText("Offline · Paired")).toBeNull();
    expect(view.queryByRole("button", { name: /Reconnect/ })).toBeNull();
    expect(retryLocalComputer).not.toHaveBeenCalled();
  });

  it("takes Connected from the shell's status, not from a saved pairing", async () => {
    const localComputerId = vi.fn(async () => "p1");
    const bridge = desktopBridge({
      isLocalSpace: true,
      localComputerId,
      localComputerStatus: async () => ({
        paired: true,
        online: true,
        phase: "online",
        message: null,
      }),
    });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const view = renderSection();

    await waitFor(() =>
      expect(view.getByRole("status").textContent).toContain("This computer is connected."),
    );
    expect(view.queryByRole("button", { name: /Connect this computer/ })).toBeNull();
  });

  it("retries the Local Computer from the Local Space without a pairing code", async () => {
    const retryLocalComputer = vi.fn(async () => ({ ok: true }));
    const pairLocalComputer = vi.fn(async () => ({ ok: true, code: "ABCD2345" }));
    const bridge = desktopBridge({ isLocalSpace: true, retryLocalComputer, pairLocalComputer });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const onAdd = vi.fn(async () => "c1");
    const onNote = vi.fn();
    const view = renderSection({ onAdd, onNote });

    press(view.getByRole("button", { name: /Connect this computer/ }));
    await waitFor(() => expect(retryLocalComputer).toHaveBeenCalledTimes(1));
    expect(pairLocalComputer).not.toHaveBeenCalled();
    expect(onAdd).not.toHaveBeenCalled();
    expect(view.getByRole("button", { name: /Connecting/ })).toBeTruthy();

    // The shell reports the Local Computer after it starts it; only that event
    // may show Connected, because no pairing code is left for the page to send.
    const notifyConnected = bridge.states[0];
    if (!notifyConnected) throw new Error("the section did not subscribe to shell state");
    notifyConnected({ phase: "connected" });
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.connect.done"));
    await waitFor(() =>
      expect(view.getByRole("status").textContent).toContain("This computer is connected."),
    );
  });

  it("shows why the Local Computer retry failed and keeps the retry available", async () => {
    const retryLocalComputer = vi
      .fn()
      .mockResolvedValueOnce({ ok: false, message: "Sign in to the Local Space first." })
      .mockResolvedValueOnce({ ok: true });
    const bridge = desktopBridge({ isLocalSpace: true, retryLocalComputer });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const view = renderSection();

    press(view.getByRole("button", { name: /Connect this computer/ }));
    await waitFor(() => expect(retryLocalComputer).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("This computer cannot be reached."),
    );
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: /Connect this computer/ }).disabled,
    ).toBe(false);

    // A failure the shell reports after the attempt started carries its reason
    // the same way, and the button stays retryable.
    press(view.getByRole("button", { name: /Connect this computer/ }));
    await waitFor(() => expect(retryLocalComputer).toHaveBeenCalledTimes(2));
    const notifyFailed = bridge.states[0];
    if (!notifyFailed) throw new Error("the section did not subscribe to shell state");
    notifyFailed({ phase: "failed", message: "The Local Computer could not start." });
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("This computer cannot be reached."),
    );
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: /Connect this computer/ }).disabled,
    ).toBe(false);
  });

  it("never claims Connected from a saved pairing alone", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ localComputerId: async () => "p1" }),
    });
    const view = renderSection();
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Add this computer" })).toBeTruthy(),
    );
    expect(view.queryByText("This computer is connected")).toBeNull();
    expect(view.queryByText("Offline · Paired")).toBeNull();
    expect(view.queryByRole("button", { name: /Reconnect/ })).toBeNull();
  });

  it("shows Offline without a manual reconnect after this computer goes offline", async () => {
    const retryLocalComputer = vi.fn(async () => ({ ok: true }));
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({
        isLocalSpace: true,
        localComputerId: async () => "p1",
        localComputerStatus: async () => ({
          paired: true,
          online: true,
          phase: "online",
          message: null,
        }),
        retryLocalComputer,
      }),
    });
    const online = makeComputer({ id: "p1", kind: "local", name: "This machine", online: true });
    const [computers, setComputers] = createSignal<Computer[]>([online]);
    const props = defaults();
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openDetail(view, "This machine");
    const row = () => view.container.querySelector(".computers-detail");
    await waitFor(() => expect(row()?.textContent).toContain("Online"));

    setComputers([{ ...online, online: false }]);
    flush();
    await waitFor(() => expect(row()?.textContent).toContain("Offline"));
    expect(within(row() as HTMLElement).queryByRole("button", { name: /Reconnect/ })).toBeNull();
    expect(retryLocalComputer).not.toHaveBeenCalled();
  });

  it("forgets the shell's connected state when another device unpairs this computer", async () => {
    const retryLocalComputer = vi.fn(async () => ({ ok: true }));
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({
        isLocalSpace: true,
        localComputerId: async () => "p1",
        localComputerStatus: async () => ({
          paired: true,
          online: true,
          phase: "online",
          message: null,
        }),
        retryLocalComputer,
      }),
    });
    const machine = makeComputer({
      id: "p1",
      kind: "local",
      name: "This machine",
      online: true,
      space: true,
    });
    const [computers, setComputers] = createSignal<Computer[]>([machine]);
    const props = defaults();
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openDetail(view, "This machine");
    await waitFor(() =>
      expect(view.container.querySelector(".computers-detail")?.textContent).toContain("Online"),
    );

    // Another device unpairs this computer. Its record stays, the shell's old
    // success is forgotten, and the shell reconnects on its own; there is no
    // setup card, no manual Reconnect, and no Remove for this machine.
    setComputers([{ ...machine, paired: false, online: false } as Computer]);
    flush();
    expect(view.container.querySelector(".computer-setup")).toBeNull();
    expect(view.container.querySelector(".computers-detail")).toBeTruthy();
    expect(view.queryByText("This computer is connected")).toBeNull();
    expect(view.queryByRole("button", { name: /Reconnect/ })).toBeNull();
    expect(view.queryByRole("button", { name: /Remove from/ })).toBeNull();
    expect(retryLocalComputer).not.toHaveBeenCalled();
  });

  it("keeps this machine's identity when another Computer is revoked", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({
        isLocalSpace: true,
        localComputerId: async () => "p1",
        localComputerStatus: async () => ({
          paired: true,
          online: true,
          phase: "online",
          message: null,
        }),
      }),
    });
    const mine = makeComputer({ id: "p1", kind: "local", name: "Mine", online: true });
    const other = makeComputer({ id: "p9", kind: "local", name: "Other", online: true });
    const [computers, setComputers] = createSignal<Computer[]>([mine, other]);
    const onRevoke = vi.fn(async (id: string) => {
      setComputers((current) => current.filter((known) => known.id !== id));
      return true;
    });
    const props = defaults({ onRevoke });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    await waitFor(() =>
      expect(view.container.querySelector(".computers-list")?.textContent).toContain("Mine"),
    );

    openDetail(view, "Other");
    press(view.getByRole("button", { name: "Remove from this Space Other" }));
    press(view.getByRole("button", { name: "Remove from this Space" }));
    await waitFor(() => expect(onRevoke).toHaveBeenCalledWith("p9"));

    // The revoked Computer was not this machine: Mine keeps its id, its badge,
    // and its online state, and no first-time setup row appears.
    const mineRow = () =>
      [...view.container.querySelectorAll<HTMLElement>(".computers-row")].find((row) =>
        row.textContent?.includes("Mine"),
      );
    await waitFor(() => expect(mineRow()).toBeTruthy());
    expect(mineRow()?.textContent).toContain("This computer");
    expect(mineRow()?.textContent).toContain("Online");
    expect(view.container.querySelector(".computer-setup")).toBeNull();
    expect(
      view.queryByRole("button", { name: /Connect this computer|Add this computer/ }),
    ).toBeNull();
    // Even without `space: true`, a legacy Local Space machine identified by
    // the shell id cannot be removed.
    openDetail(view, "Mine");
    expect(view.queryByRole("button", { name: /Remove from/ })).toBeNull();
  });

  it("shows the remote account's read-only flag as an SSH Bot's access", () => {
    const view = renderSection({
      computers: [
        sshComputer({
          home_bots: ["b1"],
          ssh: {
            host: "build.example.com",
            port: 2222,
            username: "deploy",
            host_key_fingerprint: "SHA256:recorded",
            auth_kind: "private_key",
            read_only: true,
          },
        }),
      ],
      bots: [{ ...bot, computer: "c1" }],
    });
    const row = openDetail(view, "Build");
    expect(row.textContent).toContain("Read-only");
    expect(row.textContent).not.toContain("machine user");
  });

  it("states an unknown isolation boundary without promising one", () => {
    const view = renderSection({
      computers: [makeComputer({ kind: "local", sandboxed: null })],
    });
    const row = openDetail(view, "Work");
    press(within(row).getByRole("button", { name: /Device permissions/ }));
    expect(row.textContent).toContain("This Computer has not reported how it isolates Bots yet.");
    expect(row.textContent).not.toContain("A granted Local Computer lets each Bot");
  });

  it("shows a Local Workspace once inside Advanced and keeps Hosted facts there", () => {
    // A Local Computer's path lives in the one Advanced fold, so the page
    // shows it once and the fold never repeats it as a fact row.
    const local = renderSection({
      computers: [makeComputer({ kind: "local", working_dir: "/w" })],
    });
    const localDetail = openDetail(local, "Work");
    expect(within(localDetail).queryByText("/w")).toBeNull();
    openAdvanced(localDetail);
    expect(within(localDetail).getAllByText("/w")).toHaveLength(1);
    cleanup();

    const named = renderSection({ computers: [makeComputer({ working_dir: "/w" })] });
    const namedDetail = openDetail(named, "Work");
    openAdvanced(namedDetail);
    expect(within(namedDetail).getByText("/w")).toBeTruthy();
    cleanup();

    const quiet = renderSection({ computers: [makeComputer({ working_dir: "" })] });
    expect(within(openDetail(quiet, "Work")).queryByText("/w")).toBeNull();
  });

  it("reports a declined or failed Local Computer pairing and stays retryable", async () => {
    const pairLocalComputer = vi
      .fn()
      .mockResolvedValueOnce({ ok: false, cancelled: true })
      .mockResolvedValueOnce({ ok: false, message: "no" });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ pairLocalComputer }),
    });
    const onAdd = vi.fn(async () => "c1");
    const view = renderSection({ onAdd });

    press(view.getByRole("button", { name: /Add this computer/ }));
    await waitFor(() => expect(pairLocalComputer).toHaveBeenCalledTimes(1));
    expect(onAdd).not.toHaveBeenCalled();
    expect(view.queryByRole("alert")).toBeNull();
    await waitFor(() =>
      expect(view.queryByRole("button", { name: /Add this computer/ })).not.toBeNull(),
    );

    press(view.getByRole("button", { name: /Add this computer/ }));
    await waitFor(() => expect(pairLocalComputer).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(view.queryByRole("alert")).not.toBeNull());
    expect(view.getByRole("alert").textContent).toBe("This computer cannot be reached.");
    expect(onAdd).not.toHaveBeenCalled();
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: /Add this computer/ }).disabled,
    ).toBe(false);
  });
});

describe("Computer update state details", () => {
  it("replaces the CLI run guidance with an honest update explanation", async () => {
    const view = renderSection({
      spaceName: "Acme",
      computers: [
        makeComputer({
          id: "c1",
          kind: "local",
          name: "Studio",
          online: false,
          paired: true,
          update_status: "update_required",
          update_target_version: "2099.12.99",
          update_target_build_id: "build-secret-424242",
          update_capability: { kind: "manual_only", reason: "legacy_daemon" },
        }),
      ],
    });
    openDetail(view, "Studio");
    await waitFor(() => expect(view.container.querySelector(".computer-update")).not.toBeNull());
    const detail = view.container.querySelector<HTMLElement>(".computers-detail");
    if (!detail) throw new Error("no detail");
    expect(detail.textContent).not.toContain("neha computer run");
    expect(detail.textContent).not.toContain("neha computer service install");
    expect(detail.textContent).toContain("Computer update");
    expect(detail.textContent).toContain("Needs update");
    expect(detail.textContent).toContain(
      "Neha on this computer needs an update before it can connect.",
    );
    expect(detail.textContent).toContain("Update Neha on that computer, then reconnect it.");
    expect(detail.textContent).toContain(
      "The Neha on this computer is too old to receive updates from the Space. Replace it by hand with the current release, then reconnect it.",
    );
    expect(detail.querySelector(".computer-update-controls__manual")).toBeNull();
    // The target version is internal state, never shown to the reader.
    expect(detail.textContent).not.toContain("2099.12.99");
    expect(detail.textContent).not.toContain("build-secret-424242");
  });

  it("starts a one-click update from Settings and follows each reported stage", async () => {
    vi.useFakeTimers();
    const available = makeComputer({
      id: "c1",
      kind: "local",
      name: "Studio",
      screen: false,
      online: true,
      update_status: "update_available",
      update_target_version: "2099.12.99",
      update_capability: { kind: "one_click" },
      update_policy: "ask",
    });
    const onApplyComputerUpdate = vi.fn(async () => ({
      ...available,
      update_status: "updating" as const,
      update_progress: { stage: "queued" as const },
    }));
    const onReadComputer = vi
      .fn()
      .mockResolvedValueOnce({
        ...available,
        update_status: "updating",
        update_progress: { stage: "downloading", progress_pct: 42 },
      })
      .mockResolvedValueOnce({ ...available, update_status: "up_to_date" });
    const view = renderSection({
      computers: [available],
      onApplyComputerUpdate,
      onReadComputer,
    });
    const detail = openDetail(view, "Studio");
    press(within(detail).getByRole("button", { name: "Update" }));
    await Promise.resolve();
    await Promise.resolve();
    expect(onApplyComputerUpdate).toHaveBeenCalledWith("c1");
    expect(detail.querySelector(".computer-update-controls__progress")?.textContent).toBe(
      "Waiting to start the update.",
    );

    await vi.advanceTimersByTimeAsync(1_000);
    expect(onReadComputer).toHaveBeenCalledWith("c1");
    expect(detail.querySelector(".computer-update-controls__progress")?.textContent).toBe(
      "Downloading the update. 42%",
    );
    await vi.advanceTimersByTimeAsync(1_000);
    expect(detail.textContent).toContain("Neha on this computer is up to date.");
    expect(detail.textContent).not.toContain("2099.12.99");
    expect(onReadComputer).toHaveBeenCalledTimes(2);
  });

  it("reports a refused update-policy write and keeps the recorded choice", async () => {
    const available = makeComputer({
      kind: "local",
      name: "Studio",
      screen: false,
      online: true,
      update_status: "update_available",
      update_capability: { kind: "one_click" },
      update_policy: "ask",
    });
    const onSetComputerUpdatePolicy = vi.fn(async () => false);
    const view = renderSection({
      computers: [available],
      onSetComputerUpdatePolicy,
    });
    const detail = openDetail(view, "Studio");
    press(within(detail).getByRole("button", { name: "Update automatically" }));
    await waitFor(() =>
      expect(onSetComputerUpdatePolicy).toHaveBeenCalledWith(
        expect.objectContaining({ id: "c1" }),
        "auto",
      ),
    );
    await waitFor(() =>
      expect(detail.textContent).toContain("The update policy could not be changed."),
    );
    expect(
      [...detail.querySelectorAll<HTMLButtonElement>(".segmented__item")].find(
        (button) => button.getAttribute("aria-pressed") === "true",
      )?.textContent,
    ).toBe("Ask me first");
  });

  it("explains a Space older than the Local Computer without offering CLI commands", async () => {
    const view = renderSection({
      spaceName: "Acme",
      computers: [
        makeComputer({
          id: "c1",
          kind: "local",
          name: "Studio",
          online: false,
          paired: true,
          update_status: "space_outdated",
        }),
      ],
    });
    openDetail(view, "Studio");
    await waitFor(() => expect(view.container.querySelector(".computer-update")).not.toBeNull());
    const detail = view.container.querySelector<HTMLElement>(".computers-detail");
    if (!detail) throw new Error("no detail");
    expect(detail.textContent).not.toContain("neha computer run");
    expect(detail.textContent).not.toContain("neha computer service install");
    expect(detail.textContent).toContain("Space needs update");
    expect(detail.textContent).toContain("Neha on this computer is newer than this Space.");
    expect(detail.textContent).toContain("Update this Space, then reconnect that computer.");
  });

  it("lists missing capabilities for an available update and mirrors them in their feature blocks", async () => {
    const view = renderSection({
      spaceName: "Acme",
      computers: [
        makeComputer({
          id: "c1",
          kind: "local",
          name: "Studio",
          online: true,
          paired: true,
          update_status: "update_available",
          missing_capabilities: [
            "computer_mcp",
            "workspace_management",
            "append_file",
            "remote_update",
          ],
        }),
      ],
    });
    openDetail(view, "Studio");
    await waitFor(() => expect(view.container.querySelector(".computer-update")).not.toBeNull());
    const detail = view.container.querySelector<HTMLElement>(".computers-detail");
    if (!detail) throw new Error("no detail");
    expect(detail.textContent).toContain("Computer update");
    expect(detail.textContent).toContain("An update is available for this computer.");
    expect(detail.textContent).toContain(
      "After this computer updates, these features will be available:",
    );
    expect(
      detail.querySelectorAll(".computer-update__missing [data-missing-feature]"),
    ).toHaveLength(4);
    expect(detail.textContent).toContain(
      "This computer's Neha does not support Computer MCP yet. Update Neha on this computer to use it.",
    );
    expect(detail.textContent).toContain(
      "This computer's Neha cannot change its working directory yet. Update Neha on this computer to change it.",
    );
    expect(detail.textContent).toContain(
      "This computer's Neha cannot append to files yet. Update Neha on this computer to use it.",
    );
    expect(detail.textContent).toContain(
      "This computer's Neha cannot receive remote updates yet. Update Neha on this computer to use it.",
    );
    // The Computer MCP block stays on the first screen and says the same thing
    // as the update list; editing waits for the update.
    const mcp = detail.querySelector<HTMLElement>(".computer-mcp");
    expect(mcp?.textContent).toContain(
      "This computer's Neha does not support Computer MCP yet. Update Neha on this computer to use it.",
    );
    expect(mcp?.querySelector(".computer-mcp__actions")).toBeNull();
    // The working-directory block explains its own missing capability and
    // withholds editing.
    openAdvanced(detail);
    const workspace = detail.querySelector<HTMLElement>(".computer-working-dir");
    expect(workspace?.textContent).toContain(
      "This computer's Neha cannot change its working directory yet. Update Neha on this computer to change it.",
    );
    expect(workspace?.querySelector("button")?.textContent).not.toBe("Change");
  });

  it("points a Desktop-managed This computer to the Desktop update check instead of inventing a control", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({
        isLocalSpace: false,
        platform: "darwin",
        localComputerId: async () => "this-1",
      }),
    });
    const view = renderSection({
      spaceName: "Acme",
      computers: [
        makeComputer({
          id: "this-1",
          kind: "local",
          name: "Ada's MacBook",
          online: false,
          paired: true,
          update_status: "update_required",
          update_capability: { kind: "desktop_app" },
        }),
      ],
    });
    openDetail(view, "Ada's MacBook");
    await waitFor(() =>
      expect(view.container.querySelector(".computers-detail .badge")?.textContent).toBe(
        "This computer",
      ),
    );
    const detail = view.container.querySelector<HTMLElement>(".computers-detail");
    if (!detail) throw new Error("no detail");
    expect(detail.textContent).not.toContain("neha computer run");
    expect(detail.textContent).toContain("Needs update");
    expect(within(detail).getByRole("button", { name: "Update" })).toBeTruthy();
    expect(detail.textContent).toContain(
      "This computer is managed by the Neha Desktop app. Check for updates from the Neha menu in your menu bar or system tray. Download and restart progress stays in the Desktop app.",
    );
  });

  it("keeps offline recovery hidden while an update restarts the daemon", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          kind: "local",
          name: "Pluto",
          screen: false,
          online: false,
          paired: true,
          update_status: "updating",
          update_capability: { kind: "one_click" },
          update_progress: { stage: "restarting" },
        }),
      ],
    });
    openDetail(view, "Pluto");
    const detail = view.container.querySelector<HTMLElement>(".computers-detail");
    if (!detail) throw new Error("no detail");
    expect(detail.textContent).not.toContain("neha computer run");
    expect(detail.textContent).toContain("Restarting Neha on this computer.");
  });

  it("keeps the Desktop handoff visible after the Computer returns to its normal status", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          kind: "local",
          name: "Studio",
          screen: false,
          online: true,
          update_status: "up_to_date",
          update_capability: { kind: "desktop_app" },
          update_progress: {
            stage: "installing",
            message: "the update was handed to the Desktop shell; check the app for its outcome",
          },
        }),
      ],
    });
    const detail = openDetail(view, "Studio");
    expect(detail.textContent).toContain(
      "The update was handed to the Desktop app. Check the app for its outcome.",
    );
    expect(detail.textContent).not.toContain("Neha on this computer is up to date.");
    expect(within(detail).queryByRole("button", { name: "Update" })).toBeNull();
  });
});

// A Hosted Computer its owner created bills like the Default Computer, and its
// Wake/Stop controls belong to the worker, not to whether it offers a Screen.
describe("ComputersSection Hosted Compute rows", () => {
  const computeCapability: DesktopCapability = {
    ...capability,
    hosted_computers: false,
    compute_supported: true,
    compute_rate_micro_usd_per_hour: 60_000,
    compute_paused: false,
  };

  it("shows the rate, awake time, and Stop for a self-built Hosted Computer without a screen", () => {
    const awakeSince = new Date(Date.now() - 14 * 60_000).toISOString();
    const view = renderSection({
      computers: [
        makeComputer({
          id: "c1",
          name: "Work",
          screen: false,
          awake_since: awakeSince,
          draining_reason: "Space credit exhausted",
        }),
      ],
      computersCapability: computeCapability,
    });
    const row = openDetail(view, "Work");
    expect(row?.textContent).toContain("Hosted Computer");
    expect(row?.textContent).toContain("Awake · 14m");
    expect(row?.textContent).toContain("Hosted Compute: $0.06/hr");
    expect(row?.textContent).toContain("Draining: Space credit exhausted");

    rowMenu(view, "Work");
    const menu = document.querySelector<HTMLElement>(".action-menu");
    if (!menu) throw new Error("no actions menu for Work");
    expect(within(menu).getByRole("menuitem", { name: "Stop Work" })).toBeTruthy();
  });

  it("hides the compute price in a Local Deployment but keeps the runtime", () => {
    const awakeSince = new Date(Date.now() - 3 * 60_000).toISOString();
    const view = renderSection({
      computers: [makeComputer({ id: "c1", name: "Work", screen: false, awake_since: awakeSince })],
      computersCapability: computeCapability,
      isLocalDeployment: true,
    });
    const row = openDetail(view, "Work");
    expect(row?.textContent).toContain("Awake · 3m");
    expect(row?.textContent).not.toContain("Hosted Compute:");
  });

  it("keeps Awake time current with one interval", () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(new Date("2026-12-10T10:14:00Z"));
      const view = renderSection({
        computers: [
          makeComputer({
            id: "c1",
            name: "Work",
            screen: false,
            awake_since: "2026-12-10T10:00:00Z",
          }),
        ],
        computersCapability: computeCapability,
      });
      openDetail(view, "Work");
      const row = () => view.container.querySelector<HTMLElement>(".computers-detail");
      expect(row()?.textContent).toContain("Awake · 14m");
      vi.advanceTimersByTime(60_000);
      flush();
      expect(row()?.textContent).toContain("Awake · 15m");
    } finally {
      vi.useRealTimers();
    }
  });
});

// A Computer Grant lets another of the owner's Bots use a Local Computer. The
// card keeps the two rosters apart so the owner can tell who lives there from
// who they let in.
describe("ComputersSection Computer Grants", () => {
  const scout: Bot = { ...bot, id: "b1", name: "Scout", computer: "c1" };
  const nova: Bot = { ...bot, id: "b2", name: "Nova", computer: "c9" };
  const otherOwners: Bot = { ...bot, id: "b3", name: "Maple", owner: "u2", computer: "c9" };
  const studio = (overrides: Partial<Computer> = {}) =>
    makeComputer({ kind: "local", name: "Studio", screen: false, ...overrides });

  it("splits the Bots running here from the Bots allowed in, and revokes one", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([
      studio({ home_bots: ["b1"], granted_bots: ["b2"] }),
    ]);
    const onRevokeBotGrant = vi.fn(async () => {
      setComputers([studio({ home_bots: ["b1"], granted_bots: [] })]);
      return true;
    });
    const onNote = vi.fn();
    const props = defaults({ bots: [scout, nova], onRevokeBotGrant, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const row = openDetail(view, "Studio");

    // Each row states its own relation; no second header column repeats it.
    expect(row.textContent).toContain("Scout");
    expect(row.textContent).toContain("Nova");
    expect(row.textContent).toContain("Runs here");
    expect(row.textContent).toContain("Also allowed here");
    expect(row.textContent).not.toContain("Bots running here");
    expect(row.textContent).not.toContain("File access");

    expandBot(view, "Nova");
    press(within(row).getByRole("button", { name: "Revoke Nova's access to Studio" }));
    expect(onRevokeBotGrant).not.toHaveBeenCalled();
    expect(row.textContent).toContain(
      "Nova will no longer be able to use Studio. Any background processes it started there also stop.",
    );
    press(within(row).getByRole("button", { name: "Revoke access" }));
    await waitFor(() => expect(onRevokeBotGrant).toHaveBeenCalledWith("c1", "b2"));
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settingsGrants.revoke.done"));
    await waitFor(() => {
      const fresh = view.container.querySelector<HTMLElement>(".computers-detail");
      expect(fresh?.textContent).not.toContain("Nova");
      expect(fresh?.textContent).toContain("Scout");
      expect(fresh?.textContent).toContain("Only its working directory");
    });
    // Removing the granted row returns focus to a stable control on the page.
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(view.container).getByRole("button", { name: "Actions for Studio" }),
      ),
    );
  });

  it("grants a chosen non-home Bot from the owner's Bots", async () => {
    const onGrantBot = vi.fn(async () => true);
    const onNote = vi.fn();
    const view = renderSection({
      computers: [studio({ sharing: "shared", home_bots: ["b1"] })],
      bots: [scout, nova, otherOwners],
      onGrantBot,
      onNote,
    });
    openDetail(view, "Studio");

    // No grant exists yet, so the card keeps one roster line, not an empty one.
    expect(view.queryByText("Also allowed here")).toBeNull();
    press(view.getByRole("button", { name: /Choose a Bot/ }));

    // Only the owner's Bot that neither runs there nor holds a grant is offered.
    const candidate = view.getByRole("button", { name: "Allow Nova to use Studio" });
    expect(view.queryByRole("button", { name: "Allow Scout to use Studio" })).toBeNull();
    expect(view.queryByRole("button", { name: "Allow Maple to use Studio" })).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(candidate));
    press(candidate);

    await waitFor(() => expect(onGrantBot).toHaveBeenCalledWith("c1", "b2"));
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settingsGrants.grant.done"));
    expect(view.queryByRole("button", { name: "Allow Nova to use Studio" })).toBeNull();
    expect(view.getByRole("button", { name: /Choose a Bot/ })).toBeTruthy();
  });

  it("keeps a granted Bot and its confirmation when the Space refuses the revoke", async () => {
    const onRevokeBotGrant = vi.fn(async () => false);
    const view = renderSection({
      computers: [studio({ sharing: "shared", home_bots: [], granted_bots: ["b2"] })],
      bots: [nova],
      onRevokeBotGrant,
    });
    const row = openDetail(view, "Studio");
    expandBot(view, "Nova");
    press(within(row).getByRole("button", { name: "Revoke Nova's access to Studio" }));
    press(within(row).getByRole("button", { name: "Revoke access" }));
    await waitFor(() =>
      expect(within(row).getByRole("alert").textContent).toBe(
        "Access could not be revoked. Try again.",
      ),
    );
    // The access is still there and the confirmation stays open, so the same
    // press can be retried; cancelling returns the row to its resting state.
    expect(row.textContent).toContain("Also allowed here");
    expect(within(row).getByRole("button", { name: "Revoke access" })).toBeTruthy();
    press(within(row).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(within(row).queryByRole("alert")).toBeNull());
    expect(
      within(row).getByRole("button", { name: "Revoke Nova's access to Studio" }),
    ).toBeTruthy();
    expect(onRevokeBotGrant).toHaveBeenCalledWith("c1", "b2");
  });

  it("shows no grant action when no Bot can be added", () => {
    const shared = renderSection({
      computers: [studio({ sharing: "shared", home_bots: ["b1"] })],
      bots: [scout],
    });
    const sharedDetail = openDetail(shared, "Studio");
    expect(within(sharedDetail).queryByRole("button", { name: /Choose a Bot/ })).toBeNull();
    expect(shared.queryByText(/already runs on this Computer/)).toBeNull();
    cleanup();

    const exclusive = renderSection({
      computers: [studio({ home_bots: ["b1"] })],
      bots: [scout, nova],
    });
    // An exclusive Computer cannot take a second Bot; the menu's "Share with my
    // Bots" is the one path that opens it, so no disabled Grant button stands
    // here with a reason instead.
    const exclusiveDetail = openDetail(exclusive, "Studio");
    expect(within(exclusiveDetail).queryByRole("button", { name: /Choose a Bot/ })).toBeNull();
    // An exclusive Computer with a Bot says why no third Bot can be added.
    expect(exclusiveDetail.textContent).toContain("This computer takes one Bot only.");
  });

  it("puts the relation at the row's end on a machine with one execution identity", () => {
    // A daemon with no fence runs every Bot as the machine user, so the row's
    // end states the relation and Device permissions states the identity once.
    const view = renderSection({
      computers: [studio({ sharing: "shared", sandboxed: false, home_bots: ["b1"] })],
      bots: [scout, nova],
    });
    const row = openDetail(view, "Studio");
    expect(row.querySelector(".computer-bot__relation")).toBeNull();
    expect(row.querySelector(".computer-bot__access")?.textContent).toBe("Runs here");
    press(within(row).getByRole("button", { name: /Device permissions/ }));
    expect(row.textContent).toContain("Runs as your user");
    expect(row.querySelector(".computer-bot__access")?.textContent).not.toContain("Shell runs");
  });

  it("reads a granted Bot's access for this Computer, never its home grants", () => {
    const granted: Bot = {
      ...nova,
      grants: ["/home/secret"],
      computer_access: {
        c1: { full_access: false, grants: ["/data/shared"], read_grants: ["/data/read"] },
      },
    };
    const view = renderSection({
      computers: [studio({ sharing: "shared", home_bots: [], granted_bots: ["b2"] })],
      bots: [granted],
    });
    const row = openDetail(view, "Studio");
    expect(row.textContent).toContain("1 granted folder · 1 read-only folder");
    expect(row.textContent).not.toContain("/home/secret");

    expandBot(view, "Nova");
    expect(row.textContent).toContain("Read & write: /data/shared");
    expect(row.textContent).toContain("Read-only: /data/read");
    expect(row.textContent).not.toContain("/home/secret");
  });

  it("moves focus into the picker and back to its opener on Cancel", async () => {
    const view = renderSection({
      computers: [studio({ sharing: "shared", home_bots: ["b1"] })],
      bots: [scout, nova],
    });
    openDetail(view, "Studio");
    const opener = view.getByRole("button", { name: /Choose a Bot/ });
    press(opener);

    const candidate = view.getByRole("button", { name: "Allow Nova to use Studio" });
    await waitFor(() => expect(document.activeElement).toBe(candidate));
    press(view.getByRole("button", { name: "Cancel" }));
    // The opener is a fresh element once the picker closes, so the keyboard
    // lands on the button the card renders now.
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: /Choose a Bot/ })),
    );
  });

  it("arms Revoke in place, focuses Cancel, and returns on Escape", async () => {
    const onRevokeBotGrant = vi.fn(async () => true);
    const view = renderSection({
      computers: [studio({ sharing: "shared", home_bots: [], granted_bots: ["b2"] })],
      bots: [nova],
      onRevokeBotGrant,
    });
    const row = openDetail(view, "Studio");
    expandBot(view, "Nova");
    press(within(row).getByRole("button", { name: "Revoke Nova's access to Studio" }));
    expect(onRevokeBotGrant).not.toHaveBeenCalled();

    const cancel = within(row).getByRole("button", { name: "Cancel" });
    await waitFor(() => expect(document.activeElement).toBe(cancel));
    expect(closeShortcutLayer()).toBe(true);

    // Escape cancels the confirmation in place; it never reaches Settings and
    // the keyboard lands back on the Revoke trigger.
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(row).getByRole("button", { name: "Revoke Nova's access to Studio" }),
      ),
    );
    expect(onRevokeBotGrant).not.toHaveBeenCalled();
    expect(view.container.querySelector(".computers")).toBeTruthy();
  });
});

// A shared Hosted or SSH Computer returns to one Bot only while at most one
// Bot uses it; revoking a Local Computer names the Bots it still holds.
describe("ComputersSection sharing and unpaired Bots", () => {
  const scout: Bot = { ...bot, id: "b1", name: "Scout", computer: "c1" };
  const nova: Bot = { ...bot, id: "b2", name: "Nova", computer: "c1" };

  it.each([
    { kind: "hosted" as const, name: "Work" },
    { kind: "ssh" as const, name: "Build" },
  ])("turns a shared $kind Computer with one Bot back to one Bot only", async ({ kind, name }) => {
    const onShare = vi.fn(async () => true);
    const onUpdateSsh = vi.fn(async () => true);
    const onNote = vi.fn();
    const computer =
      kind === "ssh"
        ? sshComputer({ id: "c1", name, sharing: "shared", home_bots: ["b1"] })
        : makeComputer({ id: "c1", name, sharing: "shared", home_bots: ["b1"] });
    const view = renderSection({
      computers: [computer],
      bots: [scout],
      onShare,
      onUpdateSsh,
      onNote,
    });

    rowMenu(view, name);
    press(menuItem(view, `Make exclusive (one Bot only) ${name}`));
    if (kind === "ssh") {
      await waitFor(() =>
        expect(onUpdateSsh).toHaveBeenCalledWith({ computer: "c1", sharing: "exclusive" }),
      );
      expect(onShare).not.toHaveBeenCalled();
    } else {
      await waitFor(() => expect(onShare).toHaveBeenCalledWith("c1", "exclusive"));
      expect(onUpdateSsh).not.toHaveBeenCalled();
    }
    await waitFor(() =>
      expect(onNote).toHaveBeenCalledWith("settings.computers.makeExclusive.done"),
    );
  });

  it("offers the switch on a shared Hosted Computer no Bot uses yet", () => {
    const view = renderSection({
      computers: [makeComputer({ id: "c1", name: "Work", sharing: "shared", home_bots: [] })],
    });
    rowMenu(view, "Work");
    expect(menuItem(view, "Make exclusive (one Bot only) Work")).toBeTruthy();
  });

  it("hides the switch when more than one Bot uses the Computer", () => {
    const view = renderSection({
      computers: [
        makeComputer({ id: "c1", name: "Work", sharing: "shared", home_bots: ["b1", "b2"] }),
      ],
      bots: [scout, nova],
    });
    rowMenu(view, "Work");
    expect(view.queryByRole("menuitem", { name: /Make exclusive/ })).toBeNull();
    cleanup();

    // A granted Bot counts as a user too, and the Default Computer stays shared.
    const ssh = renderSection({
      computers: [
        sshComputer({
          id: "s1",
          name: "Build",
          sharing: "shared",
          home_bots: ["b1"],
          granted_bots: ["b2"],
        }),
        makeComputer({ id: "space", name: "Default", sharing: "shared", space: true }),
      ],
      bots: [scout, nova],
    });
    rowMenu(ssh, "Build");
    expect(ssh.queryByRole("menuitem", { name: /Make exclusive/ })).toBeNull();
    openDetail(ssh, "Default");
    expect(ssh.container.querySelector(".computers-detail")?.textContent).not.toContain(
      "Make exclusive",
    );
  });

  it("names the Bots a revoked Local Computer still holds and how to repair them", () => {
    const onRevoke = vi.fn(async () => true);
    const view = renderSection({
      computers: [
        makeComputer({
          id: "c1",
          kind: "local",
          name: "Studio",
          sharing: "shared",
          home_bots: ["b1"],
          granted_bots: ["b2"],
        }),
      ],
      bots: [scout, nova],
      onRevoke,
    });
    const detail = openDetail(view, "Studio");
    press(view.getByRole("button", { name: "Remove from this Space Studio" }));
    const warning = view.getByText(/Move these Bots to another computer/);
    expect(warning.textContent).toContain("Scout, Nova");
    expect(warning.textContent).toContain("computer actions can work again");
    expect(onRevoke).not.toHaveBeenCalled();
    press(within(detail).getByRole("button", { name: "Cancel" }));
    expect(view.queryByText(/Move these Bots/)).toBeNull();
    expect(onRevoke).not.toHaveBeenCalled();
  });
});

// An SSH Computer is reached over the network by the Space itself. Its row names
// the kind and the last connection state, and the form confirms the host key
// before any credential leaves the browser.
describe("ComputersSection SSH Computers", () => {
  it("says a hosted Space reaches only public SSH hosts", () => {
    const view = renderSection({ publicHostsOnly: true });
    openSshAdd(view);
    expect(
      view.getByText(
        "This hosted Space reaches public SSH hosts only. For an internal server, use a Local Computer that dials out.",
      ),
    ).toBeTruthy();
  });

  it("names the SSH kind and the last connection state on its row", () => {
    const view = renderSection({
      computers: [
        sshComputer({ id: "s1", name: "Build", ssh_status: "ready" }),
        sshComputer({ id: "s2", name: "Live", ssh_status: "connected" }),
        sshComputer({
          id: "s3",
          name: "Down",
          ssh_status: { unreachable: "connection refused" },
        }),
        sshComputer({ id: "s4", name: "Quiet", ssh_status: null, working_dir: "" }),
      ],
    });
    const downRow = [...view.container.querySelectorAll<HTMLElement>(".computers-row")].find(
      (row) => row.textContent?.includes("Down"),
    );
    expect(downRow?.querySelector(".computer-state")?.textContent?.trim()).toBe("Unreachable");
    expect(downRow?.textContent).not.toContain("connection refused");
    const open = (name: string) => openDetail(view, name);
    const meta = (computer: HTMLElement) =>
      computer.querySelector(".computer-device__meta")?.textContent;
    const state = (computer: HTMLElement) =>
      computer.querySelector(".computer-state")?.textContent?.trim();
    const build = open("Build");
    expect(meta(build)).toBe("SSH Computer · One Bot only · Ready");
    expect(state(build)).toBe("Ready");
    expect(build.textContent).toContain("deploy@build.example.com:2222");
    // The default directory and the remote account's read-write state are
    // facts behind Advanced, not first-screen lines.
    openAdvanced(build);
    expect(build.textContent).toContain("/srv/app");
    expect(build.textContent).toContain("Read-write");
    backToList(view);
    const live = open("Live");
    expect(meta(live)).toBe("SSH Computer · One Bot only · Connected");
    expect(state(live)).toBe("Connected");
    backToList(view);
    const down = open("Down");
    expect(meta(down)).toBe("SSH Computer · One Bot only · Unreachable · connection refused");
    expect(state(down)).toBe("Unreachable · connection refused");
    backToList(view);
    const quiet = open("Quiet");
    expect(meta(quiet)).toBe("SSH Computer · One Bot only · State unknown");
    expect(state(quiet)).toBe("State unknown");
    // A Computer without a default directory shows no blank row.
    openAdvanced(quiet);
    expect(quiet.textContent).not.toContain("Working directory");
    expect(view.queryByRole("button", { name: "Reset working directory Quiet" })).toBeNull();
  });

  it("offers Delete with the sealed-key confirmation and notes the SSH removal", async () => {
    const onDelete = vi.fn(async () => true);
    const onNote = vi.fn();
    const view = renderSection({ computers: [sshComputer()], onDelete, onNote });
    openDetail(view, "Build");
    rowMenu(view, "Build");
    const menu = document.querySelector<HTMLElement>(".action-menu");
    if (!menu) throw new Error("no SSH actions menu");
    expect(within(menu).getByRole("menuitem", { name: "Edit connection Build" })).toBeTruthy();
    expect(
      within(menu).queryByRole("menuitem", { name: "Reset working directory Build" }),
    ).toBeNull();

    closeShortcutLayer();
    press(view.getByRole("button", { name: "Delete Build" }));
    expect(
      view.getByText("This removes the SSH Computer and the credential it stored."),
    ).toBeTruthy();
    expect(onDelete).not.toHaveBeenCalled();

    press(view.getByRole("button", { name: "Delete Build?" }));
    await waitFor(() => expect(onDelete).toHaveBeenCalledWith("c1"));
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.ssh.delete.done"));
  });

  it("edits an SSH Computer's folder without asking for the host key again", async () => {
    const onProbeSsh = vi.fn(async () => null);
    const onUpdateSsh = vi.fn(async () => true);
    const onNote = vi.fn();
    const view = renderSection({
      computers: [sshComputer()],
      onProbeSsh,
      onUpdateSsh,
      onNote,
    });
    rowMenu(view, "Build");
    press(menuItem(view, "Edit connection Build"));

    const workspace = view.container.querySelector<HTMLInputElement>('[name="ssh_workspace"]');
    if (!workspace) throw new Error("no workspace field");
    expect(workspace.value).toBe("/srv/app");
    flush(() => fireEvent.input(workspace, { target: { value: "/srv/next" } }));
    const save = view.getByRole<HTMLButtonElement>("button", { name: "Save" });
    expect(save.disabled).toBe(false);
    flush(() => fireEvent.submit(save.closest("form") as HTMLFormElement));

    // A folder change needs no host-key confirmation and sends no credential.
    await waitFor(() =>
      expect(onUpdateSsh).toHaveBeenCalledWith({ computer: "c1", working_dir: "/srv/next" }),
    );
    expect(onProbeSsh).not.toHaveBeenCalled();
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.ssh.updated"));
  });

  it("keeps the detail page open when its write is pending and Back is pressed", () => {
    const heads: Array<{ title?: string; backDisabled?: boolean; onBack?: () => void } | null> = [];
    const view = renderSection({
      computers: [sshComputer()],
      busy: true,
      onHead: (value) => {
        heads.push(value);
      },
    });
    openDetail(view, "Build");
    flush();
    const head = heads.at(-1);
    expect(head?.backDisabled).toBe(true);
    head?.onBack?.();
    flush();
    expect(view.container.querySelector(".computers-detail")?.textContent).toContain("Build");
    // Escape keeps its own layer while the write is pending, so a second
    // press cannot fall through to the Settings dialog.
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.container.querySelector(".computers-detail")?.textContent).toContain("Build");
  });

  it("keeps a pending add step on screen when Escape is pressed", () => {
    const view = renderSection({ computers: [], busy: true });
    openAdd(view);
    expect(view.container.querySelector(".computers-add")).toBeTruthy();
    // The chooser's layer stays registered instead of falling through to
    // Settings while the add is pending.
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.container.querySelector(".computers-add")).toBeTruthy();
  });

  it("gives the SSH edit page its own Escape layer above the detail page", () => {
    const view = renderSection({ computers: [sshComputer()] });
    openDetail(view, "Build");
    rowMenu(view, "Build");
    press(menuItem(view, "Edit connection Build"));
    flush();
    expect(view.container.querySelector(".computers-add")).toBeTruthy();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    // One Escape closes only the edit page and leaves the detail page open.
    expect(view.container.querySelector(".computers-add")).toBeNull();
    expect(view.container.querySelector(".computers-detail")?.textContent).toContain("Build");
  });

  it("gives the SSH edit page a head whose Back returns to its detail page", () => {
    const heads: Array<{ title?: string; backLabel?: string; onBack?: () => void } | null> = [];
    const view = renderSection({
      computers: [sshComputer()],
      onHead: (value) => {
        heads.push(value);
      },
    });
    openDetail(view, "Build");
    rowMenu(view, "Build");
    press(menuItem(view, "Edit connection Build"));
    flush();
    const head = heads.at(-1);
    expect(head?.title).toBe("Edit SSH connection");
    expect(head?.backLabel).toBe("Back");
    head?.onBack?.();
    flush();
    // Closing the editor lands on the SSH Computer's own page, not the list.
    expect(view.container.querySelector(".computers-add")).toBeNull();
    expect(view.container.querySelector(".computers-detail")?.textContent).toContain("Build");
  });

  it("tests an edited SSH Computer with its stored credential", async () => {
    const onProbeSsh = vi.fn(async () => ({
      reachable: true,
      auth_ok: true,
      sftp_ok: true,
      host_key_fingerprint: "SHA256:recorded",
      key_type: "ssh-ed25519",
      methods: ["publickey"],
    }));
    const onNote = vi.fn();
    const view = renderSection({
      computers: [sshComputer()],
      onProbeSsh,
      onNote,
    });
    rowMenu(view, "Build");
    press(menuItem(view, "Edit connection Build"));
    press(view.getByRole("button", { name: "Test sign-in" }));
    await waitFor(() =>
      expect(onProbeSsh).toHaveBeenCalledWith({
        computer: "c1",
        host: "build.example.com",
        port: 2222,
        username: "deploy",
        host_key_fingerprint: "SHA256:recorded",
      }),
    );
    await waitFor(() => expect(view.getByText("Signed in to the host.")).toBeTruthy());
  });

  it("tests a saved SSH connection from its row menu", async () => {
    const onProbeSsh = vi.fn(async () => ({
      reachable: true,
      auth_ok: true,
      sftp_ok: true,
      host_key_fingerprint: "SHA256:recorded",
      key_type: "ssh-ed25519",
      methods: ["publickey"],
    }));
    const onNote = vi.fn();
    const view = renderSection({
      computers: [sshComputer()],
      onProbeSsh,
      onNote,
    });
    rowMenu(view, "Build");
    press(menuItem(view, "Test connection Build"));
    await waitFor(() =>
      expect(onProbeSsh).toHaveBeenCalledWith({
        computer: "c1",
        host: "build.example.com",
        port: 2222,
        username: "deploy",
      }),
    );
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.ssh.test.ok"));
  });

  it("requires a new credential after an SSH endpoint or account change", async () => {
    const view = renderSection({ computers: [sshComputer()], onProbeSsh: vi.fn(async () => null) });
    rowMenu(view, "Build");
    press(menuItem(view, "Edit connection Build"));
    const username = view.container.querySelector<HTMLInputElement>('[name="ssh_username"]');
    if (!username) throw new Error("no username field");
    flush(() => fireEvent.input(username, { target: { value: "root" } }));
    expect(view.getByRole<HTMLButtonElement>("button", { name: "Test sign-in" }).disabled).toBe(
      true,
    );
    const port = view.container.querySelector<HTMLInputElement>('[name="ssh_port"]');
    if (!port) throw new Error("no port field");
    flush(() => fireEvent.input(port, { target: { value: "2223" } }));
    expect(view.queryByRole("button", { name: "Test sign-in" })).toBeNull();
    expect(view.getByRole("button", { name: "Check host" })).toBeTruthy();
    // A changed host needs the host key checked again; the stored credential
    // cannot be sent to the new endpoint before that confirmation.
    const host = view.container.querySelector<HTMLInputElement>('[name="ssh_host"]');
    if (!host) throw new Error("no host field");
    flush(() => fireEvent.input(host, { target: { value: "other.example.com" } }));
    expect(view.queryByRole("button", { name: "Test sign-in" })).toBeNull();
    expect(view.getByRole("button", { name: "Check host" })).toBeTruthy();
  });

  it("reveals the host key then the sign-in step before Add SSH Computer is usable", async () => {
    const onProbeSsh = vi.fn(async (input: ComputerSshProbe) => {
      const hostKey = {
        reachable: true,
        host_key_fingerprint: "SHA256:fresh",
        key_type: "ssh-ed25519",
        methods: ["publickey", "password"],
      };
      if (input.auth === null || input.auth === undefined) {
        return { ...hostKey, auth_ok: false, sftp_ok: false };
      }
      return { ...hostKey, auth_ok: true, sftp_ok: true, default_cwd: "/srv/app" };
    });
    const onCreateSsh = vi.fn(async () => true);
    const onNote = vi.fn();
    const view = renderSection({ onProbeSsh, onCreateSsh, onNote });

    openSshAdd(view);
    const field = (name: string) => {
      const input = view.container.querySelector<HTMLInputElement>(`[name="${name}"]`);
      if (!input) throw new Error(`no ${name} field`);
      return input;
    };
    flush(() => fireEvent.input(field("ssh_name"), { target: { value: "Build" } }));
    flush(() => fireEvent.input(field("ssh_host"), { target: { value: "build.example.com" } }));
    flush(() => fireEvent.input(field("ssh_port"), { target: { value: "2222" } }));
    flush(() => fireEvent.input(field("ssh_username"), { target: { value: "deploy" } }));

    press(view.getByRole("button", { name: "Check host" }));
    await waitFor(() => expect(onProbeSsh).toHaveBeenCalledTimes(1));
    expect(onProbeSsh).toHaveBeenNthCalledWith(1, {
      host: "build.example.com",
      port: 2222,
      username: "deploy",
    });
    await waitFor(() => expect(view.getByText("SHA256:fresh")).toBeTruthy());
    expect(view.getByText("The host offers publickey, password.")).toBeTruthy();
    // Nothing trusts the host yet, so no credential can be sent and the
    // Computer cannot be added.
    expect(view.queryByRole("button", { name: "Add SSH Computer" })).toBeNull();
    expect(view.container.querySelector('[name="ssh_private_key"]')).toBeNull();

    flush(() =>
      fireEvent.click(view.getByRole("checkbox", { name: "I compared this fingerprint" })),
    );
    const key = view.container.querySelector<HTMLTextAreaElement>('[name="ssh_private_key"]');
    if (!key) throw new Error("no private key field");
    flush(() => fireEvent.input(key, { target: { value: "PRIVATE KEY" } }));
    expect(view.getByRole<HTMLButtonElement>("button", { name: "Test sign-in" }).disabled).toBe(
      false,
    );

    press(view.getByRole("button", { name: "Test sign-in" }));
    await waitFor(() => expect(onProbeSsh).toHaveBeenCalledTimes(2));
    expect(onProbeSsh).toHaveBeenNthCalledWith(2, {
      host: "build.example.com",
      port: 2222,
      username: "deploy",
      auth: { private_key: { private_key: "PRIVATE KEY" } },
      host_key_fingerprint: "SHA256:fresh",
    });
    await waitFor(() => expect(view.getByText("Signed in to the host.")).toBeTruthy());
    expect(view.getByText("/srv/app")).toBeTruthy();

    const create = view.getByRole<HTMLButtonElement>("button", { name: "Add SSH Computer" });
    expect(create.disabled).toBe(false);
    flush(() => fireEvent.submit(create.closest("form") as HTMLFormElement));
    await waitFor(() =>
      expect(onCreateSsh).toHaveBeenCalledWith({
        name: "Build",
        host: "build.example.com",
        port: 2222,
        username: "deploy",
        auth: { private_key: { private_key: "PRIVATE KEY" } },
        host_key_fingerprint: "SHA256:fresh",
        working_dir: "",
        sharing: "exclusive",
        read_only: false,
      }),
    );
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.ssh.created"));
  });

  it("associates the SSH credential labels with their inputs instead of nesting a toggle", async () => {
    const onProbeSsh = vi.fn(async () => ({
      reachable: true,
      host_key_fingerprint: "SHA256:fresh",
      key_type: "ssh-ed25519",
      methods: ["publickey", "password"],
      auth_ok: false,
      sftp_ok: false,
    }));
    const view = renderSection({ onProbeSsh, onNote: vi.fn() });
    openSshAdd(view);
    const field = (name: string) => {
      const input = view.container.querySelector<HTMLInputElement>(`[name="${name}"]`);
      if (!input) throw new Error(`no ${name} field`);
      return input;
    };
    flush(() => fireEvent.input(field("ssh_name"), { target: { value: "Build" } }));
    flush(() => fireEvent.input(field("ssh_host"), { target: { value: "build.example.com" } }));
    flush(() => fireEvent.input(field("ssh_username"), { target: { value: "deploy" } }));
    press(view.getByRole("button", { name: "Check host" }));
    await waitFor(() => expect(view.getByText("SHA256:fresh")).toBeTruthy());
    flush(() =>
      fireEvent.click(view.getByRole("checkbox", { name: "I compared this fingerprint" })),
    );

    // The passphrase shares the private-key branch and points at its own input.
    const passphrase = view.getByLabelText<HTMLInputElement>("Key passphrase (optional)");
    expect(passphrase.id).toBe("ssh-passphrase");
    const passphraseLabel = view.container.querySelector<HTMLLabelElement>(
      'label[for="ssh-passphrase"]',
    );
    expect(passphrase.labels?.[0]).toBe(passphraseLabel);

    flush(() => fireEvent.click(view.getByRole("button", { name: "Password" })));

    // A Field label points at the password input; the show/hide toggle stays a
    // sibling of the input instead of being nested inside the label.
    const password = view.getByLabelText<HTMLInputElement>("Password");
    expect(password.id).toBe("ssh-password");
    expect(password.getAttribute("name")).toBe("ssh_password");
    const passwordLabel = view.container.querySelector<HTMLLabelElement>(
      'label[for="ssh-password"]',
    );
    expect(passwordLabel?.textContent).toBe("Password");
    expect(password.labels?.[0]).toBe(passwordLabel);
    const toggle = view.getByRole("button", { name: "Show value" });
    expect(toggle.closest("label")).toBeNull();

    // A missing password still announces its error through the same field.
    flush(() => fireEvent.submit(field("ssh_password").closest("form") as HTMLFormElement));
    const error = view.container.querySelector<HTMLElement>("#ssh-password-error");
    expect(error?.getAttribute("role")).toBe("alert");
    expect(error?.textContent).toBe("Enter the password, or use a private key.");
    expect(password.getAttribute("aria-invalid")).toBe("true");
    expect(password.getAttribute("aria-describedby")).toBe("ssh-password-error");
  });

  it("renames and shares an SSH Computer through the command the Space accepts", async () => {
    // `computer_rename` and `computer_update` refuse an SSH Computer, so the row
    // must route both actions through `computer_ssh_update`.
    const onRename = vi.fn(async () => true);
    const onUpdateSsh = vi.fn(async () => true);
    const view = renderSection({
      computers: [sshComputer({ id: "s1", name: "Build" })],
      onRename,
      onUpdateSsh,
    });
    beginRename(view, "Build");
    const input = view.container.querySelector<HTMLInputElement>('[name="computer_rename"]');
    if (!input) throw new Error("no Rename field");
    // A rename carries no hint or error of its own, so it names neither.
    expect(input.getAttribute("aria-describedby")).toBeNull();
    expect(input.getAttribute("aria-invalid")).toBeNull();
    flush(() => fireEvent.input(input, { target: { value: "Builder" } }));
    press(view.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(onUpdateSsh).toHaveBeenCalledWith({ computer: "s1", name: "Builder" }),
    );
    expect(onRename).not.toHaveBeenCalled();

    const shared = renderSection({
      computers: [sshComputer({ id: "s1", name: "Build", sharing: "exclusive" })],
      onUpdateSsh,
    });
    rowMenu(shared, "Build");
    press(menuItem(shared, "Share with my Bots Build"));
    await waitFor(() =>
      expect(onUpdateSsh).toHaveBeenCalledWith({ computer: "s1", sharing: "shared" }),
    );
  });

  it("drops a probe answer whose form a Settings section switch unmounted", async () => {
    // The draft outlives the form: Settings keeps the signals while the section
    // swaps, so an answer that arrives after the switch must not describe the
    // form the User is now looking at.
    const state = createComputersSectionState();
    let settle: ((result: SshProbeResult | null) => void) | null = null;
    const onProbeSsh = vi.fn(
      () =>
        new Promise<SshProbeResult | null>((resolve) => {
          settle = resolve;
        }),
    );
    const computers = [sshComputer({ id: "s1", name: "Build" })];
    const first = renderSection({ state, computers, onProbeSsh });
    openSshAdd(first);
    const field = (view: ReturnType<typeof renderSection>, name: string) => {
      const input = view.container.querySelector<HTMLInputElement>(`[name="${name}"]`);
      if (!input) throw new Error(`no ${name} field`);
      return input;
    };
    flush(() => fireEvent.input(field(first, "ssh_name"), { target: { value: "Build" } }));
    flush(() =>
      fireEvent.input(field(first, "ssh_host"), { target: { value: "old.example.com" } }),
    );
    flush(() => fireEvent.input(field(first, "ssh_username"), { target: { value: "deploy" } }));
    press(first.getByRole("button", { name: "Check host" }));
    await waitFor(() => expect(onProbeSsh).toHaveBeenCalledTimes(1));
    // The endpoint is frozen while the check runs.
    expect(field(first, "ssh_host").disabled).toBe(true);

    first.unmount();
    const onHead = vi.fn();
    const again = renderSection({ state, computers, onProbeSsh, onHead });
    expect(state.sshOpen()).toBe(true);
    expect(onHead).toHaveBeenCalledWith(
      expect.objectContaining({ title: "Connect a machine over SSH" }),
    );
    const answer = settle as unknown as ((result: SshProbeResult) => void) | null;
    answer?.({
      reachable: true,
      host_key_fingerprint: "SHA256:old",
      key_type: "ssh-ed25519",
      methods: ["publickey"],
      auth_ok: false,
      sftp_ok: false,
    });
    // Let the disposed form's continuation run to completion before asserting:
    // a dropped answer changes nothing, so no DOM signal would wait for it.
    await new Promise((done) => setTimeout(done, 0));
    flush(() => {});
    // The disposed form wrote nothing into the draft the User now sees.
    expect(state.sshProbe()).toBeNull();
    expect(again.queryByText("SHA256:old")).toBeNull();
    expect(again.queryByRole("checkbox", { name: "I compared this fingerprint" })).toBeNull();
  });
});

describe("ComputersSection SSH upgrade", () => {
  it("offers the upgrade only for writable SSH Computers and explains a read-only refusal", () => {
    const ssh = sshComputer({ id: "s1", name: "Build" }).ssh;
    if (!ssh) throw new Error("no SSH settings");
    const view = renderSection({
      computers: [
        makeComputer({ id: "work", kind: "hosted", name: "Work" }),
        makeComputer({ id: "laptop", kind: "local", name: "Laptop" }),
        sshComputer({ id: "s1", name: "Build" }),
        sshComputer({ id: "s2", name: "Locked", ssh: { ...ssh, read_only: true } }),
      ],
    });

    openDetail(view, "Work");
    expect(view.queryByRole("button", { name: "Upgrade to Local Computer" })).toBeNull();
    backToList(view);
    openDetail(view, "Laptop");
    expect(view.queryByRole("button", { name: "Upgrade to Local Computer" })).toBeNull();
    backToList(view);
    const build = openDetail(view, "Build");
    expect(within(build).getByRole("button", { name: "Upgrade to Local Computer" })).toBeTruthy();
    backToList(view);
    const locked = openDetail(view, "Locked");
    expect(within(locked).queryByRole("button", { name: "Upgrade to Local Computer" })).toBeNull();
    expect(locked.textContent).toContain(
      "This SSH Computer is read-only, so it cannot be upgraded. Edit the connection and turn off Read-only first.",
    );
  });

  it("confirms before starting, shows the job's real steps, and opens the new Local Computer", async () => {
    vi.useFakeTimers();
    try {
      const [computers, setComputers] = createSignal<Computer[]>([
        sshComputer({ id: "s1", name: "Build" }),
      ]);
      const onNote = vi.fn();
      const onStartSshUpgrade = vi.fn(async () => "job-1");
      const running: SshUpgradeJob = {
        state: "running",
        step: "download",
        completed: ["probe"],
      };
      const done: SshUpgradeJob = {
        state: "succeeded",
        step: "done",
        completed: ["probe", "download", "install", "pair", "wait"],
        computer: "local-1",
      };
      const onSshUpgradeStatus = vi
        .fn()
        .mockResolvedValueOnce(running)
        .mockImplementationOnce(async () => {
          setComputers((current) => [
            ...current,
            makeComputer({ id: "local-1", kind: "local", name: "Build", paired: true }),
          ]);
          return done;
        });
      const props = defaults({ onNote, onStartSshUpgrade, onSshUpgradeStatus });
      const view = render(() => <ComputersSection {...props} computers={computers()} />);
      const detail = openDetail(view, "Build");
      const entry = () =>
        within(detail).queryByRole<HTMLButtonElement>("button", {
          name: "Upgrade to Local Computer",
        });

      // Nothing is requested until the User confirms.
      press(entry() as HTMLButtonElement);
      expect(onStartSshUpgrade).not.toHaveBeenCalled();
      expect(detail.textContent).toContain("Upgrade this SSH Computer to a Local Computer?");
      expect(detail.textContent).toContain(
        "Neha checks the system, downloads and verifies Neha, installs it, pairs this machine, and waits for it to come online.",
      );
      const cancel = within(detail).getByRole("button", { name: "Cancel" });
      const confirm = within(detail).getByRole("button", { name: "Start upgrade" });
      expect(
        cancel.compareDocumentPosition(confirm) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
      press(cancel);
      expect(onStartSshUpgrade).not.toHaveBeenCalled();
      expect(entry()).toBeTruthy();

      // A download mirror can be named inside the card.
      press(entry() as HTMLButtonElement);
      const source = detail.querySelector<HTMLElement>(".computer-ssh-upgrade__source summary");
      if (!source) throw new Error("no download source fold");
      press(source);
      const mirror = detail.querySelector<HTMLInputElement>('[name="ssh_upgrade_release_base"]');
      if (!mirror) throw new Error("no download source field");
      flush(() =>
        fireEvent.input(mirror, { target: { value: " https://mirror.example.com/neha " } }),
      );
      press(within(detail).getByRole("button", { name: "Start upgrade" }));
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(onStartSshUpgrade).toHaveBeenCalledWith("s1", "https://mirror.example.com/neha");
      expect(onSshUpgradeStatus).toHaveBeenCalledWith("s1", "job-1");
      const step = (name: string) =>
        detail.querySelector<HTMLElement>(`.computer-ssh-upgrade__step[data-step="${name}"]`);
      expect(step("probe")?.className).toContain("is-done");
      expect(step("download")?.className).toContain("is-current");
      expect(step("install")?.className).toContain("is-pending");
      expect(step("download")?.getAttribute("aria-current")).toBe("step");
      expect(detail.querySelector(".computer-ssh-upgrade .spinner")).toBeTruthy();
      expect(entry()).toBeNull();

      // The next poll finds the job finished: the new Local Computer opens and
      // the old SSH Computer stays in the list.
      await vi.advanceTimersByTimeAsync(900);
      flush();
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(
        view.container.querySelector('.computers-detail[data-computer="local-1"]'),
      ).toBeTruthy();
      // The new Local Computer carries the same name as the SSH record that
      // stays listed, so its row name is disambiguated by the id suffix.
      expect(view.container.querySelector(".computers-detail__name")?.textContent).toContain(
        "Build",
      );
      expect(onNote).toHaveBeenCalledWith("settings.computers.ssh.upgrade.done");
      expect(computers().some((known) => known.id === "s1")).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows a failed upgrade's error and manual command and keeps the SSH Computer", async () => {
    vi.useFakeTimers();
    try {
      const writeText = vi.fn().mockResolvedValue(undefined);
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: { writeText },
      });
      const onStartSshUpgrade = vi.fn(async () => "job-1");
      const failed: SshUpgradeJob = {
        state: "failed",
        step: "download",
        completed: ["probe"],
        error: "The download checksum did not match.",
        manual_command: "curl -fsSL https://mirror.example.com/neha | sh",
      };
      const onSshUpgradeStatus = vi.fn(async () => failed);
      const onNote = vi.fn();
      const view = renderSection({
        computers: [sshComputer({ id: "s1", name: "Build" })],
        onNote,
        onStartSshUpgrade,
        onSshUpgradeStatus,
      });
      const detail = openDetail(view, "Build");
      press(within(detail).getByRole("button", { name: "Upgrade to Local Computer" }));
      press(within(detail).getByRole("button", { name: "Start upgrade" }));
      await vi.advanceTimersByTimeAsync(0);
      flush();

      expect(onStartSshUpgrade).toHaveBeenCalledWith("s1");
      expect(detail.textContent).toContain("The download checksum did not match.");
      expect(
        detail.querySelector(".computer-ssh-upgrade__step[data-step='download']")?.className,
      ).toContain("is-failed");
      const manual = detail.querySelector(".command-snippet__code");
      expect(manual?.textContent).toBe("curl -fsSL https://mirror.example.com/neha | sh");
      press(within(detail).getByRole("button", { name: "Copy command" }));
      await vi.advanceTimersByTimeAsync(0);
      expect(writeText).toHaveBeenCalledWith("curl -fsSL https://mirror.example.com/neha | sh");
      // The SSH Computer stays open and unchanged, and the upgrade can be
      // tried again.
      expect(view.container.querySelector('.computers-detail[data-computer="s1"]')).toBeTruthy();
      expect(view.container.querySelector(".computers-detail__name")?.textContent).toBe("Build");
      expect(within(detail).getByRole("button", { name: "Try again" })).toBeTruthy();
      expect(onNote).not.toHaveBeenCalledWith("settings.computers.ssh.upgrade.done");
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("ComputersSection pages", () => {
  it("opens one Computer from its row and returns the keyboard to that row", async () => {
    const view = renderSection({
      computers: [
        makeComputer({ id: "c1", name: "Work" }),
        makeComputer({ id: "c2", name: "Lab" }),
      ],
    });

    press(view.getByRole("button", { name: /Open Work,/ }));
    const detail = view.container.querySelector('.computers-detail[data-computer="c1"]');
    expect(detail).toBeTruthy();
    expect(detail?.querySelector(".computers-detail__name")?.textContent).toBe("Work");
    await waitFor(() =>
      expect(document.activeElement).toBe(detail?.querySelector(".computers-detail__name")),
    );

    press(view.container.querySelector(".settings__back") as HTMLButtonElement);
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.container.querySelector('.computers-row[data-computer="c1"]'),
      ),
    );

    press(view.getByRole("button", { name: /Open Work,/ }));
    closeShortcutLayer();
    flush();
    expect(view.container.querySelector(".computers-detail")).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.container.querySelector('.computers-row[data-computer="c1"]'),
      ),
    );
  });

  it("hides an unpaired Local Computer but keeps one from an older server", () => {
    const hidden = {
      ...makeComputer({ id: "old", kind: "local", name: "Old" }),
      paired: false,
    } as Computer;
    const view = renderSection({
      computers: [
        hidden,
        makeComputer({ id: "mine", kind: "local", name: "Mine", online: true }),
        makeComputer({ id: "legacy", kind: "local", name: "Legacy" }),
      ],
    });
    const names = [...view.container.querySelectorAll(".computers-row__name")].map(
      (name) => name.textContent,
    );
    expect(names).toEqual(["Mine", "Legacy"]);
  });

  it("names the Space in the Remove trigger, confirmation, and hint", async () => {
    const onRevoke = vi.fn(async () => true);
    const view = renderSection({
      spaceName: "Core Space",
      computers: [makeComputer({ kind: "local", name: "Work" })],
      onRevoke,
    });
    openDetail(view, "Work");
    const trigger = view.getByRole("button", { name: "Remove from Core Space Work" });
    expect(trigger.textContent?.trim()).toBe("Remove from Core Space");
    press(trigger);
    expect(view.getByRole("button", { name: "Remove from Core Space" })).toBeTruthy();
    expect(
      view.getByText(
        "After removal, this computer disconnects from the current Space; any Bot that ran on it needs another computer.",
      ),
    ).toBeTruthy();
    expect(view.queryByRole("button", { name: /Unpair/ })).toBeNull();
    press(view.getByRole("button", { name: "Remove from Core Space" }));
    await waitFor(() => expect(onRevoke).toHaveBeenCalledWith("c1"));
  });

  it("opens a newly paired Computer with its granted Bot and offline next step", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([]);
    const onAdd = vi.fn(async (code: string) => {
      expect(code).toBe("ABCD-2345");
      setComputers([
        makeComputer({
          id: "new-1",
          kind: "local",
          name: "Studio",
          online: false,
          paired: true,
          granted_bots: ["b1"],
        }),
      ]);
      return "new-1";
    });
    const onNote = vi.fn();
    const props = defaults({ onAdd, onNote, bots: [bot] });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openPairAdd(view);
    const code = view.container.querySelector<HTMLInputElement>('[name="pairing_code"]');
    if (!code) throw new Error("no pairing code field");
    flush(() => fireEvent.input(code, { target: { value: "ABCD-2345" } }));
    press(view.getByRole("button", { name: "Add computer" }));

    await waitFor(() =>
      expect(view.container.querySelector('.computers-detail[data-computer="new-1"]')).toBeTruthy(),
    );
    const detail = view.container.querySelector<HTMLElement>(".computers-detail");
    expect(detail?.querySelector(".computers-detail__name")?.textContent).toBe("Studio");
    expect(detail?.textContent).toContain("Reconnect Studio");
    expect(detail?.textContent).toContain("neha computer service install");
    expect(detail?.textContent).toContain("neha computer run");
    expect(detail?.textContent).toContain("Scout");
    expect(detail?.textContent).not.toContain("Offline · Paired");
    expect(onNote).toHaveBeenCalledWith("settings.computers.add.done");
  });

  it("hides CLI online commands and keeps Remove on an offline desktop-managed remote This computer", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({
        isLocalSpace: false,
        platform: "darwin",
        localComputerId: async () => "this-1",
      }),
    });
    const view = renderSection({
      spaceName: "Acme",
      computers: [
        makeComputer({
          id: "this-1",
          kind: "local",
          name: "Ada's MacBook",
          online: false,
          paired: true,
        }),
      ],
    });
    openDetail(view, "Ada's MacBook");
    await waitFor(() =>
      expect(view.container.querySelector(".computers-detail .badge")?.textContent).toBe(
        "This computer",
      ),
    );
    const detail = view.container.querySelector<HTMLElement>(".computers-detail");
    expect(detail?.textContent).not.toContain("neha computer service install");
    expect(detail?.textContent).not.toContain("neha computer run");
    expect(view.getByRole("button", { name: "Remove from Acme Ada's MacBook" })).toBeTruthy();
  });

  it("renames a Local Computer on the Server and never writes a browser alias", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([
      makeComputer({ kind: "local", name: "Workstation" }),
    ]);
    const onRename = vi.fn(async (computer: string, name: string) => {
      setComputers((current) =>
        current.map((known) => (known.id === computer ? { ...known, name } : known)),
      );
      return true;
    });
    const onNote = vi.fn();
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const props = defaults({ onRename, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openDetail(view, "Workstation");
    rowMenu(view, "Workstation");
    expect(() => menuItem(view, "Name on this device Workstation")).toThrow();
    press(menuItem(view, "Rename Workstation"));
    const input = view.container.querySelector<HTMLInputElement>('[name="computer_rename"]');
    if (!input) throw new Error("no Rename field");
    expect(input.value).toBe("Workstation");
    flush(() => fireEvent.input(input, { target: { value: "Ada's PC" } }));
    press(view.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(onRename).toHaveBeenCalledWith("c1", "Ada's PC"));
    await waitFor(() =>
      expect(view.container.querySelector(".computers-detail__name")?.textContent).toBe("Ada's PC"),
    );
    expect(onNote).toHaveBeenCalledWith("settings.computers.rename.done");
    expect(setItem).not.toHaveBeenCalled();
    expect(Object.keys(localStorage).some((key) => key.startsWith("neha.computerAlias."))).toBe(
      false,
    );
  });

  it("offers Rename for a Local Space's own machine through the Server", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ isLocalSpace: true }),
    });
    const [computers, setComputers] = createSignal<Computer[]>([
      {
        ...makeComputer({ kind: "local", name: "This computer", space: true }),
        paired: true,
      } as Computer,
    ]);
    const onRename = vi.fn(async (computer: string, name: string) => {
      setComputers((current) =>
        current.map((known) => (known.id === computer ? { ...known, name } : known)),
      );
      return true;
    });
    const props = defaults({ onRename });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openDetail(view, "Default Computer");
    rowMenu(view, "Default Computer");
    expect(menuItem(view, "Rename Default Computer")).toBeTruthy();
    press(menuItem(view, "Rename Default Computer"));
    const input = view.container.querySelector<HTMLInputElement>('[name="computer_rename"]');
    if (!input) throw new Error("no Rename field");
    expect(input.value).toBe("This computer");
    flush(() => fireEvent.input(input, { target: { value: "Studio" } }));
    press(view.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onRename).toHaveBeenCalledWith("c1", "Studio"));
    await waitFor(() =>
      expect(view.container.querySelector(".computers-detail__name")?.textContent).toBe("Studio"),
    );
  });

  it("returns to the list when the open Computer leaves the read", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([makeComputer()]);
    const props = defaults();
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openDetail(view, "Work");
    setComputers([]);
    flush();

    expect(view.container.querySelector(".computers-detail")).toBeNull();
    expect(view.getByText("No Computer added yet")).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector(".computers-add-trigger")),
    );
  });

  it("offers a real pairing after another device unpairs this computer", async () => {
    const bridge = desktopBridge({
      localComputerId: async () => "p1",
      localComputerStatus: async () => ({
        paired: true,
        online: true,
        phase: "online",
        message: null,
      }),
    });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const onAdd = vi.fn(async () => "p1");
    const machine = {
      ...makeComputer({ id: "p1", kind: "local", name: "This machine", online: true }),
      paired: true,
    } as Computer;
    const [computers, setComputers] = createSignal<Computer[]>([machine]);
    const props = defaults({ onAdd });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    await waitFor(() => expect(view.container.querySelector(".computers-row")).toBeTruthy());

    // Another device unpairs this computer. The shell still names its old id,
    // but the record is history: no row, no stale Connected, and a fresh way in.
    setComputers([{ ...machine, paired: false, online: false } as Computer]);
    flush();
    expect(view.container.querySelector(".computers-row")).toBeNull();
    expect(view.getByText("This computer")).toBeTruthy();
    const connect = view.getByRole<HTMLButtonElement>("button", {
      name: /Add this computer/,
    });
    expect(connect.disabled).toBe(false);

    press(connect);
    await waitFor(() => expect(onAdd).toHaveBeenCalledWith("ABCD2345"));
    const notifyConnected = bridge.states[0];
    if (!notifyConnected) throw new Error("no shell state subscription");
    notifyConnected({ phase: "connected" });
    flush();
    expect(view.getByText("This computer")).toBeTruthy();
    expect(view.queryByText("This computer is connected")).toBeNull();

    // A genuine re-pair lists a current record again, and the setup row stands
    // down; the old unpaired record never becomes a grant target.
    setComputers([machine]);
    flush();
    await waitFor(() => expect(view.container.querySelector(".computers-row")).toBeTruthy());
    expect(view.container.querySelector(".computer-setup")).toBeNull();
  });

  it("does not offer Remove for this computer", () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ isLocalSpace: true }),
    });
    const view = renderSection({
      computers: [
        {
          ...makeComputer({ kind: "local", name: "This computer", space: true }),
          paired: true,
        } as Computer,
      ],
    });
    openDetail(view, "Default Computer");
    expect(view.queryByRole("button", { name: /Remove from/ })).toBeNull();
  });

  it("keeps Remove for a remote Local Space's own computer", () => {
    const view = renderSection({
      computers: [
        {
          ...makeComputer({ kind: "local", name: "This computer", space: true }),
          paired: true,
        } as Computer,
      ],
    });
    openDetail(view, "Default Computer");
    expect(view.getByRole("button", { name: /Remove from/ })).toBeTruthy();
  });

  it("disarms an action when its page closes", () => {
    const view = renderSection({ computers: [makeComputer()] });
    openDetail(view, "Work");
    rowMenu(view, "Work");
    press(menuItem(view, "Reset working directory Work"));
    expect(view.container.querySelector(".inline-confirm")).toBeTruthy();

    backToList(view);
    expect(view.container.querySelector(".inline-confirm")).toBeNull();
    openDetail(view, "Work");
    expect(view.container.querySelector(".inline-confirm")).toBeNull();
  });

  it("closes the grant picker when a different settings section opens", () => {
    const [shown, setShown] = createSignal(true);
    const props = defaults({
      computers: [
        makeComputer({
          kind: "local",
          name: "Studio",
          sharing: "shared",
          home_bots: ["b1"],
        }),
      ],
      bots: [bot, { ...bot, id: "b2", name: "Nova", computer: "c9" }],
    });
    const view = render(() => <ComputersSection {...props} shown={shown()} />);
    openDetail(view, "Studio");
    press(view.getByRole("button", { name: /Choose a Bot/ }));
    expect(view.container.querySelector(".computer-grant")).toBeTruthy();

    setShown(false);
    flush();
    setShown(true);
    flush();
    expect(view.container.querySelector(".computers-detail")).toBeNull();
    expect(view.container.querySelector(".computer-grant")).toBeNull();
  });

  it("puts each group's rows on one surface under the group title", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          kind: "local",
          name: "Studio",
          sharing: "shared",
          home_bots: ["b1"],
        }),
      ],
      bots: [bot],
    });
    const detail = openDetail(view, "Studio");

    // The Bots group: its title and grant entry sit above one card of rows.
    const bots = detail.querySelector<HTMLElement>(".computer-bots");
    if (!bots) throw new Error("no Bots group");
    const titlebar = bots.querySelector<HTMLElement>(".computer-bots__titlebar");
    const surface = bots.querySelector<HTMLElement>(".computer-bots__surface");
    if (!titlebar || !surface) throw new Error("no Bots surface");
    expect(titlebar.contains(surface)).toBe(false);
    expect(surface.contains(bots.querySelector(".computer-bot"))).toBe(true);
    expect(surface.querySelector(".computer-bot__row")).toBeTruthy();

    // Permissions: one card of rows, its title outside the card.
    const permissions = detail.querySelector<HTMLElement>(
      'section.computer-group[aria-labelledby="computer-permissions-title"]',
    );
    if (!permissions) throw new Error("no Permissions group");
    const body = permissions.querySelector<HTMLElement>(".computer-group__body");
    if (!body) throw new Error("no Permissions surface");
    expect(body.contains(permissions.querySelector("h3"))).toBe(false);
    expect(body.querySelector(".computer-policy")).toBeTruthy();
    expect(body.querySelector(".computer-device__permission")).toBeTruthy();

    // The Advanced fold is its own card, and its MCP row adds no second one.
    const advanced = detail.querySelector<HTMLElement>(".computer-fold.computer-advanced");
    if (!advanced) throw new Error("no Advanced fold");
    openAdvanced(detail);
    const mcp = advanced.querySelector<HTMLElement>(".computer-mcp");
    if (!mcp) throw new Error("no MCP row inside Advanced");
    const head = mcp.querySelector<HTMLElement>(".computer-mcp__head");
    const mcpBody = mcp.querySelector<HTMLElement>(".computer-mcp__body");
    if (!head || !mcpBody) throw new Error("no MCP section body");
    expect(head.contains(mcpBody)).toBe(false);
  });
});

describe("ComputersSection background processes", () => {
  it("names the processes a Computer stop or reset ends", async () => {
    const onRunningProcesses = vi.fn(async () => 2);
    const view = renderSection({ computers: [makeComputer()], onRunningProcesses });

    rowMenu(view, "Work");
    press(menuItem(view, "Stop Work"));
    await waitFor(() => expect(onRunningProcesses).toHaveBeenCalledWith("c1"));
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Stop Work and 2 background processes?" }),
      ).toBeTruthy(),
    );
    expect(view.getByText(/2 background processes running there end too\./)).toBeTruthy();
    press(view.getByRole("button", { name: "Cancel" }));

    onRunningProcesses.mockResolvedValueOnce(1);
    rowMenu(view, "Work");
    press(menuItem(view, "Reset working directory Work"));
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Reset Work and 1 background process?" }),
      ).toBeTruthy(),
    );
    expect(view.getByText(/ends 1 background process running there\./)).toBeTruthy();
  });

  it("keeps the confirmation's count live while it is open", async () => {
    let count = 2;
    const listeners = new Set<(computer: string) => void>();
    const view = renderSection({
      computers: [makeComputer()],
      onRunningProcesses: async () => count,
      onWatchProcessChanges: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    });

    rowMenu(view, "Work");
    press(menuItem(view, "Stop Work"));
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Stop Work and 2 background processes?" }),
      ).toBeTruthy(),
    );

    // The wake names this Computer: the count follows the live process list so
    // a confirmation that waits does not name a stale total.
    count = 1;
    for (const listener of listeners) listener("c1");
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Stop Work and 1 background process?" }),
      ).toBeTruthy(),
    );

    // Another Computer's wake is not this confirmation's business.
    count = 3;
    for (const listener of listeners) listener("c9");
    flush();
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Stop Work and 1 background process?" }),
      ).toBeTruthy(),
    );
  });

  it("keeps the newest count when an older read answers late", async () => {
    const answers: ((count: number | null) => void)[] = [];
    const listeners = new Set<(computer: string) => void>();
    const view = renderSection({
      computers: [makeComputer()],
      onRunningProcesses: () =>
        new Promise<number | null>((resolve) => {
          answers.push(resolve);
        }),
      onWatchProcessChanges: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    });

    rowMenu(view, "Work");
    press(menuItem(view, "Stop Work"));
    await waitFor(() => expect(answers).toHaveLength(1));
    // The confirmation opens while the first read is still in flight; a wake
    // starts a newer read.
    for (const listener of listeners) listener("c1");
    await waitFor(() => expect(answers).toHaveLength(2));

    answers[1]?.(1);
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Stop Work and 1 background process?" }),
      ).toBeTruthy(),
    );
    // The stale first answer must not overwrite the newer count.
    answers[0]?.(5);
    flush();
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Stop Work and 1 background process?" }),
      ).toBeTruthy(),
    );
  });
});

// A Local Computer's execution policy belongs to its detail page: the list row
// is one button, so a control nested there would be two targets in one.
describe("ComputersSection execution policy", () => {
  const localComputer = (overrides: Partial<Computer> = {}) =>
    makeComputer({ kind: "local", name: "Work", screen: false, sandboxed: false, ...overrides });

  function policyGroup(detail: HTMLElement): HTMLElement {
    const group = within(detail).queryByRole("radiogroup", { name: "Execution policy" });
    if (group) return group;
    openPolicy(detail);
    return within(detail).getByRole("radiogroup", { name: "Execution policy" });
  }

  function checkedPolicy(detail: HTMLElement): string | undefined {
    return [...policyGroup(detail).querySelectorAll<HTMLInputElement>('input[type="radio"]')].find(
      (input) => input.checked,
    )?.value;
  }

  it("shows the recorded policy, and Ask once while none was chosen", () => {
    const recorded = renderSection({
      computers: [localComputer({ execution_policy: "ask_every" })],
    });
    expect(checkedPolicy(openDetail(recorded, "Work"))).toBe("ask_every");
    cleanup();

    const unchosen = renderSection({ computers: [localComputer()] });
    const detail = openDetail(unchosen, "Work");
    expect(checkedPolicy(detail)).toBe("ask_first");
    const choices = [
      ...policyGroup(detail).querySelectorAll<HTMLInputElement>('input[type="radio"]'),
    ];
    expect(choices.map((choice) => choice.value)).toEqual(["allow", "ask_first", "ask_every"]);
    expect(
      within(detail).getByText(
        "Runs your actions directly in your Chats and solo Groups or Boards; Auto review still checks changes after reading external content.",
      ),
    ).toBeTruthy();
  });

  it("writes the chosen policy and keeps the confirmed value", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([
      localComputer({ execution_policy: "ask_first" }),
    ]);
    const onSetExecutionPolicy = vi.fn(async (computer: Computer, policy: LocalExecutionPolicy) => {
      setComputers((current) =>
        current.map((known) =>
          known.id === computer.id ? { ...known, execution_policy: policy } : known,
        ),
      );
      return true;
    });
    const onNote = vi.fn();
    const props = defaults({ onSetExecutionPolicy, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Work");

    press(within(policyGroup(detail)).getByRole("radio", { name: /Ask every time/ }));
    await waitFor(() =>
      expect(onSetExecutionPolicy).toHaveBeenCalledWith(
        expect.objectContaining({ id: "c1" }),
        "ask_every",
      ),
    );
    await waitFor(() => expect(checkedPolicy(detail)).toBe("ask_every"));
    expect(onNote).toHaveBeenCalledWith("settings.computers.policy.saved");
  });

  it("keeps the policy editable while the Computer is offline", async () => {
    // The policy is a stored preference, not an action on the running machine:
    // an offline Computer must not read as if its policy were disabled.
    const onSetExecutionPolicy = vi.fn(async () => true);
    const view = renderSection({
      computers: [localComputer({ online: false, execution_policy: "ask_first" })],
      onSetExecutionPolicy,
    });
    const detail = openDetail(view, "Work");
    const group = policyGroup(detail);
    const choices = [...group.querySelectorAll<HTMLInputElement>('input[type="radio"]')];
    expect(choices.length).toBe(3);
    expect(choices.some((choice) => choice.disabled)).toBe(false);
    press(within(group).getByRole("radio", { name: /Ask every time/ }));
    await waitFor(() =>
      expect(onSetExecutionPolicy).toHaveBeenCalledWith(
        expect.objectContaining({ id: "c1" }),
        "ask_every",
      ),
    );
  });

  it("puts the control back when the Space refuses the write", async () => {
    const onSetExecutionPolicy = vi.fn(async () => false);
    const onNote = vi.fn();
    const view = renderSection({
      computers: [localComputer({ execution_policy: "ask_first" })],
      onSetExecutionPolicy,
      onNote,
    });
    const detail = openDetail(view, "Work");

    press(within(policyGroup(detail)).getByRole("radio", { name: /Run directly/ }));
    await waitFor(() => expect(onSetExecutionPolicy).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(checkedPolicy(detail)).toBe("ask_first"));
    expect(onNote).not.toHaveBeenCalledWith("settings.computers.policy.saved");
  });

  it("shows the Space's reason in place and keeps the confirmed choice", async () => {
    const onSetExecutionPolicy = vi.fn(async () => false);
    const view = renderSection({
      computers: [localComputer({ execution_policy: "ask_first" })],
      onSetExecutionPolicy,
    });
    const detail = openDetail(view, "Work");
    press(within(policyGroup(detail)).getByRole("radio", { name: /Run directly/ }));
    const policyFold = () => {
      const fold = detail.querySelector<HTMLElement>("details.computer-policy");
      if (!fold) throw new Error("no execution-policy fold");
      return fold;
    };
    await waitFor(() =>
      expect(within(policyFold()).getByRole("alert").textContent).toBe(
        "The execution policy was not saved. Try again.",
      ),
    );
    // A refusal never leaves the row claiming a choice the Space did not take.
    expect(checkedPolicy(detail)).toBe("ask_first");
    expect(within(policyGroup(detail)).getByRole("radio", { name: /Run directly/ })).toBeTruthy();
  });

  it("keeps the control out of Hosted Computers", () => {
    const hosted = renderSection({ computers: [makeComputer()] });
    expect(within(openDetail(hosted, "Work")).queryByRole("radiogroup")).toBeNull();
  });

  it("offers an SSH Computer Ask every time and Run directly, never Ask once", () => {
    const recorded = renderSection({
      computers: [sshComputer({ id: "s1", execution_policy: "allow" })],
    });
    const detail = openDetail(recorded, "Build");
    expect(checkedPolicy(detail)).toBe("allow");
    const choices = [
      ...policyGroup(detail).querySelectorAll<HTMLInputElement>('input[type="radio"]'),
    ];
    expect(choices.map((choice) => choice.value)).toEqual(["allow", "ask_every"]);
    expect(detail.textContent).toContain("Run directly");
    expect(detail.textContent).toContain("Ask every time");
    expect(detail.textContent).not.toContain("Ask once");
    cleanup();

    const unchosen = renderSection({ computers: [sshComputer({ id: "s2" })] });
    expect(checkedPolicy(openDetail(unchosen, "Build"))).toBe("ask_every");
  });

  it("writes an SSH Computer's chosen policy", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([sshComputer({ id: "s1" })]);
    const onSetExecutionPolicy = vi.fn(async (computer: Computer, policy: LocalExecutionPolicy) => {
      setComputers((current) =>
        current.map((known) =>
          known.id === computer.id ? { ...known, execution_policy: policy } : known,
        ),
      );
      return true;
    });
    const onNote = vi.fn();
    const props = defaults({ onSetExecutionPolicy, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Build");
    expect(checkedPolicy(detail)).toBe("ask_every");

    press(within(policyGroup(detail)).getByRole("radio", { name: /Run directly/ }));
    await waitFor(() =>
      expect(onSetExecutionPolicy).toHaveBeenCalledWith(
        expect.objectContaining({ id: "s1" }),
        "allow",
      ),
    );
    await waitFor(() => expect(checkedPolicy(detail)).toBe("allow"));
    expect(onNote).toHaveBeenCalledWith("settings.computers.policy.saved");
  });
});

describe("ComputersSection working directory", () => {
  const localComputer = (overrides: Partial<Computer> = {}) =>
    makeComputer({ kind: "local", name: "Work", screen: false, sandboxed: false, ...overrides });

  it("shows the path, saves a changed one, and notes where new files go", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([localComputer()]);
    const onSetWorkspace = vi.fn(async (computer: Computer, workspace: string) => {
      setComputers((current) =>
        current.map((known) =>
          known.id === computer.id ? { ...known, working_dir: workspace } : known,
        ),
      );
      return { ok: true as const };
    });
    const onNote = vi.fn();
    const props = defaults({ onSetWorkspace, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openDetail(view, "Work");
    const detailNow = () => {
      const found = view.container.querySelector<HTMLElement>(".computers-detail");
      if (!found) throw new Error("no Computer detail");
      return found;
    };
    // The path waits inside the Advanced fold: a reader who never changes the
    // folder never meets a filesystem path on the first screen.
    expect(detailNow().textContent).not.toContain("/workspace/work");
    openAdvanced(detailNow());
    expect(within(detailNow()).getByText("Working directory")).toBeTruthy();
    expect(detailNow().textContent).toContain("/workspace/work");
    expect(within(detailNow()).getByRole("button", { name: "Change" })).toBeTruthy();
    // The read row names the folder and offers its actions; the sentence that
    // changing the location moves no files belongs to the edit form only.
    expect(detailNow().querySelector(".computer-working-dir__hint")).toBeNull();
    const readRow = detailNow().querySelector<HTMLElement>(".computer-working-dir__read");
    if (!readRow) throw new Error("no working directory row");
    expect(readRow.querySelector(".computer-working-dir__path")?.textContent).toBe(
      "/workspace/work",
    );
    expect(within(readRow).getByRole("button", { name: "Change" })).toBeTruthy();
    expect(detailNow().querySelector('input[name="computer_workspace"]')).toBeNull();
    expect(detailNow().textContent).not.toContain("Use each Bot's own folder");

    press(within(detailNow()).getByRole("button", { name: "Change" }));
    const field = () =>
      detailNow().querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    const input = field();
    if (!input) throw new Error("no working directory field");
    expect(input.value).toBe("/workspace/work");
    // The edit form says what a save does and where the keyboard starts.
    expect(
      within(detailNow()).getByText("Changing the location does not move existing files."),
    ).toBeTruthy();
    await waitFor(() => expect(document.activeElement).toBe(input));
    // No desktop bridge in this test: the text field stands alone.
    expect(within(detailNow()).queryByRole("button", { name: "Choose folder…" })).toBeNull();

    flush(() => fireEvent.input(input, { target: { value: "/projects/tickets" } }));
    press(within(detailNow()).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(onSetWorkspace).toHaveBeenCalledWith(
        expect.objectContaining({ id: "c1" }),
        "/projects/tickets",
      ),
    );
    await waitFor(() => expect(field()).toBeNull());
    expect(detailNow().textContent).toContain("/projects/tickets");
    expect(onNote).toHaveBeenLastCalledWith({
      key: "settings.computers.workspace.saved",
      params: { next: "/projects/tickets", previous: "/workspace/work" },
    });
  });

  it("uses the concise note when the Computer had no previous path", async () => {
    const computer = localComputer({ working_dir: "" });
    const onSetWorkspace = vi.fn(async (_computer: Computer, workspace: string) => {
      // The shared list may update the Computer object in place.
      computer.working_dir = workspace;
      return { ok: true as const };
    });
    const onNote = vi.fn();
    const view = renderSection({ computers: [computer], onSetWorkspace, onNote });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    press(within(detail).getByRole("button", { name: "Change" }));
    const input = detail.querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    expect(input.value).toBe("");
    flush(() => fireEvent.input(input, { target: { value: "/projects/tickets" } }));
    press(within(detail).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onNote).toHaveBeenCalled());
    expect(onNote).toHaveBeenLastCalledWith({
      key: "settings.computers.workspace.savedFresh",
      params: { next: "/projects/tickets" },
    });
  });

  it("cancels an edit without writing", () => {
    const onSetWorkspace = vi.fn(async () => ({ ok: true as const }));
    const view = renderSection({ computers: [localComputer()], onSetWorkspace });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    press(within(detail).getByRole("button", { name: "Change" }));
    const input = detail.querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    flush(() => fireEvent.input(input, { target: { value: "/typed/folder" } }));
    press(within(detail).getByRole("button", { name: "Cancel" }));
    expect(detail.querySelector('input[name="computer_workspace"]')).toBeNull();
    expect(detail.textContent).toContain("/workspace/work");
    expect(onSetWorkspace).not.toHaveBeenCalled();
  });

  it("shows the desktop picker only with the bridge", async () => {
    const localComputerId = vi.fn(async (candidate?: string) => (candidate === "c1" ? "c1" : null));
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: {
        openSpaces: () => {},
        localComputerId,
        pickLocalFolder: async () => "/picked/folder",
      },
    });
    const view = renderSection({ computers: [localComputer()] });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    press(within(detail).getByRole("button", { name: "Change" }));
    const choose = await waitFor(() =>
      within(detail).getByRole<HTMLButtonElement>("button", { name: "Choose folder…" }),
    );
    flush(() => fireEvent.click(choose));
    await waitFor(() =>
      expect(
        detail.querySelector<HTMLInputElement>('input[name="computer_workspace"]')?.value,
      ).toBe("/picked/folder"),
    );
    expect(localComputerId).toHaveBeenCalledWith("c1");
  });

  it("disables editing and says so while the Computer is offline", () => {
    const view = renderSection({ computers: [localComputer({ online: false })] });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    const change = within(detail).getByRole<HTMLButtonElement>("button", { name: "Change" });
    expect(change.disabled).toBe(true);
    expect(
      within(detail).getByText("You can change this when the computer is online."),
    ).toBeTruthy();
    expect(detail.querySelector('input[name="computer_workspace"]')).toBeNull();
    press(change);
    expect(detail.querySelector('input[name="computer_workspace"]')).toBeNull();
  });

  it("keeps the typed path and shows the Space's reason when the write is refused", async () => {
    const onSetWorkspace = vi.fn(async () => ({
      ok: false as const,
      error: new ProtocolError("invalid_argument", "a working directory cannot contain `..`"),
    }));
    const onNote = vi.fn();
    const view = renderSection({ computers: [localComputer()], onSetWorkspace, onNote });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    mountChange(detail);
    const input = detail.querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    flush(() => fireEvent.input(input, { target: { value: "/work/../etc" } }));
    press(within(detail).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onSetWorkspace).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(within(detail).getByRole("alert").textContent).toBe(
        "a working directory cannot contain `..`",
      ),
    );
    // The draft stays in the field so the path can be corrected.
    expect(input.value).toBe("/work/../etc");
    expect(onNote).not.toHaveBeenCalledWith(
      expect.objectContaining({ key: "settings.computers.workspace.saved" }),
    );
  });

  it("keeps the draft and shows a plain sentence when the refusal has none", async () => {
    const onSetWorkspace = vi.fn(async () => ({
      ok: false as const,
      error: new Error("refused"),
    }));
    const view = renderSection({ computers: [localComputer()], onSetWorkspace });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    mountChange(detail);
    const input = detail.querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    flush(() => fireEvent.input(input, { target: { value: "/missing/folder" } }));
    press(within(detail).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(within(detail).getByRole("alert").textContent).toBe(
        "The working directory was not saved. Check the path and try again.",
      ),
    );
    expect(input.value).toBe("/missing/folder");
  });

  it("opens the working directory on this machine and keeps a refusal on the row", async () => {
    const openLocalWorkspace = vi.fn(
      async (): Promise<{ ok: boolean; error?: string }> => ({ ok: true }),
    );
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({
        localComputerId: async () => "c1",
        openLocalWorkspace,
      }),
    });
    const view = renderSection({ computers: [localComputer()] });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    const open = await waitFor(() =>
      within(detail).getByRole<HTMLButtonElement>("button", { name: "Open" }),
    );
    expect(within(detail).getByRole("button", { name: "Change" })).toBeTruthy();

    flush(() => fireEvent.click(open));
    await waitFor(() => expect(openLocalWorkspace).toHaveBeenCalledTimes(1));
    expect(openLocalWorkspace).toHaveBeenCalledWith();
    await waitFor(() => expect(open.disabled).toBe(false));
    expect(within(detail).queryByText(/could not be opened/)).toBeNull();

    openLocalWorkspace.mockResolvedValueOnce({ ok: false, error: "drive E: is not connected" });
    flush(() => fireEvent.click(open));
    await waitFor(() => expect(within(detail).getByText("drive E: is not connected")).toBeTruthy());
    // The quiet sentence leaves Change beside Open.
    expect(within(detail).getByRole("button", { name: "Change" })).toBeTruthy();
    await waitFor(() => expect(open.disabled).toBe(false));

    // A refusal without a sentence falls back to the calm generic hint.
    openLocalWorkspace.mockResolvedValueOnce({ ok: false });
    flush(() => fireEvent.click(open));
    await waitFor(() =>
      expect(
        within(detail).getByText(
          "The folder could not be opened. Open it from your file manager instead.",
        ),
      ).toBeTruthy(),
    );
  });

  it("shows Open only when the desktop shell can open this machine's folder", async () => {
    // No desktop shell: a browser tab shows Change only.
    const browser = renderSection({ computers: [localComputer()] });
    const browserDetail = openDetail(browser, "Work");
    openAdvanced(browserDetail);
    expect(within(browserDetail).queryByRole("button", { name: "Open" })).toBeNull();
    cleanup();

    // Another paired Computer is not this machine.
    const otherId = vi.fn(async () => "p9");
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({
        localComputerId: otherId,
        openLocalWorkspace: async () => ({ ok: true }),
      }),
    });
    const other = renderSection({ computers: [localComputer()] });
    const otherDetail = openDetail(other, "Work");
    openAdvanced(otherDetail);
    await waitFor(() => expect(otherId).toHaveBeenCalled());
    expect(within(otherDetail).queryByRole("button", { name: "Open" })).toBeNull();
    cleanup();

    // An older shell knows the id but has no action to open the folder.
    const oldId = vi.fn(async () => "c1");
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ localComputerId: oldId }),
    });
    const old = renderSection({ computers: [localComputer()] });
    const oldDetail = openDetail(old, "Work");
    openAdvanced(oldDetail);
    await waitFor(() => expect(oldId).toHaveBeenCalled());
    expect(within(oldDetail).queryByRole("button", { name: "Open" })).toBeNull();
  });

  it("keeps the working directory to a Local Computer's owner", () => {
    const otherOwner = renderSection({
      computers: [localComputer({ owner: "u2" })],
    });
    expect(
      within(openDetail(otherOwner, "Work")).queryByRole("heading", { name: "Working directory" }),
    ).toBeNull();
    cleanup();

    const hosted = renderSection({ computers: [makeComputer()] });
    const hostedDetail = openDetail(hosted, "Work");
    openAdvanced(hostedDetail);
    expect(hostedDetail.querySelector('input[name="computer_workspace"]')).toBeNull();
    expect(within(hostedDetail).queryByRole("heading", { name: "Working directory" })).toBeNull();
    cleanup();

    const ssh = renderSection({ computers: [sshComputer()] });
    const sshDetail = openDetail(ssh, "Build");
    openAdvanced(sshDetail);
    expect(sshDetail.querySelector('input[name="computer_workspace"]')).toBeNull();
    expect(within(sshDetail).queryByRole("heading", { name: "Working directory" })).toBeNull();
  });

  function mountChange(detail: HTMLElement) {
    if (!detail.querySelector(".computer-advanced")) return;
    const open = detail.querySelector<HTMLDetailsElement>(".computer-advanced");
    if (open && !open.open) openAdvanced(detail);
    press(within(detail).getByRole("button", { name: "Change" }));
  }
});

// A Hosted Computer's screen size belongs to its detail page: Standard is
// 1280×800 and HD is 1920×1080, and every Bot on the Computer shares it.
describe("ComputersSection screen size", () => {
  function screenSizeGroup(detail: HTMLElement): HTMLElement {
    return within(detail).getByRole("group", { name: "Screen size" });
  }

  function pressedSize(detail: HTMLElement): string | undefined {
    return [...screenSizeGroup(detail).querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.getAttribute("aria-pressed") === "true",
    )?.textContent;
  }

  it("shows the recorded size, and Standard while none was chosen", () => {
    const recorded = renderSection({
      computers: [makeComputer({ screen_geometry: "hd" })],
    });
    expect(pressedSize(openDetail(recorded, "Work"))).toContain("1920×1080");
    cleanup();

    const unchosen = renderSection({ computers: [makeComputer()] });
    expect(pressedSize(openDetail(unchosen, "Work"))).toContain("1280×800");
  });

  it("writes the chosen size and keeps the confirmed value", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([
      makeComputer({ screen_geometry: "standard" }),
    ]);
    let finish = () => {};
    const onSetScreenGeometry = vi.fn(
      (computer: Computer, geometry: ScreenGeometry) =>
        new Promise<boolean>((resolve) => {
          finish = () => {
            setComputers((current) =>
              current.map((known) =>
                known.id === computer.id ? { ...known, screen_geometry: geometry } : known,
              ),
            );
            resolve(true);
          };
        }),
    );
    const onNote = vi.fn();
    const props = defaults({ onSetScreenGeometry, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Work");

    press(within(screenSizeGroup(detail)).getByRole("button", { name: "HD · 1920×1080" }));
    expect(onSetScreenGeometry).toHaveBeenCalledWith(expect.objectContaining({ id: "c1" }), "hd");
    // While the write waits, the control shows the chosen tier.
    await waitFor(() => expect(pressedSize(detail)).toContain("1920×1080"));
    finish();
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.screen.saved"));
    expect(pressedSize(detail)).toContain("1920×1080");
  });

  it("puts the control back when the Space refuses the write", async () => {
    const onSetScreenGeometry = vi.fn(async () => false);
    const onNote = vi.fn();
    const view = renderSection({
      computers: [makeComputer({ screen_geometry: "standard" })],
      onSetScreenGeometry,
      onNote,
    });
    const detail = openDetail(view, "Work");

    press(within(screenSizeGroup(detail)).getByRole("button", { name: "HD · 1920×1080" }));
    await waitFor(() => expect(onSetScreenGeometry).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(pressedSize(detail)).toContain("1280×800"));
    expect(onNote).not.toHaveBeenCalledWith("settings.computers.screen.saved");
  });

  it("disables the size control while the Computer is offline and says why", () => {
    const view = renderSection({
      computers: [makeComputer({ online: false, screen_geometry: "standard" })],
    });
    const detail = openDetail(view, "Work");
    const group = screenSizeGroup(detail);
    const buttons = [...group.querySelectorAll<HTMLButtonElement>("button")];
    expect(buttons.length).toBe(2);
    expect(buttons.every((button) => button.disabled)).toBe(true);
    expect(detail.textContent).toContain(
      "This Computer is offline. Wake it before changing its screen size.",
    );
  });

  it("shows the control only where the Computer actually offers a Screen", () => {
    const local = renderSection({
      computers: [makeComputer({ kind: "local", name: "Laptop", screen: false })],
    });
    expect(
      within(openDetail(local, "Laptop")).queryByRole("group", { name: "Screen size" }),
    ).toBeNull();
    cleanup();

    const ssh = renderSection({ computers: [sshComputer()] });
    expect(
      within(openDetail(ssh, "Build")).queryByRole("group", { name: "Screen size" }),
    ).toBeNull();
    cleanup();

    // A process-local Hosted Computer has no Screen, so it has no size to set.
    const processLocal = renderSection({
      computers: [makeComputer({ name: "Local Hosted", screen: false })],
    });
    expect(
      within(openDetail(processLocal, "Local Hosted")).queryByRole("group", {
        name: "Screen size",
      }),
    ).toBeNull();
    cleanup();

    // The worker-backed Default Computer has a Screen and can be resized.
    const space = renderSection({
      computers: [
        makeComputer({ name: "Default Computer", space: true, sharing: "shared", screen: true }),
      ],
    });
    expect(
      within(openDetail(space, "Default Computer")).getByRole("group", { name: "Screen size" }),
    ).toBeTruthy();
    cleanup();

    const hosted = renderSection({ computers: [makeComputer({ name: "Work", screen: true })] });
    expect(
      within(openDetail(hosted, "Work")).getByRole("group", { name: "Screen size" }),
    ).toBeTruthy();
  });

  it("writes the Default Computer's size while keeping it shared", async () => {
    const onSetScreenGeometry = vi.fn(async () => true);
    const view = renderSection({
      computers: [
        makeComputer({ name: "Default Computer", space: true, sharing: "shared", screen: true }),
      ],
      onSetScreenGeometry,
    });
    const detail = openDetail(view, "Default Computer");
    press(within(screenSizeGroup(detail)).getByRole("button", { name: "HD · 1920×1080" }));
    await waitFor(() =>
      expect(onSetScreenGeometry).toHaveBeenCalledWith(
        expect.objectContaining({ name: "Default Computer", sharing: "shared" }),
        "hd",
      ),
    );
  });
});

describe("ComputersSection transient detail state", () => {
  const localComputer = (overrides: Partial<Computer> = {}) =>
    makeComputer({
      kind: "local",
      name: "Work",
      screen: false,
      sandboxed: false,
      ...overrides,
    });

  it("keeps the workspace draft, refusal error, and permission feedback across a list refresh", async () => {
    const machine = localComputer({
      working_dir: "/workspace/work",
      permissions: [{ kind: "accessibility", state: "denied" }],
    });
    const [computers, setComputers] = createSignal<Computer[]>([machine]);
    const onSetWorkspace = vi.fn(async () => ({
      ok: false as const,
      error: new ProtocolError("invalid_argument", "a working directory cannot contain `..`"),
    }));
    const onRequestPermission = vi.fn(async () => "opened the permission guide");
    const props = defaults({ onSetWorkspace, onRequestPermission });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detailNow = () => {
      const found = view.container.querySelector<HTMLElement>(".computers-detail");
      if (!found) throw new Error("no Computer detail");
      return found;
    };

    openDetail(view, "Work");
    press(within(detailNow()).getByRole("button", { name: /Device permissions/ }));
    press(
      within(detailNow()).getAllByRole("button", {
        name: "Request permission",
      })[0] as HTMLButtonElement,
    );
    await waitFor(() => expect(detailNow().textContent).toContain("opened the permission guide"));

    openAdvanced(detailNow());
    press(within(detailNow()).getByRole("button", { name: "Change" }));
    const input = detailNow().querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    flush(() => fireEvent.input(input, { target: { value: "/work/../etc" } }));
    press(within(detailNow()).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(within(detailNow()).getByRole("alert").textContent).toBe(
        "a working directory cannot contain `..`",
      ),
    );

    // A list refresh creates fresh Computer objects with the same id; the
    // section-level draft, refusal, and permission feedback must survive it.
    flush(() => setComputers([{ ...machine }]));
    expect(
      detailNow().querySelector<HTMLInputElement>('input[name="computer_workspace"]')?.value,
    ).toBe("/work/../etc");
    expect(within(detailNow()).getByRole("alert").textContent).toBe(
      "a working directory cannot contain `..`",
    );
    expect(detailNow().textContent).toContain("opened the permission guide");
  });

  it("keeps an in-flight execution policy write across a list refresh", async () => {
    const machine = localComputer({ execution_policy: "ask_first" });
    const [computers, setComputers] = createSignal<Computer[]>([machine]);
    let finish = () => {};
    const onSetExecutionPolicy = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          finish = () => resolve(true);
        }),
    );
    const onNote = vi.fn();
    const props = defaults({ onSetExecutionPolicy, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detailNow = () => {
      const found = view.container.querySelector<HTMLElement>(".computers-detail");
      if (!found) throw new Error("no Computer detail");
      return found;
    };
    const checkedPolicy = () =>
      [
        ...detailNow().querySelectorAll<HTMLInputElement>(
          'input[name^="computer_execution_policy_"]',
        ),
      ].find((input) => input.checked)?.value;

    openDetail(view, "Work");
    openPolicy(detailNow());
    press(within(detailNow()).getByRole("radio", { name: /Run directly/ }));
    expect(onSetExecutionPolicy).toHaveBeenCalledTimes(1);
    expect(checkedPolicy()).toBe("allow");

    flush(() => setComputers([{ ...machine }]));
    expect(checkedPolicy()).toBe("allow");

    finish();
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.policy.saved"));
  });

  it("keeps an in-flight screen size write across a list refresh", async () => {
    const machine = makeComputer({ screen_geometry: "standard" });
    const [computers, setComputers] = createSignal<Computer[]>([machine]);
    let finish = () => {};
    const onSetScreenGeometry = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          finish = () => resolve(true);
        }),
    );
    const onNote = vi.fn();
    const props = defaults({ onSetScreenGeometry, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detailNow = () => {
      const found = view.container.querySelector<HTMLElement>(".computers-detail");
      if (!found) throw new Error("no Computer detail");
      return found;
    };
    const pressedSize = () =>
      [...detailNow().querySelectorAll<HTMLButtonElement>("button")].find(
        (button) => button.getAttribute("aria-pressed") === "true",
      )?.textContent;

    openDetail(view, "Work");
    press(within(detailNow()).getByRole("button", { name: "HD · 1920×1080" }));
    expect(onSetScreenGeometry).toHaveBeenCalledTimes(1);
    expect(pressedSize()).toContain("1920×1080");

    flush(() => setComputers([{ ...machine }]));
    expect(pressedSize()).toContain("1920×1080");

    finish();
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.screen.saved"));
  });

  it("clears workspace draft, error, and permission feedback when selecting another Computer", async () => {
    const work = localComputer({
      id: "c1",
      name: "Work",
      working_dir: "/workspace/work",
      permissions: [{ kind: "accessibility", state: "denied" }],
    });
    const studio = localComputer({ id: "c2", name: "Studio", working_dir: "/workspace/studio" });
    const onSetWorkspace = vi.fn(async () => ({
      ok: false as const,
      error: new ProtocolError("invalid_argument", "a working directory cannot contain `..`"),
    }));
    const onRequestPermission = vi.fn(async () => "opened the permission guide");
    const view = renderSection({
      computers: [work, studio],
      onSetWorkspace,
      onRequestPermission,
    });
    const detailNow = () => {
      const found = view.container.querySelector<HTMLElement>(".computers-detail");
      if (!found) throw new Error("no Computer detail");
      return found;
    };

    openDetail(view, "Work");
    press(within(detailNow()).getByRole("button", { name: /Device permissions/ }));
    press(
      within(detailNow()).getAllByRole("button", {
        name: "Request permission",
      })[0] as HTMLButtonElement,
    );
    await waitFor(() => expect(detailNow().textContent).toContain("opened the permission guide"));
    openAdvanced(detailNow());
    press(within(detailNow()).getByRole("button", { name: "Change" }));
    const input = detailNow().querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    flush(() => fireEvent.input(input, { target: { value: "/work/../etc" } }));
    press(within(detailNow()).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(within(detailNow()).getByRole("alert").textContent).toBe(
        "a working directory cannot contain `..`",
      ),
    );

    openDetail(view, "Studio");
    openDetail(view, "Work");
    expect(detailNow().querySelector('input[name="computer_workspace"]')).toBeNull();
    expect(within(detailNow()).queryByRole("alert")).toBeNull();
    expect(detailNow().textContent).not.toContain("opened the permission guide");
  });
});

// A list refresh replaces the Computer objects in the model. The open detail
// page owns its DOM, focus, and folded regions, so it must follow the
// refreshed record in place instead of remounting the whole page.
describe("ComputersSection detail identity", () => {
  it("keeps the detail and an open Details fold mounted when the Computer is replaced", () => {
    const [computers, setComputers] = createSignal<Computer[]>([
      makeComputer({ kind: "hosted", name: "Work", working_dir: "/srv/one" }),
    ]);
    const props = defaults({});
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Work");
    const summary = detail.querySelector<HTMLElement>(".computer-advanced > summary");
    if (!summary) throw new Error("no Advanced fold");
    press(summary);
    const disclosure = detail.querySelector<HTMLDetailsElement>(".computer-advanced");
    if (!disclosure) throw new Error("no Details disclosure");
    expect(disclosure.open).toBe(true);
    expect(detail.textContent).toContain("/srv/one");

    setComputers([
      makeComputer({
        kind: "hosted",
        name: "Renamed Work",
        online: false,
        working_dir: "/srv/two",
      }),
    ]);
    flush();

    expect(view.container.querySelector(".computers-detail")).toBe(detail);
    expect(disclosure.isConnected).toBe(true);
    expect(disclosure.open).toBe(true);
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    expect(detail.querySelector(".computers-detail__name")?.textContent).toBe("Renamed Work");
    expect(detail.textContent).toContain("/srv/two");
    expect(detail.textContent).not.toContain("/srv/one");
  });

  it("keeps the focused workspace editor mounted when the Computer is replaced", () => {
    const local = (overrides: Partial<Computer> = {}) =>
      makeComputer({
        kind: "local",
        name: "Work",
        screen: false,
        sandboxed: false,
        working_dir: "/workspace/first",
        ...overrides,
      });
    const [computers, setComputers] = createSignal<Computer[]>([local()]);
    const props = defaults({});
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    press(within(detail).getByRole("button", { name: "Change" }));
    const input = detail.querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    input.focus();
    expect(document.activeElement).toBe(input);

    setComputers([local({ online: false, working_dir: "/workspace/second" })]);
    flush();

    expect(view.container.querySelector(".computers-detail")).toBe(detail);
    expect(detail.querySelector('input[name="computer_workspace"]')).toBe(input);
    expect(input.isConnected).toBe(true);
    expect(document.activeElement).toBe(input);
    expect(detail.textContent).toContain("You can change this when the computer is online.");

    press(within(detail).getByRole("button", { name: "Cancel" }));
    expect(detail.querySelector(".computer-working-dir__path")?.textContent).toBe(
      "/workspace/second",
    );
  });

  it("reconnects an offline Hosted thisComputer via retryLocalComputer without re-pairing", async () => {
    const retryLocalComputer = vi.fn(async () => ({ ok: true }));
    const pairLocalComputer = vi.fn(async () => ({ ok: true, code: "UNUSED" }));
    const bridge = desktopBridge({
      isLocalSpace: false,
      localComputerId: async () => "p-hosted",
      retryLocalComputer,
      pairLocalComputer,
    });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const offlineHosted = makeComputer({
      id: "p-hosted",
      kind: "local",
      name: "Work Mac",
      online: false,
      paired: true,
      owner: "u1",
    });
    const view = renderSection({ computers: [offlineHosted] });
    const detail = openDetail(view, "Work Mac");
    const reconnect = await within(detail).findByRole("button", {
      name: "Reconnect this computer",
    });
    press(reconnect);
    await waitFor(() => expect(retryLocalComputer).toHaveBeenCalledTimes(1));
    expect(pairLocalComputer).not.toHaveBeenCalled();
  });
});
