import { createRoot, createStore } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  type Account,
  ApiError,
  api,
  type Commands,
  type CreatedSpaceInvitation,
  type DeploymentConfig,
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

function harness(viewer: Account = account) {
  const [state, setState] = createStore(emptySettingsState());
  const command = vi.fn(async (name: string): Promise<unknown> => {
    if (name === "space_settings") {
      return {
        hosted: false,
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
      open: () => route.open,
      section: () => route.section,
    } satisfies SettingsDeps);
    return () => end();
  });
  disposers.push(dispose);
  return { settings, state, setState, command };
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
    expect(create).toHaveBeenCalledWith("Grace", expect.stringMatching(/^[0-9a-f-]{36}$/));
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

  it("takes deployment mode from config rather than space_settings.hosted", async () => {
    vi.spyOn(api, "deploymentConfig").mockResolvedValue({
      ...config,
      ux_mode: "multi",
      address_mode: "subdomain",
      require_email: true,
      default_space_id: null,
    });
    const { settings, state } = harness();

    expect(await settings.refreshSpacePolicies()).toBe(true);

    expect(state.deployment?.address_mode).toBe("subdomain");
    expect(state.yourSpacesUrl).toBe("https://neha.test/your-spaces");
    expect(state.hosted).toBe(true);
  });

  it("derives a Subdomain Space context without calling the root", async () => {
    const hostConfig = vi.spyOn(api, "deploymentConfig");
    const { settings, state, command } = harness();
    command.mockImplementation(async (name: string) => {
      if (name === "space_settings") {
        return {
          hosted: true,
          your_spaces_url: "https://neha.test",
          space_name: "Work",
          welcome_bot: true,
          standing_work_paused: false,
        };
      }
      throw new Error(`unexpected command ${name}`);
    });

    expect(await settings.refreshSpacePolicies()).toBe(true);

    expect(hostConfig).not.toHaveBeenCalled();
    expect(state.deployment?.address_mode).toBe("subdomain");
    expect(state.deployment?.root_origin).toBe("https://neha.test");
    expect(state.deployment?.space_name).toBe("Work");
    expect(state.accountUrl).toBe("https://neha.test/account");
  });

  it("treats an equal root origin as SingleOrigin for inline security", async () => {
    const hostConfig = vi.spyOn(api, "deploymentConfig").mockResolvedValue({
      ...config,
      root_origin: location.origin,
      passkey_enabled: true,
    });
    const { settings, state, command } = harness();
    command.mockImplementation(async (name: string) => {
      if (name === "space_settings") {
        return {
          hosted: true,
          your_spaces_url: location.origin,
          space_name: "Default",
          welcome_bot: true,
          standing_work_paused: false,
        };
      }
      throw new Error(`unexpected command ${name}`);
    });

    expect(await settings.refreshSpacePolicies()).toBe(true);

    expect(hostConfig).toHaveBeenCalledOnce();
    expect(state.deployment?.address_mode).toBe("single_origin");
    expect(state.deployment?.ux_mode).toBe("single");
    expect(state.deployment?.passkey_enabled).toBe(true);
    expect(state.deployment?.require_email).toBe(false);
    expect(state.accountUrl).toBeNull();
  });
});
