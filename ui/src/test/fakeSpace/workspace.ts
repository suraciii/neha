//! The Space/User/Quota slice of the fake Space: state, reset, and commands.

import type {
  CommandArgs,
  CommandResultMap,
  DeploymentMode,
  RunStatus,
  Session,
  SpaceConcurrencyUsage,
  SpaceInvitation,
  SpaceLimitEntry,
  SpaceLimitsView,
  UsagePeriod,
  User,
  WebSearchConfigView,
  WebSearchSettingsView,
} from "@/shared/api";
import type { FakeContext } from "./context";
import { defaultSessions, defaultUsers } from "./fixtures";
import type { FakeSpace } from "./state";

type SpaceLimitsPatch = CommandArgs<"space_limits_update">;

function defaultLimit(value: number, ceiling: number): SpaceLimitEntry {
  return { value, default: value, ceiling, source: "default", clamped: false };
}

function defaultSpaceLimits(): SpaceLimitsView {
  return {
    max_concurrent_runs_per_bot: defaultLimit(3, 64),
    max_concurrent_subagents: defaultLimit(4, 64),
    automations_concurrent: defaultLimit(3, 100),
  };
}

export function workspaceState() {
  return {
    /// The Subagent rows `subagent_list` answers in a test.
    subagentRows: [] as Array<{
      subagent: string;
      title: string;
      status: RunStatus;
      runs: number;
      can_stop?: boolean;
    }>,
    // The Users the Space lists, and the invitations that still admit one User
    // each. A create adds a pending invitation; its secret appears only in that
    // answer.
    users: defaultUsers() as User[],
    invitations: [] as SpaceInvitation[],
    invitationSeq: 0,
    invitationReads: 0,
    invitationCreates: [] as { label: string; secret: string; recipient?: string }[],
    // Every Member keeps a built-in Primary Bot: the Space has no switch for
    // it and `space_settings` always answers true. The field stays so older
    // tests that set it still compile; nothing reads it.
    welcomeBot: true,
    allowPersonalProviders: true,
    // The Web search settings the Settings fold reads and writes; the
    // engagement rule mirrors the Space (Personal applies only when allowed).
    webSearch: {
      space: {
        mode: "auto",
        provider: "auto",
        has_api_key: false,
        has_dedicated_key: false,
      } as WebSearchConfigView,
      personal: null as WebSearchConfigView | null,
      deployment: null as WebSearchConfigView | null,
    },
    defaultMonthlyLimitMicroUsd: null as number | null,
    memberQuotaOverrides: {} as Record<
      string,
      { mode: "default" | "unlimited" | "custom"; limit?: number | null }
    >,
    deploymentCredit: null as import("@/shared/api").AccountCreditSummary | null,
    // The clients signed in as the account, and the one the caller reads through.
    // The session commands answer from the list, and only that id reads current.
    sessions: defaultSessions() as Session[],
    sessionId: "s2" as string | null,
    sessionRevokes: [] as string[],
    passwordChanges: [] as { current: string; next: string }[],
    // Which clients the sign-out route ended, from its request body, so a test
    // reads what the page asked the Space to do. A test may refuse the route.
    loggedOut: null as "current" | "all" | null,
    logoutFails: false,
    // A create answered from the record keeps no secret; a test may ask for it.
    redactInvitation: false,
    // The People writes the Space was asked for: the roles it changed, the
    // Spaces it transferred, and the invitations it revoked.
    roleChanges: [] as { user: string; role: "admin" | "member" }[],
    transfers: [] as string[],
    invitationRevokes: [] as string[],
    deviceApprovals: [] as string[],
    deviceDenials: [] as string[],
    deviceClient: "pluto · pts-2",
    hosted: false,
    deploymentMode: "standalone" as DeploymentMode,
    yourSpacesUrl: null as string | null,
    // The name the hosting directory gives this Space, like `space_settings`
    // answers; null on a Local Space and while the directory has no record.
    spaceName: null as string | null,
    // The Space's concurrency limits and admin-only live occupancy.
    spaceLimits: defaultSpaceLimits() as SpaceLimitsView,
    limitsUsage: null as SpaceConcurrencyUsage | null,
    spaceLimitsUpdates: [] as SpaceLimitsPatch[],
    // Resolved feature-flag snapshot returned by `feature_flags`.
    featureFlags: {
      revision: 0,
      flags: { channel_weixin: true },
      labs: [],
      details: [
        {
          key: "channel_weixin",
          stage: { kind: "ops" },
          enabled: true,
          locked_off: false,
          reason: "default",
        },
      ],
    } as CommandResultMap["feature_flags"],
  };
}

