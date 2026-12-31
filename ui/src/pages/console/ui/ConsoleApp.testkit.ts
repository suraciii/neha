// Modular mock Host API routers, typed builders, and DOM helpers shared across
// the split ConsoleApp test suites.
import { cleanup, fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, expect, vi } from "vitest";

import type { HostAccount } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import { deploymentConfigOf, hostAccountOf } from "@/test/builders";

export { stubClipboard } from "@/test/browserEnv";

export interface TestAccount extends HostAccount {
  email: string;
  has_authenticator?: boolean;
}

export interface TestAdminAccount extends TestAccount {
  status: string;
}

export interface TestAdminSpace {
  id: string;
  owner_account_id: string;
  address: string;
  name: string;
  owner_email: string;
  status: string;
  role?: "owner" | "admin" | "member";
  deleted_at?: number;
}

export interface TestSpaceMember {
  account_id: string;
  email: string;
  display_name: string;
  role: string;
  joined_at: number;
}

export interface TestSpaceInvitation {
  id: string;
  created_by: string;
  created_at: number;
  expires_at: number;
  used_at: number | null;
  revoked_at: number | null;
  status: "pending" | "used" | "expired" | "revoked";
}

export interface TestReceivedInvitation {
  id: string;
  space_id: string;
  space_name: string;
  space_address: string;
  inviter: string;
  role: string;
  created_at: number;
  expires_at: number;
}

export interface ClientDownloadsFixture {
  source: "hosted" | "mirror" | "official" | "unknown";
  disabled: boolean;
  version?: string;
  platforms: ("macos_arm64" | "windows_x64" | "android")[];
}

export interface HostMockState {
  account: TestAccount | null;
  spaces: TestAdminSpace[];
  accounts: TestAdminAccount[];
}

export interface HostRouteContext {
  path: string;
  method: string;
  init?: RequestInit;
  state: HostMockState;
}

export type HostRouteHandler = (
  ctx: HostRouteContext,
) => Response | undefined | Promise<Response | undefined>;

export interface HostAuthOptions {
  loginAccount?: TestAccount;
  emailVerification?: boolean;
  externalProviders?: { id: string; kind: string; display_name: string }[];
  initialCredit?: boolean;
  emailVerificationRequestFailures?: number;
  emailVerificationFailures?: number;
  passwordRequestStatus?: number;
  passwordResetGate?: Promise<void>;
  uxMode?: "single" | "multi";
  addressMode?: "single_origin" | "subdomain";
  deploymentMode?: "local" | "standalone" | "cluster";
  consoleCapabilities?: Record<string, unknown>;
}

export interface HostSpacesOptions {
  items?: TestAdminSpace[];
  deleteStatus?: number;
  deleteCode?: string;
  deleteFailure?: Error;
  deleteGate?: Promise<void>;
  enterUrl?: string;
  enterStatus?: number;
  enterFailure?: Error;
  enterGate?: Promise<void>;
  leaveStatus?: number;
  leaveFailure?: Error;
  leaveGate?: Promise<void>;
  leaveImpact?: unknown;
  leaveImpactStatuses?: number[];
  leaveImpactGate?: Promise<void>;
  members?: TestSpaceMember[];
  membersStatus?: number;
  membersFailure?: Error;
  membersGate?: Promise<void>;
  memberRemoveStatus?: number;
  memberRemoveCode?: string;
  memberRemoveFailure?: Error;
  memberRemoveGate?: Promise<void>;
  memberRemoveImpact?: unknown;
  memberRemoveImpactStatuses?: number[];
  memberRemoveImpactGate?: Promise<void>;
}

export interface HostInvitationsOptions {
  quota?: number;
  consumed?: boolean;
  emailVerification?: boolean;
  redeemAccount?: TestAccount;
  loginAccount?: TestAccount;
  spaceInvitations?: TestSpaceInvitation[];
  spaceInvitationsStatus?: number;
  spaceInvitationsFailure?: Error;
  spaceInvitationsGate?: Promise<void>;
  revokeStatus?: number;
  revokeCode?: string;
  revokeFailure?: Error;
  revokeGate?: Promise<void>;
  invitationUrl?: string;
  lookupStatus?: number;
  lookup?: {
    space_name: string;
    space_address: string;
    inviter: string;
    role: "member";
  };
  acceptStatus?: number;
  acceptStatuses?: number[];
  acceptUrl?: string;
  verifyStatus?: number;
  registerStatus?: number;
  registerCode?: string;
  registerAccount?: TestAccount;
  registerUrl?: string;
  received?: TestReceivedInvitation[];
  receivedStatus?: number;
  receivedCode?: string;
  receivedGate?: Promise<void>;
  receivedAcceptStatus?: number;
  receivedAcceptNameTaken?: boolean;
  receivedAcceptUrl?: string;
  receivedDeclineStatus?: number;
}

export interface HostAdminOptions {
  accounts?: TestAdminAccount[];
  spaces?: TestAdminSpace[];
  spaceRestoreStatus?: number;
  spaceRestoreFailure?: Error;
  spaceRestoreGate?: Promise<void>;
  uxMode?: "single" | "multi";
  addressMode?: "single_origin" | "subdomain";
  deploymentMode?: "local" | "standalone" | "cluster";
  workersEnabled?: boolean;
  mailConfigured?: boolean;
  /** `null` omits the field, as an older Control Plane does. */
  clientDownloads?: ClientDownloadsFixture | null;
  hostedComputeRate?: number;
  hostedComputePaused?: boolean;
}

