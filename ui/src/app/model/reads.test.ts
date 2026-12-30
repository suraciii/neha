import { createRoot, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { type ChatState, emptyChatState } from "@/pages/chat";
import { emptySettingsState } from "@/pages/settings";
import type {
  Account,
  Commands,
  ComputerCapability,
  DeploymentConfig,
  SpaceInvitation,
  SpaceLimitsView,
  SpaceMember,
  SpaceSettings,
} from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { createAppReads } from "./reads";
import { emptyShellState } from "./store";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

const adminAccount: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "admin" };
const sampleInvitation: SpaceInvitation = {
  id: "i1",
  label: "Grace",
  created_at: 1_700_000_000_000_000,
  expires_at: 1_700_086_400_000_000,
  status: "pending",
  max_uses: 1,
  use_count: 0,
};
const sampleCapability: ComputerCapability = {
  hosted_computers: true,
  limit: 3,
  used: 1,
  space_limit: 10,
  space_used: 2,
  always_on: false,
  compute_supported: false,
  compute_rate_micro_usd_per_hour: 0,
  compute_paused: false,
};
const deployment: DeploymentConfig = {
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
  root_origin: "https://neha.test",
  domain: "neha.test",
  password_login: true,
  external_providers: [],
  account: null,
};

const disposers: (() => void)[] = [];
afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  vi.restoreAllMocks();
});

function setup(account: Account = adminAccount) {
  const [chatState, setChatState] = createStore<ChatState>({
    ...emptyChatState(),
    users: [
      {
        id: account.id,
        display_name: account.display_name,
        role: account.role === "owner" || account.role === "admin" ? account.role : "member",
        authenticator: false,
      },
      { id: "u2", display_name: "Grace", role: "member", authenticator: false },
    ],
  });
  const [settingsState, setSettingsState] = createStore(emptySettingsState());
  const [shellState, setShellState] = createStore({
    ...emptyShellState(),
    account,
  });

  vi.spyOn(api, "spaceBootstrap").mockRejectedValue(new ApiError(404, "not_found", "not found"));
  vi.spyOn(api, "deploymentConfig").mockResolvedValue(deployment);
  const spaceMembers = vi.spyOn(api, "spaceMembers").mockResolvedValue([
    {
      local_user_id: account.id,
      display_name: account.display_name,
      role: account.role,
      has_authenticator: false,
    } as SpaceMember,
    {
      local_user_id: "u2",
      display_name: "Grace",
      role: "member",
      has_authenticator: false,
    } as SpaceMember,
  ]);
  const spaceInvitations = vi.spyOn(api, "spaceInvitations").mockResolvedValue([sampleInvitation]);

  const command = vi.fn(async (name: string) => {
    switch (name) {
      case "space_settings":
        return {
          your_spaces_url: null,
          welcome_bot: true,
          automations_paused: true,
          allow_personal_providers: false,
          default_thinking: "medium",
        };
      case "computer_capabilities":
        return sampleCapability;
      case "provider_list":
      case "model_list":
        return [];
      default:
        throw new Error(`unexpected command ${name}`);
    }
  });
  const commands = { command } as unknown as Commands;

  let reads!: ReturnType<typeof createAppReads>;
  createRoot((dispose) => {
    disposers.push(dispose);
    reads = createAppReads({
      commands,
      chatState,
      settingsState,
      shellState,
      updateChat: (patch) => setChatState((draft) => Object.assign(draft, patch)),
      updateSettings: (patch) => setSettingsState((draft) => Object.assign(draft, patch)),
      updateShell: (patch) => setShellState((draft) => Object.assign(draft, patch)),
      hostFallback: () => false,
    });
  });
  flush();

  return {
    reads,
    chatState,
    settingsState,
    shellState,
    command,
    spaceMembers,
    spaceInvitations,
  };
}

