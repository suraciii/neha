// The dialog is the real entry point for the extracted sections. These tests
// pin the state lifetime and message precedence that a module split can change
// without changing any one section's markup.

import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { type ComponentProps, createSignal, createStore, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  Bot,
  Commands,
  Computer,
  DeploymentConfig,
  LabFlagView,
  Model,
  Provider,
  Session,
  SpaceLimitsView,
  SpaceMember,
  User,
  WebSearchSettingsView,
} from "@/shared/api";
import type { CompanionSettings } from "@/shared/desktop";
import { ApiError, api } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import { botUsageOf } from "@/test/builders";
import {
  clearPreferencesAnchorRequest,
  requestPreferencesAnchor,
  type SettingsSection,
} from "../model/route";
import type { AdminComputer } from "../model/store";
import SettingsDialog, {
  type SettingsDialogActions,
  type SettingsDialogState,
} from "./SettingsDialog";
import type { CompanionSettingsController } from "./settings/companionSettings";
import { createDevicePushSetting } from "./settings/DevicePushSetting";

type Props = ComponentProps<typeof SettingsDialog>;
type DialogOverrides = Omit<Partial<Props>, "state" | "actions"> & {
  state?: Partial<SettingsDialogState>;
  actions?: Partial<SettingsDialogActions>;
};

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const users: User[] = [
  { ...account, authenticator: false },
  { id: "u2", display_name: "Grace", role: "member", authenticator: false },
];
const members: SpaceMember[] = users.map((user, index) => ({
  local_user_id: user.id,
  account_id: `a${index + 1}`,
  email: null,
  username: user.display_name.toLowerCase(),
  display_name: user.display_name,
  role: user.role,
  joined_at: 0,
  is_owner: user.role === "owner",
  is_operator: user.role === "owner",
  has_authenticator: user.authenticator,
}));
type TestDeployment = DeploymentConfig & { direct_invitations?: boolean };

const deployment: TestDeployment = {
  initialized: true,
  ux_mode: "single",
  address_mode: "single_origin",
  require_email: false,
  email_delivery: false,
  email_otp_enabled: false,
  registration_mode: "invite_only",
  default_space_quota: 0,
  passkey_enabled: false,
  default_space_id: "s1",
  root_origin: window.location.origin,
  domain: "neha.test",
  password_login: true,
  external_providers: [],
  account: null,
  direct_invitations: false,
};
const bot: Bot = {
  id: "b1",
  owner: "u1",
  access: { kind: "owner_only" },
  manage_bots: false,
  name: "Nova",
  computer: "c1",
  chat: "chat1",
  created: "2026-01-01T00:00:00Z",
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
const computer = {
  id: "c1",
  owner: "u1",
  kind: "hosted",
  online: true,
  working_dir: "/workspace/nova",
  name: "Nova's Computer",
  sharing: "exclusive",
  space: false,
  screen: false,
  app_control: false,
  permissions: [],
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: true,
  supports_cwd: true,
  path_style: "posix",
  sandboxed: true,
} satisfies Computer;
const adminComputer: AdminComputer = {
  id: "admin-c1",
  owner: "u2",
  owner_name: "Grace",
  name: "Grace Box",
  space: false,
  online: true,
  screen: true,
  asleep: false,
  starting: false,
  bots: [],
};
const sessions: Session[] = [
  {
    id: "s1",
    kind: "browser",
    name: "This browser",
    createdAt: 1_700_000_000_000_000,
    lastSeen: 1_700_000_001_000_000,
    current: true,
  },
];

const invitation = {
  id: "i1",
  label: "For Grace",
  created_at: Date.parse("2026-01-01T00:00:00Z") * 1_000,
  expires_at: Date.parse("2026-01-08T00:00:00Z") * 1_000,
  status: "pending" as const,
  max_uses: 0,
  use_count: 0,
};

function defaults(): Props {
  return {
    state: {
      account,
      deployment,
      providers: [],
      models: [],
      computers: [computer],
      bots: [bot],
      vendors: [],
      catalog: null,
      users,
      members,
      invitations: [],
      spaceSettingsLoaded: true,
      computersCapability: {
        hosted_computers: true,
        limit: 2,
        used: 1,
        space_limit: 3,
        space_used: 1,
        always_on: false,
      },
      adminComputers: [],
      computersStatus: "ready",
      adminComputersStatus: "ready",
      catalogLoadStatus: "ready",
      usersStatus: "ready",
      providersStatus: "ready",
      policiesStatus: "ready",
      invitationsStatus: "ready",
      sessions,
      sessionsStatus: "ready",
      spaceMuted: false,
      inFlightMode: "steer",
      approvalMode: "standard",
      autoReviewAvailable: null,
      reviewModelConfigured: null,
      spaceLimits: null,
      reviewModelEffective: null,
      approvalExceptions: [],
      rules: [],
      rulesStatus: "ready",
      busy: false,
      error: null,
    },
    actions: {
      onSpaceMuted: async () => true,
      onInFlightMode: async () => true,
      onApprovalMode: async () => true,
      onReviewModel: async () => true,
      onAddException: async () => true,
      onRemoveException: async () => true,
      onToggleException: async () => true,
      onRefreshRules: async () => {},
      onRemoveRules: async () => true,
      onAddRule: async () => true,
      onClose: () => {},
      requestAccountFocus: () => {},
      onCreate: async () => true,
      onRename: async () => true,
      onSetDesktopQuotas: async () => true,
      onSetSpaceLimits: async () => ({ ok: true, activeAboveLimit: false }),
      onStopAdminComputer: async () => true,
      onRefreshComputers: async () => {},
      onRefreshAdminComputers: async () => {},
      onRefreshCatalog: async () => {},
      onRefreshPeople: async () => {},
      onRefreshProviders: async () => {},
      onRefreshPolicies: async () => {},
      onRefreshInvitations: async () => {},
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
      onAdd: async () => null,
      onRevoke: async () => true,
      onGrantBot: async () => true,
      onRevokeBotGrant: async () => true,
      onProbeSsh: async () => null,
      onCreateSsh: async () => true,
      onUpdateSsh: async () => true,
      onCreatePairToken: async () => null,
      onStartSshUpgrade: async () => null,
      onSshUpgradeStatus: async () => null,
      onConnect: async () => true,
      onProvider: async () => true,
      onRefresh: async () => "endpoint" as const,
      onProviderTest: async () => ({ ok: true, status: "ok", latency_ms: 1 }),
      onProviderTestDraft: async () => ({ ok: true, status: "ok", latency_ms: 1 }),
      onRemove: async () => true,
      onDefault: async () => true,
      onSet: async () => true,
      onResetModel: async () => true,
      onPreviewProvider: async () => {
        throw new Error("no preview");
      },
      onCatalog: async () => true,
      onInvite: async () => null,
      onRevokeInvitation: async () => true,
      onSetRole: async () => true,
      onTransfer: async () => true,
      onAllowPersonalProviders: async () => true,
      onRemoveImpact: async () => null,
      onRemoveMember: async () => false,
      onLeaveImpact: async () => null,
      onLeave: async () => false,
      onLeaveSpace: () => {},
      onAuthenticatorStart: async () => null,
      onAuthenticatorConfirm: async () => true,
      onAuthenticatorRemove: async () => true,
      onRevokeSession: async () => true,
      onRevokeOtherSessions: async () => true,
      onRefreshSessions: async () => {},
      onSignOut: () => {},
      onSessionExpired: () => {},
      onEnterDeviceCode: () => {},
      onSignOutEverywhere: async () => true,
      onChangePassword: async () => true,
    },
    vaultPanel: () => null,
    section: null,
    onSection: () => {},
    mobile: false,
    devicePush: createDevicePushSetting(),
  };
}

function mergeState(
  base: SettingsDialogState,
  overrides: Partial<SettingsDialogState>,
): SettingsDialogState {
  return Object.defineProperties(
    {},
    {
      ...Object.getOwnPropertyDescriptors(base),
      ...Object.getOwnPropertyDescriptors(overrides),
    },
  ) as SettingsDialogState;
}

function renderDialog(section: SettingsSection, overrides: DialogOverrides = {}) {
  const [current, setCurrent] = createSignal<SettingsSection | null>(section);
  const base = defaults();
  const state = mergeState(base.state, overrides.state ?? {});
  const actions = { ...base.actions, ...overrides.actions };
  const props = {
    ...base,
    ...overrides,
    state,
    actions,
  };
  const view = render(() => (
    <SettingsDialog {...props} section={current()} onSection={setCurrent} />
  ));
  return {
    ...view,
    open(next: SettingsSection) {
      const item = view.baseElement.querySelector<HTMLButtonElement>(
        `.settings__item[data-section="${next}"]`,
      );
      if (!item) throw new Error(`no Settings row for ${next}`);
      fireEvent.click(item);
      flush();
    },
  };
}

// The Models pane carries the Space's personal Provider policy; this opens it
// with a status the test can move so a reread's phases can be observed.
function renderModelPolicies() {
  const [status, setStatus] = createSignal<Props["state"]["policiesStatus"]>("ready");
  const props = defaults();
  const state = mergeState(props.state, {
    get policiesStatus() {
      return status();
    },
  });
  const view = render(() => <SettingsDialog {...props} state={state} section="models" />);
  return { ...view, setStatus };
}

function field(container: HTMLElement, name: string): HTMLInputElement {
  const input = container.querySelector<HTMLInputElement>(`[name="${name}"]`);
  if (!input) throw new Error(`no field ${name}`);
  return input;
}

function button(container: HTMLElement, label: string): HTMLButtonElement {
  const control = Array.from(container.querySelectorAll<HTMLButtonElement>("button")).find(
    (candidate) =>
      candidate.textContent?.trim() === label ||
      candidate.getAttribute("aria-label")?.trim() === label,
  );
  if (!control) throw new Error(`no button ${label}`);
  return control;
}

function type(input: HTMLInputElement, value: string) {
  fireEvent.input(input, { target: { value } });
  flush();
}

function back(container: HTMLElement) {
  const control = container.querySelector<HTMLButtonElement>(".settings__back");
  if (!control) throw new Error("no Settings Back control");
  fireEvent.click(control);
  flush();
}

function element<T extends Element>(root: ParentNode, selector: string): T {
  const found = root.querySelector<T>(selector);
  if (!found) throw new Error(`no element ${selector}`);
  return found;
}

beforeEach(() => {
  setLocale("en-US");
  vi.spyOn(api, "passkeys").mockResolvedValue([]);
  vi.spyOn(api, "hostMe").mockRejectedValue(new ApiError(404, "not_found", "not found"));
  vi.spyOn(api, "identities").mockResolvedValue({ identities: [] });
});

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  vi.restoreAllMocks();
});