export function resetWorkspace(space: FakeSpace): void {
  space.deviceApprovals = [];
  space.deviceDenials = [];
  space.deviceClient = "pluto · pts-2";
  space.hosted = false;
  space.deploymentMode = "standalone";
  space.yourSpacesUrl = null;
  space.account.is_admin = true;
  space.account.role = "owner";
  space.hosted = false;
  space.yourSpacesUrl = null;
  space.spaceName = null;
  space.spaceLimits = defaultSpaceLimits();
  space.limitsUsage = null;
  space.spaceLimitsUpdates = [];
  space.users = defaultUsers();
  space.invitations = [];
  space.invitationSeq = 0;
  space.invitationReads = 0;
  space.invitationCreates = [];
  space.welcomeBot = true;
  space.allowPersonalProviders = true;
  space.webSearch = {
    space: { mode: "auto", provider: "auto", has_api_key: false, has_dedicated_key: false },
    personal: null,
    deployment: null,
  };
  space.defaultMonthlyLimitMicroUsd = null;
  space.memberQuotaOverrides = {};
  space.deploymentCredit = null;
  space.sessions = defaultSessions();
  space.sessionId = "s2";
  space.sessionRevokes = [];
  space.passwordChanges = [];
  space.loggedOut = null;
  space.logoutFails = false;
  space.redactInvitation = false;
  space.roleChanges = [];
  space.transfers = [];
  space.invitationRevokes = [];
  space.featureFlags = {
    revision: 0,
    flags: { channel_weixin: true },
    labs: [],
    details: [
      {
        key: "channel_weixin",
        stage: { kind: "ops" },
        enabled: true,
        locked_off: false,
        reason: "default",
      },
    ],
  };
}

function limitsFor(space: FakeSpace): SpaceLimitsView {
  const usage = space.account.is_admin ? space.limitsUsage : null;
  return {
    max_concurrent_runs_per_bot: { ...space.spaceLimits.max_concurrent_runs_per_bot },
    max_concurrent_subagents: { ...space.spaceLimits.max_concurrent_subagents },
    automations_concurrent: { ...space.spaceLimits.automations_concurrent },
    ...(usage === null ? {} : { usage: { ...usage } }),
  };
}

function activeAboveLimit(space: FakeSpace): boolean {
  const usage = space.limitsUsage;
  if (usage === null) return false;
  return (
    usage.running_main > space.spaceLimits.max_concurrent_runs_per_bot.value ||
    usage.running_subagents > space.spaceLimits.max_concurrent_subagents.value ||
    usage.active_automations > space.spaceLimits.automations_concurrent.value
  );
}

// The answer `web_search_get` and the two set commands share: the stored
// configurations, the effective one (Personal → Space → Deployment → default),
// and who may edit each scope.
function webSearchSettings(space: FakeSpace): WebSearchSettingsView {
  const personal = space.allowPersonalProviders ? space.webSearch.personal : null;
  const effective = personal ?? space.webSearch.space;
  return {
    space: { ...space.webSearch.space },
    ...(personal === null ? {} : { personal: { ...personal } }),
    ...(space.webSearch.deployment === null
      ? {}
      : { deployment: { ...space.webSearch.deployment } }),
    effective: { ...effective },
    can_edit_space: space.account.is_admin,
    can_edit_personal: space.allowPersonalProviders,
    can_configure: space.account.is_admin || space.allowPersonalProviders,
  };
}