export interface MockHostApiOptions {
  account?: TestAccount | null;
  auth?: HostAuthOptions;
  spaces?: HostSpacesOptions;
  invitations?: HostInvitationsOptions;
  admin?: HostAdminOptions;
  routes?: HostRouteHandler[];
}

const emptyDepartureImpact = {
  owned_bots: 0,
  shared_bots: 0,
  affected_other_automations: 0,
  shared_pages_to_archive: 0,
  private_pages_deleted: 0,
  groups_needing_successor: 0,
};

export function consoleAccountOf(overrides: Partial<TestAccount> = {}): TestAccount {
  return {
    ...hostAccountOf({
      id: "account-1",
      email: "owner@example.test",
      username: null,
      email_verified: true,
      display_name: "Owner",
      is_operator: false,
      space_quota: 2,
      status: "active",
    }),
    email: "owner@example.test",
    ...overrides,
  };
}

export function consoleSpaceOf(overrides: Partial<TestAdminSpace> = {}): TestAdminSpace {
  return {
    id: "space-1",
    owner_account_id: "account-1",
    address: "work",
    name: "Work",
    owner_email: "owner@example.test",
    status: "active",
    ...overrides,
  };
}

export function receivedInvitationOf(
  overrides: Partial<TestReceivedInvitation> = {},
): TestReceivedInvitation {
  return {
    id: "inv-1",
    space_id: "space-work",
    space_name: "Work",
    space_address: "work",
    inviter: "Ada",
    role: "member",
    created_at: 1_700_000_000_000_000,
    expires_at: 1_700_000_900_000_000,
    ...overrides,
  };
}

export function consoleCapabilitiesOf(
  overrides: Partial<
    Record<
      "default_section" | "administration" | "invitations" | "spaces" | "billing" | "account",
      unknown
    >
  > = {},
): Record<string, unknown> {
  return {
    default_section: "spaces",
    spaces: { visible: true, can_create: true },
    invitations: { received: false, can_join_by_link: false, pending_count: 0 },
    billing: { visible: false },
    account: {
      credentials: true,
      email: true,
      external_identities: false,
      sessions: true,
      devices: true,
    },
    administration: null,
    ...overrides,
  };
}

export function setupConsoleTestEnv(): void {
  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.restoreAllMocks();
    window.history.replaceState(null, "", "/");
    setLocale("en-US");
  });
}

export function answer(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "content-type": "application/json" },
  });
}

export function failure(
  status: number,
  message: string,
  code = "refused",
  account?: TestAccount,
): Response {
  return new Response(JSON.stringify({ code, message, ...(account ? { account } : {}) }), {
    status,
    headers: { "content-type": "application/json" },
  });
}

export function mockLocationAssign() {
  return vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
}

export function hostAuthRoutes(options: HostAuthOptions = {}): HostRouteHandler {
  let emailVerificationRequestFailures = options.emailVerificationRequestFailures ?? 0;
  let emailVerificationFailures = options.emailVerificationFailures ?? 0;

  return async ({ path, state }) => {
    if (path === "/api/host/config") {
      return answer({
        ...deploymentConfigOf({
          initialized: true,
          ux_mode: options.uxMode ?? "multi",
          address_mode: options.addressMode ?? "subdomain",
          deployment_mode: options.deploymentMode ?? "cluster",
          require_email: true,
          domain: "example.test",
          root_origin: "http://localhost:3000",
          email_delivery: options.emailVerification ?? false,
          initial_credit_enabled: options.initialCredit ?? false,
          password_login: true,
          default_space_id: null,
          external_providers: options.externalProviders ?? [],
          account: state.account,
        }),
        ...(options.consoleCapabilities === undefined
          ? {}
          : { console: options.consoleCapabilities }),
      });
    }
    if (path === "/api/host/login") {
      if (options.loginAccount) state.account = options.loginAccount;
      return answer(options.loginAccount);
    }
    if (path === "/api/host/email/verify/request") {
      if (emailVerificationRequestFailures > 0) {
        emailVerificationRequestFailures -= 1;
        return new Response(
          JSON.stringify({ code: "invalid_argument", message: "the email could not be sent" }),
          { status: 400, headers: { "content-type": "application/json" } },
        );
      }
      return answer({ sent: true });
    }
    if (path === "/api/host/email/verify") {
      if (emailVerificationFailures > 0) {
        emailVerificationFailures -= 1;
        return new Response(
          JSON.stringify({
            code: "invalid_argument",
            message: "the email code is not valid or has expired",
          }),
          { status: 400, headers: { "content-type": "application/json" } },
        );
      }
      const current = state.account ?? options.loginAccount;
      if (!current) throw new Error("email verification requires an Account");
      state.account = { ...current, email_verified: true };
      return answer(state.account);
    }
    if (path === "/api/host/password/request") {
      if (options.passwordRequestStatus === 503) {
        return new Response(
          JSON.stringify({ code: "unavailable", message: "email delivery is not configured" }),
          { status: 503, headers: { "content-type": "application/json" } },
        );
      }
      return answer({ sent: true });
    }
    if (path === "/api/host/password/reset") {
      await options.passwordResetGate;
      return new Response(null, { status: 204 });
    }
    if (path === "/api/host/me") {
      return answer({ ...(state.account ?? options.loginAccount), has_authenticator: false });
    }
    if (path === "/api/host/sessions") return answer([]);
    if (path === "/api/host/passkeys") return answer([]);
    if (path.startsWith("/api/host/billing")) {
      return answer({
        credit: {
          granted_micro_usd: 20_000_000,
          spent_micro_usd: 5_000_000,
          compute_spent_micro_usd: 0,
          model_spent_micro_usd: 5_000_000,
          remaining_micro_usd: 15_000_000,
          suspended: false,
          global_paused: false,
          low_credit: false,
          exhausted: false,
        },
        compute_supported: false,
        compute_rate_micro_usd_per_hour: 0,
        compute_paused: false,
        usage: {
          period: "month",
          total_cost_micro_usd: 5_000_000,
          model_cost_micro_usd: 5_000_000,
          compute_cost_micro_usd: 0,
          compute_seconds: 0,
          compute_sessions: 0,
          cache_savings_micro_usd: 0,
          usage: {
            uncached_input: 0,
            cache_read: 0,
            cache_write: 0,
            output: 0,
            reasoning: 0,
            web_search_requests: 0,
          },
          calls: 2,
          daily: [],
          by_model: [],
          by_space: [],
        },
        grants: [],
      });
    }
    return undefined;
  };
}