describe("SettingsDialog section boundaries", () => {
  it("expands the concurrency fold when a one-shot Preferences anchor request arrives", async () => {
    clearPreferencesAnchorRequest();
    const limits: SpaceLimitsView = {
      max_concurrent_runs_per_bot: {
        value: 3,
        default: 3,
        ceiling: 64,
        source: "default",
        clamped: false,
      },
      max_concurrent_subagents: {
        value: 4,
        default: 4,
        ceiling: 64,
        source: "default",
        clamped: false,
      },
      automations_concurrent: {
        value: 3,
        default: 3,
        ceiling: 100,
        source: "default",
        clamped: false,
      },
    };
    try {
      const view = renderDialog("preferences", { state: { spaceLimits: limits } });
      flush(() => requestPreferencesAnchor("concurrency"));
      const summary = (await screen.findByText("Concurrency limits")).closest("summary");
      await waitFor(() => expect(summary?.getAttribute("aria-expanded")).toBe("true"));
      expect(screen.getByRole("button", { name: "Change" })).toBeTruthy();

      // Collapsing the fold and requesting the same anchor again expands it.
      if (!summary) throw new Error("no concurrency summary");
      flush(() => fireEvent.click(summary));
      await waitFor(() => expect(summary.getAttribute("aria-expanded")).toBe("false"));
      flush(() => requestPreferencesAnchor("concurrency"));
      await waitFor(() => expect(summary.getAttribute("aria-expanded")).toBe("true"));
    } finally {
      clearPreferencesAnchorRequest();
    }
  });

  it("keeps Invitations inside Members in a Hosted Space", () => {
    const view = renderDialog("members", {
      state: {
        deployment: { ...deployment, ux_mode: "multi", address_mode: "subdomain" },
        invitations: [invitation],
      },
    });

    expect(view.baseElement.querySelector('[data-section="invitations"]')).toBeNull();
    expect(view.baseElement.querySelector('[data-section="members"]')).toBeTruthy();
    expect(view.baseElement.querySelector(".settings-section__title")?.textContent).toBe("Members");
    expect(view.baseElement.querySelector('[aria-label="Invitations"]')).toBeTruthy();
  });

  it("hides Space Computers when the Space runs no Hosted Computers", () => {
    const view = renderDialog("preferences", {
      state: {
        computersCapability: {
          hosted_computers: false,
          limit: 0,
          used: 0,
          space_limit: 0,
          space_used: 0,
          always_on: false,
        },
        adminComputers: [],
      },
    });

    expect(view.baseElement.querySelector('[data-section="space-computers"]')).toBeNull();
  });

  it("keeps management controls hidden while the deployment is unknown", () => {
    const view = renderDialog("members", {
      state: {
        deployment: null,
        users: [users[0] as User, { ...(users[1] as User), authenticator: true }],
        invitations: [invitation],
      },
    });

    expect(view.baseElement.querySelector(".settings-section__title")?.textContent).toBe("Members");
    // Without the Deployment's own answer the invitation entry is not offered:
    // no list, no action, and the title does not promise invitations.
    expect(view.baseElement.querySelector('[aria-label="Invitations"]')).toBeNull();
    expect(screen.queryByRole("button", { name: "Invite member" })).toBeNull();
    expect(view.baseElement.querySelector(".settings__heading")?.textContent).toBe("Members");
    expect(view.baseElement.textContent).toContain("Grace");
    expect(view.baseElement.textContent).toContain("Member");
    expect(view.baseElement.textContent).not.toContain("Authenticator on");
    for (const name of ["Make Admin", "Transfer Space", "Reset Authenticator"]) {
      expect(screen.queryByRole("button", { name })).toBeNull();
    }
  });

  it("keeps the personal Provider policy writable for a Hosted Space Admin", async () => {
    const onAllowPersonalProviders = vi.fn(async () => true);
    const view = renderDialog("models", {
      state: {},
      actions: { onAllowPersonalProviders },
    });

    // Turning the policy on is one write; taking it away from every Member
    // asks first, and the native thumb never reports the unconfirmed change.
    const allow = field(view.baseElement, "allow_personal_providers");
    expect(allow.checked).toBe(true);
    flush(() => fireEvent.click(allow));
    expect(allow.checked).toBe(true);
    expect(onAllowPersonalProviders).not.toHaveBeenCalled();
    fireEvent.click(button(view.baseElement, "Disable personal models"));
    await waitFor(() => expect(onAllowPersonalProviders).toHaveBeenCalledWith(false));
  });

  it("keeps Hosted Account and security in the Console, not in Settings", () => {
    const view = renderDialog("account", {
      state: {
        deployment: {
          ...deployment,
          ux_mode: "multi",
          address_mode: "subdomain",
          root_origin: "https://neha.test",
        },
      },
    });

    // The Hosted Account row and pane are gone: one Console page owns them, and
    // a request for the old section lands on the first visible one.
    expect(view.baseElement.querySelector('[data-section="account"]')).toBeNull();
    expect(view.baseElement.querySelector(".settings__pane")?.getAttribute("aria-label")).toBe(
      "Preferences",
    );
    // A quiet footer link still leads to the page that owns it.
    const link = view.baseElement.querySelector<HTMLAnchorElement>(".settings__nav-link");
    expect(link?.getAttribute("href")).toBe("https://neha.test/console/account");
    expect(link?.textContent).toContain("Account & security in Console");
    expect(link?.hasAttribute("target")).toBe(false);
    expect(view.baseElement.querySelector('[name="current_password"]')).toBeNull();
    expect(api.passkeys).not.toHaveBeenCalled();
  });

  it("closes on backdrop press when idle and stays open while busy", () => {
    const onClose = vi.fn();
    const idle = renderDialog("members", { state: { busy: false }, actions: { onClose } });
    const idleLayer = idle.baseElement.querySelector<HTMLElement>(".dialog-layer");
    const idleDialog = idle.baseElement.querySelector<HTMLElement>(".dialog.settings");
    if (!idleLayer || !idleDialog) throw new Error("missing settings dialog layer");

    fireEvent.pointerDown(idleDialog);
    expect(onClose).not.toHaveBeenCalled();

    fireEvent.pointerDown(idleLayer);
    expect(onClose).toHaveBeenCalledTimes(1);

    cleanup();
    const busyClose = vi.fn();
    const busy = renderDialog("members", {
      state: { busy: true },
      actions: { onClose: busyClose },
    });
    const busyLayer = busy.baseElement.querySelector<HTMLElement>(".dialog-layer");
    if (!busyLayer) throw new Error("missing busy dialog layer");
    fireEvent.pointerDown(busyLayer);
    expect(busyClose).not.toHaveBeenCalled();
  });

  it("keeps the Account pane and inline management for a Local Deployment", () => {
    const view = renderDialog("account", {
      state: { deployment: { ...deployment, deployment_mode: "local" } },
    });

    expect(view.baseElement.querySelector('[data-section="account"]')).toBeTruthy();
    expect(view.baseElement.textContent).toContain("Ada · Space Owner");
    expect(screen.getByRole("button", { name: "Sign out this client" })).toBeTruthy();
    expect(view.baseElement.querySelector(".settings__nav-link")).toBeNull();
  });

  it("keeps the Models policy independent of unrelated write errors and retries its own read", async () => {
    const onRefreshPolicies = vi.fn(async () => {});
    const view = renderDialog("models", {
      state: { error: "An unrelated write failed." },
      actions: { onRefreshPolicies },
    });

    expect(field(view.baseElement, "allow_personal_providers").checked).toBe(true);
    expect(view.baseElement.textContent).not.toContain("This could not be read.");
    expect(() => button(view.baseElement, "Try again")).toThrow();

    view.open("members");
    view.open("models");
    expect(view.baseElement.querySelector(".dialog__error")?.textContent).toContain(
      "An unrelated write failed.",
    );
    expect(field(view.baseElement, "allow_personal_providers")).toBeTruthy();
    expect(onRefreshPolicies).not.toHaveBeenCalled();
  });

  it("keeps the review model picker inline in Approvals and omits the redundant Plugins entry", () => {
    const view = renderDialog("approvals", {
      state: {
        approvalMode: "auto",
        models: [
          {
            id: "m1",
            provider: "v1",
            name: "Atlas",
            display_name: "Atlas",
            tools: true,
            is_default: true,
            scope: "space",
          } as unknown as Model,
        ],
        providers: [
          {
            id: "v1",
            name: "Vendor",
            kind: "openai",
            base_url: "https://example.test",
            protocol: "chat_completions",
            models: [],
            has_key: true,
            enabled: true,
            scope: "space",
          } as unknown as Provider,
        ],
      },
    });
    expect(view.baseElement.querySelector("#permission-choice-review_model")).toBeTruthy();
    expect(view.baseElement.textContent).not.toContain("Plugins & tools");

    view.open("models");
    expect(view.baseElement.querySelector("#permission-choice-review_model")).toBeNull();
  });

  it("shows the policy read failure with a policies-only Retry", async () => {
    const onRefreshPolicies = vi.fn(async () => {});
    const onRefreshPeople = vi.fn(async () => {});
    const view = renderDialog("models", {
      state: { policiesStatus: "error", spaceSettingsLoaded: false },
      actions: { onRefreshPolicies, onRefreshPeople },
    });

    expect(view.baseElement.textContent).toContain("This could not be read.");
    expect(view.baseElement.querySelector(".settings-policies")?.textContent).not.toContain(
      "Loading…",
    );
    expect(view.baseElement.querySelector('[name="allow_personal_providers"]')).toBeNull();
    fireEvent.click(button(view.baseElement, "Try again"));
    expect(onRefreshPolicies).toHaveBeenCalledOnce();
    expect(onRefreshPeople).not.toHaveBeenCalled();
  });

  it.each(["idle", "loading"] as const)("waits for the policy read in %s", (status) => {
    const view = renderDialog("models", {
      state: { policiesStatus: status, spaceSettingsLoaded: false },
    });
    expect(view.baseElement.querySelector('[name="allow_personal_providers"]')).toBeNull();
    expect(view.baseElement.querySelector(".settings-policies .badge")?.textContent).toBe(
      "Loading…",
    );
  });

  it.each(["models", "members"] as const)(
    "lets %s retry its failed read while unrelated work is busy",
    (section) => {
      const onRefreshPolicies = vi.fn(async () => {});
      const onRefreshInvitations = vi.fn(async () => {});
      const view = renderDialog(section, {
        state: {
          busy: true,
          policiesStatus: "error",
          invitationsStatus: "error",
        },
        actions: { onRefreshPolicies, onRefreshInvitations },
      });

      const retry = button(view.baseElement, "Try again");
      expect(retry.disabled).toBe(false);
      fireEvent.click(retry);
      const expected = {
        models: onRefreshPolicies,
        members: onRefreshInvitations,
      }[section];
      expect(expected).toHaveBeenCalledOnce();
      for (const refresh of [onRefreshPolicies, onRefreshInvitations]) {
        if (refresh !== expected) expect(refresh).not.toHaveBeenCalled();
      }
    },
  );

  it("keeps the policy's last value read-only while a reread waits", () => {
    const view = renderModelPolicies();
    expect(field(view.baseElement, "allow_personal_providers").checked).toBe(true);

    flush(() => view.setStatus("loading"));
    expect(view.baseElement.querySelector('[name="allow_personal_providers"]')).toBeNull();
    expect(view.baseElement.querySelector(".settings-policies .badge")?.textContent).toBe("On");

    flush(() => view.setStatus("ready"));
    expect(field(view.baseElement, "allow_personal_providers").checked).toBe(true);
  });

  it("keeps the policy's last value after a failed reread", () => {
    const view = renderModelPolicies();

    flush(() => view.setStatus("error"));
    expect(view.baseElement.textContent).toContain("This could not be read.");
    expect(view.baseElement.querySelector('[name="allow_personal_providers"]')).toBeNull();
    expect(view.baseElement.querySelector(".settings-policies .badge")?.textContent).toBe("On");
    expect(button(view.baseElement, "Try again")).toBeTruthy();
  });

  it.each(["idle", "loading"] as const)("keeps Invitations waiting in %s", (status) => {
    const view = renderDialog("members", { state: { invitationsStatus: status } });
    const block = view.baseElement.querySelector('[aria-label="Invitations"]');
    expect(block?.querySelector(".rows__empty")?.textContent).toBe("Loading…");
    expect(block?.querySelector(".rows")).toBeNull();
    expect(block?.textContent).not.toContain("No pending invitations.");
  });

  it("separates Invitations' failed read from its ready empty state", () => {
    const failed = renderDialog("members", { state: { invitationsStatus: "error" } });
    const failedBlock = failed.baseElement.querySelector('[aria-label="Invitations"]');
    expect(failedBlock?.textContent).toContain("This could not be read.");
    expect(failedBlock?.textContent).not.toContain("No pending invitations.");
    expect(failedBlock?.querySelector(".rows")).toBeNull();
    failed.unmount();

    const ready = renderDialog("members", { state: { invitationsStatus: "ready" } });
    // A ready list with no pending links draws no empty invitation segment;
    // the Invite action stays on the header.
    expect(ready.baseElement.querySelector('[aria-label="Invitations"]')).toBeNull();
    expect(ready.baseElement.textContent).not.toContain("No pending invitations.");
    expect(button(ready.baseElement, "Invite member")).toBeTruthy();
  });

  it("retries only Invitations and keeps ready rows in a rows list", async () => {
    const onRefreshInvitations = vi.fn(async () => {});
    const onRefreshPeople = vi.fn(async () => {});
    const failed = renderDialog("members", {
      state: { invitations: [invitation], invitationsStatus: "error" },
      actions: { onRefreshInvitations, onRefreshPeople },
    });
    const failedBlock = failed.baseElement.querySelector<HTMLElement>('[aria-label="Invitations"]');
    expect(failedBlock?.querySelector(".rows .row")?.textContent).toContain("For Grace");
    expect(failedBlock?.textContent).not.toContain("No pending invitations.");
    fireEvent.click(button(failedBlock as HTMLElement, "Try again"));
    expect(onRefreshInvitations).toHaveBeenCalledOnce();
    expect(onRefreshPeople).not.toHaveBeenCalled();
    failed.unmount();

    const ready = renderDialog("members", {
      state: { invitations: [invitation], invitationsStatus: "ready" },
    });
    const readyBlock = ready.baseElement.querySelector('[aria-label="Invitations"]');
    expect(readyBlock?.querySelector(".rows .row")?.textContent).toContain("For Grace");
    expect(readyBlock?.querySelectorAll(".rows .row")).toHaveLength(1);
  });

  it("uses an invitation example and shows the Local Space note once", async () => {
    const view = renderDialog("members", {
      state: { invitations: [invitation] },
      actions: {
        onInvite: async () => ({
          invitation,
          url: `${location.origin}/space-invite#one-time-secret`,
        }),
      },
    });

    flush(() => fireEvent.click(button(view.baseElement, "Invite member")));
    const input = view.baseElement.querySelector<HTMLInputElement>(
      '.settings-invite-form input[type="text"]',
    );
    expect(input?.placeholder).toBe("e.g. Design team");
    fireEvent.click(button(view.baseElement, "Create invitation"));
    await waitFor(() => expect(view.baseElement.querySelector(".invite__link")).toBeTruthy());
    expect(
      Array.from(view.baseElement.querySelectorAll(".panel__note")).filter(
        (note) =>
          note.textContent ===
          "A Local Space's link works only from a device that can reach this machine.",
      ),
    ).toHaveLength(1);
  });

  it("labels the direct invitation form by email only when the Deployment offers direct invitations", () => {
    const directDeployment: TestDeployment = {
      ...deployment,
      deployment_mode: "standalone",
      require_email: true,
      direct_invitations: true,
    };
    const hosted = renderDialog("members", { state: { deployment: directDeployment } });
    flush(() => fireEvent.click(button(hosted.baseElement, "Invite member")));
    flush(() => fireEvent.click(button(hosted.baseElement, "By email")));
    expect(
      hosted.baseElement.querySelector('input[name="invite_recipient"]')?.getAttribute("type"),
    ).toBe("email");
    expect(screen.getByRole("textbox", { name: "Email address" })).toBeTruthy();
    hosted.unmount();

    const local = renderDialog("members", {
      state: { deployment: { ...deployment, require_email: false } },
    });
    flush(() => fireEvent.click(button(local.baseElement, "Invite member")));
    expect(screen.queryByRole("button", { name: "By username" })).toBeNull();
    expect(screen.queryByRole("button", { name: "By email" })).toBeNull();
    expect(screen.queryByText("Invitation kind")).toBeNull();
    expect(screen.getByLabelText("Uses")).toBeTruthy();
  });

  it("disarms destructive actions when the section changes", () => {
    const view = renderDialog("account", {
      state: { deployment: { ...deployment, deployment_mode: "local" } },
    });
    fireEvent.click(button(view.baseElement, "Sign out everywhere"));
    flush();
    expect(button(view.baseElement, "Sign out everywhere?")).toBeTruthy();

    view.open("vault");
    view.open("account");
    expect(button(view.baseElement, "Sign out everywhere")).toBeTruthy();
    expect(() => button(view.baseElement, "Sign out everywhere?")).toThrow();
  });

  it("keeps Personal and Space Computer drafts separate and disarms both on navigation", () => {
    const view = renderDialog("computers", {
      state: {
        adminComputers: [adminComputer],
        deployment: { ...deployment, external_origin: "https://home.example.test" },
      },
    });
    const add = () =>
      flush(() => fireEvent.click(screen.getByRole("button", { name: "Add your own computer" })));
    const select = (label: RegExp) =>
      flush(() => fireEvent.click(screen.getByRole("button", { name: label })));
    const scope = (name: string) =>
      flush(() => fireEvent.click(screen.getByRole("button", { name })));
    const previous = () =>
      flush(() => fireEvent.click(view.baseElement.querySelector(".settings__back")!));
    add();
    select(/Hosted Computer/);
    type(field(view.baseElement, "computer_name"), "Personal Desktop");
    previous();
    select(/command line/i);
    expect(screen.getByText("neha computer pair --space https://home.example.test")).toBeTruthy();
    type(field(view.baseElement, "pairing_code"), "ABCD-2345");
    previous();
    previous();
    flush(() => fireEvent.click(element(view.baseElement, ".computers-row")));
    flush(() =>
      fireEvent.click(element(view.baseElement, '.computers-detail [aria-haspopup="menu"]')),
    );
    fireEvent.click(screen.getByRole("menuitem", { name: /Reset working directory/ }));
    flush();
    expect(button(view.baseElement, "Reset Nova's Computer?")).toBeTruthy();

    // The scope switch sits on the lists alone, so the detail page leaves its
    // Back first; changing scope disarms the reset confirmation left behind.
    previous();
    scope("Hosted Computers");
    expect(view.baseElement.querySelector('[name="computer_name"]')).toBeNull();
    expect(view.baseElement.querySelector('[name="pairing_code"]')).toBeNull();
    fireEvent.click(button(view.baseElement, "Change limits"));
    flush();
    type(field(view.baseElement, "desktop_quotas_per_user"), "4");
    type(field(view.baseElement, "desktop_quotas_per_space"), "8");
    fireEvent.click(button(view.baseElement, "Stop"));
    flush();
    expect(button(view.baseElement, "Stop this Hosted Computer?")).toBeTruthy();

    scope("My computers");
    expect(view.baseElement.querySelector(".inline-confirm")).toBeNull();
    add();
    select(/Hosted Computer/);
    expect(field(view.baseElement, "computer_name").value).toBe("Personal Desktop");
    previous();
    select(/command line/i);
    expect(field(view.baseElement, "pairing_code").value).toBe("ABCD-2345");
    expect(view.baseElement.querySelector('[name="desktop_quotas_per_user"]')).toBeNull();

    // Leave the add flow back to the list before the scope switch returns.
    previous();
    previous();
    scope("Hosted Computers");
    expect(field(view.baseElement, "desktop_quotas_per_user").value).toBe("4");
    expect(field(view.baseElement, "desktop_quotas_per_space").value).toBe("8");
    expect(button(view.baseElement, "Stop")).toBeTruthy();
    expect(() => button(view.baseElement, "Stop this Hosted Computer?")).toThrow();
    expect(view.baseElement.querySelector('[name="computer_name"]')).toBeNull();
  });

  it("shows the Space's platform-limit refusal after an over-ceiling save", async () => {
    const [error, setError] = createSignal<string | null>(null);
    const refusal = "the per-User Hosted Computer quota cannot exceed the platform limit of 2";
    const onSetDesktopQuotas = vi.fn(async () => {
      setError(refusal);
      return false;
    });
    const view = renderDialog("space-computers", {
      state: {
        computersCapability: {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 10,
          space_used: 0,
          always_on: false,
          max_hosted_computers_per_user: 2,
          max_hosted_computers_per_space: 5,
        },
        get error() {
          return error();
        },
      },
      actions: { onSetDesktopQuotas },
    });

    fireEvent.click(button(view.baseElement, "Change limits"));
    flush();
    type(field(view.baseElement, "desktop_quotas_per_user"), "3");
    type(field(view.baseElement, "desktop_quotas_per_space"), "6");
    fireEvent.click(button(view.baseElement, "Save"));

    await waitFor(() => expect(within(view.baseElement).getByText(refusal)).toBeTruthy());
    expect(onSetDesktopQuotas).toHaveBeenCalledWith(3, 6);
    expect(field(view.baseElement, "desktop_quotas_per_user").value).toBe("3");
    expect(field(view.baseElement, "desktop_quotas_per_space").value).toBe("6");
  });

  it("disarms a Space confirmation after a demotion and keeps its draft on promotion", () => {
    const [currentAccount, setCurrentAccount] = createSignal(account);
    const [section, setSection] = createSignal<SettingsSection | null>("space-computers");
    const props = defaults();
    const state = mergeState(props.state, {
      get account() {
        return currentAccount();
      },
      adminComputers: [adminComputer],
    });
    const view = render(() => (
      <SettingsDialog {...props} state={state} section={section()} onSection={setSection} />
    ));

    fireEvent.click(button(view.baseElement, "Change limits"));
    flush();
    type(field(view.baseElement, "desktop_quotas_per_user"), "4");
    type(field(view.baseElement, "desktop_quotas_per_space"), "8");
    fireEvent.click(button(view.baseElement, "Stop"));
    flush();
    expect(button(view.baseElement, "Stop this Hosted Computer?")).toBeTruthy();

    flush(() => setCurrentAccount({ ...account, role: "member", is_admin: false }));
    expect(view.baseElement.querySelector(".settings-section__title")?.textContent).toBe(
      "Computers",
    );
    expect(view.baseElement.querySelector(".admin-computers")).toBeNull();

    flush(() => setCurrentAccount(account));
    expect(view.baseElement.querySelector(".admin-computers")).toBeTruthy();
    expect(field(view.baseElement, "desktop_quotas_per_user").value).toBe("4");
    expect(field(view.baseElement, "desktop_quotas_per_space").value).toBe("8");
    expect(button(view.baseElement, "Stop")).toBeTruthy();
    expect(() => button(view.baseElement, "Stop this Hosted Computer?")).toThrow();
  });

  it("keeps the shared note through local validation and clears it before a write", async () => {
    const onChangePassword = vi.fn(async () => true);
    const view = renderDialog("models", {
      state: {
        error: "The Space refused the request.",
        deployment: { ...deployment, deployment_mode: "local", connect_enabled: true },
      },
      actions: { onCatalog: async () => true, onChangePassword },
    });

    const catalog = view.baseElement.querySelector<HTMLButtonElement>(".model-catalog__toggle");
    if (!catalog) throw new Error("no Model catalog toggle");
    fireEvent.click(catalog);
    flush();
    fireEvent.click(button(view.baseElement, "Refresh catalog"));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".dialog__note")?.textContent).toBe("Catalog updated"),
    );

    // The note belonged to the section that wrote it. Changing sections drops
    // it, so a save in Models never reads as an Account message.
    view.open("account");
    expect(view.baseElement.querySelector(".dialog__note")).toBeNull();
    flush(() => fireEvent.click(button(view.baseElement, "Change password")));
    const form = field(view.baseElement, "current_password").closest("form");
    if (!form) throw new Error("no password form");
    fireEvent.submit(form);
    flush();

    // The dialog's command error stays above the pane; the form's own
    // validation does not clear or replace another section's note.
    expect(
      Array.from(view.baseElement.querySelectorAll('[role="alert"]')).map((alert) =>
        alert.textContent?.trim(),
      ),
    ).toEqual(["The Space refused the request.", "Enter the current password and the new one."]);
    expect(view.baseElement.querySelector(".dialog__note")).toBeNull();
    expect(onChangePassword).not.toHaveBeenCalled();

    type(field(view.baseElement, "current_password"), "current");
    type(field(view.baseElement, "new_password"), "next");
    type(field(view.baseElement, "new_password_again"), "next");
    fireEvent.submit(form);
    flush();
    expect(onChangePassword).toHaveBeenCalledWith("current", "next");
    expect(view.baseElement.querySelector(".dialog__note")).toBeNull();
    expect(view.baseElement.querySelector(".dialog__error")?.textContent).toContain(
      "The Space refused",
    );
  });

  it("goes back one level from an invitation without leaving a second close control or a stale link", async () => {
    const view = renderDialog("members", {
      mobile: true,
      state: { invitations: [invitation] },
      actions: {
        onInvite: async () => ({
          invitation,
          url: `${location.origin}/space-invite#one-time-secret`,
        }),
      },
    });

    flush(() => fireEvent.click(button(view.baseElement, "Invite member")));
    expect(view.baseElement.querySelector(".dialog__title")?.textContent).toBe("New invitation");
    expect(screen.queryByRole("button", { name: "Cancel invitation" })).toBeNull();
    back(view.baseElement);
    expect(view.baseElement.querySelector(".settings-invite-form")).toBeNull();
    flush(() => fireEvent.click(button(view.baseElement, "Invite member")));
    fireEvent.click(button(view.baseElement, "Create invitation"));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".invite__link")?.textContent).toContain(
        "/space-invite#one-time-secret",
      ),
    );
    expect(view.baseElement.querySelector(".invite__qr")).toBeTruthy();

    back(view.baseElement);
    expect(view.baseElement.querySelector(".dialog__title")?.textContent).toBe(
      "Members & invitations",
    );
    expect(view.baseElement.querySelector(".invite")).toBeNull();
    back(view.baseElement);
    expect(view.baseElement.querySelector(".settings__pane")).toBeNull();
    view.open("members");
    expect(view.baseElement.querySelector(".invite__link,.invite__qr")).toBeNull();
  });

  it("retires the one-time invitation link when the reader switches sections", async () => {
    const view = renderDialog("members", {
      state: { invitations: [invitation] },
      actions: {
        onInvite: async () => ({
          invitation,
          url: `${location.origin}/space-invite#one-time-secret`,
        }),
      },
    });

    flush(() => fireEvent.click(button(view.baseElement, "Invite member")));
    fireEvent.click(button(view.baseElement, "Create invitation"));
    await waitFor(() => expect(view.baseElement.querySelector(".invite__link")).toBeTruthy());
    expect(view.baseElement.querySelector(".invite__qr")).toBeTruthy();

    view.open("models");
    view.open("members");
    expect(view.baseElement.querySelector(".invite__link")).toBeNull();
    expect(view.baseElement.querySelector(".invite__qr")).toBeNull();
    expect(button(view.baseElement, "Invite member")).toBeTruthy();
    expect(view.baseElement.querySelector(".row.settings-invite")?.textContent).toContain(
      "For Grace",
    );
  });

  it("keeps a phone's Account drafts after Back", () => {
    const view = renderDialog("account", {
      mobile: true,
      state: { deployment: { ...deployment, deployment_mode: "local", connect_enabled: true } },
    });
    flush(() => fireEvent.click(button(view.baseElement, "Change password")));
    type(field(view.baseElement, "current_password"), "current");
    type(field(view.baseElement, "new_password"), "next");
    type(field(view.baseElement, "new_password_again"), "next");

    back(view.baseElement);
    expect(view.baseElement.querySelector(".settings__pane")).toBeNull();

    view.open("account");
    flush(() => fireEvent.click(button(view.baseElement, "Change password")));
    expect(field(view.baseElement, "current_password").value).toBe("current");
    expect(field(view.baseElement, "new_password").value).toBe("next");
    expect(field(view.baseElement, "new_password_again").value).toBe("next");
  });

  it("unifies Space and Personal Models under one Models entry", () => {
    const soloUser = users.slice(0, 1);
    const solo = renderDialog("preferences", {
      state: { users: soloUser },
    });
    expect(solo.baseElement.querySelector('[data-section="usage"]')).toBeTruthy();
    expect(solo.baseElement.querySelector('[data-section="models"]')).toBeTruthy();
    expect(solo.baseElement.querySelector('[data-section="personal-models"]')).toBeNull();
    expect(solo.baseElement.querySelector('[data-section="space-usage"]')).toBeNull();

    cleanup();
    const withPersonal = renderDialog("models", {
      state: {
        users: soloUser,
        allowPersonalProviders: false,
        providers: [
          {
            id: "pp1",
            protocol: "chat_completions",
            base_url: "https://api.openai.com/v1",
            vendor: "openai",
            owner: "u1",
            scope: "personal",
          },
        ],
      },
    });
    // A Space that already holds a Personal Provider can still manage it;
    // the old separate navigation entry is gone.
    expect(withPersonal.baseElement.querySelector('[data-section="personal-models"]')).toBeNull();
    expect(screen.getByRole("button", { name: "My models" })).toBeTruthy();
  });

  it("opens a legacy Personal anchor when its Providers arrive later", () => {
    const base = defaults();
    const [state, setState] = createStore<SettingsDialogState>({
      ...base.state,
      users: [],
      providers: [],
      allowPersonalProviders: true,
    });
    render(() => (
      <SettingsDialog
        {...base}
        state={state}
        actions={base.actions}
        section="personal-models"
        onSection={() => undefined}
      />
    ));
    expect(screen.queryByRole("button", { name: "My models" })).toBeNull();

    setState((draft) => {
      draft.users = users;
      draft.providers = [
        {
          id: "pp1",
          protocol: "chat_completions",
          base_url: "https://api.openai.com/v1",
          vendor: "openai",
          owner: "u1",
          scope: "personal",
        },
      ];
    });
    flush();
    expect(screen.getByRole("button", { name: "My models" }).getAttribute("aria-pressed")).toBe(
      "true",
    );
  });

  it("switches between Space and Personal Models in one workbench", async () => {
    const view = renderDialog("models", {
      state: { users, allowPersonalProviders: true },
    });
    const space = screen.getByRole("button", { name: "Space" });
    const personal = screen.getByRole("button", { name: "My models" });
    expect(space.getAttribute("aria-pressed")).toBe("true");
    flush(() => fireEvent.click(personal));
    expect(personal.getAttribute("aria-pressed")).toBe("true");
    expect(view.baseElement.textContent).toContain(
      "Only your private Bots use these, and they do not count toward Space limits.",
    );
  });

  it("switches off Space web search without deleting its key or changing the Personal scope", async () => {
    let settings: WebSearchSettingsView = {
      space: {
        mode: "auto",
        provider: "deepseek",
        has_api_key: true,
        has_dedicated_key: true,
      },
      personal: {
        mode: "off",
        provider: "auto",
        has_api_key: false,
        has_dedicated_key: false,
      },
      effective: {
        mode: "auto",
        provider: "deepseek",
        has_api_key: true,
        has_dedicated_key: true,
      },
      can_edit_space: true,
      can_edit_personal: true,
      can_configure: true,
    };
    const command = vi.fn(async (name: string, args?: unknown) => {
      if (name === "web_search_get") return settings;
      if (name !== "space_web_search_set") throw new Error(`unexpected command ${name}`);
      const request = args as {
        config: {
          mode: WebSearchSettingsView["space"]["mode"];
          provider: WebSearchSettingsView["space"]["provider"];
        };
      };
      const stored = { ...settings.space, ...request.config };
      settings = { ...settings, space: stored, effective: stored };
      return settings;
    });
    const view = renderDialog("models", {
      state: {
        users,
        allowPersonalProviders: true,
        providers: [
          { id: "p1", protocol: "chat_completions", base_url: "https://one.example", vendor: null },
          {
            id: "p2",
            protocol: "chat_completions",
            base_url: "https://two.example",
            vendor: null,
            scope: "personal",
          },
        ],
      },
      commands: { command } as unknown as Commands,
    });
    const toggle = () => screen.getByRole("switch", { name: /web search/i }) as HTMLInputElement;
    await waitFor(() => expect(toggle().checked).toBe(true));
    flush(() => fireEvent.click(toggle()));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith(
        "space_web_search_set",
        expect.objectContaining({
          config: expect.objectContaining({ mode: "off", provider: "deepseek" }),
          clear_api_key: false,
        }),
      ),
    );
    await waitFor(() => expect(toggle().checked).toBe(false));
    expect(view.baseElement.textContent).not.toContain("How Bots search");
    flush(() => fireEvent.click(screen.getByRole("button", { name: "My models" })));
    await waitFor(() => expect(toggle().checked).toBe(false));
    expect(command.mock.calls.some(([name]) => name === "personal_web_search_set")).toBe(false);
    expect(command).toHaveBeenCalledWith("web_search_get");
  });

  it("opens the legacy Personal Models anchor on the Personal scope", () => {
    const view = renderDialog("personal-models", {
      state: { users, allowPersonalProviders: true },
    });
    const personal = screen.getByRole("button", { name: "My models" });
    expect(personal.getAttribute("aria-pressed")).toBe("true");
    // It is the one Models workbench, not a second navigation entry.
    expect(view.baseElement.querySelector('[data-section="personal-models"]')).toBeNull();
  });

  it("lands a legacy Notifications address in Preferences at its notifications group", () => {
    const view = renderDialog("notifications");
    expect(view.baseElement.querySelector(".settings__pane")?.getAttribute("aria-label")).toBe(
      "Preferences",
    );
    expect(view.baseElement.querySelector('[data-section="notifications"]')).toBeNull();
    expect(view.baseElement.querySelector('[name="space_notifications"]')).toBeTruthy();
    expect(view.baseElement.querySelector(".settings-notifications__device")).toBeTruthy();
  });

  it("falls back to the Personal Computers list for a legacy Space Computers address a Member cannot open", () => {
    const view = renderDialog("space-computers", {
      state: {
        account: { ...account, is_admin: false, role: "member" },
        adminComputers: [adminComputer],
      },
    });
    expect(view.baseElement.querySelector(".settings__pane")?.getAttribute("aria-label")).toBe(
      "Computers",
    );
    expect(screen.queryByRole("button", { name: "Hosted Computers" })).toBeNull();
    expect(view.baseElement.querySelector(".admin-computers")).toBeNull();
  });

  it.each(["models", "personal-models"] as const)(
    "opens Usage from %s and returns to the same scope, scroll position and control",
    async (entry) => {
      const view = renderDialog(entry, {
        state: {
          users,
          allowPersonalProviders: true,
          providers: [
            {
              id: "provider",
              protocol: "chat_completions",
              base_url: "https://one.example",
              vendor: null,
            },
          ],
        },
      });
      expect(view.baseElement.querySelectorAll('section[aria-label="Models"]').length).toBe(1);
      const head = view.baseElement.querySelector<HTMLElement>(".dialog__head");
      if (!head) throw new Error("no Settings head");
      expect(within(head).getByRole("button", { name: "Usage & costs" })).toBeTruthy();
      expect(within(head).queryByRole("button", { name: "Add Provider" })).toBeNull();
      if (entry === "models")
        flush(() => fireEvent.click(screen.getByRole("button", { name: "My models" })));
      const scope = screen.getByRole("button", { name: "My models" });
      expect(scope.getAttribute("aria-pressed")).toBe("true");
      const pane = element(view.baseElement, ".settings__pane");
      pane.scrollTop = 178;
      flush(() => fireEvent.click(within(head).getByRole("button", { name: "Usage & costs" })));
      expect(screen.getByRole("button", { name: "Back to models" })).toBeTruthy();
      expect(screen.queryByRole("button", { name: "My models" })).toBeNull();
      flush(() => expect(closeShortcutLayer()).toBe(true));
      await waitFor(() =>
        expect(document.activeElement).toBe(screen.getByRole("button", { name: "Usage & costs" })),
      );
      expect(screen.getByRole("button", { name: "My models" })).toBe(scope);
      expect(scope.getAttribute("aria-pressed")).toBe("true");
      expect(element(view.baseElement, ".settings__pane").scrollTop).toBe(178);
      view.open("usage");
      expect(screen.queryByRole("button", { name: "Back to models" })).toBeNull();
    },
  );

  it("edits only the exact billed source and drops its draft when the policy changes", async () => {
    const usage = {
      uncached_input: 4,
      cache_read: 0,
      cache_write: 0,
      output: 2,
      reasoning: 0,
      web_search_requests: 0,
    };
    const providers: Provider[] = ["space", "mine", "other"].map((id) => ({
      id,
      name: "Same source",
      vendor: null,
      protocol: "chat_completions",
      base_url: `https://${id}.example`,
      scope: id === "space" ? "space" : "personal",
    }));
    const models: Model[] = providers.map((provider) => ({
      id: `model-${provider.id}`,
      name: "atlas",
      provider: provider.id,
      scope: provider.scope,
      context_limit: 128000,
      max_output: 8192,
      reads_images: false,
      thinks: false,
      tools: true,
      thinking: null,
      thinking_levels: [],
      is_default: provider.id === "space",
    }));
    const [allowed, setAllowed] = createSignal(true);
    const onSet = vi.fn(async () => true);
    const view = renderDialog("models", {
      state: {
        users,
        account: { ...account, role: "member", is_admin: false },
        providersStatus: "ready",
        providers,
        models,
        get allowPersonalProviders() {
          return allowed();
        },
        myUsageStatus: "ready",
        myUsage: {
          scope: "me",
          period: "month",
          usage,
          run_count: 3,
          call_count: 3,
          unpriced_calls: 3,
          total_cost_micro_usd: 9000000,
          model_cost_micro_usd: 0,
          compute_cost_micro_usd: 9000000,
          compute_seconds: 0,
          compute_sessions: 0,
          compute_rate_micro_usd_per_hour: 0,
          hosted_compute_paused: false,
          cache_savings_micro_usd: 0,
          deployment_cache_savings_micro_usd: 0,
          space_provided_cost_micro_usd: 0,
          space_owned_cost_micro_usd: 0,
          deployment_cost_micro_usd: 0,
          personal_cost_micro_usd: 0,
          daily: [],
          by_bot: [],
          by_origin: [],
          by_model: ["space", "removed", "other"].map((id) => ({
            provider_id: id,
            provider_scope: id === "space" ? "space" : "personal",
            provider_name: "Same source",
            model_name: "atlas",
            calls: 1,
            usage,
            unpriced_calls: 1,
            cost_micro_usd: 0,
            cache_savings_micro_usd: 0,
          })),
        },
      },
      actions: { onSet },
    });
    const root = view.baseElement;
    flush(() => fireEvent.click(button(root, "Usage & costs")));
    // A Compute bill is not a known Model price, even when the two came
    // from the same read. The full Usage report remains a separate page.
    expect(root.querySelector(".usage-bill__value")?.textContent).toBe("Unknown");
    expect(root.querySelector(".usage-breakdown__switch")).toBeNull();
    flush(() => fireEvent.click(button(root, "View source")));
    await waitFor(() => expect(root.querySelector("[data-unpriced] details[open]")).toBeTruthy());
    for (const row of root.querySelectorAll(".usage-ledger summary"))
      if (!row.closest("details[open]")) flush(() => fireEvent.click(row));
    const edit = () => element(root, ".usage-ledger__rate button");
    // The shared row is read-only to a Member. The removed connection has
    // no current price, even though two other sources bear its exact name.
    expect(root.querySelectorAll(".usage-ledger__rate")).toHaveLength(2);
    expect(root.querySelectorAll(".usage-ledger__rate button")).toHaveLength(1);
    flush(() => fireEvent.click(edit()));
    const editor = () => root.querySelector('.model-config[data-price-only="true"]');
    expect(editor()).toBeTruthy();
    expect(editor()?.querySelector("#model-context-limit")).toBeNull();
    type(field(root, "model_pricing_input"), "7");
    flush(() => setAllowed(false));
    expect(editor()).toBeNull();
    expect(root.querySelector(".usage-ledger__rate button")).toBeNull();
    flush(() => setAllowed(true));
    expect(editor()).toBeNull();
    flush(() => fireEvent.click(edit()));
    expect(field(root, "model_pricing_input").value).toBe("");
    type(field(root, "model_pricing_input"), "0.8");
    type(field(root, "model_pricing_output"), "2");
    flush(() => fireEvent.click(button(element(root, ".model-config"), "Save")));
    await waitFor(() =>
      expect(onSet).toHaveBeenCalledWith("model-other", {
        pricing: { input: 800000, output: 2000000 },
      }),
    );
    expect(onSet).toHaveBeenCalledTimes(1);
  });

  it("drops an armed Provider removal when the scope changes", () => {
    const view = renderDialog("models", {
      state: {
        users,
        allowPersonalProviders: true,
        providers: [
          {
            id: "sp1",
            protocol: "chat_completions",
            base_url: "http://manual",
            vendor: null,
          },
        ],
      },
    });
    const card = view.baseElement.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Space Provider card");
    flush(() =>
      fireEvent.click(within(card).getByRole("button", { name: /^Provider actions for / })),
    );
    flush(() => fireEvent.click(within(document.body).getByRole("menuitem", { name: "Remove" })));
    expect(card.querySelector(".inline-confirm")).not.toBeNull();
    flush(() => fireEvent.click(screen.getByRole("button", { name: "My models" })));
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Space" })));
    expect(view.baseElement.querySelector(".inline-confirm")).toBeNull();
  });

  it("enforces Owner vs Admin quota editing boundaries in Space Usage & Limits", async () => {
    const onSetDefault = vi.fn(async () => true);
    const onSetMember = vi.fn(async () => true);
    const adminAccount: Account = {
      id: "u2",
      display_name: "Grace",
      is_admin: true,
      role: "admin",
    };
    const emptyUsage = {
      uncached_input: 0,
      cache_read: 0,
      cache_write: 0,
      output: 0,
      reasoning: 0,
      web_search_requests: 0,
    };
    const quotaConfig = {
      month_key: "2026-12",
      resets_at: "2027-01-01T00:00:00Z",
      default_monthly_limit_micro_usd: 25_000_000,
      unpriced_space_models: [],
      deployment_credit: {
        granted_micro_usd: 100_000_000,
        spent_micro_usd: 12_500_000,
        compute_spent_micro_usd: 0,
        model_spent_micro_usd: 12_500_000,
        remaining_micro_usd: 87_500_000,
        suspended: false,
        global_paused: false,
        low_credit: false,
        exhausted: false,
      },
      members: [
        {
          user_id: "u1",
          display_name: "Ada",
          role: "owner" as const,
          month_spent_micro_usd: 5_000_000,
          period_spent_micro_usd: 5_000_000,
          space_cost_micro_usd: 5_000_000,
          deployment_cost_micro_usd: 0,
          compute_cost_micro_usd: 0,
          compute_seconds: 0,
          compute_sessions: 0,
          usage: emptyUsage,
          calls: 3,
          unpriced_calls: 0,
          mode: "unlimited" as const,
          effective_limit_micro_usd: undefined,
          exhausted: false,
        },
        {
          user_id: "u3",
          display_name: "Linus",
          role: "member" as const,
          month_spent_micro_usd: 2_000_000,
          period_spent_micro_usd: 2_000_000,
          space_cost_micro_usd: 2_000_000,
          deployment_cost_micro_usd: 0,
          compute_cost_micro_usd: 0,
          compute_seconds: 0,
          compute_sessions: 0,
          usage: emptyUsage,
          calls: 2,
          unpriced_calls: 0,
          mode: "default" as const,
          effective_limit_micro_usd: 25_000_000,
          exhausted: false,
        },
      ],
    };

    const view = renderDialog("space-usage", {
      state: {
        account: adminAccount,
        users: [
          { id: "u1", display_name: "Ada", role: "owner", authenticator: false },
          { id: "u2", display_name: "Grace", role: "admin", authenticator: false },
          { id: "u3", display_name: "Linus", role: "member", authenticator: false },
        ],
        spaceQuotaStatus: "ready",
        spaceQuota: quotaConfig,
      },
      actions: {
        onSetSpaceQuotaDefault: onSetDefault,
        onSetSpaceQuotaMember: onSetMember,
      },
    });

    // Space Usage & Limits never leaks any Member's Account Deployment credit.
    expect(view.baseElement.textContent).not.toContain("$87.50");
    // Admin cannot edit the Owner's quota row, only the Member's.
    const rows = Array.from(
      view.baseElement.querySelectorAll<HTMLElement>(".space-usage__member-item"),
    );
    const ownerRow = rows.find((row) => row.textContent?.includes("Ada"));
    const memberRow = rows.find((row) => row.textContent?.includes("Linus"));
    if (!ownerRow || !memberRow) throw new Error("missing quota rows");
    expect(ownerRow.querySelector("button")).toBeNull();
    fireEvent.click(within(memberRow).getByRole("button", { name: /^Edit / }));
    flush();

    const memberMode = memberRow.querySelector<HTMLSelectElement>('[name="member_quota_mode_u3"]');
    expect(memberMode).toBeTruthy();
    if (!memberMode) throw new Error("missing member quota select");
    fireEvent.change(memberMode, { target: { value: "custom" } });
    flush();
    const customInput = field(view.baseElement, "member_quota_usd_u3");
    type(customInput, "15");
    fireEvent.click(button(memberRow, "Save"));
    await waitFor(() => expect(onSetMember).toHaveBeenCalledWith("u3", "custom", 15_000_000));
  });

  it("renames the Space from the Members identity card and links Hosted Users to the Console Account page", async () => {
    const onRenameSpace = vi.fn(async () => true);
    const hostedDeployment: DeploymentConfig = {
      ...deployment,
      deployment_mode: "standalone",
      space_name: "Core Space",
      root_origin: "https://neha.test",
    };

    const ownerView = renderDialog("members", {
      state: {
        deployment: hostedDeployment,
        account: { ...account, is_operator: true },
      },
      actions: { onRenameSpace },
    });
    expect(
      ownerView.baseElement.querySelector('fieldset[aria-label="Registration mode"]'),
    ).toBeNull();
    const ownerLink = ownerView.baseElement.querySelector<HTMLAnchorElement>(".settings__nav-link");
    expect(ownerLink?.getAttribute("href")).toBe("https://neha.test/console/account");
    expect(ownerLink?.textContent).toContain("Account & security in Console");
    expect(ownerLink?.hasAttribute("target")).toBe(false);
    expect(ownerLink?.hasAttribute("rel")).toBe(false);

    expect(screen.getByText("Core Space")).toBeTruthy();
    // The card also says how many people are here and what the reader is.
    expect(screen.getByText("2 people · Space Owner (you)")).toBeTruthy();
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Edit" })));
    const nameInput = field(ownerView.baseElement, "space_name");
    type(nameInput, "Platform Space");
    fireEvent.submit(nameInput.closest("form") as HTMLFormElement);
    await waitFor(() => expect(onRenameSpace).toHaveBeenCalledWith("Platform Space"));
    ownerView.unmount();

    const memberView = renderDialog("members", {
      state: {
        deployment: hostedDeployment,
        account: { ...account, id: "u2", role: "member", is_admin: false, is_operator: false },
        members: members.map((member) => ({ ...member, is_operator: false })),
      },
      actions: { onRenameSpace },
    });
    expect(memberView.baseElement.querySelector('[name="space_name"]')).toBeNull();
    expect(screen.queryByRole("button", { name: "Edit" })).toBeNull();
    expect(memberView.baseElement.textContent).toContain("Core Space");
    expect(memberView.baseElement.textContent).toContain("2 people · Member (you)");
    // Every User of a Hosted Deployment reaches the Console Account page, not
    // only Operators.
    expect(
      memberView.baseElement
        .querySelector<HTMLAnchorElement>(".settings__nav-link")
        ?.getAttribute("href"),
    ).toBe("https://neha.test/console/account");
  });

  it("flattens Settings for a solo Local Space while a multi-member Local Space keeps collaboration", () => {
    const soloUsers = [users[0] as User];
    const soloMembers = [members[0] as SpaceMember];
    const localLoopback: DeploymentConfig = {
      ...deployment,
      deployment_mode: "local",
      connect_enabled: false,
    };

    const loopbackView = renderDialog("members", {
      state: {
        deployment: localLoopback,
        account: { ...account, is_operator: true },
        users: soloUsers,
        members: soloMembers,
      },
      actions: {
        onAllowPersonalProviders: async () => true,
      },
    });
    expect(loopbackView.baseElement.querySelector(".settings__nav-link")).toBeNull();
    // One flat list: no Personal / Space headings.
    expect(loopbackView.baseElement.querySelectorAll(".settings__group-title")).toHaveLength(0);
    expect(
      Array.from(loopbackView.baseElement.querySelectorAll<HTMLElement>(".settings__item")).map(
        (item) => item.dataset.section,
      ),
    ).toEqual([
      "preferences",
      "models",
      "computers",
      "channels",
      "plugins",
      "automations",
      "approvals",
      "vault",
      "usage",
      "account",
    ]);
    // The Account row focuses on devices and connections.
    expect(
      loopbackView.baseElement.querySelector('.settings__item[data-section="account"]')
        ?.textContent,
    ).toContain("Devices & security");
    // A personal Local Space names its own machine and usage without the
    // multi-member qualifiers.
    expect(
      loopbackView.baseElement.querySelector('.settings__item[data-section="computers"]')
        ?.textContent,
    ).toBe("Computers");
    expect(
      loopbackView.baseElement.querySelector('.settings__item[data-section="usage"]')?.textContent,
    ).toBe("Usage");
    // A Members link folds to Preferences in a personal Local Space, and the
    // Automations pause it used to hold lives on the Automations page now.
    expect(
      loopbackView.baseElement.querySelector(".settings__pane")?.getAttribute("aria-label"),
    ).toBe("Preferences");
    expect(loopbackView.baseElement.querySelector('[name="automations_running"]')).toBeNull();
    expect(loopbackView.baseElement.querySelector('[name="allow_personal_providers"]')).toBeNull();
    expect(
      loopbackView.baseElement.querySelector('fieldset[aria-label="Registration mode"]'),
    ).toBeNull();
    expect(
      loopbackView.baseElement.querySelector('.settings__item[data-section="members"]'),
    ).toBeNull();
    loopbackView.unmount();

    // Remote Access is one person's own devices: Members stays hidden and the
    // list stays flat (without an Operator chip).
    const remoteView = renderDialog("members", {
      state: {
        deployment: { ...localLoopback, connect_enabled: true },
        users: soloUsers,
        members: soloMembers,
      },
    });
    expect(
      remoteView.baseElement.querySelector('.settings__item[data-section="members"]'),
    ).toBeNull();
    expect(remoteView.baseElement.querySelectorAll(".settings__group-title")).toHaveLength(0);
    expect(
      Array.from(remoteView.baseElement.querySelectorAll<HTMLElement>(".settings__item")).map(
        (item) => item.dataset.section,
      ),
    ).toEqual([
      "preferences",
      "models",
      "computers",
      "channels",
      "plugins",
      "automations",
      "approvals",
      "vault",
      "usage",
      "account",
    ]);
    expect(remoteView.baseElement.textContent).not.toContain("Operator");
    remoteView.unmount();

    // A historical Local Space with more than one Member restores the
    // collaboration sections in the same two untitled rows groups.
    const multiLocalView = renderDialog("members", {
      state: { deployment: localLoopback, users, members },
      actions: { onAllowPersonalProviders: async () => true },
    });
    expect(multiLocalView.baseElement.querySelectorAll(".settings__group-title")).toHaveLength(0);
    expect(multiLocalView.baseElement.querySelectorAll(".settings__group")).toHaveLength(2);
    expect(
      multiLocalView.baseElement.querySelector(".settings__pane")?.getAttribute("aria-label"),
    ).toBe("Members & invitations");
    expect(
      multiLocalView.baseElement.querySelector('.settings__item[data-section="members"]'),
    ).toBeTruthy();
    expect(
      multiLocalView.baseElement.querySelector('.settings__item[data-section="computers"]')
        ?.textContent,
    ).toBe("Computers");
    // Every Member keeps a built-in Primary Bot: no Space switch turns it off.
    expect(multiLocalView.baseElement.querySelector('[name="welcome_bot"]')).toBeNull();
    // The personal Provider policy moved into Models, where the Space's other
    // model policy already lived.
    multiLocalView.open("models");
    expect(
      multiLocalView.baseElement.querySelector('[name="allow_personal_providers"]'),
    ).toBeTruthy();
    expect(multiLocalView.baseElement.textContent).toContain("For every Member");
  });

  it("leads the solo Local Account pane with devices and folds sign-in methods beneath them", () => {
    const soloUsers = [users[0] as User];
    const local: DeploymentConfig = {
      ...deployment,
      deployment_mode: "local",
      connect_enabled: false,
    };
    const view = renderDialog("account", {
      state: {
        deployment: local,
        users: soloUsers,
        members: [members[0] as SpaceMember],
      },
    });
    expect(view.baseElement.querySelector(".settings__pane")?.getAttribute("aria-label")).toBe(
      "Devices & security",
    );
    const groups = Array.from(
      view.baseElement.querySelectorAll<HTMLElement>(".settings-account__group"),
    );
    expect(groups).toHaveLength(3);
    // Devices come first, sessions second, credential factors last in a fold.
    expect(groups[0]?.textContent).toContain("Connect a new device");
    expect(groups[0]?.textContent).toContain("Connect phone");
    expect(groups[0]?.textContent).toContain("Terminal sign-in");
    expect(groups[1]?.textContent).toContain("Sessions");
    const fold = groups[2]?.querySelector<HTMLDetailsElement>("details.disclosure");
    expect(fold).toBeTruthy();
    expect(fold?.querySelector("summary")?.textContent).toContain("Password & sign-in");
    expect(fold?.open).toBe(false);
    flush(() => {
      if (fold) fireEvent.click(fold.querySelector("summary") as HTMLElement);
    });
    expect(fold?.open).toBe(true);
    expect(fold?.textContent).toContain("Manage passkeys");
    expect(fold?.textContent).toContain("Password");
  });

  it("uses the shell's solo posture and member count when they are provided", () => {
    const local: DeploymentConfig = { ...deployment, deployment_mode: "local" };
    const solo = renderDialog("members", {
      soloLocal: true,
      memberCount: 1,
      state: { deployment: local, users, members },
    });
    expect(solo.baseElement.querySelector(".settings__pane")?.getAttribute("aria-label")).toBe(
      "Preferences",
    );
    expect(solo.baseElement.querySelector('[data-section="members"]')).toBeNull();
    solo.unmount();

    // The shell's posture holds while the People read is still loading, so the
    // dialog never flashes the personal layout over a shared Local Space.
    const shared = renderDialog("members", {
      soloLocal: false,
      memberCount: 2,
      state: {
        deployment: local,
        users: [],
        members: [],
        usersStatus: "loading",
      },
    });
    expect(shared.baseElement.querySelector(".settings__pane")?.getAttribute("aria-label")).toBe(
      "Members & invitations",
    );
    expect(shared.baseElement.querySelector('[data-section="members"]')).toBeTruthy();
  });

  it("keeps the personal Provider policy out of a one-person Space", () => {
    // A Space with no other Member has nobody to grant personal Providers to,
    // so the row stays off its Models pane and off a personal Local Space.
    const hosted = renderDialog("models", {
      state: {
        users: [users[0] as User],
        members: [members[0] as SpaceMember],
      },
      memberCount: 1,
    });
    expect(hosted.baseElement.querySelector(".settings-policies")).toBeNull();
    expect(hosted.baseElement.querySelector('[name="allow_personal_providers"]')).toBeNull();
    expect(hosted.baseElement.textContent).not.toContain("For every Member");
  });

  it("marks sibling workspace elements inert while open and restores them on unmount", async () => {
    const sibling = document.createElement("main");
    const host = document.createElement("div");
    host.append(sibling);
    document.body.append(host);
    try {
      const base = defaults();
      const view = render(
        () => (
          <SettingsDialog
            section="preferences"
            vaultPanel={base.vaultPanel}
            mobile={false}
            state={base.state}
            actions={base.actions}
            devicePush={createDevicePushSetting()}
            onSection={() => {}}
          />
        ),
        { container: host },
      );
      await waitFor(() => expect(host.inert).toBe(true));
      view.unmount();
      expect(host.inert).toBe(false);
    } finally {
      host.remove();
    }
  });

  it("keeps the current action in the fixed head and starts a different section at the top", async () => {
    const onRefreshMyUsage = vi.fn(async () => {});
    const view = renderDialog("usage", { actions: { onRefreshMyUsage } });
    const period = await screen.findByRole("combobox", { name: "Usage period" });
    expect(period.closest(".dialog__head")).not.toBeNull();
    fireEvent.change(period, { target: { value: "days7" } });
    expect(onRefreshMyUsage).toHaveBeenCalledWith("days7");
    const pane = screen.getByRole("region", { name: "Usage" });
    pane.scrollTop = 195;
    view.open("preferences");
    expect(screen.getByRole("region", { name: "Preferences" }).scrollTop).toBe(0);
    expect(screen.queryByRole("combobox", { name: "Usage period" })).toBeNull();
  });

  it("supports Arrow, Home, and End navigation in the section list", () => {
    const desktopView = renderDialog("preferences");
    const items = Array.from(
      desktopView.baseElement.querySelectorAll<HTMLButtonElement>(".settings__item"),
    );
    items[0]?.focus();
    fireEvent.keyDown(items[0] as HTMLButtonElement, { key: "ArrowDown" });
    expect(document.activeElement).toBe(items[1]);
    fireEvent.keyDown(items[1] as HTMLButtonElement, { key: "End" });
    expect(document.activeElement).toBe(items.at(-1));
    fireEvent.keyDown(items.at(-1) as HTMLButtonElement, { key: "Home" });
    expect(document.activeElement).toBe(items[0]);
  });
});

