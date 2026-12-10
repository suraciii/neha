import { createRoot, createStore } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  type Account,
  ApiError,
  api,
  type Commands,
  type CreatedSpaceInvitation,
  type DeploymentConfig,
  ProtocolError,
  type SpaceInvitation,
  type SpaceMember,
} from "@/shared/api";
import { createSettings, type SettingsDeps, type SettingsSection } from "./settings";
import { emptySettingsState } from "./store";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const config: DeploymentConfig = {
  initialized: true,
  ux_mode: "single",
  address_mode: "single_origin",
  require_email: false,
  email_delivery: false,
  passkey_enabled: false,
  default_space_id: "s1",
  root_origin: "https://neha.test",
};
const owner: SpaceMember = {
  local_user_id: "u1",
  account_id: "a1",
  email: null,
  username: "ada",
  display_name: "Ada",
  role: "owner",
  joined_at: 0,
  is_owner: true,
  is_operator: true,
  has_authenticator: false,
};
const member: SpaceMember = {
  local_user_id: "u2",
  account_id: "a2",
  email: null,
  username: "grace",
  display_name: "Grace",
  role: "member",
  joined_at: 0,
  is_owner: false,
  is_operator: false,
  has_authenticator: true,
};
const invitation: SpaceInvitation = {
  id: "i1",
  label: "Grace",
  created_at: 1_700_000_000_000_000,
  expires_at: 1_700_086_400_000_000,
  status: "pending",
};

const disposers: (() => void)[] = [];
afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  vi.restoreAllMocks();
});

function harness(viewer: Account = account, deploymentConfig: DeploymentConfig = config) {
  const hostConfig = vi.spyOn(api, "deploymentConfig").mockResolvedValue(deploymentConfig);
  const [state, setState] = createStore(emptySettingsState());
  const command = vi.fn(async (name: string): Promise<unknown> => {
    if (name === "space_settings") {
      return {
        your_spaces_url: null,
        welcome_bot: true,
        standing_work_paused: false,
      };
    }
    if (name === "user_set_role" || name === "user_transfer") return { user: "u2", users: [] };
    throw new Error(`unexpected command ${name}`);
  });
  const commands = { command, subscribe: vi.fn(async () => {}) } as unknown as Commands;
  const route: { open: boolean; section: SettingsSection | null } = { open: false, section: null };
  let settings!: ReturnType<typeof createSettings>;
  const dispose = createRoot((end) => {
    settings = createSettings({
      commands,
      state,
      setState,
      account: () => viewer,
      setAccount: vi.fn(),
      setComputers: vi.fn(),
      setProvidersModels: vi.fn(),
      refreshVault: vi.fn(async () => "ready" as const),
      peopleEvents: () => 0,
      providerEvents: () => 0,
      computerEvents: () => 0,
      loadMutes: vi.fn(async () => {}),
      readInFlightMode: vi.fn(async () => {}),
      writeInFlightMode: vi.fn(async () => {}),
      readApprovalMode: vi.fn(async () => {}),
      writeApprovalMode: vi.fn(async () => {}),
      open: () => route.open,
      section: () => route.section,
    } satisfies SettingsDeps);
    return () => end();
  });
  disposers.push(dispose);
  return { settings, state, setState, command, hostConfig };
}