export function hostSpacesRoutes(options: HostSpacesOptions = {}): HostRouteHandler {
  let members = [...(options.members ?? [])];
  const leaveImpactStatuses = [...(options.leaveImpactStatuses ?? [])];
  const memberRemoveImpactStatuses = [...(options.memberRemoveImpactStatuses ?? [])];
  let seeded = false;

  return async ({ path, method, init, state }) => {
    if (!seeded) {
      seeded = true;
      if (options.items && state.spaces.length === 0) state.spaces = [...options.items];
    }

    if (path === "/api/host/spaces" && method === "POST") {
      const body = JSON.parse(String(init?.body)) as { name: string; address?: string };
      const created: TestAdminSpace = {
        id: `space-${state.spaces.length + 1}`,
        owner_account_id: state.account?.id ?? "",
        address: body.address || body.name.toLowerCase(),
        name: body.name,
        owner_email: state.account?.email ?? "",
        status: "active",
        role: "owner",
      };
      state.spaces = [...state.spaces, created];
      return answer({ space: created });
    }
    if (path === "/api/host/spaces") return answer({ spaces: state.spaces });
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/enter") && method === "POST") {
      if (options.enterFailure) throw options.enterFailure;
      await options.enterGate;
      if (options.enterStatus) {
        return failure(
          options.enterStatus,
          "the Space is not available",
          options.enterStatus === 404 ? "not_found" : "forbidden",
        );
      }
      const id = decodeURIComponent(path.slice("/api/host/spaces/".length, -"/enter".length));
      return answer({
        url: options.enterUrl ?? `https://${id}.example.test/__auth?code=handoff-code`,
      });
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/delete")) {
      if (options.deleteFailure) throw options.deleteFailure;
      await options.deleteGate;
      const status = options.deleteStatus ?? 204;
      if (status === 204) {
        const id = decodeURIComponent(path.slice("/api/host/spaces/".length, -"/delete".length));
        state.spaces = state.spaces.filter((entry) => entry.id !== id);
        return new Response(null, { status: 204 });
      }
      return failure(
        status,
        status === 404 ? "the Space does not exist" : "the confirmation does not match",
        options.deleteCode ?? (status === 404 ? "not_found" : "confirmation_mismatch"),
      );
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/leave-impact")) {
      await options.leaveImpactGate;
      const status = leaveImpactStatuses.shift() ?? 200;
      if (status !== 200) return failure(status, "the departure impact is not available");
      return answer(options.leaveImpact ?? emptyDepartureImpact);
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/leave")) {
      if (options.leaveFailure) throw options.leaveFailure;
      await options.leaveGate;
      const status = options.leaveStatus ?? 204;
      if (status === 204) {
        const id = decodeURIComponent(path.slice("/api/host/spaces/".length, -"/leave".length));
        state.spaces = state.spaces.filter((entry) => entry.id !== id);
        return new Response(null, { status: 204 });
      }
      if (status === 503) {
        const id = decodeURIComponent(path.slice("/api/host/spaces/".length, -"/leave".length));
        state.spaces = state.spaces.filter((entry) => entry.id !== id);
        return failure(
          503,
          "you have left this Space; cleanup will finish in the background",
          "cleanup_pending",
        );
      }
      return failure(
        status,
        status === 403
          ? "this Account cannot leave this Space"
          : status === 404
            ? "the Space is not available"
            : "the Space could not be left",
        status === 403 ? "forbidden" : status === 404 ? "not_found" : "refused",
      );
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/remove-impact")) {
      await options.memberRemoveImpactGate;
      const status = memberRemoveImpactStatuses.shift() ?? 200;
      if (status !== 200) return failure(status, "the departure impact is not available");
      return answer(options.memberRemoveImpact ?? emptyDepartureImpact);
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/members")) {
      if (options.membersFailure) throw options.membersFailure;
      await options.membersGate;
      if (options.membersStatus) {
        return failure(options.membersStatus, "the member list is not available");
      }
      return answer({ members });
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/remove")) {
      if (options.memberRemoveFailure) throw options.memberRemoveFailure;
      await options.memberRemoveGate;
      const status = options.memberRemoveStatus ?? 204;
      if (status === 204 || status === 503) {
        const id = decodeURIComponent(
          path.slice("/api/host/spaces/".length, -"/remove".length).split("/")[1] ?? "",
        );
        members = members.filter((entry) => entry.account_id !== id);
      }
      if (status === 204) return new Response(null, { status: 204 });
      if (status === 503) {
        return failure(503, "cleanup will finish in the background", "cleanup_pending");
      }
      return failure(
        status,
        status === 403
          ? "only the Space Owner can remove members"
          : status === 404
            ? "the member is no longer available"
            : "the member could not be removed",
        options.memberRemoveCode ??
          (status === 403 ? "forbidden" : status === 404 ? "not_found" : "refused"),
      );
    }
    return undefined;
  };
}