describe("createAppReads shared settings reads", () => {
  it("drops an in-flight Settings invitation read after a People event demotes self", async () => {
    const { reads, settingsState, shellState, spaceMembers, spaceInvitations } = setup();
    const pendingInvitations = deferred<SpaceInvitation[]>();
    spaceInvitations.mockReturnValueOnce(pendingInvitations.promise);

    // Settings opens and asks for invitations while the caller is still an Admin.
    const inFlight = reads.sharedSettingsReads.refreshInvitations();
    await Promise.resolve();
    expect(settingsState.invitationsStatus).toBe("loading");

    // Another client demotes the caller before the invitation read answers.
    spaceMembers.mockResolvedValueOnce([
      {
        local_user_id: "u1",
        display_name: "Ada",
        role: "member",
        has_authenticator: false,
      } as SpaceMember,
    ]);
    await reads.sharedSettingsReads.refreshPeople();

    expect(shellState.account?.is_admin).toBe(false);
    expect(settingsState.invitations).toEqual([]);
    expect(settingsState.invitationsStatus).toBe("idle");

    // The older invitation response arrives late and must be discarded.
    pendingInvitations.resolve([sampleInvitation]);
    await inFlight;

    expect(settingsState.invitations).toEqual([]);
    expect(settingsState.invitationsStatus).toBe("idle");
  });

  it("still refreshes policies, desktop capabilities, and invitations when spaceMembers fails", async () => {
    const { reads, settingsState, spaceMembers, spaceInvitations } = setup();
    spaceMembers.mockRejectedValueOnce(new Error("members unavailable"));

    flush(() => reads.setPeopleEvents((count) => count + 1));
    await vi.waitFor(() => expect(settingsState.invitationsStatus).toBe("ready"));

    expect(settingsState.usersStatus).toBe("error");
    expect(settingsState.policiesStatus).toBe("ready");
    expect(settingsState.automationsPaused).toBe(true);
    expect(settingsState.allowPersonalProviders).toBe(false);
    expect(settingsState.computersCapability).toEqual(sampleCapability);
    expect(spaceInvitations).toHaveBeenCalledTimes(1);
    expect(settingsState.invitations).toEqual([sampleInvitation]);
  });

  it("keeps a newer refreshUsers retry over a slower People event read", async () => {
    const { reads, settingsState, spaceMembers } = setup();
    const slowEventRead = deferred<SpaceMember[]>();
    spaceMembers.mockReturnValueOnce(slowEventRead.promise).mockResolvedValueOnce([
      {
        local_user_id: "u1",
        display_name: "Ada New",
        role: "admin",
        has_authenticator: false,
      } as SpaceMember,
    ]);

    const eventSync = reads.sharedSettingsReads.refreshPeople(false);
    await Promise.resolve();
    await reads.sharedSettingsReads.refreshUsers();
    expect(settingsState.users.map((user) => user.display_name)).toEqual(["Ada New"]);

    slowEventRead.resolve([
      {
        local_user_id: "u1",
        display_name: "Ada Stale",
        role: "admin",
        has_authenticator: false,
      } as SpaceMember,
    ]);
    await eventSync;

    expect(settingsState.users.map((user) => user.display_name)).toEqual(["Ada New"]);
  });

  it("discards a stale desktop capability answer after sign-out", async () => {
    const { reads, settingsState, command } = setup();
    const pendingCapability = deferred<ComputerCapability>();
    command.mockImplementationOnce(async () => await pendingCapability.promise);

    const read = reads.sharedSettingsReads.refreshDesktopCapability();
    reads.clearForSignedOut();
    pendingCapability.resolve(sampleCapability);
    await read;

    expect(settingsState.computersCapability.hosted_computers).toBe(false);
    expect(settingsState.computersCapability.limit).toBe(0);
  });

  it("prefers server solo_local from space_settings over local inference and falls back when omitted", async () => {
    const { reads, command, spaceInvitations } = setup();
    reads.setDeployment({
      initialized: true,
      ux_mode: "single",
      address_mode: "single_origin",
      deployment_mode: "local",
      require_email: false,
      email_delivery: false,
      email_otp_enabled: false,
      registration_mode: "invite_only",
      default_space_quota: 0,
      passkey_enabled: false,
      default_space_id: "s1",
      root_origin: "http://127.0.0.1:7337",
      domain: "localhost",
      password_login: true,
      external_providers: [],
      account: null,
    });
    // Two users in chatState -> client fallback says false until server says otherwise.
    flush();
    expect(reads.soloLocal()).toBe(false);

    const baseSpaceSettings: SpaceSettings = {
      welcome_bot: true,
      automations_paused: false,
      allow_personal_providers: true,
      default_thinking: "medium",
      default_thinking_preference: null,
      hosted: false,
      your_spaces_url: null,
      space_name: null,
    };

    // Authoritative server verdict overrides local fallback.
    flush(() => reads.acceptSpaceSettings({ ...baseSpaceSettings, solo_local: true }));
    expect(reads.soloLocal()).toBe(true);

    // N-1 omitted solo_local leaves existing signal intact, and sign-out resets to fallback.
    flush(() => reads.acceptSpaceSettings({ ...baseSpaceSettings }));
    expect(reads.soloLocal()).toBe(true);
    flush(() => reads.clearForSignedOut());
    expect(reads.soloLocal()).toBe(false);

    // In syncPeople(), syncSpacePolicies() finishes before syncInvitations(), so
    // a server transition to solo_local: true suppresses the invitations read.
    command.mockImplementation(async (name: string) => {
      if (name === "space_settings") {
        return {
          your_spaces_url: null,
          welcome_bot: true,
          automations_paused: false,
          allow_personal_providers: true,
          default_thinking: "medium",
          hosted: false,
          solo_local: true,
        };
      }
      if (name === "computer_capabilities") return sampleCapability;
      return [];
    });
    await reads.sharedSettingsReads.refreshPeople();
    expect(reads.soloLocal()).toBe(true);
    expect(spaceInvitations).not.toHaveBeenCalled();
  });

  it("syncs the Space limits view from space_settings and clears it when an older Space omits limits", async () => {
    const { reads, settingsState, command } = setup();
    const limits: SpaceLimitsView = {
      max_concurrent_runs_per_bot: {
        value: 5,
        default: 3,
        ceiling: 64,
        source: "space",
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
        value: 7,
        default: 3,
        ceiling: 10,
        source: "config",
        clamped: false,
      },
      usage: {
        running_main: 2,
        queued_main: 1,
        running_subagents: 0,
        queued_subagents: 0,
        active_automations: 1,
      },
    };
    command.mockImplementation(async (name: string) => {
      if (name === "space_settings") {
        return {
          your_spaces_url: null,
          welcome_bot: true,
          automations_paused: false,
          allow_personal_providers: true,
          default_thinking: "medium",
          hosted: false,
          limits,
        };
      }
      if (name === "computer_capabilities") return sampleCapability;
      if (name === "provider_list" || name === "model_list") return [];
      throw new Error(`unexpected command ${name}`);
    });

    expect(await reads.sharedSettingsReads.refreshSpacePolicies()).toBe(true);
    expect(settingsState.spaceLimits).toEqual(limits);

    command.mockImplementation(async (name: string) => {
      if (name === "space_settings") {
        return {
          your_spaces_url: null,
          welcome_bot: true,
          automations_paused: false,
          allow_personal_providers: true,
          default_thinking: "medium",
          hosted: false,
        };
      }
      if (name === "computer_capabilities") return sampleCapability;
      if (name === "provider_list" || name === "model_list") return [];
      throw new Error(`unexpected command ${name}`);
    });
    expect(await reads.sharedSettingsReads.refreshSpacePolicies()).toBe(true);
    expect(settingsState.spaceLimits).toBeNull();
  });
});