describe("Space Settings requests", () => {
  it("reads Members from the Space endpoint and maps local identities", async () => {
    vi.spyOn(api, "spaceMembers").mockResolvedValue([owner, member]);
    const { settings, state } = harness();

    await settings.refreshUsers();

    expect(api.spaceMembers).toHaveBeenCalledOnce();
    expect(state.members).toEqual([owner, member]);
    expect(state.users.map((user) => user.id)).toEqual(["u1", "u2"]);
    expect(state.users[1]?.authenticator).toBe(true);
  });

  it("keeps the last Members on a failed reread and offers the same reader for Retry", async () => {
    const read = vi.spyOn(api, "spaceMembers").mockResolvedValue([owner, member]);
    const { settings, state } = harness();
    await settings.refreshUsers();
    read.mockRejectedValueOnce(new Error("offline"));

    await settings.refreshUsers();

    expect(state.usersStatus).toBe("error");
    expect(state.members).toEqual([owner, member]);
  });

  it("creates a labeled Space invitation with a request id and returns the live link once", async () => {
    const created: CreatedSpaceInvitation = {
      url: "https://neha.test/space-invite#one-time",
      invitation,
    };
    const create = vi.spyOn(api, "createSpaceInvitation").mockResolvedValue(created);
    vi.spyOn(api, "spaceInvitations").mockResolvedValue([invitation]);
    const { settings, state } = harness();

    const answer = await settings.createInvitation("Grace");

    expect(answer).toEqual(created);
    expect(create).toHaveBeenCalledWith("Grace", expect.stringMatching(/^[0-9a-f-]{36}$/), 1);
    expect(state.invitations).toEqual([invitation]);
  });

  it("revokes through the Space endpoint and rereads the list", async () => {
    const revoke = vi.spyOn(api, "revokeSpaceInvitation").mockResolvedValue(undefined);
    const list = vi.spyOn(api, "spaceInvitations").mockResolvedValue([]);
    const { settings, state, setState } = harness();
    setState((draft) => {
      draft.invitations = [invitation];
    });

    expect(await settings.revokeInvitation("i1")).toBe(true);

    expect(revoke).toHaveBeenCalledWith("i1");
    expect(list).toHaveBeenCalledOnce();
    expect(state.invitations).toEqual([]);
  });

  it("reuses the request id after an uncertain create and accepts a replay without a URL", async () => {
    const replay: CreatedSpaceInvitation = { url: null, invitation };
    const create = vi
      .spyOn(api, "createSpaceInvitation")
      .mockRejectedValueOnce(new TypeError("connection lost"))
      .mockResolvedValueOnce(replay);
    vi.spyOn(api, "spaceInvitations").mockResolvedValue([invitation]);
    const { settings, state } = harness();

    expect(await settings.createInvitation("Grace")).toBeNull();
    expect(await settings.createInvitation("Grace")).toEqual(replay);

    expect(create).toHaveBeenCalledTimes(2);
    expect(create.mock.calls[0]?.[1]).toBe(create.mock.calls[1]?.[1]);
    expect(state.invitations).toEqual([invitation]);
  });

  it("changes roles through the Command Surface and refreshes the Control Plane view", async () => {
    vi.spyOn(api, "spaceMembers").mockResolvedValue([owner, { ...member, role: "admin" }]);
    const { settings, command } = harness();

    expect(await settings.setUserRole("u2", "admin")).toBe(true);

    expect(command).toHaveBeenCalledWith("user_set_role", { user: "u2", role: "admin" });
    expect(api.spaceMembers).toHaveBeenCalledOnce();
  });

  it("treats cleanup_pending as a successful removal and refreshes", async () => {
    vi.spyOn(api, "removeMember").mockRejectedValue(
      new ApiError(503, "cleanup_pending", "cleanup continues"),
    );
    const read = vi.spyOn(api, "spaceMembers").mockResolvedValue([owner]);
    const { settings } = harness();

    expect(await settings.removeMember("u2")).toBe("cleanup_pending");
    expect(read).toHaveBeenCalledOnce();
  });

  it("resets another Member's Authenticator through the Operator-only Space route", async () => {
    const reset = vi.spyOn(api, "resetMemberAuthenticator").mockResolvedValue(undefined);
    const read = vi
      .spyOn(api, "spaceMembers")
      .mockResolvedValue([owner, { ...member, has_authenticator: false }]);
    const { settings, state } = harness();

    expect(await settings.resetAuthenticator("u2")).toBe(true);

    expect(reset).toHaveBeenCalledWith("u2");
    expect(read).toHaveBeenCalledOnce();
    expect(state.members[1]?.has_authenticator).toBe(false);
  });

  it("takes deployment mode from the Control Plane config", async () => {
    const deployment = {
      ...config,
      ux_mode: "multi",
      address_mode: "subdomain",
      require_email: true,
      default_space_id: null,
    } as const;
    const { settings, state, hostConfig } = harness(account, deployment);

    expect(await settings.refreshSpacePolicies()).toBe(true);

    expect(state.deployment?.address_mode).toBe("subdomain");
    expect(state.yourSpacesUrl).toBe("https://neha.test/your-spaces");
    expect(state.deployment?.require_email).toBe(true);
    expect(hostConfig).toHaveBeenCalledOnce();
  });

  it("reads a Subdomain Space context from the Control Plane config", async () => {
    const deployment = {
      ...config,
      ux_mode: "multi",
      address_mode: "subdomain",
      require_email: true,
      default_space_id: null,
      space_name: "Work",
    } as const;
    const { settings, state, hostConfig } = harness(account, deployment);

    expect(await settings.refreshSpacePolicies()).toBe(true);

    expect(hostConfig).toHaveBeenCalledOnce();
    expect(state.deployment?.address_mode).toBe("subdomain");
    expect(state.deployment?.root_origin).toBe("https://neha.test");
    expect(state.deployment?.space_name).toBe("Work");
    expect(state.accountUrl).toBe("https://neha.test/account");
  });

  it("treats an equal root origin as SingleOrigin for inline security", async () => {
    const deployment = {
      ...config,
      root_origin: location.origin,
      passkey_enabled: true,
    };
    const { settings, state, hostConfig } = harness(account, deployment);

    expect(await settings.refreshSpacePolicies()).toBe(true);

    expect(hostConfig).toHaveBeenCalledOnce();
    expect(state.deployment?.address_mode).toBe("single_origin");
    expect(state.deployment?.ux_mode).toBe("single");
    expect(state.deployment?.passkey_enabled).toBe(true);
    expect(state.deployment?.require_email).toBe(false);
    expect(state.accountUrl).toBeNull();
  });

  it("tests a Provider connection without turning its refusal into a form error", async () => {
    const { settings, state, command } = harness();
    command.mockImplementation(async (name: string) => {
      if (name === "provider_test") {
        return { ok: false, latency_ms: 4, error_kind: "auth" };
      }
      throw new Error(`unexpected command ${name}`);
    });

    const result = await settings.testProvider({ provider: "p1" });

    expect(result).toEqual({ ok: false, latency_ms: 4, error_kind: "auth" });
    expect(command).toHaveBeenCalledWith("provider_test", { provider: "p1" });
    expect(state.manageError).toBeNull();
  });

  it("saves a Provider's fields before its replacement key", async () => {
    const { settings, command } = harness();
    const asked: string[] = [];
    command.mockImplementation(async (name: string) => {
      asked.push(name);
      if (name === "provider_edit" || name === "provider_update") return undefined;
      if (name === "provider_list" || name === "model_list") return [];
      throw new Error(`unexpected command ${name}`);
    });

    expect(
      await settings.saveProviderEdit("p1", { name: "Production", api_key: "sk-new" }),
    ).toEqual({ ok: true, message: null });

    expect(asked.slice(0, 2)).toEqual(["provider_edit", "provider_update"]);
    expect(command).toHaveBeenCalledWith("provider_edit", {
      provider: "p1",
      name: "Production",
    });
    expect(command).toHaveBeenCalledWith("provider_update", {
      provider: "p1",
      api_key: "sk-new",
    });
  });

  it("keeps the Provider dialog's backend message on a failed save", async () => {
    const { settings, state, command } = harness();
    command.mockImplementation(async (name: string) => {
      if (name === "provider_edit") {
        throw new ProtocolError("invalid_argument", "the name is too long");
      }
      throw new Error(`unexpected command ${name}`);
    });

    const outcome = await settings.saveProviderEdit("p1", { name: "long" });

    expect(outcome).toEqual({ ok: false, message: "the name is too long" });
    expect(state.manageError).toBe("the name is too long");
  });

  it("enables several Models in one command and returns what stayed enabled", async () => {
    const { settings, command } = harness();
    const result = { provider: "p1", models: [], default_model: "m1", kept_enabled: ["m1"] };
    command.mockImplementation(async (name: string) => {
      if (name === "model_set_enabled") return result;
      if (name === "provider_list" || name === "model_list") return [];
      throw new Error(`unexpected command ${name}`);
    });

    expect(await settings.setProviderModelsEnabled("p1", ["m1"], false)).toEqual(result);

    expect(command).toHaveBeenCalledWith("model_set_enabled", {
      provider: "p1",
      models: ["m1"],
      enabled: false,
    });
  });
});