export function hostInvitationsRoutes(options: HostInvitationsOptions = {}): HostRouteHandler {
  const quota = options.quota ?? 1;
  let spaceInvitations = [...(options.spaceInvitations ?? [])];
  let receivedInvitations = [...(options.received ?? [])];
  const acceptStatuses = [...(options.acceptStatuses ?? [])];

  return async ({ path, method, init, state }) => {
    if (path === "/api/host/invitations/verify") {
      return answer({ verification_required: options.emailVerification ?? false });
    }
    if (path === "/api/host/invitations/redeem") {
      const redeemed = options.redeemAccount ?? options.loginAccount ?? state.account;
      if (redeemed) state.account = redeemed;
      return answer(redeemed);
    }
    if (path === "/api/host/invitations/lookup") {
      return answer({ quota });
    }
    if (path === "/api/host/invitations/accept") {
      const accepted = options.loginAccount ?? state.account;
      const updated = accepted
        ? { ...accepted, space_quota: Math.max(accepted.space_quota, quota) }
        : null;
      if (updated) state.account = updated;
      return answer({ account: updated, consumed: options.consumed ?? true });
    }
    if (path === "/api/host/invitations") return answer({ invitations: [] });
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/space-invitations")) {
      if (options.spaceInvitationsFailure) throw options.spaceInvitationsFailure;
      await options.spaceInvitationsGate;
      if (options.spaceInvitationsStatus) {
        return failure(options.spaceInvitationsStatus, "the invitation list is not available");
      }
      return answer({ invitations: spaceInvitations });
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/revoke") && method === "POST") {
      if (options.revokeFailure) throw options.revokeFailure;
      await options.revokeGate;
      const status = options.revokeStatus ?? 204;
      if (status === 204) {
        const id = decodeURIComponent(
          path.slice("/api/host/spaces/".length, -"/revoke".length).split("/")[1] ?? "",
        );
        spaceInvitations = spaceInvitations.map((entry) =>
          entry.id === id
            ? { ...entry, status: "revoked", revoked_at: 1_700_000_002_000_000 }
            : entry,
        );
        return new Response(null, { status: 204 });
      }
      return failure(
        status,
        status === 404
          ? "no such invitation"
          : status === 409
            ? "the invitation is no longer pending"
            : "the invitation could not be revoked",
        options.revokeCode ??
          (status === 404 ? "not_found" : status === 409 ? "invitation_not_pending" : "refused"),
      );
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/invitations")) {
      return answer({
        url: options.invitationUrl ?? "http://localhost:3000/space-invite#space-secret",
        invitation: {
          id: "space-invitation-1",
          space_id: "space-1",
          created_by: state.account?.id ?? "account-1",
          created_at: 1_700_000_000_000_000,
          expires_at: 1_700_000_900_000_000,
          used_at: null,
          used_by: null,
          revoked_at: null,
        },
      });
    }
    if (path === "/api/host/space-invitations/lookup") {
      if (options.lookupStatus) {
        return failure(options.lookupStatus, "the invitation is not valid or has expired");
      }
      return answer(
        options.lookup ?? {
          space_name: "Work",
          space_address: "work",
          inviter: "Owner",
          role: "member",
        },
      );
    }
    if (path === "/api/host/space-invitations/verify") {
      if (options.verifyStatus === 409) {
        return failure(
          409,
          "an Account already uses that email; sign in to accept the invitation",
          "account_exists",
        );
      }
      if (options.verifyStatus) {
        return failure(options.verifyStatus, "the invitation is not valid or has expired");
      }
      return answer({ verification_required: options.emailVerification ?? false });
    }
    if (path === "/api/host/space-invitations/register") {
      const status = options.registerStatus;
      if (status === 409) {
        const code = options.registerCode ?? "name_taken";
        const created = options.registerAccount ?? options.loginAccount ?? state.account;
        if (code === "name_taken" && created) state.account = created;
        return failure(
          status,
          code === "name_taken"
            ? "choose another name for this Space"
            : "an Account already uses that email; sign in to accept the invitation",
          code,
          code === "name_taken" && created ? created : undefined,
        );
      }
      if (status) {
        return failure(status, "the invitation is not valid or has expired");
      }
      return answer({
        account: options.registerAccount ?? options.loginAccount ?? state.account,
        url: options.registerUrl ?? "https://work.example.test/__auth?code=handoff-code",
      });
    }
    if (path === "/api/host/space-invitations/accept") {
      const status = options.acceptStatus ?? acceptStatuses.shift();
      if (status === 409) {
        return failure(status, "choose another name for this Space", "name_taken");
      }
      if (status) {
        return failure(status, "the invitation is not valid or has expired");
      }
      return answer({
        url: options.acceptUrl ?? "https://work.example.test/__auth?code=handoff-code",
      });
    }
    if (path === "/api/host/space-invitations/received" && method === "GET") {
      await options.receivedGate;
      if (options.receivedStatus) {
        return failure(
          options.receivedStatus,
          options.receivedStatus === 403
            ? "verify your email before reading invitations"
            : "the invitation list is not available",
          options.receivedCode ?? (options.receivedStatus === 403 ? "email_unverified" : "refused"),
        );
      }
      return answer({ invitations: receivedInvitations });
    }
    if (path.startsWith("/api/host/space-invitations/received/") && method === "POST") {
      const [encodedId, action] = path
        .slice("/api/host/space-invitations/received/".length)
        .split("/");
      const id = decodeURIComponent(encodedId ?? "");
      if (action === "accept") {
        if (options.receivedAcceptStatus) {
          return failure(
            options.receivedAcceptStatus,
            "the invitation is no longer available",
            "invitation_not_pending",
          );
        }
        if (options.receivedAcceptNameTaken) {
          const body = init?.body
            ? (JSON.parse(String(init.body)) as { display_name?: string })
            : {};
          if (typeof body.display_name !== "string") {
            return failure(409, "that display name is already used in this Space", "name_taken");
          }
        }
        receivedInvitations = receivedInvitations.filter((entry) => entry.id !== id);
        return answer({
          space: {
            id: "space-work",
            owner_account_id: "owner-work",
            address: "work",
            name: "Work",
            status: "active",
            role: "member",
            url: "https://work.example.test/",
            created_at: 1_700_000_000_000_000,
            deleted_at: null,
          },
          url: options.receivedAcceptUrl ?? "https://work.example.test/__auth?code=handoff-code",
        });
      }
      if (action === "decline") {
        if (options.receivedDeclineStatus) {
          return failure(
            options.receivedDeclineStatus,
            "the invitation could not be declined",
            "refused",
          );
        }
        receivedInvitations = receivedInvitations.filter((entry) => entry.id !== id);
        return new Response(null, { status: 204 });
      }
    }
    return undefined;
  };
}