describe("SettingsDialog Computer pages", () => {
  it("moves a phone from a Computer to the list, then to the directory", async () => {
    const onClose = vi.fn();
    const view = renderDialog("computers", {
      mobile: true,
      actions: { onClose },
    });

    fireEvent.click(view.baseElement.querySelector(".computers-row") as HTMLButtonElement);
    flush();
    expect(view.baseElement.querySelector(".dialog__title")?.textContent).toBe("Computer details");
    // The phone's Computer page centres the title between Back and Close.
    expect(view.baseElement.querySelector(".settings--centered")).toBeTruthy();
    const detailBack = view.baseElement.querySelector(".settings__back");
    expect(detailBack?.getAttribute("aria-label")).toBe("Back to Computers");

    fireEvent.click(detailBack as HTMLButtonElement);
    flush();
    expect(view.baseElement.querySelector(".computers-detail")).toBeNull();
    expect(view.baseElement.querySelector(".settings--centered")).toBeNull();
    expect(view.baseElement.querySelector(".dialog__title")?.textContent).toBe("Computers");
    await waitFor(() =>
      expect(document.activeElement).toBe(view.baseElement.querySelector(".computers-row")),
    );

    fireEvent.click(view.baseElement.querySelector(".settings__back") as HTMLButtonElement);
    flush();
    expect(view.baseElement.querySelector(".settings__pane")).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.baseElement.querySelector('[data-section="computers"]'),
      ),
    );
    expect(onClose).not.toHaveBeenCalled();

    view.open("computers");
    fireEvent.click(view.baseElement.querySelector(".dialog__close") as HTMLButtonElement);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("names the Computer page in the wide header instead of adding a second title", () => {
    const view = renderDialog("computers");
    fireEvent.click(view.baseElement.querySelector(".computers-row") as HTMLButtonElement);
    flush();

    expect(view.baseElement.querySelector(".settings__heading")?.textContent).toBe(
      "Computer details",
    );
    // The Computer page centres its title between Back and the action slot;
    // the directory and every other Settings section keep the left title.
    expect(view.baseElement.querySelector(".settings__head--centered")).toBeTruthy();
    expect(view.baseElement.querySelector(".dialog__head .settings__back")).toBeTruthy();
    expect(view.baseElement.querySelector(".computers-detail .settings__back")).toBeNull();
    expect(view.baseElement.querySelector(".settings__pane .page__head--inline")).toBeNull();

    const back = view.baseElement.querySelector(".settings__back") as HTMLButtonElement;
    flush(() => fireEvent.click(back));
    expect(view.baseElement.querySelector(".settings__head--centered")).toBeNull();
  });
});

