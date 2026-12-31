import { createRoot, createSignal, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  type Account,
  type Commands,
  type Computer,
  type ComputerMcpServerConfig,
  type ComputerPairToken,
  type ComputerSshCreate,
  type CreatedSpaceInvitation,
  type DepartureImpact,
  type DeploymentConfig,
  ProtocolError,
  type Rule,
  type SpaceBootstrap,
  type SpaceInvitation,
  type SpaceLimitsView,
  type SpaceMember,
  type SshUpgradeJob,
  type UsageSummaryResult,
} from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import {
  canonicalSettingsSection,
  effectiveSettingsSection,
  normalizeSettingsSection,
  type SettingsSection,
} from "./route";
import { createSettings, type SettingsDeps } from "./settings";
import { emptySettingsState } from "./store";

const account: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const config: DeploymentConfig = {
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
  max_uses: 0,
  use_count: 0,
};

function savedRule(rule: string, seq: string): Rule {
  return {
    rule,
    bot: "b1",
    user: "u1",
    effect: "allow",
    tool: "shell",
    command_prefix: "cargo",
    path_prefix: null,
    screen: false,
    seq,
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((yes) => {
    resolve = yes;
  });
  return { promise, resolve };
}

function usageSummary(scope: "me" | "space"): UsageSummaryResult {
  return {
    scope,
    period: "month",
    total_cost_micro_usd: 0,
    model_cost_micro_usd: 0,
    compute_cost_micro_usd: 0,
    compute_seconds: 0,
    compute_sessions: 0,
    compute_rate_micro_usd_per_hour: 0,
    hosted_compute_paused: false,
    cache_savings_micro_usd: 0,
    deployment_cache_savings_micro_usd: 0,
    usage: {
      uncached_input: 0,
      cache_read: 0,
      cache_write: 0,
      output: 0,
      reasoning: 0,
      web_search_requests: 0,
    },
    run_count: 0,
    call_count: 0,
    unpriced_calls: 0,
    space_provided_cost_micro_usd: 0,
    space_owned_cost_micro_usd: 0,
    deployment_cost_micro_usd: 0,
    personal_cost_micro_usd: 0,
    daily: [],
    by_model: [],
    by_bot: [],
    by_origin: [],
    by_computer: [],
  };
}

const disposers: (() => void)[] = [];
afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  vi.restoreAllMocks();
});

function harness(
  viewer: Account = account,
  deploymentConfig: DeploymentConfig = config,
  answer?: (name: string, args: unknown) => unknown,
  bootstrap?: SpaceBootstrap,
  options: { soloLocal?: boolean; reactiveRoute?: boolean } = {},
) {
  const spaceBootstrap = vi.spyOn(api, "spaceBootstrap").mockResolvedValue(
    bootstrap ?? {
      ux_mode: deploymentConfig.ux_mode,
      address_mode: deploymentConfig.address_mode,
      deployment_mode: deploymentConfig.deployment_mode ?? "standalone",
      root_origin: deploymentConfig.root_origin,
    },
  );
  const hostConfig = vi.spyOn(api, "deploymentConfig").mockResolvedValue(deploymentConfig);
  const [state, setState] = createStore(emptySettingsState());
  const setComputers = vi.fn();
  const onComputerUpdated = vi.fn();
  const command = vi.fn(
    async (name: string, args?: unknown, _timeoutMs?: number): Promise<unknown> => {
      const handled = answer?.(name, args);
      if (handled !== undefined) return handled;
      if (name === "space_settings") {
        return {
          your_spaces_url: null,
          welcome_bot: true,
          automations_paused: false,
        };
      }
      if (name === "user_set_role" || name === "user_transfer") return { user: "u2", users: [] };
      throw new Error(`unexpected command ${name}`);
    },
  );
  const commands = { command, subscribe: vi.fn(async () => {}) } as unknown as Commands;
  const route: { open: boolean; section: SettingsSection | null } = { open: false, section: null };
  const [openSignal, setOpen] = createSignal(false);
  const [sectionSignal, setSection] = createSignal<SettingsSection | null>(null);
  const [soloSignal, setSolo] = createSignal(options.soloLocal === true);
  const [ruleEventsSignal, setRuleEvents] = createSignal(0);
  const [computerEventsSignal, setComputerEvents] = createSignal(0);
  const loadMutes = vi.fn(async () => {});
  const readInFlightMode = vi.fn(async () => {});
  const readApprovalMode = vi.fn(async () => {});
  let settings!: ReturnType<typeof createSettings>;
  const dispose = createRoot((end) => {
    settings = createSettings({
      commands,
      state,
      setState,
      account: () => viewer,
      setAccount: vi.fn(),
      setComputers,
      onComputerUpdated,
      setProvidersModels: vi.fn(),
      refreshVault: vi.fn(async () => "ready" as const),
      computerEvents: computerEventsSignal,
      ruleEvents: ruleEventsSignal,
      loadMutes,
      readInFlightMode,
      writeInFlightMode: vi.fn(async () => {}),
      readApprovalMode,
      writeApprovalMode: vi.fn(async () => {}),
      writeReviewModel: vi.fn(async () => {}),
      open: options.reactiveRoute ? openSignal : () => route.open,
      section: options.reactiveRoute ? sectionSignal : () => route.section,
      soloLocal: options.reactiveRoute ? soloSignal : () => options.soloLocal === true,
    } satisfies SettingsDeps);
    return () => end();
  });
  disposers.push(dispose);
  return {
    settings,
    state,
    setState,
    command,
    setComputers,
    onComputerUpdated,
    hostConfig,
    spaceBootstrap,
    route,
    readInFlightMode,
    readApprovalMode,
    setOpen,
    setSection,
    setSolo,
    setRuleEvents,
    setComputerEvents,
    loadMutes,
  };
}

describe("Solo Local settings section authority", () => {
  it("folds hidden sections onto Preferences only for a personal Local Space", () => {
    for (const section of ["members", "space-usage", "space-computers"] as const) {
      expect(effectiveSettingsSection(section, true)).toBe("preferences");
    }
    expect(effectiveSettingsSection("labs", true)).toBe("labs");
    expect(effectiveSettingsSection("space-labs", true)).toBe("space-labs");
    expect(effectiveSettingsSection(null, true)).toBeNull();
    expect(effectiveSettingsSection("preferences", true)).toBe("preferences");
    expect(effectiveSettingsSection("computers", true)).toBe("computers");
    expect(effectiveSettingsSection("account", true)).toBe("account");

    expect(effectiveSettingsSection("members", false)).toBe("members");
    expect(effectiveSettingsSection("space-usage", false)).toBe("space-usage");
    expect(effectiveSettingsSection(null, false)).toBeNull();
  });

  it("maps the canonical and legacy Labs addresses to the dedicated page", () => {
    expect(normalizeSettingsSection("labs")).toBe("labs");
    expect(normalizeSettingsSection("space-labs")).toBe("space-labs");
    expect(canonicalSettingsSection("labs")).toBe("labs");
    expect(canonicalSettingsSection("space-labs")).toBe("labs");
    expect(canonicalSettingsSection("notifications")).toBe("preferences");
  });

  it("reads Preferences and skips the hidden reads when a solo Local address names a folded section", async () => {
    vi.spyOn(api, "spaceMembers").mockResolvedValue([]);
    const spaceInvitations = vi.spyOn(api, "spaceInvitations").mockResolvedValue([]);
    const local = { ...config, deployment_mode: "local" as const };
    const h = harness(account, local, undefined, undefined, {
      soloLocal: true,
      reactiveRoute: true,
    });

    h.setOpen(true);
    h.setSection("members");
    flush();
    await Promise.resolve();
    await Promise.resolve();
    expect(h.readInFlightMode).toHaveBeenCalledOnce();
    expect(h.readApprovalMode).toHaveBeenCalledOnce();
    expect(spaceInvitations).not.toHaveBeenCalled();

    // A folded Members/Usage/Computers address resolves to the same Preferences
    // read and never reaches those sections' endpoints.
    for (const folded of ["members", "space-usage", "space-computers"] as const) {
      h.setSection(folded);
      flush();
      await Promise.resolve();
      await Promise.resolve();
    }
    expect(spaceInvitations).not.toHaveBeenCalled();
    const names = h.command.mock.calls.map(([name]) => name);
    expect(names).not.toContain("computer_admin_inventory");
    expect(names).not.toContain("space_quota_get");
    const spaceUsage = h.command.mock.calls.filter(
      ([name, args]) =>
        name === "usage_summary" && (args as { scope?: string } | undefined)?.scope === "space",
    );
    expect(spaceUsage).toEqual([]);
  });

  it("keeps the Members and Space Usage reads for a shared Local Space", async () => {
    vi.spyOn(api, "spaceMembers").mockResolvedValue([]);
    const spaceInvitations = vi.spyOn(api, "spaceInvitations").mockResolvedValue([]);
    const local = { ...config, deployment_mode: "local" as const };
    const h = harness(account, local, undefined, undefined, {
      reactiveRoute: true,
    });

    h.setOpen(true);
    h.setSection("members");
    flush();
    await Promise.resolve();
    await Promise.resolve();
    expect(spaceInvitations).toHaveBeenCalled();
    expect(h.readInFlightMode).not.toHaveBeenCalled();

    h.setSection("space-usage");
    flush();
    await Promise.resolve();
    await Promise.resolve();
    const names = h.command.mock.calls.map(([name]) => name);
    expect(names).toContain("space_quota_get");
  });
});