export function hostAdminRoutes(options: HostAdminOptions = {}): HostRouteHandler {
  let billingConfig = {
    managed_models_paused: false,
    hosted_compute_rate_micro_usd_per_hour: options.hostedComputeRate ?? 0,
    hosted_compute_paused: options.hostedComputePaused ?? false,
    default_initial_credit_micro_usd: 5_000_000,
    catalog_credits_per_usd: 1_000,
    catalog_credits_per_usd_configured: false,
    default_model_id: null as string | null,
    updated_at: 1_700_000_000_000_000,
  };
  let billingProviders = [
    {
      id: "hp-1",
      name: "OpenAI Hosted",
      protocol: "chat_completions",
      base_url: "https://api.openai.com/v1",
      vendor: "openai" as string | null,
      enabled: true,
      created_at: 1_700_000_000_000_000,
      updated_at: 1_700_000_000_000_000,
      model_count: 1,
      published_count: 0,
    },
  ];
  let billingModels: {
    id: string;
    provider_id: string;
    provider_name: string;
    name: string;
    display_name: string | null;
    context_limit: number;
    max_output: number;
    reads_images: boolean;
    tools: boolean;
    pricing: { input: number; output: number } | null;
    published: boolean;
    is_default: boolean;
    created_at: number;
    updated_at: number;
  }[] = [
    {
      id: "hm-1",
      provider_id: "hp-1",
      provider_name: "OpenAI Hosted",
      name: "gpt-4o-mini",
      display_name: "GPT-4o mini",
      context_limit: 128_000,
      max_output: 16_384,
      reads_images: true,
      tools: true,
      pricing: null,
      published: false,
      is_default: false,
      created_at: 1_700_000_000_000_000,
      updated_at: 1_700_000_000_000_000,
    },
  ];
  let billingCredits = [
    {
      account_id: "account-alpha",
      display_name: "Alpha User",
      email: "alpha@example.test",
      account_status: "active",
      space_count: 1,
      granted_micro_usd: 20_000_000,
      spent_micro_usd: 5_000_000,
      compute_spent_micro_usd: 0,
      compute_seconds: 0,
      remaining_micro_usd: 15_000_000,
      suspended: false,
      updated_at: 1_700_000_000_000_000,
    },
  ];
  const billingGrants: Record<
    string,
    {
      id: string;
      account_id: string;
      kind: string;
      amount_micro_usd: number;
      note: string | null;
      created_by: string | null;
      created_at: number;
    }[]
  > = {};
  let seeded = false;

  return async ({ path, method, init, state }) => {
    if (!seeded) {
      seeded = true;
      if (options.accounts && state.accounts.length === 0) state.accounts = [...options.accounts];
      if (options.spaces && state.spaces.length === 0) state.spaces = [...options.spaces];
    }

    if (path === "/api/host/invitations") return answer({ invitations: [] });
    if (path === "/api/host/admin/accounts") return answer({ accounts: state.accounts });
    if (
      path.startsWith("/api/host/admin/accounts/") &&
      path.endsWith("/reset-authenticator") &&
      method === "POST"
    ) {
      const id = decodeURIComponent(
        path.slice("/api/host/admin/accounts/".length, -"/reset-authenticator".length),
      );
      state.accounts = state.accounts.map((entry) =>
        entry.id === id ? { ...entry, has_authenticator: false } : entry,
      );
      return new Response(null, { status: 204 });
    }
    if (path.startsWith("/api/host/admin/accounts/") && method === "PATCH") {
      const id = decodeURIComponent(path.slice("/api/host/admin/accounts/".length));
      const current = state.accounts.find((entry) => entry.id === id);
      if (!current) throw new Error(`Unknown Account: ${id}`);
      const body = JSON.parse(String(init?.body)) as {
        disabled?: boolean;
        space_quota?: number;
      };
      const updated = {
        ...current,
        ...(body.disabled === undefined ? {} : { status: body.disabled ? "disabled" : "active" }),
        ...(body.space_quota === undefined ? {} : { space_quota: body.space_quota }),
      };
      state.accounts = state.accounts.map((entry) => (entry.id === id ? updated : entry));
      return answer(updated);
    }
    if (path === "/api/host/admin/spaces") return answer({ spaces: state.spaces });
    if (path === "/api/host/admin/spaces/release-address" && method === "POST") {
      const body = JSON.parse(String(init?.body)) as { address: string };
      state.spaces = state.spaces.filter((entry) => entry.address !== body.address);
      return new Response(null, { status: 204 });
    }
    if (path === "/api/host/admin/system" && method === "GET") {
      return answer({
        version: "0.1.0",
        schema_version: 24,
        deployment_mode: options.deploymentMode ?? "cluster",
        address_mode: options.addressMode ?? "subdomain",
        ux_mode: options.uxMode ?? "multi",
        domain: "example.test",
        origin: "http://localhost:3000",
        database_backend: "postgres",
        storage_backend: "s3",
        require_email: true,
        password_login: true,
        passkey_enabled: true,
        external_providers: [],
        mail_configured: options.mailConfigured ?? true,
        mail_transport: options.mailConfigured === false ? null : "smtp",
        mail_from: options.mailConfigured === false ? null : "noreply@example.test",
        workers_enabled: options.workersEnabled ?? false,
        workers_always_on: false,
        allow_private_endpoints: false,
        outbound_proxy_configured: false,
        max_spaces: 50,
        ...(options.clientDownloads === null
          ? {}
          : {
              client_downloads: options.clientDownloads ?? {
                source: "official",
                disabled: false,
                platforms: ["macos_arm64", "windows_x64", "android"],
              },
            }),
      });
    }
    if (path === "/api/host/admin/mail/test" && method === "POST") {
      return answer({ sent: true });
    }
    if (path === "/api/host/admin/admission" && method === "PATCH") {
      const body = JSON.parse(String(init?.body)) as {
        registration_mode: "invite_only" | "open";
        default_space_quota?: number;
      };
      return answer({
        registration_mode: body.registration_mode,
        default_space_quota: body.default_space_quota ?? 0,
      });
    }
    if (
      path.startsWith("/api/host/admin/spaces/") &&
      path.endsWith("/restore") &&
      method === "POST"
    ) {
      if (options.spaceRestoreFailure) throw options.spaceRestoreFailure;
      await options.spaceRestoreGate;
      const status = options.spaceRestoreStatus ?? 204;
      const id = decodeURIComponent(
        path.slice("/api/host/admin/spaces/".length, -"/restore".length),
      );
      if (status === 204) {
        state.spaces = state.spaces.map((entry) =>
          entry.id === id ? { ...entry, status: "active", deleted_at: undefined } : entry,
        );
        return new Response(null, { status: 204 });
      }
      if (status === 404) state.spaces = state.spaces.filter((entry) => entry.id !== id);
      return failure(
        status,
        status === 404 ? "the Space is no longer retained" : "the Space could not be restored",
        status === 404 ? "not_found" : "refused",
      );
    }
    if (path.startsWith("/api/host/admin/spaces/") && method === "PATCH") {
      const id = decodeURIComponent(path.slice("/api/host/admin/spaces/".length));
      const current = state.spaces.find((entry) => entry.id === id);
      if (!current) throw new Error(`Unknown Space: ${id}`);
      const body = JSON.parse(String(init?.body)) as { disabled: boolean };
      const updated = { ...current, status: body.disabled ? "disabled" : "active" };
      state.spaces = state.spaces.map((entry) => (entry.id === id ? updated : entry));
      return answer(updated);
    }
    if (path === "/api/host/admin/catalog" && method === "GET") {
      return answer({
        vendors: [
          {
            id: "openai",
            name: "OpenAI",
            protocol: "chat_completions",
            base_url: "https://api.openai.com/v1",
            model_count: 2,
            priced_model_count: 2,
          },
        ],
      });
    }
    if (path === "/api/host/admin/providers" && method === "GET") {
      return answer({ config: billingConfig, providers: billingProviders });
    }
    if (path === "/api/host/admin/models" && method === "GET") {
      return answer({ config: billingConfig, models: billingModels });
    }
    if (path === "/api/host/admin/providers/preview" && method === "POST") {
      return answer({
        protocol: "chat_completions",
        base_url: "https://gateway.example.test/v1",
        discovery_mode: "live",
        default_model: "atlas",
        models: [
          {
            name: "atlas",
            display_name: "Atlas",
            context_limit: 128000,
            max_output: 8192,
            reads_images: false,
            tools: true,
            pricing: null,
          },
          {
            name: "borealis",
            display_name: "Borealis",
            context_limit: 128000,
            max_output: 8192,
            reads_images: false,
            tools: true,
            pricing: null,
          },
        ],
      });
    }
    if (path === "/api/host/admin/providers/test" && method === "POST") {
      return answer({
        ok: true,
        status: "ok",
        model_count: 2,
        models: ["atlas", "borealis"],
        latency_ms: 12,
      });
    }
    if (
      path.startsWith("/api/host/admin/providers/") &&
      path.endsWith("/refresh") &&
      method === "POST"
    ) {
      const id = decodeURIComponent(
        path.slice("/api/host/admin/providers/".length, -"/refresh".length),
      );
      const provider = billingProviders.find((entry) => entry.id === id);
      return answer({ provider, models: billingModels, added_count: 1 });
    }
    if (
      path.startsWith("/api/host/admin/providers/") &&
      path.endsWith("/models") &&
      method === "POST"
    ) {
      const id = decodeURIComponent(
        path.slice("/api/host/admin/providers/".length, -"/models".length),
      );
      const body = JSON.parse(String(init?.body)) as {
        name: string;
        display_name?: string;
        pricing?: { input: number; output: number };
        published?: boolean;
      };
      const created = {
        id: `hm-${billingModels.length + 1}`,
        provider_id: id,
        provider_name: billingProviders.find((entry) => entry.id === id)?.name ?? "Deployment",
        name: body.name,
        display_name: body.display_name ?? null,
        context_limit: 128000,
        max_output: 8192,
        reads_images: false,
        tools: true,
        pricing: body.pricing ?? null,
        published: body.published === true,
        is_default: false,
        created_at: 1,
        updated_at: 1,
      };
      billingModels = [...billingModels, created];
      return answer({ model: created });
    }
    if (path.startsWith("/api/host/admin/providers/") && method === "PATCH") {
      const id = decodeURIComponent(path.slice("/api/host/admin/providers/".length));
      const body = JSON.parse(String(init?.body)) as {
        name?: string;
        base_url?: string;
        protocol?: string;
        metadata_vendor?: string | null;
        enabled?: boolean;
      };
      billingProviders = billingProviders.map((entry) =>
        entry.id === id
          ? {
              ...entry,
              ...(body.name !== undefined ? { name: body.name } : {}),
              ...(body.base_url !== undefined ? { base_url: body.base_url } : {}),
              ...(body.protocol !== undefined ? { protocol: body.protocol } : {}),
              ...(body.metadata_vendor !== undefined ? { vendor: body.metadata_vendor } : {}),
              ...(body.enabled !== undefined ? { enabled: body.enabled } : {}),
            }
          : entry,
      );
      return answer({ provider: billingProviders.find((entry) => entry.id === id) });
    }
    if (path.startsWith("/api/host/admin/models/") && method === "DELETE") {
      const id = decodeURIComponent(path.slice("/api/host/admin/models/".length));
      billingModels = billingModels.filter((entry) => entry.id !== id);
      return new Response(null, { status: 204 });
    }
    if (path.startsWith("/api/host/admin/models/") && method === "PATCH") {
      const id = decodeURIComponent(path.slice("/api/host/admin/models/".length));
      const body = JSON.parse(String(init?.body)) as {
        pricing?: { input: number; output: number };
        published?: boolean;
        is_default?: boolean;
        context_limit?: number;
        max_output?: number;
        reads_images?: boolean;
        tools?: boolean;
      };
      billingModels = billingModels.map((entry) =>
        entry.id === id
          ? {
              ...entry,
              ...(body.pricing !== undefined ? { pricing: body.pricing } : {}),
              ...(body.published !== undefined ? { published: body.published } : {}),
              ...(body.is_default !== undefined ? { is_default: body.is_default } : {}),
              ...(body.context_limit !== undefined ? { context_limit: body.context_limit } : {}),
              ...(body.max_output !== undefined ? { max_output: body.max_output } : {}),
              ...(body.reads_images !== undefined ? { reads_images: body.reads_images } : {}),
              ...(body.tools !== undefined ? { tools: body.tools } : {}),
            }
          : body.is_default
            ? { ...entry, is_default: false }
            : entry,
      );
      const updated = billingModels.find((entry) => entry.id === id);
      return answer({ model: updated });
    }
    if (path === "/api/host/admin/billing/config" && method === "GET") {
      return answer({ config: billingConfig });
    }
    if (path === "/api/host/admin/billing/config" && method === "PATCH") {
      const body = JSON.parse(String(init?.body)) as {
        managed_models_paused?: boolean;
        hosted_compute_rate_micro_usd_per_hour?: number;
        hosted_compute_paused?: boolean;
        default_initial_credit_micro_usd?: number;
        catalog_credits_per_usd?: number;
        resync_catalog_prices?: boolean;
      };
      billingConfig = {
        ...billingConfig,
        ...(body.managed_models_paused !== undefined
          ? { managed_models_paused: body.managed_models_paused }
          : {}),
        ...(body.hosted_compute_rate_micro_usd_per_hour !== undefined
          ? {
              hosted_compute_rate_micro_usd_per_hour: body.hosted_compute_rate_micro_usd_per_hour,
            }
          : {}),
        ...(body.hosted_compute_paused !== undefined
          ? { hosted_compute_paused: body.hosted_compute_paused }
          : {}),
        ...(body.default_initial_credit_micro_usd !== undefined
          ? { default_initial_credit_micro_usd: body.default_initial_credit_micro_usd }
          : {}),
        ...(body.catalog_credits_per_usd !== undefined
          ? {
              catalog_credits_per_usd: body.catalog_credits_per_usd,
              catalog_credits_per_usd_configured: true,
            }
          : {}),
      };
      return answer({
        config: billingConfig,
        ...(body.resync_catalog_prices ? { resynced_models: billingModels.length } : {}),
      });
    }
    if (path === "/api/host/admin/credits" && method === "GET") {
      const totalGranted = billingCredits.reduce((acc, row) => acc + row.granted_micro_usd, 0);
      const totalSpent = billingCredits.reduce((acc, row) => acc + row.spent_micro_usd, 0);
      const activeExposure = billingCredits.reduce((acc, row) => acc + row.remaining_micro_usd, 0);
      return answer({
        config: billingConfig,
        compute_supported: false,
        total_granted_micro_usd: totalGranted,
        total_spent_micro_usd: totalSpent,
        total_compute_spent_micro_usd: 0,
        total_compute_seconds: 0,
        active_remaining_exposure_micro_usd: activeExposure,
        accounts: billingCredits,
      });
    }
    if (
      path.startsWith("/api/host/admin/credits/") &&
      path.endsWith("/grant") &&
      method === "POST"
    ) {
      const id = decodeURIComponent(
        path.slice("/api/host/admin/credits/".length, -"/grant".length),
      );
      const body = JSON.parse(String(init?.body)) as { amount_micro_usd: number; note?: string };
      billingCredits = billingCredits.map((row) =>
        row.account_id === id
          ? {
              ...row,
              granted_micro_usd: row.granted_micro_usd + body.amount_micro_usd,
              remaining_micro_usd: row.remaining_micro_usd + body.amount_micro_usd,
            }
          : row,
      );
      billingGrants[id] = [
        {
          id: `g-${Date.now()}`,
          account_id: id,
          kind: "grant",
          amount_micro_usd: body.amount_micro_usd,
          note: body.note ?? null,
          created_by: state.account?.id ?? null,
          created_at: Date.now() * 1_000,
        },
        ...(billingGrants[id] ?? []),
      ];
      return answer({ credit: billingCredits.find((row) => row.account_id === id) });
    }
    if (path.startsWith("/api/host/admin/credits/") && method === "GET") {
      const id = decodeURIComponent(path.slice("/api/host/admin/credits/".length));
      const row = billingCredits.find((entry) => entry.account_id === id);
      return answer({ account: row, grants: billingGrants[id] ?? [] });
    }
    if (path === "/api/host/admin/plugins" && method === "GET") {
      return answer({
        source: "config",
        effective: {
          builtin_index: true,
          hidden_builtins: [],
          indexes: [],
          sources: [],
          public_directory_kind: null,
          public_directory_url: null,
          allow_custom_mcp_urls: true,
        },
        builtins: [],
      });
    }
    if (path === "/api/host/admin/oauth-clients" && method === "GET") return answer([]);
    return undefined;
  };
}