describe("SettingsDialog phone pairing", () => {
  const localDeployment: DeploymentConfig = {
    ...deployment,
    deployment_mode: "local",
    connect_enabled: true,
    external_origin: "https://phone.space.test",
  };

  it("opens Connect phone in the Account pane with Back, Escape, and focus return", async () => {
    vi.spyOn(api, "connectPair").mockResolvedValue({
      nonce: "nonce-1",
      connect_url: "https://phone.space.test/connect?pair=nonce-1",
      expires_in: 300,
    });
    const view = renderDialog("account", {
      mobile: true,
      state: { deployment: localDeployment },
    });

    flush(() => fireEvent.click(button(view.baseElement, "Connect phone…")));
    await waitFor(() => expect(view.baseElement.querySelector(".phone-connect__qr")).toBeTruthy());
    // The pairing replaces the Account body: Settings is the only modal.
    expect(screen.getAllByRole("dialog")).toHaveLength(1);
    expect(screen.getByRole("dialog", { name: "Connect phone" })).toBeTruthy();
    expect(view.baseElement.querySelectorAll(".dialog-layer")).toHaveLength(1);
    expect(view.baseElement.querySelector(".settings-account")).toBeNull();
    expect(view.baseElement.querySelector(".phone-connect-page")).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement).toBe(view.baseElement.querySelector(".phone-connect-page")),
    );

    // Back leaves the subview and returns the keyboard to its opener.
    flush(() => fireEvent.click(element(view.baseElement, ".settings__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".settings-account")).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.baseElement.querySelector("[data-phone-connect-open]"),
      ),
    );
    expect(screen.getAllByRole("dialog")).toHaveLength(1);

    // Escape owns one step inside Settings instead of closing the dialog.
    flush(() => fireEvent.click(button(view.baseElement, "Connect phone…")));
    await waitFor(() => expect(view.baseElement.querySelector(".phone-connect__qr")).toBeTruthy());
    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() => expect(view.baseElement.querySelector(".settings-account")).toBeTruthy());
    expect(screen.getAllByRole("dialog")).toHaveLength(1);
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.baseElement.querySelector("[data-phone-connect-open]"),
      ),
    );
  });

  it("does not reopen Connect phone when the deployment refreshes after Back", async () => {
    vi.spyOn(api, "connectPair").mockResolvedValue({
      nonce: "nonce-1",
      connect_url: "https://phone.space.test/connect?pair=nonce-1",
      expires_in: 300,
    });
    const base = defaults();
    const [state, setState] = createStore<SettingsDialogState>({
      ...base.state,
      deployment: localDeployment,
      autoOpenPhoneConnect: true,
    });
    const view = render(() => (
      <SettingsDialog
        {...base}
        state={state}
        actions={base.actions}
        section="account"
        onSection={() => undefined}
      />
    ));
    await waitFor(() => expect(view.baseElement.querySelector(".phone-connect__qr")).toBeTruthy());
    flush(() => fireEvent.click(element(view.baseElement, ".settings__back")));
    await waitFor(() => expect(view.baseElement.querySelector(".settings-account")).toBeTruthy());

    // A refreshed deployment with the same connect capability must not reopen
    // the subview the User closed manually.
    flush(() =>
      setState((draft) => {
        draft.deployment = { ...localDeployment };
      }),
    );
    flush();
    expect(view.baseElement.querySelector(".phone-connect-page")).toBeNull();
    expect(view.baseElement.querySelector(".settings-account")).toBeTruthy();
  });
});