// Applies one `{ config, api_key?, clear_api_key }` write to a stored
// configuration, keeping the saved key unless the write replaces or clears it.
function storedWebSearch(current: WebSearchConfigView, args: unknown): WebSearchConfigView {
  const asked = (args ?? {}) as {
    config?: {
      mode?: WebSearchConfigView["mode"];
      provider?: WebSearchConfigView["provider"];
      base_url?: string;
    };
    api_key?: string | null;
    clear_api_key?: boolean;
  };
  const provider = asked.config?.provider ?? current.provider;
  const baseUrl = provider === "searxng" ? (asked.config?.base_url ?? current.base_url) : undefined;
  const slotChanged = current.provider !== provider || (current.base_url ?? "") !== (baseUrl ?? "");
  const hasApiKey =
    provider === "searxng"
      ? false
      : typeof asked.api_key === "string" && asked.api_key !== ""
        ? true
        : asked.clear_api_key === true || slotChanged
          ? false
          : current.has_api_key;
  return {
    mode: asked.config?.mode ?? current.mode,
    provider,
    ...(baseUrl === undefined ? {} : { base_url: baseUrl }),
    has_api_key: hasApiKey,
    has_dedicated_key: hasApiKey,
  };
}

export function workspaceCommand(ctx: FakeContext, name: string, args: unknown): unknown {
  const { space, account, emit, refuseCommand, botFor, command } = ctx;
  switch (name) {
    case "user_list":
      // Like the Space's answer, each row is its own copy, in join order.
      return space.users.map((known) => ({ ...known })) satisfies CommandResultMap["user_list"];
    case "feature_flags":
      return {
        revision: space.featureFlags.revision,
        flags: { ...space.featureFlags.flags },
        labs: space.featureFlags.labs.map((lab) => ({ ...lab })),
        details: space.featureFlags.details.map((detail) => ({ ...detail })),
      } satisfies CommandResultMap["feature_flags"];
    case "labs_set": {
      const asked = args as { key: string; enabled?: boolean | null };
      const index = space.featureFlags.labs.findIndex((lab) => lab.key === asked.key);
      if (index === -1) {
        throw refuseCommand("not_found", `unknown experimental feature ${asked.key}`);
      }
      const existing = space.featureFlags.labs[index]!;
      if (!existing.can_edit || (existing.scope === "space" && !space.account.is_admin)) {
        throw refuseCommand("forbidden", "only the Space Owner or an Admin changes Space Labs");
      }
      const nextOverride = asked.enabled ?? null;
      if (existing.locked_off && nextOverride === true) {
        throw refuseCommand("forbidden", `feature ${asked.key} is locked off by deployment policy`);
      }
      const effectiveEnabled = existing.locked_off
        ? false
        : nextOverride !== null
          ? nextOverride
          : existing.base_enabled;
      const reason = existing.locked_off
        ? ("kill_switch" as const)
        : nextOverride === true
          ? ("labs_opt_in" as const)
          : nextOverride === false
            ? ("labs_opt_out" as const)
            : ("default" as const);
      const updated = {
        ...existing,
        enabled: effectiveEnabled,
        override_enabled: nextOverride ?? undefined,
        reason,
      };
      space.featureFlags.revision += 1;
      space.featureFlags.labs[index] = updated;
      space.featureFlags.flags[asked.key] = effectiveEnabled;
      const detail = space.featureFlags.details.find((entry) => entry.key === asked.key);
      if (detail) {
        detail.enabled = effectiveEnabled;
        detail.reason = reason;
      }
      emit("neha.labs.set", {
        key: asked.key,
        scope: existing.scope,
        ...(existing.scope === "user" ? { user: account.id } : {}),
        enabled: nextOverride,
      });
      return {
        revision: space.featureFlags.revision,
        lab: { ...updated },
      } satisfies CommandResultMap["labs_set"];
    }
    case "space_settings":
      return {
        your_spaces_url: space.yourSpacesUrl,
        space_name: space.spaceName,
        welcome_bot: true,
        automations_paused: space.automationsPaused,
        allow_personal_providers: space.allowPersonalProviders,
        default_thinking: space.defaultThinking,
        default_thinking_preference: space.defaultThinking,
        hosted: space.deploymentMode !== "local",
        solo_local: space.deploymentMode === "local" && space.users.length <= 1,
        limits: limitsFor(space),
      } satisfies CommandResultMap["space_settings"];
    case "web_search_get":
      return webSearchSettings(space) satisfies CommandResultMap["web_search_get"];
    case "space_web_search_set": {
      if (!space.account.is_admin) {
        throw refuseCommand(
          "forbidden",
          "only the Space Owner or an Admin changes the Space's web search",
        );
      }
      space.webSearch.space = storedWebSearch(space.webSearch.space, args);
      return webSearchSettings(space) satisfies CommandResultMap["space_web_search_set"];
    }
    case "personal_web_search_set": {
      if (!space.allowPersonalProviders) {
        throw refuseCommand("invalid_argument", "this Space does not allow personal web search");
      }
      const personal =
        space.webSearch.personal ??
        ({
          mode: "auto",
          provider: "auto",
          has_api_key: false,
          has_dedicated_key: false,
        } satisfies WebSearchConfigView);
      space.webSearch.personal = storedWebSearch(personal, args);
      return webSearchSettings(space) satisfies CommandResultMap["personal_web_search_set"];
    }
    case "web_search_test": {
      const asked = (args ?? {}) as { personal?: boolean };
      if (asked.personal === true && !space.allowPersonalProviders) {
        throw refuseCommand("invalid_argument", "this Space does not allow personal web search");
      }
      if (asked.personal !== true && !space.account.is_admin) {
        throw refuseCommand(
          "forbidden",
          "only the Space Owner or an Admin tests the Space's web search",
        );
      }
      const config = asked.personal
        ? (space.webSearch.personal ?? {
            mode: "auto",
            provider: "auto",
            has_api_key: false,
            has_dedicated_key: false,
          })
        : space.webSearch.space;
      return {
        ok: false,
        provider: config.provider,
        provider_name: config.provider,
        result_count: 0,
        error: "the fake Space has no live search backend",
      } satisfies CommandResultMap["web_search_test"];
    }
    case "space_update": {
      if (!space.account.is_admin) {
        throw refuseCommand(
          "forbidden",
          "only the Space Owner or an Admin changes the Space's settings",
        );
      }
      // Like the Space, an absent field keeps its value: two admins editing
      // different policies never overwrite each other. `welcome_bot` is
      // retired, so any value for it is ignored.
      const asked = (args ?? {}) as {
        welcome_bot?: boolean;
        automations_paused?: boolean;
        allow_personal_providers?: boolean | null;
      };
      if (typeof asked.automations_paused === "boolean") {
        space.automationsPaused = asked.automations_paused;
      }
      if (typeof asked.allow_personal_providers === "boolean") {
        space.allowPersonalProviders = asked.allow_personal_providers;
      }
      emit("neha.space.updated", {
        welcome_bot: true,
        automations_paused: space.automationsPaused,
        allow_personal_providers: space.allowPersonalProviders,
      });
      return {
        welcome_bot: true,
        automations_paused: space.automationsPaused,
        allow_personal_providers: space.allowPersonalProviders,
        user: account.id,
      } satisfies CommandResultMap["space_update"];
    }
    case "quota_status": {
      const override = space.memberQuotaOverrides[space.account.id];
      const mode = override?.mode ?? "default";
      const limit =
        mode === "unlimited"
          ? undefined
          : mode === "custom"
            ? (override?.limit ?? undefined)
            : (space.defaultMonthlyLimitMicroUsd ?? undefined);
      return {
        member: {
          month_key: "2026-12",
          spent_micro_usd: 0,
          limit_micro_usd: limit,
          mode,
          resets_at: "2027-01-01T00:00:00Z",
          low_quota: false,
          exhausted: limit === 0,
        },
        deployment_credit: space.deploymentCredit ?? undefined,
        allow_personal_providers: space.allowPersonalProviders,
        hosted_compute_paused: false,
      } satisfies CommandResultMap["quota_status"];
    }
    case "usage_summary": {
      const asked = (args ?? {}) as { scope?: "me" | "space"; period?: UsagePeriod };
      const scope = asked.scope ?? "me";
      if (scope === "space" && !space.account.is_admin) {
        throw refuseCommand("forbidden", "only the Space Owner or an Admin views Space usage");
      }
      return {
        scope,
        period: asked.period ?? "month",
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
        by_member:
          scope === "space"
            ? space.users.map((u) => {
                const ov = space.memberQuotaOverrides[u.id];
                const mode = ov?.mode ?? "default";
                const lim =
                  mode === "unlimited"
                    ? undefined
                    : mode === "custom"
                      ? (ov?.limit ?? undefined)
                      : (space.defaultMonthlyLimitMicroUsd ?? undefined);
                return {
                  user_id: u.id,
                  display_name: u.display_name,
                  role: u.role,
                  month_spent_micro_usd: 0,
                  period_spent_micro_usd: 0,
                  space_cost_micro_usd: 0,
                  deployment_cost_micro_usd: 0,
                  usage: {
                    uncached_input: 0,
                    cache_read: 0,
                    cache_write: 0,
                    output: 0,
                    reasoning: 0,
                    web_search_requests: 0,
                  },
                  calls: 0,
                  compute_cost_micro_usd: 0,
                  compute_seconds: 0,
                  compute_sessions: 0,
                  unpriced_calls: 0,
                  mode,
                  effective_limit_micro_usd: lim,
                  exhausted: lim === 0,
                };
              })
            : [],
        unpriced_space_models: [],
        my_quota:
          scope === "me"
            ? {
                month_key: "2026-12",
                spent_micro_usd: 0,
                limit_micro_usd: space.defaultMonthlyLimitMicroUsd ?? undefined,
                mode: "default",
                resets_at: "2027-01-01T00:00:00Z",
                low_quota: false,
                exhausted: space.defaultMonthlyLimitMicroUsd === 0,
              }
            : undefined,
        deployment_credit: space.deploymentCredit ?? undefined,
      } satisfies CommandResultMap["usage_summary"];
    }
    case "space_quota_get": {
      if (!space.account.is_admin) {
        throw refuseCommand("forbidden", "only the Space Owner or an Admin views Space quotas");
      }
      return {
        month_key: "2026-12",
        resets_at: "2027-01-01T00:00:00Z",
        default_monthly_limit_micro_usd: space.defaultMonthlyLimitMicroUsd ?? undefined,
        members: space.users.map((u) => {
          const ov = space.memberQuotaOverrides[u.id];
          const mode = ov?.mode ?? "default";
          const lim =
            mode === "unlimited"
              ? undefined
              : mode === "custom"
                ? (ov?.limit ?? undefined)
                : (space.defaultMonthlyLimitMicroUsd ?? undefined);
          return {
            user_id: u.id,
            display_name: u.display_name,
            role: u.role,
            month_spent_micro_usd: 0,
            period_spent_micro_usd: 0,
            space_cost_micro_usd: 0,
            deployment_cost_micro_usd: 0,
            usage: {
              uncached_input: 0,
              cache_read: 0,
              cache_write: 0,
              output: 0,
              reasoning: 0,
              web_search_requests: 0,
            },
            calls: 0,
            compute_cost_micro_usd: 0,
            compute_seconds: 0,
            compute_sessions: 0,
            unpriced_calls: 0,
            mode,
            effective_limit_micro_usd: lim,
            exhausted: lim === 0,
          };
        }),
        unpriced_space_models: [],
        deployment_credit: space.deploymentCredit ?? undefined,
      } satisfies CommandResultMap["space_quota_get"];
    }
    case "space_quota_default_set": {
      if (space.account.role !== "owner") {
        throw refuseCommand("forbidden", "only the Space Owner sets the default limit");
      }
      const asked = (args ?? {}) as { monthly_limit_micro_usd?: number | null };
      space.defaultMonthlyLimitMicroUsd = asked.monthly_limit_micro_usd ?? null;
      return ctx.command("space_quota_get");
    }
    case "space_quota_member_set": {
      if (!space.account.is_admin) {
        throw refuseCommand("forbidden", "only the Space Owner or an Admin sets Member limits");
      }
      const asked = args as {
        user: string;
        mode: "default" | "unlimited" | "custom";
        monthly_limit_micro_usd?: number | null;
      };
      if (asked.mode === "default") {
        delete space.memberQuotaOverrides[asked.user];
      } else {
        space.memberQuotaOverrides[asked.user] = {
          mode: asked.mode,
          limit: asked.monthly_limit_micro_usd ?? null,
        };
      }
      return ctx.command("space_quota_get");
    }
    case "space_quotas_update": {
      if (!space.account.is_admin) {
        throw refuseCommand(
          "forbidden",
          "only the Space Owner or an Admin changes the Space's settings",
        );
      }
      const asked = args as {
        hosted_computers_per_user: number;
        hosted_computers_per_space: number;
      };
      if (asked.hosted_computers_per_user < 1 || asked.hosted_computers_per_space < 1) {
        throw refuseCommand("invalid_argument", "Hosted Computer quotas must be at least 1");
      }
      if (asked.hosted_computers_per_user > asked.hosted_computers_per_space) {
        throw refuseCommand(
          "invalid_argument",
          "the per-User Hosted Computer quota cannot exceed the per-Space quota",
        );
      }
      space.spaceQuotasUpdates.push(asked);
      space.computersCapability.limit = asked.hosted_computers_per_user;
      space.computersCapability.space_limit = asked.hosted_computers_per_space;
      return { ...asked, user: account.id } satisfies CommandResultMap["space_quotas_update"];
    }
    case "space_limits_update": {
      if (!space.account.is_admin) {
        throw refuseCommand(
          "forbidden",
          "only the Space Owner or an Admin changes the Space's settings",
        );
      }
      const asked = (args ?? {}) as SpaceLimitsPatch;
      const fields = [
        "max_concurrent_runs_per_bot",
        "max_concurrent_subagents",
        "automations_concurrent",
      ] as const;
      if (fields.every((field) => asked[field] === undefined)) {
        throw refuseCommand("invalid_argument", "at least one concurrency limit must be provided");
      }
      const next: SpaceLimitsView = {
        max_concurrent_runs_per_bot: { ...space.spaceLimits.max_concurrent_runs_per_bot },
        max_concurrent_subagents: { ...space.spaceLimits.max_concurrent_subagents },
        automations_concurrent: { ...space.spaceLimits.automations_concurrent },
      };
      for (const field of fields) {
        const patch = asked[field];
        if (patch === undefined) continue;
        const entry = next[field];
        if (patch === null) {
          next[field] = { ...entry, value: entry.default, source: "default", clamped: false };
          continue;
        }
        if (!Number.isInteger(patch) || patch < 1) {
          throw refuseCommand(
            "invalid_argument",
            `${field} must be from 1 through ${entry.ceiling}`,
          );
        }
        if (patch > entry.ceiling) {
          throw refuseCommand(
            "invalid_argument",
            `${field} cannot exceed the platform limit of ${entry.ceiling}`,
          );
        }
        next[field] = { ...entry, value: patch, source: "space", clamped: false };
      }
      space.spaceLimits = next;
      space.spaceLimitsUpdates.push({ ...asked });
      emit("neha.space.limits_updated", {
        max_concurrent_runs_per_bot:
          next.max_concurrent_runs_per_bot.source === "space"
            ? next.max_concurrent_runs_per_bot.value
            : null,
        max_concurrent_subagents:
          next.max_concurrent_subagents.source === "space"
            ? next.max_concurrent_subagents.value
            : null,
        automations_concurrent:
          next.automations_concurrent.source === "space" ? next.automations_concurrent.value : null,
      });
      return {
        limits: limitsFor(space),
        active_above_limit: activeAboveLimit(space),
      } satisfies CommandResultMap["space_limits_update"];
    }
    case "user_set_role": {
      if (space.account.role !== "owner") {
        throw refuseCommand("forbidden", "only the Space Owner changes a role");
      }
      const asked = args as { user: string; role: "admin" | "member" };
      space.roleChanges.push(asked);
      // Like the Space's answer, the list moves with the role it changed.
      space.users = space.users.map((known) =>
        known.id === asked.user ? { ...known, role: asked.role } : { ...known },
      );
      return {
        user: space.account.id,
        users: space.users.map((known) => ({ ...known })),
      } satisfies CommandResultMap["user_set_role"];
    }
    case "user_transfer": {
      if (space.account.role !== "owner") {
        throw refuseCommand("forbidden", "only the Space Owner transfers the Space");
      }
      const asked = args as { user: string };
      space.transfers.push(asked.user);
      // The Space's new Owner takes the Space, and the outgoing Owner becomes
      // an Admin.
      const outgoing = space.account.id;
      space.account.role = "admin";
      space.account.is_admin = true;
      space.users = space.users.map((known) => ({
        ...known,
        role: known.id === asked.user ? "owner" : known.id === outgoing ? "admin" : known.role,
      }));
      return {
        user: outgoing,
        users: space.users.map((known) => ({ ...known })),
      } satisfies CommandResultMap["user_transfer"];
    }
    case "subagent_list": {
      return { subagents: space.subagentRows } satisfies CommandResultMap["subagent_list"];
    }
  }
  throw new Error(`the fake Space cannot answer ${name}`);
}