export function composeHostApi(
  initialState: Partial<HostMockState>,
  ...routers: HostRouteHandler[]
) {
  const state: HostMockState = {
    account: initialState.account ?? null,
    spaces: [...(initialState.spaces ?? [])],
    accounts: [...(initialState.accounts ?? [])],
  };
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = String(input);
    const method = init?.method ?? "GET";
    const ctx: HostRouteContext = { path, method, init, state };
    for (const router of routers) {
      const response = await router(ctx);
      if (response !== undefined) return response;
    }
    throw new Error(`Unexpected request: ${path}`);
  });
}

export function mockHostApi(options: MockHostApiOptions = {}) {
  const emailVerification =
    options.auth?.emailVerification ?? options.invitations?.emailVerification;
  const authOptions: HostAuthOptions = {
    ...options.auth,
    ...(emailVerification === undefined ? {} : { emailVerification }),
  };
  const routers: HostRouteHandler[] = [
    ...(options.routes ?? []),
    hostAuthRoutes(authOptions),
    hostSpacesRoutes({ ...options.spaces, items: undefined }),
  ];
  if (options.invitations !== undefined) {
    routers.push(
      hostInvitationsRoutes({
        ...options.invitations,
        emailVerification: options.invitations.emailVerification ?? emailVerification,
        loginAccount: options.invitations.loginAccount ?? options.auth?.loginAccount,
      }),
    );
  }
  if (options.admin !== undefined) {
    routers.push(
      hostAdminRoutes({
        ...options.admin,
        accounts: undefined,
        spaces: undefined,
        uxMode: options.admin.uxMode ?? options.auth?.uxMode,
        addressMode: options.admin.addressMode ?? options.auth?.addressMode,
        deploymentMode: options.admin.deploymentMode ?? options.auth?.deploymentMode,
      }),
    );
  }
  return composeHostApi(
    {
      account: options.account ?? null,
      spaces: options.spaces?.items ?? options.admin?.spaces ?? [],
      accounts: options.admin?.accounts ?? [],
    },
    ...routers,
  );
}