describe("SettingsDialog personal Model focus", () => {
  it("returns to a personal Model's gear in Chinese", async () => {
    setLocale("zh-CN");
    const personalProvider: Provider = {
      id: "pp1",
      protocol: "chat_completions",
      base_url: "https://api.openai.com/v1",
      vendor: "openai",
      owner: "u1",
      scope: "personal",
    };
    const personalModel: Model = {
      id: "pm1",
      name: "o3",
      provider: "pp1",
      context_limit: 128_000,
      max_output: 8_192,
      reads_images: false,
      thinks: false,
      tools: true,
      thinking: null,
      thinking_levels: [],
      is_default: false,
    };
    const view = renderDialog("models", {
      state: {
        users,
        allowPersonalProviders: true,
        providers: [personalProvider],
        models: [personalModel],
        providersStatus: "ready",
      },
    });

    flush(() => fireEvent.click(screen.getByRole("button", { name: "我的模型" })));
    const card = view.baseElement.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no personal Provider card");
    flush(() => fireEvent.click(within(card).getByRole("button", { name: /展开 .* 的模型/ })));
    const configure = within(card).getByRole("button", { name: "配置 o3" });
    expect(configure.getAttribute("data-model-configure")).toBe("pm1");
    flush(() => fireEvent.click(configure));
    expect(view.baseElement.querySelector(".model-config")).toBeTruthy();
    expect(view.baseElement.querySelector(".settings__heading")?.textContent).toBe("模型");
    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() => expect(view.baseElement.querySelector(".model-config")).toBeNull());
    const restored = view.baseElement.querySelector('[data-model-configure="pm1"]');
    await waitFor(() => expect(document.activeElement).toBe(restored));
  });

  it("returns to a personal Model's gear when its id has selector characters", async () => {
    const specialId = 'pm "o3" ]\n[1]\\';
    const personalProvider: Provider = {
      id: "pp1",
      protocol: "chat_completions",
      base_url: "https://api.openai.com/v1",
      vendor: "openai",
      owner: "u1",
      scope: "personal",
    };
    const personalModel: Model = {
      id: specialId,
      name: "o3",
      provider: "pp1",
      context_limit: 128_000,
      max_output: 8_192,
      reads_images: false,
      thinks: false,
      tools: true,
      thinking: null,
      thinking_levels: [],
      is_default: false,
    };
    const view = renderDialog("models", {
      state: {
        users,
        allowPersonalProviders: true,
        providers: [personalProvider],
        models: [personalModel],
        providersStatus: "ready",
      },
    });

    flush(() => fireEvent.click(screen.getByRole("button", { name: "My models" })));
    const card = view.baseElement.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no personal Provider card");
    flush(() => fireEvent.click(within(card).getByRole("button", { name: /Models for/ })));
    const configure = within(card).getByRole("button", { name: "Configure o3" });
    expect(configure.getAttribute("data-model-configure")).toBe(specialId);
    flush(() => fireEvent.click(configure));
    expect(view.baseElement.querySelector(".model-config")).toBeTruthy();

    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() => expect(view.baseElement.querySelector(".model-config")).toBeNull());
    const restored = Array.from(
      view.baseElement.querySelectorAll<HTMLButtonElement>("[data-model-configure]"),
    ).find((candidate) => candidate.dataset.modelConfigure === specialId);
    expect(restored).toBeTruthy();
    await waitFor(() => expect(document.activeElement).toBe(restored));
  });

  it("shows the Experimental features row only when a visible Lab, Desktop companion, or retryable error exists", () => {
    // 0 Labs default: no Labs row and no Labs content in Preferences.
    const empty = renderDialog("preferences");
    expect(empty.baseElement.querySelector('[data-section="labs"]')).toBeNull();
    expect(empty.baseElement.querySelector('[data-section="space-labs"]')).toBeNull();
    expect(empty.baseElement.textContent).not.toContain("Experimental features");
    expect(empty.baseElement.textContent).toContain("Local cache");
    empty.unmount();

    const labCopy = {
      test_user_lab: {
        title: "settings.labs.voiceRealtime.title" as const,
        description: "settings.labs.voiceRealtime.description" as const,
      },
      test_space_lab: {
        title: "settings.labs.localAppControl.title" as const,
        description: "settings.labs.localAppControl.description" as const,
      },
    };
    const userLab: LabFlagView = {
      key: "test_user_lab",
      scope: "user",
      enabled: false,
      base_enabled: false,
      locked_off: false,
      can_edit: true,
      reason: "default",
    };
    const spaceLab: LabFlagView = {
      key: "test_space_lab",
      scope: "space",
      enabled: true,
      base_enabled: false,
      override_enabled: true,
      locked_off: false,
      can_edit: true,
      reason: "labs_opt_in",
    };

    // A visible User Lab shows the row and opens the dedicated page.
    const personal = renderDialog("preferences", {
      state: { labs: [userLab], flagsStatus: "ready", labCopy },
      actions: { onSetLab: async () => true },
    });
    expect(personal.baseElement.querySelector('[data-section="labs"]')).toBeTruthy();
    expect(within(personal.baseElement).getByRole("region", { name: "Preferences" })).toBeTruthy();
    personal.open("labs");
    expect(
      within(personal.baseElement).getByRole("region", { name: "Experimental features" }),
    ).toBeTruthy();
    expect(personal.baseElement.querySelector('input[name="lab_test_user_lab"]')).toBeTruthy();
    personal.unmount();

    // A Space-only Lab keeps the row and renders flat inside solo Local too.
    const hostedSpace = renderDialog("preferences", {
      state: { labs: [spaceLab], flagsStatus: "ready", labCopy },
      actions: { onSetLab: async () => true },
    });
    expect(hostedSpace.baseElement.querySelector('[data-section="labs"]')).toBeTruthy();
    hostedSpace.unmount();
    const soloSpace = renderDialog("preferences", {
      soloLocal: true,
      memberCount: 1,
      state: {
        deployment: { ...deployment, deployment_mode: "local" },
        users: [users[0]!],
        labs: [spaceLab],
        flagsStatus: "ready",
        labCopy,
      },
      actions: { onSetLab: async () => true },
    });
    expect(soloSpace.baseElement.querySelector('[data-section="labs"]')).toBeTruthy();
    soloSpace.open("labs");
    expect(
      within(soloSpace.baseElement).getByRole("region", { name: "Experimental features" }),
    ).toBeTruthy();
    expect(within(soloSpace.baseElement).queryAllByRole("heading", { level: 3 })).toHaveLength(0);
    expect(soloSpace.baseElement.querySelector('input[name="lab_test_space_lab"]')).toBeTruthy();
    soloSpace.unmount();

    // A failed flag read with registered copy keeps the row for Retry.
    const failed = renderDialog("preferences", {
      state: { labs: [], flagsStatus: "error" },
    });
    expect(failed.baseElement.querySelector('[data-section="labs"]')).toBeTruthy();
    failed.open("labs");
    expect(within(failed.baseElement).getByRole("alert").textContent).toContain(
      "Could not load experimental features.",
    );
    failed.unmount();

    // A cold deep link waits for the first flag snapshot instead of flashing
    // Preferences underneath the Labs address.
    const loading = renderDialog("labs", {
      state: { labs: [], flagsStatus: "idle" },
    });
    expect(
      within(loading.baseElement).getByRole("region", { name: "Experimental features" }),
    ).toBeTruthy();
    loading.unmount();

    // A supported Desktop companion shows the row and the fifth Personal row.
    const [companionSettings] = createSignal<CompanionSettings>({
      supported: true,
      enabled: false,
      orbVisible: true,
      shortcut: null,
      defaultShortcut: "Alt+Space",
      effectiveShortcut: "Alt+Space",
      shortcutRegistered: false,
      shortcutError: null,
    });
    const companion: CompanionSettingsController = {
      desktop: () => true,
      settings: companionSettings,
      ready: () => true,
      busy: () => false,
      save: async () => ({ ok: true }),
    };
    const desktop = renderDialog("labs", {
      companion,
      state: { labs: [], flagsStatus: "ready" },
    });
    expect(desktop.baseElement.querySelector('[data-section="labs"]')).toBeTruthy();
    expect(desktop.baseElement.querySelector('input[name="lab_desktop_companion"]')).toBeTruthy();
    desktop.unmount();
  });

  it("renders the dedicated Labs page with Personal and This Space groups and disarms confirmations on navigation", async () => {
    const labCopy = {
      test_user_lab: {
        title: "settings.labs.voiceRealtime.title" as const,
        description: "settings.labs.voiceRealtime.description" as const,
      },
      test_space_lab: {
        title: "settings.labs.localAppControl.title" as const,
        description: "settings.labs.localAppControl.description" as const,
      },
    };
    const bothLabs: LabFlagView[] = [
      {
        key: "test_user_lab",
        scope: "user",
        enabled: false,
        base_enabled: false,
        locked_off: false,
        can_edit: true,
        reason: "default",
      },
      {
        key: "test_space_lab",
        scope: "space",
        enabled: true,
        base_enabled: false,
        override_enabled: true,
        locked_off: false,
        can_edit: true,
        reason: "labs_opt_in",
      },
    ];
    const onSetLab = vi.fn(async () => true);
    const view = renderDialog("labs", {
      state: { labs: bothLabs, flagsStatus: "ready", labCopy },
      actions: { onSetLab },
    });
    expect(
      Array.from(
        within(view.baseElement)
          .getByRole("navigation", { name: "Settings sections" })
          .querySelectorAll("button"),
      ).map((item) => item.dataset.section),
    ).toEqual([
      "preferences",
      "models",
      "computers",
      "channels",
      "plugins",
      "automations",
      "approvals",
      "vault",
      "usage",
      "members",
      "labs",
    ]);
    expect(view.baseElement.querySelector('[data-section="labs"]')?.textContent).toBe(
      "Experimental features",
    );
    expect(
      within(view.baseElement).getByRole("region", { name: "Experimental features" }),
    ).toBeTruthy();
    expect(view.baseElement.textContent).toContain(
      "Preview features that may change or be removed.",
    );
    const personalGroup = within(view.baseElement).getByRole("heading", {
      name: "Personal",
      level: 3,
    }).parentElement;
    expect(personalGroup?.textContent).toContain("Only affects you.");
    const spaceGroup = within(view.baseElement).getByRole("heading", {
      name: "This Space",
      level: 3,
    }).parentElement;
    expect(spaceGroup?.textContent).toContain("Affects everyone here.");
    expect(view.baseElement.querySelector('input[name="lab_test_user_lab"]')).toBeTruthy();
    const spaceSwitch = view.baseElement.querySelector<HTMLInputElement>(
      'input[name="lab_test_space_lab"]',
    )!;
    flush(() => fireEvent.click(spaceSwitch));
    expect(
      within(view.baseElement).queryByRole("button", { name: "Turn off for everyone" }),
    ).toBeTruthy();
    expect(view.baseElement.textContent).toContain(
      "Everyone in this Space will lose access to this feature.",
    );
    // Cancel returns focus to the original switch.
    flush(() => fireEvent.click(button(view.baseElement, "Cancel")));
    expect(
      within(view.baseElement).queryByRole("button", { name: "Turn off for everyone" }),
    ).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(spaceSwitch));

    // Switching sections disarms a pending confirmation.
    flush(() => fireEvent.click(spaceSwitch));
    expect(
      within(view.baseElement).queryByRole("button", { name: "Turn off for everyone" }),
    ).toBeTruthy();
    view.open("models");
    view.open("labs");
    expect(
      within(view.baseElement).queryByRole("button", { name: "Turn off for everyone" }),
    ).toBeNull();
  });

  it("keeps Space Labs read-only as plain text for a non-admin Member", () => {
    const labCopy = {
      test_user_lab: {
        title: "settings.labs.voiceRealtime.title" as const,
        description: "settings.labs.voiceRealtime.description" as const,
      },
      test_space_lab: {
        title: "settings.labs.localAppControl.title" as const,
        description: "settings.labs.localAppControl.description" as const,
      },
    };
    const bothLabs: LabFlagView[] = [
      {
        key: "test_user_lab",
        scope: "user",
        enabled: false,
        base_enabled: false,
        locked_off: false,
        can_edit: true,
        reason: "default",
      },
      {
        key: "test_space_lab",
        scope: "space",
        enabled: true,
        base_enabled: false,
        override_enabled: true,
        locked_off: false,
        can_edit: false,
        reason: "labs_opt_in",
      },
    ];
    const view = renderDialog("labs", {
      state: {
        account: { ...account, is_admin: false, role: "member" },
        labs: bothLabs,
        flagsStatus: "ready",
        labCopy,
      },
      actions: { onSetLab: async () => true },
    });
    expect(view.baseElement.querySelector('[data-section="labs"]')).toBeTruthy();
    expect(view.baseElement.querySelector('input[name="lab_test_user_lab"]')).toBeTruthy();
    expect(view.baseElement.querySelector('input[name="lab_test_space_lab"]')).toBeNull();
    const spaceGroup = within(view.baseElement).getByRole("heading", {
      name: "This Space",
      level: 3,
    }).parentElement;
    expect(spaceGroup?.querySelector('[class~="badge"]')).toBeNull();
    expect(spaceGroup?.querySelector('[class~="switch-row__text"]')?.textContent).toBe("On");
    expect(spaceGroup?.textContent).toContain("Only the Space Owner and Admins can change these.");
  });

  it("merges Labs into one flat list in a personal Local Space and keeps the legacy address on the page", () => {
    const labCopy = {
      test_user_lab: {
        title: "settings.labs.voiceRealtime.title" as const,
        description: "settings.labs.voiceRealtime.description" as const,
      },
      test_space_lab: {
        title: "settings.labs.localAppControl.title" as const,
        description: "settings.labs.localAppControl.description" as const,
      },
    };
    const bothLabs: LabFlagView[] = [
      {
        key: "test_user_lab",
        scope: "user",
        enabled: false,
        base_enabled: false,
        locked_off: false,
        can_edit: true,
        reason: "default",
      },
      {
        key: "test_space_lab",
        scope: "space",
        enabled: true,
        base_enabled: false,
        override_enabled: true,
        locked_off: false,
        can_edit: true,
        reason: "labs_opt_in",
      },
    ];
    const view = renderDialog("space-labs", {
      soloLocal: true,
      memberCount: 1,
      state: {
        deployment: { ...deployment, deployment_mode: "local" },
        users: [users[0]!],
        labs: bothLabs,
        flagsStatus: "ready",
        labCopy,
      },
      actions: { onSetLab: async () => true },
    });
    expect(
      within(view.baseElement).getByRole("region", { name: "Experimental features" }),
    ).toBeTruthy();
    expect(within(view.baseElement).queryAllByRole("heading", { level: 3 })).toHaveLength(0);
    expect(view.baseElement.querySelector('input[name="lab_test_user_lab"]')).toBeTruthy();
    expect(view.baseElement.querySelector('input[name="lab_test_space_lab"]')).toBeTruthy();
    expect(view.baseElement.textContent).toContain(
      "Preview features that may change or be removed.",
    );
  });

  it("returns from the mobile Labs page to the list with focus on its row", async () => {
    const labCopy = {
      test_user_lab: {
        title: "settings.labs.voiceRealtime.title" as const,
        description: "settings.labs.voiceRealtime.description" as const,
      },
    };
    const view = renderDialog("labs", {
      mobile: true,
      state: {
        labs: [
          {
            key: "test_user_lab",
            scope: "user",
            enabled: false,
            base_enabled: false,
            locked_off: false,
            can_edit: true,
            reason: "default",
          },
        ],
        flagsStatus: "ready",
        labCopy,
      },
      actions: { onSetLab: async () => true },
    });
    expect(
      within(view.baseElement).getByRole("region", { name: "Experimental features" }),
    ).toBeTruthy();
    const back = within(view.baseElement).getByRole("button", { name: "Back to Settings" });
    flush(() => fireEvent.click(back));
    expect(
      within(view.baseElement).getByRole("navigation", { name: "Settings sections" }),
    ).toBeTruthy();
    expect(
      within(view.baseElement).queryByRole("region", { name: "Experimental features" }),
    ).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(view.baseElement.querySelector('[data-section="labs"]')),
    );
  });
});