describe("Usage reads", () => {
  it("leaves the family off an All read but sends the chosen one", async () => {
    const seen: unknown[] = [];
    const { settings } = harness(account, config, (name, args) => {
      if (name !== "usage_summary") return undefined;
      seen.push(args);
      return usageSummary("me");
    });
    await settings.refreshMyUsage("month", "all");
    expect(seen.at(-1)).toEqual({ scope: "me", period: "month" });
    await settings.refreshMyUsage("month", "compute");
    expect(seen.at(-1)).toEqual({ scope: "me", period: "month", kind: "compute" });
  });

  it("leaves the family off a Space read for an older Space", async () => {
    const seen: unknown[] = [];
    const { settings } = harness(account, config, (name, args) => {
      if (name !== "usage_summary") return undefined;
      seen.push(args);
      return usageSummary("space");
    });
    await settings.refreshSpaceUsage("month");
    // The Space read always aggregates every family, so `kind` stays off the
    // wire: an older Space denies the unknown field.
    expect(seen.at(-1)).toEqual({ scope: "space", period: "month" });
  });

  it("never relabels the previous bill when a new period or family fails", async () => {
    const { settings, state, command } = harness();
    command.mockResolvedValueOnce(usageSummary("me")).mockResolvedValueOnce(usageSummary("space"));
    await settings.refreshMyUsage("month");
    await settings.refreshSpaceUsage("month");
    expect(state.myUsage?.scope).toBe("me");
    expect(state.spaceUsage?.scope).toBe("space");

    command.mockRejectedValue(new Error("offline"));
    await settings.refreshMyUsage();
    expect(state.myUsageStatus).toBe("error");
    expect(state.myUsage?.period).toBe("month");
    await settings.refreshMyUsage("month", "compute");
    await settings.refreshSpaceUsage("days7");
    expect(state.myUsageStatus).toBe("error");
    expect(state.myUsage).toBeNull();
    expect(state.spaceUsageStatus).toBe("error");
    expect(state.spaceUsage).toBeNull();
  });

  it("retains the same-period bill for Retry, but not across a loss of admin access", async () => {
    const [viewer, setViewer] = createStore({ ...account });
    const { settings, state, command } = harness(viewer);
    flush();
    command.mockResolvedValueOnce(usageSummary("space"));
    await settings.refreshSpaceUsage("month");
    expect(state.spaceUsage?.scope).toBe("space");
    expect(state.spaceUsage?.period).toBe("month");

    command.mockRejectedValue(new Error("offline"));
    await settings.refreshSpaceUsage();
    expect(state.spaceUsageStatus).toBe("error");
    // The same period's figures stay readable under the retry; nothing is
    // relabelled and no other account's bill is invented.
    expect(state.spaceUsage?.period).toBe("month");

    command.mockResolvedValueOnce(usageSummary("space"));
    const pending = settings.refreshSpaceUsage();
    flush(() =>
      setViewer((me) => {
        me.is_admin = false;
        me.role = "member";
      }),
    );
    await pending;
    expect(state.spaceUsage).toBeNull();
    expect(state.spaceUsageStatus).toBe("idle");
  });
});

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

  it("creates a direct invitation without a use limit and rereads the list", async () => {
    const direct: SpaceInvitation = {
      ...invitation,
      id: "i2",
      label: "",
      kind: "direct",
      recipient: "grace@example.com",
      max_uses: 1,
    };
    const created: CreatedSpaceInvitation = { url: null, invitation: direct };
    const create = vi.spyOn(api, "createSpaceInvitation").mockResolvedValue(created);
    const list = vi.spyOn(api, "spaceInvitations").mockResolvedValue([direct]);
    const { settings, state } = harness();

    const answer = await settings.createInvitation("", undefined, " grace@example.com ");

    expect(answer).toEqual(created);
    expect(create).toHaveBeenCalledWith(
      "",
      expect.stringMatching(/^[0-9a-f-]{36}$/),
      undefined,
      "grace@example.com",
    );
    expect(list).toHaveBeenCalledOnce();
    expect(state.invitations).toEqual([direct]);
  });

  it("keeps a non-forbidden invitation refusal for messageFor", async () => {
    const refusal = new ApiError(409, "already_member", "already a member");
    vi.spyOn(api, "createSpaceInvitation").mockRejectedValue(refusal);
    vi.spyOn(api, "spaceInvitations").mockResolvedValue([]);
    const { settings, state } = harness();

    expect(await settings.createInvitation("", undefined, "grace@example.com")).toBeNull();

    expect(state.manageError).toBe(refusal);
  });

  it("reuses a direct invitation's request id only for the same recipient", async () => {
    const direct: SpaceInvitation = {
      ...invitation,
      id: "i2",
      kind: "direct",
      recipient: "grace@example.com",
      max_uses: 1,
    };
    const create = vi
      .spyOn(api, "createSpaceInvitation")
      .mockRejectedValueOnce(new TypeError("connection lost"))
      .mockResolvedValueOnce({ url: null, invitation: direct })
      .mockResolvedValueOnce({
        url: null,
        invitation: { ...direct, recipient: "linus@example.com" },
      });
    vi.spyOn(api, "spaceInvitations").mockResolvedValue([]);
    const { settings } = harness();

    expect(await settings.createInvitation("", undefined, "grace@example.com")).toBeNull();
    expect(await settings.createInvitation("", undefined, "grace@example.com")).not.toBeNull();
    await settings.createInvitation("", undefined, "linus@example.com");

    expect(create).toHaveBeenCalledTimes(3);
    expect(create.mock.calls[0]?.[1]).toBe(create.mock.calls[1]?.[1]);
    expect(create.mock.calls[2]?.[1]).not.toBe(create.mock.calls[0]?.[1]);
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

  it("revokes a direct invitation and drops it from the list", async () => {
    const direct: SpaceInvitation = {
      ...invitation,
      id: "d1",
      kind: "direct",
      recipient: "grace@example.com",
      max_uses: 1,
    };
    const revoke = vi.spyOn(api, "revokeSpaceInvitation").mockResolvedValue(undefined);
    const list = vi.spyOn(api, "spaceInvitations").mockResolvedValue([]);
    const { settings, state, setState } = harness();
    setState((draft) => {
      draft.invitations = [direct];
    });

    expect(await settings.revokeInvitation("d1")).toBe(true);

    expect(revoke).toHaveBeenCalledWith("d1");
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

  it("keeps impact preview failures inline without clearing another operation's error", async () => {
    const impact: DepartureImpact = {
      owned_bots: 0,
      shared_bots: 0,
      affected_other_automations: 0,
      shared_pages_to_archive: 0,
      private_pages_deleted: 0,
      groups_needing_successor: 0,
      open_tasks_to_cancel: 0,
    };
    const pending = deferred<DepartureImpact>();
    vi.spyOn(api, "memberRemoveImpact").mockReturnValueOnce(pending.promise);
    vi.spyOn(api, "leaveImpact").mockRejectedValue(new Error("preview refused"));
    const previousError = new Error("an earlier write failed");
    const { settings, state, setState } = harness();
    setState((draft) => {
      draft.manageError = previousError;
    });

    const removing = settings.memberRemoveImpact("u2");
    await Promise.resolve();
    expect(state.managing).toBe(true);
    expect(state.manageError).toBe(previousError);
    pending.resolve(impact);
    expect(await removing).toEqual(impact);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBe(previousError);

    expect(await settings.leaveImpact()).toBeNull();
    expect(state.managing).toBe(false);
    expect(state.manageError).toBe(previousError);
  });

  it("still publishes an actual removal write failure", async () => {
    const refusal = new ApiError(403, "forbidden", "only an Admin removes a Member");
    vi.spyOn(api, "removeMember").mockRejectedValue(refusal);
    const { settings, state } = harness();

    expect(await settings.removeMember("u2")).toBe(false);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBe(refusal);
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

  it("renames the Space through /api/space/name and updates the live deployment name", async () => {
    const rename = vi.spyOn(api, "renameSpace").mockResolvedValue({ name: "Design Team" });
    const { settings, state, setState } = harness();
    setState((draft) => {
      draft.deployment = { ...config, space_name: "Old Name" };
    });

    expect(await settings.renameSpace("  Design Team  ")).toBe(true);

    expect(rename).toHaveBeenCalledWith("Design Team");
    expect(state.deployment?.space_name).toBe("Design Team");
  });

  it("reads Subdomain Space topology from /api/space/bootstrap without calling /api/host/config", async () => {
    const { settings, state, hostConfig, spaceBootstrap } = harness(
      account,
      config,
      (name) => {
        if (name === "space_settings") {
          return {
            your_spaces_url: null,
            space_name: "Work",
            welcome_bot: true,
            automations_paused: false,
          };
        }
        return undefined;
      },
      {
        ux_mode: "multi",
        address_mode: "subdomain",
        deployment_mode: "cluster",
        root_origin: "https://neha.test",
      },
    );

    expect(await settings.refreshSpacePolicies()).toBe(true);

    expect(spaceBootstrap).toHaveBeenCalledOnce();
    expect(hostConfig).not.toHaveBeenCalled();
    expect(state.deployment?.address_mode).toBe("subdomain");
    expect(state.deployment?.ux_mode).toBe("multi");
    expect(state.deployment?.deployment_mode).toBe("cluster");
    expect(state.deployment?.root_origin).toBe("https://neha.test");
    expect(state.deployment?.space_name).toBe("Work");
  });

  it("sends only the changed policy field so concurrent edits never overwrite each other", async () => {
    // The Space keeps every absent field, so the model must not re-send a
    // policy another admin may have changed in the meantime.
    const stored = {
      welcome_bot: true,
      automations_paused: false,
      allow_personal_providers: true,
    };
    const { settings, state, command } = harness(account, config, (name, args) => {
      if (name !== "space_update") return undefined;
      const changed = args as Partial<typeof stored>;
      for (const key of ["automations_paused", "allow_personal_providers"] as const) {
        if (changed[key] !== undefined) stored[key] = changed[key];
      }
      return { ...stored, user: "u1" };
    });
    await settings.refreshSpacePolicies();

    expect(await settings.setAutomationsPaused(true)).toBe(true);
    expect(command).toHaveBeenCalledWith("space_update", { automations_paused: true });

    expect(await settings.setAllowPersonalProviders(false)).toBe(true);
    expect(command).toHaveBeenCalledWith("space_update", { allow_personal_providers: false });
    expect(state.automationsPaused).toBe(true);
    expect(state.allowPersonalProviders).toBe(false);
  });

  it("falls back to Control Plane config when /api/space/bootstrap returns 404", async () => {
    const deployment = {
      ...config,
      ux_mode: "single",
      address_mode: "single_origin",
      require_email: true,
      passkey_enabled: true,
    } as const;
    const { settings, state, hostConfig, spaceBootstrap } = harness(account, deployment);
    spaceBootstrap.mockRejectedValueOnce(new ApiError(404, "not_found", "not found"));

    expect(await settings.refreshSpacePolicies()).toBe(true);

    expect(hostConfig).toHaveBeenCalledOnce();
    expect(state.deployment?.address_mode).toBe("single_origin");
    expect(state.deployment?.passkey_enabled).toBe(true);
    expect(state.deployment?.require_email).toBe(true);
  });

  it("reads full Control Plane config on SingleOrigin for inline security", async () => {
    const deployment = {
      ...config,
      root_origin: location.origin,
      passkey_enabled: true,
    };
    const { settings, state, hostConfig, spaceBootstrap } = harness(account, deployment);

    expect(await settings.refreshSpacePolicies()).toBe(true);

    expect(spaceBootstrap).toHaveBeenCalledOnce();
    expect(hostConfig).toHaveBeenCalledOnce();
    expect(state.deployment?.address_mode).toBe("single_origin");
    expect(state.deployment?.ux_mode).toBe("single");
    expect(state.deployment?.passkey_enabled).toBe(true);
    expect(state.deployment?.require_email).toBe(false);
  });

  it("carries direct invitation capability from the bootstrap onto the Space deployment", async () => {
    const { settings, state } = harness(account, config, undefined, {
      ux_mode: "multi",
      address_mode: "subdomain",
      deployment_mode: "cluster",
      root_origin: "https://neha.test",
      direct_invitations: false,
    } as SpaceBootstrap & { direct_invitations?: boolean });

    expect(await settings.refreshSpacePolicies()).toBe(true);

    const deployment = state.deployment as
      | (DeploymentConfig & { direct_invitations?: boolean })
      | null;
    expect(deployment?.direct_invitations).toBe(false);
  });

  it("carries direct invitation capability from the bootstrap onto SingleOrigin config", async () => {
    const deployment = { ...config, root_origin: location.origin, require_email: true };
    const { settings, state, spaceBootstrap } = harness(account, deployment, undefined, {
      ux_mode: "single",
      address_mode: "single_origin",
      deployment_mode: "standalone",
      root_origin: location.origin,
      direct_invitations: false,
    } as SpaceBootstrap & { direct_invitations?: boolean });

    expect(await settings.refreshSpacePolicies()).toBe(true);

    expect(spaceBootstrap).toHaveBeenCalledOnce();
    const resolved = state.deployment as
      | (DeploymentConfig & { direct_invitations?: boolean })
      | null;
    expect(resolved?.direct_invitations).toBe(false);
  });
});

describe("Computer Grants", () => {
  const grant = { computer: { id: "c1" }, bot: "b1", owner: "u1" };

  it("adds and revokes a grant through the Computer Grant commands", async () => {
    const seen: Array<{ name: string; args: unknown }> = [];
    const { settings, state, command, setComputers } = harness(account, config, (name, args) => {
      if (name === "computer_list") return [];
      if (name === "computer_grant_add" || name === "computer_grant_remove") {
        seen.push({ name, args });
        return grant;
      }
      return undefined;
    });

    expect(await settings.grantBot("c1", "b1")).toBe(true);
    expect(await settings.revokeBotGrant("c1", "b1")).toBe(true);

    expect(seen).toEqual([
      { name: "computer_grant_add", args: { computer: "c1", bot: "b1" } },
      { name: "computer_grant_remove", args: { computer: "c1", bot: "b1" } },
    ]);
    // Every grant write rereads the Computers list the open rows show.
    expect(command.mock.calls.filter(([name]) => name === "computer_list")).toHaveLength(2);
    expect(setComputers).toHaveBeenCalledTimes(2);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
  });

  it("reports a refused grant and leaves the write retryable", async () => {
    const { settings, state } = harness(account, config, (name) => {
      if (name === "computer_list") return [];
      if (name === "computer_grant_add") throw new Error("refused");
      return undefined;
    });

    expect(await settings.grantBot("c1", "b1")).toBe(false);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeInstanceOf(Error);
  });
});

describe("Desktop quotas", () => {
  it("keeps the Space's platform-limit sentence for the dialog", async () => {
    const refusal = new ApiError(
      400,
      "invalid_argument",
      "the per-User Hosted Computer quota cannot exceed the platform limit of 2",
    );
    const { settings, state } = harness(account, config, (name) => {
      if (name === "space_quotas_update") throw refusal;
      return undefined;
    });

    expect(await settings.setDesktopQuotas(3, 5)).toBe(false);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBe(refusal.message);
  });
});

const sampleSpaceLimits: SpaceLimitsView = {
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

describe("Space concurrency limits", () => {
  it("saves a limit patch and stores the resolved limits view", async () => {
    const updated: SpaceLimitsView = {
      ...sampleSpaceLimits,
      max_concurrent_runs_per_bot: {
        value: 5,
        default: 3,
        ceiling: 64,
        source: "space",
        clamped: false,
      },
    };
    const { settings, state, command } = harness(account, config, (name) => {
      if (name === "space_limits_update") {
        return { limits: updated, active_above_limit: true };
      }
      return undefined;
    });

    expect(await settings.setSpaceLimits({ max_concurrent_runs_per_bot: 5 })).toEqual({
      ok: true,
      activeAboveLimit: true,
    });
    expect(command).toHaveBeenCalledWith("space_limits_update", {
      max_concurrent_runs_per_bot: 5,
    });
    expect(state.spaceLimits).toEqual(updated);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
  });

  it("keeps the Space's platform-limit refusal as the dialog error", async () => {
    const refusal = new ApiError(
      400,
      "invalid_argument",
      "max_concurrent_runs_per_bot cannot exceed the platform limit of 5",
    );
    const { settings, state } = harness(account, config, (name) => {
      if (name === "space_limits_update") throw refusal;
      return undefined;
    });

    expect(await settings.setSpaceLimits({ max_concurrent_runs_per_bot: 6 })).toEqual({
      ok: false,
      activeAboveLimit: false,
    });
    expect(state.managing).toBe(false);
    expect(state.manageError).toBe(refusal.message);
  });
});

describe("Adding and renaming a Computer", () => {
  it("pairs through computer_add, rereads the list, and answers the new id", async () => {
    const added = { id: "paired" } as Computer;
    const { settings, state, command, setComputers } = harness(account, config, (name) => {
      if (name === "computer_list") return [added];
      if (name === "computer_add") return added;
      return undefined;
    });

    expect(await settings.addComputer("ABCD-2345")).toBe("paired");
    expect(command.mock.calls.find(([name]) => name === "computer_add")).toEqual([
      "computer_add",
      { code: "ABCD-2345" },
    ]);
    expect(command.mock.calls.filter(([name]) => name === "computer_list")).toHaveLength(1);
    expect(setComputers).toHaveBeenCalledWith([added]);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
  });

  it("answers null when a pair is refused and leaves the write retryable", async () => {
    const { settings, state } = harness(account, config, (name) => {
      if (name === "computer_add") throw new Error("refused");
      return undefined;
    });

    expect(await settings.addComputer("ABCD-2345")).toBeNull();
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeInstanceOf(Error);
  });

  it("renames a Local Computer through computer_rename and rereads the list", async () => {
    const seen: Array<{ name: string; args: unknown }> = [];
    const renamed = { id: "p1", name: "Studio" } as Computer;
    const { settings, state, command, setComputers } = harness(account, config, (name, args) => {
      if (name === "computer_list") return [renamed];
      if (name === "computer_rename") {
        seen.push({ name, args });
        return renamed;
      }
      return undefined;
    });

    expect(await settings.renameComputer("p1", "Studio")).toBe(true);
    expect(seen).toEqual([{ name: "computer_rename", args: { computer: "p1", name: "Studio" } }]);
    expect(command.mock.calls.filter(([name]) => name === "computer_list")).toHaveLength(1);
    expect(setComputers).toHaveBeenCalledWith([renamed]);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
  });
});

describe("One-time pairing tokens", () => {
  it("mints a pairing token over HTTP and answers it without marking the dialog busy", async () => {
    const token: ComputerPairToken = { token: "t".repeat(43), expires_in: 600 };
    const create = vi.spyOn(api, "createComputerPairToken").mockResolvedValue(token);
    const { settings, state, command } = harness(account, config);

    expect(await settings.createComputerPairToken()).toEqual(token);
    expect(create).toHaveBeenCalledOnce();
    expect(command).not.toHaveBeenCalled();
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
  });

  it("answers null and reports the refusal when a token cannot be minted", async () => {
    const refusal = new ApiError(429, "rate_limited", "too many pairing tokens");
    vi.spyOn(api, "createComputerPairToken").mockRejectedValue(refusal);
    const { settings, state } = harness(account, config);

    expect(await settings.createComputerPairToken()).toBeNull();
    expect(state.managing).toBe(false);
    expect(state.manageError).toBe(refusal);
  });
});

describe("SSH Computer upgrade", () => {
  it("starts the upgrade with explicit confirmation and answers the job id", async () => {
    const start = vi.spyOn(api, "startSshUpgrade").mockResolvedValue({ job: "job-1" });
    const { settings, state, command } = harness(account, config);

    expect(await settings.startSshUpgrade("s1")).toBe("job-1");
    expect(start).toHaveBeenCalledWith("s1", { confirm: true });
    expect(command).not.toHaveBeenCalled();
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
  });

  it("passes a download mirror as the release source", async () => {
    const start = vi.spyOn(api, "startSshUpgrade").mockResolvedValue({ job: "job-2" });
    const { settings } = harness(account, config);

    expect(await settings.startSshUpgrade("s1", " https://mirror.example.com/neha ")).toBe("job-2");
    expect(start).toHaveBeenCalledWith("s1", {
      confirm: true,
      release_base: "https://mirror.example.com/neha",
    });
  });

  it("reports a refused start and leaves it retryable", async () => {
    const refusal = new ApiError(409, "conflict", "an upgrade is already running");
    vi.spyOn(api, "startSshUpgrade").mockRejectedValue(refusal);
    const { settings, state } = harness(account, config);

    expect(await settings.startSshUpgrade("s1")).toBeNull();
    expect(state.managing).toBe(false);
    expect(state.manageError).toBe(refusal);
  });

  it("reads job progress and rereads the list when the new Local Computer is ready", async () => {
    const added = { id: "local-1", kind: "local" } as Computer;
    const done: SshUpgradeJob = {
      state: "succeeded",
      step: "done",
      completed: ["probe", "download", "install", "pair", "wait"],
      computer: "local-1",
    };
    const read = vi.spyOn(api, "sshUpgradeJob").mockResolvedValue(done);
    const { settings, command, setComputers } = harness(account, config, (name) => {
      if (name === "computer_list") return [added];
      return undefined;
    });

    expect(await settings.readSshUpgrade("s1", "job-1")).toEqual(done);
    expect(read).toHaveBeenCalledWith("s1", "job-1");
    expect(command.mock.calls.filter(([name]) => name === "computer_list")).toHaveLength(1);
    expect(setComputers).toHaveBeenCalledWith([added]);
  });

  it("keeps the list untouched while the job runs and answers null when its status cannot be read", async () => {
    const running: SshUpgradeJob = {
      state: "running",
      step: "pair",
      completed: ["probe", "download", "install"],
    };
    const read = vi.spyOn(api, "sshUpgradeJob").mockResolvedValueOnce(running);
    const { settings, command } = harness(account, config, (name) => {
      if (name === "computer_list") return [];
      return undefined;
    });

    expect(await settings.readSshUpgrade("s1", "job-1")).toEqual(running);
    expect(command.mock.calls.filter(([name]) => name === "computer_list")).toHaveLength(0);
    read.mockRejectedValueOnce(new ApiError(404, "not_found", "no such job"));
    expect(await settings.readSshUpgrade("s1", "job-2")).toBeNull();
    expect(command.mock.calls.filter(([name]) => name === "computer_list")).toHaveLength(0);
  });
});

describe("Local Computer execution policy", () => {
  it("writes the policy and rereads the Computers the rows show", async () => {
    const seen: Array<{ name: string; args: unknown }> = [];
    const { settings, state, command, setComputers } = harness(account, config, (name, args) => {
      if (name === "computer_list") return [];
      if (name === "computer_execution_policy_set") {
        seen.push({ name, args });
        return { id: "c1" };
      }
      return undefined;
    });

    expect(await settings.setComputerExecutionPolicy({ id: "c1" } as Computer, "ask_every")).toBe(
      true,
    );

    expect(seen).toEqual([
      {
        name: "computer_execution_policy_set",
        args: { computer: "c1", policy: "ask_every" },
      },
    ]);
    expect(command.mock.calls.filter(([name]) => name === "computer_list")).toHaveLength(1);
    expect(setComputers).toHaveBeenCalledTimes(1);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
  });

  it("reports a refused policy and leaves the write retryable", async () => {
    const { settings, state } = harness(account, config, (name) => {
      if (name === "computer_list") return [];
      if (name === "computer_execution_policy_set") throw new Error("refused");
      return undefined;
    });

    expect(await settings.setComputerExecutionPolicy({ id: "c1" } as Computer, "ask_first")).toBe(
      false,
    );
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeInstanceOf(Error);
  });
});

describe("Local Computer app policy", () => {
  it("writes foreground consent and app revocation, applies each view, and refreshes the list", async () => {
    const seen: Array<{ name: string; args: unknown }> = [];
    const updated = { id: "c1", kind: "local", app_grants: [] } as unknown as Computer;
    const { settings, state, command, setComputers, onComputerUpdated } = harness(
      account,
      config,
      (name, args) => {
        if (name === "computer_list") return [];
        if (name === "computer_app_foreground_policy_set" || name === "computer_app_grant_revoke") {
          seen.push({ name, args });
          return updated;
        }
        return undefined;
      },
    );

    expect(await settings.setComputerAppForegroundPolicy({ id: "c1" } as Computer, false)).toBe(
      true,
    );
    expect(
      await settings.revokeComputerAppGrant({ id: "c1" } as Computer, "com.apple.Safari"),
    ).toBe(true);

    expect(seen).toEqual([
      {
        name: "computer_app_foreground_policy_set",
        args: { computer: "c1", require_foreground_consent: false },
      },
      {
        name: "computer_app_grant_revoke",
        args: { computer: "c1", app_id: "com.apple.Safari" },
      },
    ]);
    expect(onComputerUpdated).toHaveBeenNthCalledWith(1, updated);
    expect(onComputerUpdated).toHaveBeenNthCalledWith(2, updated);
    expect(command.mock.calls.filter(([name]) => name === "computer_list")).toHaveLength(2);
    expect(setComputers).toHaveBeenCalledTimes(2);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
  });

  it("reports a refused app-policy write and leaves it retryable", async () => {
    const { settings, state } = harness(account, config, (name) => {
      if (name === "computer_list") return [];
      if (name === "computer_app_foreground_policy_set") throw new Error("refused");
      return undefined;
    });

    expect(await settings.setComputerAppForegroundPolicy({ id: "c1" } as Computer, false)).toBe(
      false,
    );
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeInstanceOf(Error);
  });
});

describe("Local Computer working directory", () => {
  it("writes the workspace, applies the answered Computer, and rereads the list", async () => {
    const seen: Array<{ name: string; args: unknown }> = [];
    const updated = { id: "c1", kind: "local", working_dir: "/projects/tickets" } as Computer;
    const { settings, state, command, setComputers, onComputerUpdated } = harness(
      account,
      config,
      (name, args) => {
        if (name === "computer_list") return [];
        if (name === "computer_update") {
          seen.push({ name, args });
          return updated;
        }
        return undefined;
      },
    );

    expect(
      await settings.setComputerWorkspace({ id: "c1" } as Computer, " /projects/tickets "),
    ).toEqual({ ok: true });

    // A Local Computer update names only the working directory, never sharing.
    expect(seen).toEqual([
      {
        name: "computer_update",
        args: { computer: "c1", working_dir: "/projects/tickets" },
      },
    ]);
    // The answer is the Computer as the Space now holds it.
    expect(onComputerUpdated).toHaveBeenCalledWith(updated);
    expect(command.mock.calls.filter(([name]) => name === "computer_list")).toHaveLength(1);
    expect(setComputers).toHaveBeenCalledTimes(1);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
  });

  it("reports a refused workspace and leaves the write retryable", async () => {
    const { settings, state } = harness(account, config, (name) => {
      if (name === "computer_list") return [];
      if (name === "computer_update") throw new Error("refused");
      return undefined;
    });

    expect(
      await settings.setComputerWorkspace({ id: "c1" } as Computer, "/projects/tickets"),
    ).toEqual({ ok: false, error: expect.any(Error) });
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeInstanceOf(Error);
  });

  it("keeps an invalid workspace inline without a pane banner", async () => {
    const refusal = new ProtocolError("invalid_argument", "a working directory must be absolute");
    const { settings, state } = harness(account, config, (name) => {
      if (name === "computer_list") return [];
      if (name === "computer_update") throw refusal;
      return undefined;
    });

    await expect(
      settings.setComputerWorkspace({ id: "c1" } as Computer, "/missing"),
    ).resolves.toEqual({ ok: false, error: refusal });

    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
  });
});

describe("Computer MCP configuration", () => {
  const server: ComputerMcpServerConfig = {
    name: "alpha",
    command: "node",
    args: ["server.js"],
    env: { TOKEN: "x" },
    cwd: "/srv/app",
    idle_timeout_secs: 900,
    startup_timeout_secs: 30,
    call_timeout_secs: 120,
  };
  const local = {
    id: "c1",
    owner: "u1",
    kind: "local",
    online: true,
    working_dir: "/w",
    name: "Work",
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
    mcp_servers: [{ name: "alpha", state: "running", tool_count: 2 }],
    mcp_error: "mcp.json must be private to its owner",
  } satisfies Computer;

  it("reads the complete table over the owner-only command", async () => {
    const { settings, command } = harness(account, config, (name) => {
      if (name === "computer_mcp_config_get") return { servers: [server] };
      return undefined;
    });
    await expect(settings.getComputerMcpConfig({ id: "c1" } as Computer)).resolves.toEqual({
      servers: [server],
    });
    expect(command).toHaveBeenCalledWith("computer_mcp_config_get", { computer: "c1" });
  });

  it("saves the whole table and applies the refreshed inventory at once", async () => {
    const gamma: ComputerMcpServerConfig = {
      name: "gamma",
      command: "uvx",
      args: ["mcp-gamma"],
      cwd: "/srv/gamma",
      idle_timeout_secs: 60,
      startup_timeout_secs: 20,
      call_timeout_secs: 10,
    };
    const { settings, command, onComputerUpdated } = harness(account, config, (name) => {
      if (name === "computer_mcp_config_set") return { servers: [server, gamma] };
      return undefined;
    });
    await expect(settings.setComputerMcpConfig(local, [server, gamma])).resolves.toEqual({
      servers: [server, gamma],
    });
    expect(command).toHaveBeenCalledWith("computer_mcp_config_set", {
      computer: "c1",
      servers: [server, gamma],
    });
    expect(onComputerUpdated).toHaveBeenCalledWith(
      expect.objectContaining({
        id: "c1",
        mcp_servers: [
          { name: "alpha", state: "running", tool_count: 2 },
          { name: "gamma", state: "idle" },
        ],
      }),
    );
    expect(onComputerUpdated.mock.calls[0]?.[0]).not.toHaveProperty("mcp_error");
  });

  it("keeps the shared list untouched when the daemon refuses the table", async () => {
    const { settings, onComputerUpdated } = harness(account, config, (name) => {
      if (name === "computer_mcp_config_set") {
        return { servers: [], error: "mcp.json configures more than 32 MCP servers" };
      }
      return undefined;
    });
    await expect(settings.setComputerMcpConfig(local, [])).resolves.toEqual({
      servers: [],
      error: "mcp.json configures more than 32 MCP servers",
    });
    expect(onComputerUpdated).not.toHaveBeenCalled();
  });

  it("tests one Computer MCP server and reflects the updated state in the shared list", async () => {
    const { settings, command, onComputerUpdated } = harness(account, config, (name) => {
      if (name === "computer_mcp_test") {
        return {
          server: "alpha",
          connected: true,
          tool_count: 3,
          tools: [
            { name: "open", description: "Open page" },
            { name: "click", description: "Click element" },
            { name: "shot", description: "Take screenshot" },
          ],
        };
      }
      return undefined;
    });
    await expect(settings.testComputerMcp(local, "alpha")).resolves.toMatchObject({
      server: "alpha",
      connected: true,
      tool_count: 3,
    });
    expect(command).toHaveBeenCalledWith(
      "computer_mcp_test",
      {
        computer: "c1",
        server: "alpha",
      },
      315_000,
      undefined,
      { idempotent: false },
    );
    expect(onComputerUpdated).toHaveBeenCalledWith(
      expect.objectContaining({
        id: "c1",
        mcp_servers: [{ name: "alpha", state: "running", tool_count: 3 }],
      }),
    );
  });
});

describe("SSH Computers", () => {
  const create: ComputerSshCreate = {
    name: "Build",
    host: "build.example.com",
    port: 2222,
    username: "deploy",
    auth: { private_key: { private_key: "PRIVATE KEY" } },
    host_key_fingerprint: "SHA256:fresh",
    working_dir: "/srv/app",
    sharing: "exclusive",
    read_only: false,
  };
  const view = {
    id: "s1",
    owner: "u1",
    kind: "ssh",
    online: true,
    working_dir: "/srv/app",
    name: "Build",
    sharing: "exclusive",
    space: false,
    screen: false,
    app_control: false,
    permissions: [],
    asleep: false,
    starting: false,
    supports_grants: false,
    supports_full_access: false,
    supports_cwd: true,
    path_style: "posix",
    sandboxed: false,
    ssh: {
      host: "build.example.com",
      port: 2222,
      username: "deploy",
      host_key_fingerprint: "SHA256:fresh",
      auth_kind: "private_key",
      read_only: false,
    },
    ssh_status: "ready",
  };

  it("probes the host under the SSH deadline without marking the dialog busy", async () => {
    const probe = {
      reachable: true,
      host_key_fingerprint: "SHA256:fresh",
      key_type: "ssh-ed25519",
      methods: ["publickey", "password"],
      auth_ok: false,
      sftp_ok: false,
    };
    const { settings, state, command } = harness(account, config, (name) =>
      name === "computer_ssh_probe" ? probe : undefined,
    );
    const input = { host: "build.example.com", port: 2222, username: "deploy" };

    expect(await settings.probeSshComputer(input)).toEqual(probe);
    expect(command.mock.calls.find(([name]) => name === "computer_ssh_probe")).toEqual([
      "computer_ssh_probe",
      input,
      30_000,
    ]);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
  });

  it("creates the Computer with the exact input and rereads the list", async () => {
    const { settings, state, command, setComputers } = harness(account, config, (name) => {
      if (name === "computer_list") return [];
      if (name === "computer_ssh_create") return view;
      return undefined;
    });

    expect(await settings.createSshComputer(create)).toBe(true);
    expect(command.mock.calls.find(([name]) => name === "computer_ssh_create")).toEqual([
      "computer_ssh_create",
      create,
      30_000,
    ]);
    // The shell's shared list is the one Chat and the roster read, so a create
    // leaves the open rows and every picker with the new Computer.
    expect(command.mock.calls.filter(([name]) => name === "computer_list")).toHaveLength(1);
    expect(setComputers).toHaveBeenCalledWith([]);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
  });

  it("keeps a refused create retryable", async () => {
    const { settings, state } = harness(account, config, (name) => {
      if (name === "computer_ssh_create") throw new Error("refused");
      if (name === "computer_list") return [];
      return undefined;
    });

    expect(await settings.createSshComputer(create)).toBe(false);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeInstanceOf(Error);
  });
});

describe("Saved rule removal", () => {
  it("removes every rule in order and reads the list once", async () => {
    const removed: string[] = [];
    const remaining = [
      {
        rule: "r3",
        bot: "b1",
        user: "u1",
        effect: "allow",
        tool: "shell",
        command_prefix: "cargo",
        path_prefix: null,
        screen: false,
        seq: "3",
      },
    ];
    const { settings, state, command } = harness(account, config, (name, args) => {
      if (name === "rule_list") return remaining;
      if (name === "rule_remove") {
        removed.push((args as { rule: string }).rule);
        return {};
      }
      return undefined;
    });

    expect(await settings.removeRules(["r1", "r2", "r3"])).toBe(true);

    expect(removed).toEqual(["r1", "r2", "r3"]);
    expect(command.mock.calls.filter(([name]) => name === "rule_list")).toHaveLength(1);
    expect(state.rules).toEqual(remaining);
    expect(state.rulesStatus).toBe("ready");
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
  });

  it("skips the rule event's reread until a batch of removals ends", async () => {
    const saved = [savedRule("r1", "1"), savedRule("r2", "2"), savedRule("r3", "3")];
    const remaining = [saved[2]];
    const removed: string[] = [];
    const during: { rules: string[]; rulesStatus: string; managing: boolean }[] = [];
    let ruleListReads = 0;
    let h!: ReturnType<typeof harness>;
    h = harness(account, config, (name, args) => {
      if (name === "rule_list") {
        ruleListReads += 1;
        return ruleListReads === 1 ? saved : remaining;
      }
      if (name === "rule_remove") {
        removed.push((args as { rule: string }).rule);
        // Every removal raises neha.rule.removed, which reaches the open list.
        h.setRuleEvents((count) => count + 1);
        flush();
        during.push({
          rules: h.state.rules.map((known) => known.rule),
          rulesStatus: h.state.rulesStatus,
          managing: h.state.managing,
        });
        return {};
      }
      return undefined;
    });
    h.route.open = true;
    h.route.section = "approvals";
    flush();
    await h.settings.refreshRules();

    expect(await h.settings.removeRules(["r1", "r2", "r3"])).toBe(true);

    expect(removed).toEqual(["r1", "r2", "r3"]);
    expect(during).toEqual([
      { rules: ["r1", "r2", "r3"], rulesStatus: "ready", managing: true },
      { rules: ["r1", "r2", "r3"], rulesStatus: "ready", managing: true },
      { rules: ["r1", "r2", "r3"], rulesStatus: "ready", managing: true },
    ]);
    expect(ruleListReads).toBe(2);
    expect(h.state.rules).toEqual(remaining);
    expect(h.state.rulesStatus).toBe("ready");
    expect(h.state.managing).toBe(false);
    expect(h.state.manageError).toBeNull();
  });

  it("keeps the newest rules read when an older read answers later", async () => {
    const older = deferred<unknown>();
    const latest = [savedRule("r2", "2")];
    const stale = [savedRule("r1", "1")];
    let reads = 0;
    const { settings, state } = harness(account, config, (name) => {
      if (name !== "rule_list") return undefined;
      reads += 1;
      return reads === 1 ? older.promise : latest;
    });

    const early = settings.refreshRules();
    await settings.refreshRules();
    older.resolve(stale);
    await early;

    expect(state.rules).toEqual(latest);
    expect(state.rulesStatus).toBe("ready");
  });

  it("refreshes after a partial failure and reports it", async () => {
    const removed: string[] = [];
    const remaining = [
      {
        rule: "r1",
        bot: "b1",
        user: "u1",
        effect: "allow",
        tool: "shell",
        command_prefix: "git",
        path_prefix: null,
        screen: false,
        seq: "1",
      },
    ];
    const { settings, state } = harness(account, config, (name, args) => {
      if (name === "rule_list") return remaining;
      if (name === "rule_remove") {
        const rule = (args as { rule: string }).rule;
        if (rule === "r2") throw new Error("already gone");
        removed.push(rule);
        return {};
      }
      return undefined;
    });

    expect(await settings.removeRules(["r1", "r2", "r3"])).toBe(false);

    expect(removed).toEqual(["r1", "r3"]);
    expect(state.rules).toEqual(remaining);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeInstanceOf(Error);
  });
});

describe("Approval exceptions and deterministic rule creation", () => {
  const builtin = {
    id: "builtin:payments",
    effect: "ask" as const,
    text: "",
    enabled: true,
    created_at: 0,
  };
  const custom = {
    id: "e1",
    effect: "ask" as const,
    text: "Ask before deleting files",
    enabled: true,
    created_at: 1,
  };

  it("writes an exception, applies the Space's list, and releases the busy state", async () => {
    const asked: unknown[] = [];
    const { settings, state, command } = harness(account, config, (name, args) => {
      if (name === "approval_exception_add") {
        asked.push(args);
        return { approval_exceptions: [builtin, custom] };
      }
      return undefined;
    });

    expect(await settings.addException("ask", "Ask before deleting files")).toBe(true);

    expect(asked).toEqual([{ effect: "ask", text: "Ask before deleting files" }]);
    expect(state.approvalExceptions).toEqual([builtin, custom]);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeNull();
    expect(command).toHaveBeenCalledWith("approval_exception_add", {
      effect: "ask",
      text: "Ask before deleting files",
    });
  });

  it("toggles an exception optimistically and rolls back when the Space refuses", async () => {
    let refuse!: (reason: unknown) => void;
    const { settings, state, setState } = harness(account, config, (name) => {
      if (name === "approval_exception_toggle") {
        return new Promise((_, reject) => {
          refuse = reject;
        });
      }
      return undefined;
    });
    setState((draft) => {
      draft.approvalExceptions = [builtin, custom];
    });
    await Promise.resolve();

    const pending = settings.toggleException("builtin:payments", false);
    await Promise.resolve();
    expect(state.approvalExceptions[0]?.enabled).toBe(false);
    expect(state.managing).toBe(true);
    refuse(new Error("refused"));
    expect(await pending).toBe(false);

    expect(state.approvalExceptions).toEqual([builtin, custom]);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeInstanceOf(Error);
  });

  it("removes an exception and keeps the list when the Space refuses", async () => {
    const { settings, state, setState } = harness(account, config, (name, args) => {
      if (name === "approval_exception_remove") {
        expect(args).toEqual({ id: "e1" });
        return { approval_exceptions: [builtin] };
      }
      return undefined;
    });
    setState((draft) => {
      draft.approvalExceptions = [builtin, custom];
    });
    await Promise.resolve();

    expect(await settings.removeException("e1")).toBe(true);
    expect(state.approvalExceptions).toEqual([builtin]);

    const refused = harness(account, config, (name) => {
      if (name === "approval_exception_remove") throw new Error("refused");
      return undefined;
    });
    refused.setState((draft) => {
      draft.approvalExceptions = [builtin, custom];
    });
    await Promise.resolve();
    expect(await refused.settings.removeException("e1")).toBe(false);
    expect(refused.state.approvalExceptions).toEqual([builtin, custom]);
    expect(refused.state.manageError).toBeInstanceOf(Error);
  });

  it("adds a deterministic rule and rereads the caller's rules", async () => {
    const added = savedRule("r2", "2");
    const asked: unknown[] = [];
    const { settings, state } = harness(account, config, (name, args) => {
      if (name === "rule_add") {
        asked.push(args);
        return {
          rule: "r2",
          bot: "b1",
          user: "u1",
          effect: "ask",
          tool: "shell",
          command_prefix: "docker",
          path_prefix: null,
        };
      }
      if (name === "rule_list") return [savedRule("r1", "1"), added];
      return undefined;
    });

    expect(
      await settings.addRule({
        bot: "b1",
        effect: "ask",
        tool: "shell",
        command_prefix: "docker",
        path_prefix: null,
      }),
    ).toBe(true);

    expect(asked).toEqual([
      {
        bot: "b1",
        effect: "ask",
        tool: "shell",
        command_prefix: "docker",
        path_prefix: null,
      },
    ]);
    expect(state.rules.map((known) => known.rule)).toEqual(["r1", "r2"]);
    expect(state.rulesStatus).toBe("ready");
    expect(state.managing).toBe(false);
  });

  it("reports a refused deterministic rule without touching the list", async () => {
    const { settings, state } = harness(account, config, (name) => {
      if (name === "rule_add") throw new Error("refused");
      return undefined;
    });

    expect(
      await settings.addRule({
        bot: "b1",
        effect: "allow",
        tool: "write_file",
        command_prefix: null,
        path_prefix: "/tmp",
      }),
    ).toBe(false);

    expect(state.rules).toEqual([]);
    expect(state.managing).toBe(false);
    expect(state.manageError).toBeInstanceOf(Error);
  });
});

describe("Unified Computers and Usage workbench reads", () => {
  const inventory = {
    id: "a1",
    owner: "u1",
    owner_name: "Ada",
    name: "Ada Box",
    space: false,
    online: true,
    screen: false,
    asleep: false,
    starting: false,
    bots: [],
  };
  function count(h: ReturnType<typeof harness>, name: string): number {
    return h.command.mock.calls.filter(([called]) => called === name).length;
  }

  it("reads the Admin Computer inventory on the unified Computers page and follows Computer events", async () => {
    vi.spyOn(api, "spaceMembers").mockResolvedValue([]);
    vi.spyOn(api, "spaceInvitations").mockResolvedValue([]);
    const h = harness(
      account,
      config,
      (name) => {
        if (name === "computer_list") return [];
        if (name === "computer_admin_inventory") return { computers: [inventory] };
        return undefined;
      },
      undefined,
      { reactiveRoute: true },
    );
    h.setOpen(true);
    h.setSection("computers");
    flush();
    await vi.waitFor(() => expect(count(h, "computer_admin_inventory")).toBe(1));
    expect(count(h, "computer_list")).toBe(1);

    // Both lists follow another client's Computer change on the unified page.
    h.setComputerEvents(1);
    flush();
    await vi.waitFor(() => expect(count(h, "computer_list")).toBe(2));
    await vi.waitFor(() => expect(count(h, "computer_admin_inventory")).toBe(2));

    // A direct Space address still hosts both scopes in the Workbench, so
    // Computer events refresh both lists.
    h.setSection("space-computers");
    flush();
    await Promise.resolve();
    expect(count(h, "computer_admin_inventory")).toBe(2);

    h.setComputerEvents(2);
    flush();
    await vi.waitFor(() => expect(count(h, "computer_admin_inventory")).toBe(3));
    await vi.waitFor(() => expect(count(h, "computer_list")).toBe(3));

    // Another section's event leaves both lists alone.
    h.setSection("models");
    flush();
    h.setComputerEvents(3);
    flush();
    await Promise.resolve();
    await Promise.resolve();
    expect(count(h, "computer_admin_inventory")).toBe(3);
    expect(count(h, "computer_list")).toBe(3);
  });

  it("keeps the Admin inventory out of a Member's Computers page", async () => {
    vi.spyOn(api, "spaceMembers").mockResolvedValue([]);
    vi.spyOn(api, "spaceInvitations").mockResolvedValue([]);
    const member: Account = { ...account, is_admin: false, role: "member" };
    const h = harness(
      member,
      config,
      (name) => (name === "computer_list" ? [] : undefined),
      undefined,
      { reactiveRoute: true },
    );
    h.setOpen(true);
    h.setSection("computers");
    flush();
    await vi.waitFor(() => expect(count(h, "computer_list")).toBe(1));
    h.setComputerEvents(1);
    flush();
    await vi.waitFor(() => expect(count(h, "computer_list")).toBe(2));
    expect(count(h, "computer_admin_inventory")).toBe(0);
  });

  it("reads the reader's own usage for both Usage addresses and the Space bill only for the direct Space address", async () => {
    vi.spyOn(api, "spaceMembers").mockResolvedValue([]);
    vi.spyOn(api, "spaceInvitations").mockResolvedValue([]);
    const h = harness(
      account,
      config,
      (name, args) => {
        if (name === "usage_summary") {
          const scope = (args as { scope?: string } | undefined)?.scope;
          return usageSummary(scope === "space" ? "space" : "me");
        }
        if (name === "space_quota_get") {
          return { month_key: "2026-12", default_monthly_limit_micro_usd: null, members: [] };
        }
        return undefined;
      },
      undefined,
      { reactiveRoute: true },
    );
    const usageScopes = () =>
      h.command.mock.calls
        .filter(([name]) => name === "usage_summary")
        .map(([, args]) => (args as { scope?: string } | undefined)?.scope);

    // The unified Usage page opens on the reader's own bill and leaves the
    // Space bill to the Workbench's scope switch.
    h.setOpen(true);
    h.setSection("usage");
    flush();
    await vi.waitFor(() => expect(usageScopes()).toEqual(["me"]));
    expect(count(h, "space_quota_get")).toBe(0);

    // A direct Space address reads both, so switching back has its answer.
    h.setSection("space-usage");
    flush();
    await vi.waitFor(() => expect(usageScopes()).toEqual(["me", "space"]));
    expect(count(h, "space_quota_get")).toBe(1);
  });

  it("reads Preferences data and live rule updates across legacy Notifications and Space Labs addresses", async () => {
    vi.spyOn(api, "spaceMembers").mockResolvedValue([]);
    vi.spyOn(api, "spaceInvitations").mockResolvedValue([]);
    const h = harness(account, config, undefined, undefined, { reactiveRoute: true });
    h.setOpen(true);
    h.setSection("notifications");
    flush();
    await vi.waitFor(() => expect(h.loadMutes).toHaveBeenCalledTimes(1));
    await vi.waitFor(() => expect(h.readInFlightMode).toHaveBeenCalledTimes(1));
    await vi.waitFor(() => expect(h.readApprovalMode).toHaveBeenCalledTimes(1));

    // Live rule changes refresh Preferences while open on a legacy alias.
    h.setRuleEvents(1);
    flush();
    await vi.waitFor(() => expect(h.readApprovalMode).toHaveBeenCalledTimes(2));

    h.setSection("models");
    flush();
    await Promise.resolve();
    expect(h.loadMutes).toHaveBeenCalledTimes(1);

    // The dedicated Labs page (including the legacy `/settings/space-labs`
    // address) no longer triggers Preferences reads or live rule refreshes.
    h.setSection("space-labs");
    flush();
    await Promise.resolve();
    expect(h.loadMutes).toHaveBeenCalledTimes(1);
    expect(h.readInFlightMode).toHaveBeenCalledTimes(2);
    expect(h.readApprovalMode).toHaveBeenCalledTimes(2);

    h.setRuleEvents(2);
    flush();
    await Promise.resolve();
    expect(h.readApprovalMode).toHaveBeenCalledTimes(2);

    // Legacy Notifications still resolves to Preferences and refreshes there.
    h.setSection("notifications");
    flush();
    await vi.waitFor(() => expect(h.loadMutes).toHaveBeenCalledTimes(2));
    await vi.waitFor(() => expect(h.readInFlightMode).toHaveBeenCalledTimes(3));
    await vi.waitFor(() => expect(h.readApprovalMode).toHaveBeenCalledTimes(3));

    h.setSection("approvals");
    flush();
    await Promise.resolve();
    expect(h.loadMutes).toHaveBeenCalledTimes(2);

    h.setSection("preferences");
    flush();
    await vi.waitFor(() => expect(h.loadMutes).toHaveBeenCalledTimes(3));
  });

  it("refreshes the Space limits and policies whenever Preferences opens", async () => {
    vi.spyOn(api, "spaceMembers").mockResolvedValue([]);
    vi.spyOn(api, "spaceInvitations").mockResolvedValue([]);
    let limits = sampleSpaceLimits;
    const h = harness(
      account,
      config,
      (name) => {
        if (name === "space_settings") {
          return {
            your_spaces_url: null,
            welcome_bot: true,
            automations_paused: false,
            allow_personal_providers: true,
            hosted: false,
            limits,
          };
        }
        return undefined;
      },
      undefined,
      { reactiveRoute: true },
    );
    const policyReads = () =>
      h.command.mock.calls.filter(([called]) => called === "space_settings").length;
    h.setOpen(true);
    h.setSection("models");
    flush();
    await vi.waitFor(() => expect(h.state.spaceSettingsLoaded).toBe(true));
    await vi.waitFor(() => expect(h.state.spaceLimits).toEqual(sampleSpaceLimits));
    const before = policyReads();

    limits = {
      ...sampleSpaceLimits,
      max_concurrent_runs_per_bot: {
        value: 4,
        default: 3,
        ceiling: 64,
        source: "space",
        clamped: false,
      },
    };
    h.setSection("preferences");
    flush();
    await vi.waitFor(() => expect(policyReads()).toBeGreaterThan(before));
    await vi.waitFor(() => expect(h.state.spaceLimits?.max_concurrent_runs_per_bot.value).toBe(4));
  });
});