export function buttonByText(container: HTMLElement, text: string): HTMLButtonElement | undefined {
  return [...container.querySelectorAll("button")].find(
    (button) => button.textContent?.trim() === text,
  );
}

export function rowAction(row: HTMLElement, text: string): HTMLButtonElement | undefined {
  const direct = buttonByText(row, text);
  if (direct) return direct;
  const trigger = row.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
  if (!trigger) return undefined;
  if (trigger.getAttribute("aria-expanded") !== "true") flush(() => fireEvent.click(trigger));
  return buttonByText(row.ownerDocument.body, text);
}

export function required<T>(value: T | null | undefined, message: string): T {
  if (value === null || value === undefined) throw new Error(message);
  return value;
}

export function inputBySelector(container: HTMLElement, selector: string): HTMLInputElement {
  return required(
    container.querySelector<HTMLInputElement>(selector),
    `the input ${selector} is missing`,
  );
}

export function formWithInput(container: HTMLElement, selector: string): HTMLFormElement {
  return required(
    inputBySelector(container, selector).closest("form"),
    `the form containing ${selector} is missing`,
  );
}

/** Settles the fake clock and the Solid updates it scheduled. */
export async function settle(milliseconds = 0): Promise<void> {
  await vi.advanceTimersByTimeAsync(milliseconds);
  flush();
}

export function rowByText(container: HTMLElement, text: string): HTMLTableRowElement {
  const cell = [...container.querySelectorAll("td")].find((entry) =>
    entry.textContent?.includes(text),
  );
  return required(cell?.closest("tr"), `the row for ${text} is missing`);
}

export async function submitLogin(container: HTMLElement, email: string): Promise<void> {
  await waitFor(() =>
    expect(inputBySelector(container, 'input[autocomplete="current-password"]')).toBeTruthy(),
  );
  const form = formWithInput(container, 'input[autocomplete="current-password"]');
  flush(() =>
    fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
      target: { value: email },
    }),
  );
  flush(() =>
    fireEvent.input(inputBySelector(form, 'input[autocomplete="current-password"]'), {
      target: { value: "correct horse battery" },
    }),
  );
  flush(() => fireEvent.submit(form));
}