describe("SettingsDialog Permissions shell", () => {
  it("opens the tool rules as its own wide page and returns to Permissions", () => {
    const view = renderDialog("approvals");

    flush(() => fireEvent.click(button(view.baseElement, "View and manage")));
    expect(view.baseElement.querySelector(".settings__heading")?.textContent).toBe(
      "Saved permissions",
    );
    expect(view.baseElement.querySelector(".approvals-tools")).toBeTruthy();
    expect(view.baseElement.querySelector(".settings__page-title")).toBeNull();

    flush(() => fireEvent.click(element(view.baseElement, ".settings__back")));
    expect(view.baseElement.querySelector(".settings__heading")).toBeNull();
    expect(view.baseElement.querySelector(".settings__permissions-head")?.textContent).toBe(
      "Approvals",
    );
    expect(view.baseElement.querySelector(".settings__page-title")?.textContent).toBe("Approvals");
  });

  it("keeps the rule draft and returns to the hosted-only form from Computers", async () => {
    const localComputer = {
      ...computer,
      id: "p1",
      kind: "local",
      name: "Pluto",
      working_dir: "/home/ada",
    } satisfies Computer;
    const localBot = {
      ...bot,
      id: "b2",
      name: "Local",
      computer: "p1",
      chat: "chat2",
    } satisfies Bot;
    const view = renderDialog("approvals", {
      state: {
        computers: [computer, localComputer],
        bots: [bot, localBot],
      },
    });
    flush(() => fireEvent.click(button(view.baseElement, "View and manage")));
    flush(() => fireEvent.click(button(view.baseElement, "Add file or command rule")));
    const input = within(view.baseElement).getByRole("textbox", {
      name: "Path prefix",
    }) as HTMLInputElement;
    flush(() => fireEvent.input(input, { target: { value: "/photos/" } }));

    flush(() =>
      fireEvent.click(within(view.baseElement).getByRole("button", { name: "Bot: Local" })),
    );
    await waitFor(() =>
      expect(within(document.body).getAllByRole("menuitemradio").length).toBeGreaterThan(0),
    );
    flush(() =>
      fireEvent.click(within(document.body).getByRole("menuitemradio", { name: "Nova" })),
    );
    expect(within(view.baseElement).getByRole("button", { name: "Bot: Nova" })).toBeTruthy();

    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("button", { name: "Go to computer settings" }),
      ),
    );
    expect(within(view.baseElement).getByRole("region", { name: "Computers" })).toBeTruthy();
    flush(() =>
      fireEvent.click(within(view.baseElement).getByRole("button", { name: "Back to Approvals" })),
    );
    expect(within(view.baseElement).getByRole("region", { name: "Approvals" })).toBeTruthy();
    expect(within(view.baseElement).getByRole("button", { name: "Bot: Nova" })).toBeTruthy();
    const returned = within(view.baseElement).getByRole("button", {
      name: "Go to computer settings",
    });
    await waitFor(() => expect(document.activeElement).toBe(returned));

    flush(() =>
      fireEvent.click(within(view.baseElement).getByRole("button", { name: "Bot: Nova" })),
    );
    await waitFor(() =>
      expect(within(document.body).getAllByRole("menuitemradio").length).toBeGreaterThan(0),
    );
    flush(() =>
      fireEvent.click(within(document.body).getByRole("menuitemradio", { name: "Local" })),
    );
    expect(
      (
        within(view.baseElement).getByRole("textbox", {
          name: "Path prefix",
        }) as HTMLInputElement
      ).value,
    ).toBe("/photos/");
  });

  it("pins the wide Permissions title only after the page scrolls", () => {
    const view = renderDialog("approvals");
    expect(view.baseElement.querySelector(".settings__permissions-head")?.textContent).toBe(
      "Approvals",
    );
    expect(view.baseElement.querySelector(".settings__permissions-head--lifted")).toBeNull();

    const pane = element<HTMLElement>(view.baseElement, ".settings__pane");
    pane.scrollTop = 120;
    flush(() => fireEvent.scroll(pane));
    expect(view.baseElement.querySelector(".settings__permissions-head--lifted")).toBeTruthy();
    expect(view.baseElement.querySelector(".settings--lifted")).toBeTruthy();
  });

  it("returns the keyboard to a typed rule after Keep editing", async () => {
    const view = renderDialog("approvals");
    flush(() => fireEvent.click(button(view.baseElement, "Add exception: Ask first")));
    const input = view.baseElement.querySelector<HTMLTextAreaElement>(
      '[name="approval_exception_ask"]',
    );
    if (!input) throw new Error("no exception rule field");
    fireEvent.input(input, { target: { value: "Ask before sending invoices" } });
    flush(() => input.focus());

    flush(() =>
      fireEvent.click(
        view.baseElement.querySelector<HTMLButtonElement>('[data-section="models"]') as HTMLElement,
      ),
    );
    expect(screen.getByText("Discard this exception?")).toBeTruthy();

    const confirm = view.baseElement.querySelector(".dialog--sm");
    if (!confirm) throw new Error("no discard confirmation");
    const keepEditing = Array.from(
      confirm.querySelectorAll<HTMLButtonElement>(".dialog__foot button"),
    )[0];
    flush(() => fireEvent.click(keepEditing as HTMLButtonElement));

    const kept = view.baseElement.querySelector<HTMLTextAreaElement>(
      '[name="approval_exception_ask"]',
    );
    expect(kept?.value).toBe("Ask before sending invoices");
    await waitFor(() => expect(document.activeElement).toBe(kept));
  });

  it("returns from a Computer opened on Permissions to the Permissions page", () => {
    const localComputer = {
      ...computer,
      kind: "local",
      working_dir: "/home/ada",
    } as Computer;
    const view = renderDialog("approvals", { state: { computers: [localComputer] } });

    flush(() => fireEvent.click(button(view.baseElement, "Computer settings: Nova's Computer")));
    expect(view.baseElement.querySelector(".computers-detail")).toBeTruthy();
    expect(view.baseElement.querySelector(".settings__back")?.getAttribute("aria-label")).toBe(
      "Back to Approvals",
    );

    flush(() => fireEvent.click(element(view.baseElement, ".settings__back")));
    expect(view.baseElement.querySelector(".settings__pane")?.getAttribute("aria-label")).toBe(
      "Approvals",
    );
    expect(view.baseElement.querySelector(".computers-detail")).toBeNull();

    flush(() => fireEvent.click(button(view.baseElement, "Computer settings: Nova's Computer")));
    flush(() => expect(closeShortcutLayer()).toBe(true));
    expect(view.baseElement.querySelector(".settings__pane")?.getAttribute("aria-label")).toBe(
      "Approvals",
    );
  });
});
