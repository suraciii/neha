// Shared harness and fixtures for ComputersSection unit tests.
import { cleanup, fireEvent, render, within } from "@solidjs/testing-library";
import { type ComponentProps, flush } from "solid-js";
import { afterEach, beforeEach, vi } from "vitest";
import type { Account, Bot, Computer, DeploymentConfig } from "@/shared/api";
import type { LocalComputerState } from "@/shared/desktop";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import { botUsageOf } from "@/test/builders";
import type { DesktopCapability } from "../../model/store";
import ComputersSection from "./ComputersSection";
import { createComputersSectionState } from "./sectionState";

export const client = { userAgent: "" };

export const MAC_SAFARI =
  "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15";

export type Props = ComponentProps<typeof ComputersSection>;
export type Command = "onRevoke" | "onReset" | "onDelete" | "onStop";

export const capability: DesktopCapability = {
  hosted_computers: true,
  limit: 3,
  used: 1,
  space_limit: 5,
  space_used: 1,
  always_on: false,
};

export const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };

export const bot: Bot = {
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

export function makeComputer(overrides: Partial<Computer> = {}): Computer {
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

export function sshComputer(overrides: Partial<Computer> = {}): Computer {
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

export function defaults(overrides: Partial<Props> = {}): Props {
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
    onSetBackgroundLimit: async () => ({ ok: true }),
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
export function deploymentWith(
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

export function renderSection(overrides: Partial<Props> = {}) {
  const props = defaults(overrides);
  const view = render(() => <ComputersSection {...props} />);
  return { ...view, props };
}

export function press(element: Element) {
  fireEvent.click(element);
  flush();
}

export function openAdvanced(detail: HTMLElement) {
  const summary = detail.querySelector<HTMLElement>(".computer-advanced > summary");
  if (!summary) throw new Error("no Advanced fold");
  press(summary);
}

// The execution policy states its confirmed value on one row and shows the
// choice list only when the reader opens it.
export function openPolicy(detail: HTMLElement) {
  const summary = detail.querySelector<HTMLElement>("details.computer-policy > summary");
  if (!summary) throw new Error("no execution-policy fold");
  press(summary);
}

export function openDetail(view: { container: HTMLElement }, name: string) {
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

export function backToList(view: { container: HTMLElement }) {
  const back = view.container.querySelector<HTMLButtonElement>(".settings__back");
  if (!back) throw new Error("no detail Back control");
  press(back);
}

export function rowMenu(view: { container: HTMLElement }, name: string) {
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

export function menuItem(_view: { container: HTMLElement }, name: string) {
  const menu = document.querySelector<HTMLElement>(".action-menu");
  if (!menu) throw new Error("no action menu");
  return within(menu).getByRole<HTMLButtonElement>("menuitem", { name });
}

// Adding a Computer is one page inside the section: the header action opens
// the choice, and the choice opens only the form it needs.
export type SectionQueries = Pick<ReturnType<typeof renderSection>, "getByRole">;

export function openAdd(view: SectionQueries) {
  press(view.getByRole("button", { name: "Add your own computer" }));
}

export function chooseAdd(view: SectionQueries, name: string) {
  openAdd(view);
  press(view.getByRole("button", { name }));
}

export function openHostedAdd(view: SectionQueries) {
  chooseAdd(view, "Create a Hosted Computer");
}

export function openPairAdd(view: SectionQueries) {
  chooseAdd(view, "Pair via command line");
}

export function openSshAdd(view: SectionQueries) {
  chooseAdd(view, "Connect over SSH");
}

export function beginRename(view: { container: HTMLElement }, name: string) {
  rowMenu(view, name);
  press(menuItem(view, `Rename ${name}`));
}

export function expandBot(view: SectionQueries, name: string) {
  press(view.getByRole("button", { name: `Show what ${name} can access` }));
}

export function deferred<T>() {
  let resolve: ((value: T) => void) | undefined;
  const promise = new Promise<T>((finish) => {
    resolve = finish;
  });
  return { promise, resolve: (value: T) => resolve?.(value) };
}

export function desktopBridge(overrides: Record<string, unknown> = {}) {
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

export const destructiveCases: Array<{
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

export function useComputersSectionHooks() {
  beforeEach(() => {
    client.userAgent = "";
    setLocale("en-US");
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    localStorage.clear();
    Reflect.deleteProperty(navigator, "clipboard");
    Reflect.deleteProperty(window, "nehaDesktop");
    vi.restoreAllMocks();
  });
}
