import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import ConsoleApp from "./ConsoleApp";

interface TestAccount {
  id: string;
  email: string;
  email_verified: boolean;
  display_name: string;
  is_operator: boolean;
  space_quota: number;
}

interface TestAdminAccount extends TestAccount {
  status: string;
}

interface TestAdminSpace {
  id: string;
  owner_account_id: string;
  address: string;
  name: string;
  owner_email: string;
  status: string;
  role?: "owner" | "admin" | "member";
  deleted_at?: number;
}

interface TestSpaceMember {
  account_id: string;
  email: string;
  display_name: string;
  role: string;
  joined_at: number;
}

interface TestSpaceInvitation {
  id: string;
  created_by: string;
  created_at: number;
  expires_at: number;
  used_at: number | null;
  revoked_at: number | null;
  status: "pending" | "used" | "expired" | "revoked";
}

interface TestReceivedInvitation {
  id: string;
  space_id: string;
  space_name: string;
  space_address: string;
  inviter: string;
  role: string;
  created_at: number;
  expires_at: number;
}

const emptyDepartureImpact = {
  owned_bots: 0,
  shared_bots: 0,
  affected_other_standing_work: 0,
  shared_pages_to_archive: 0,
  private_pages_deleted: 0,
  groups_needing_successor: 0,
};

const clipboardDescriptor = Object.getOwnPropertyDescriptor(navigator, "clipboard");

afterEach(() => {
  if (clipboardDescriptor) {
    Object.defineProperty(navigator, "clipboard", clipboardDescriptor);
  } else {
    Reflect.deleteProperty(navigator, "clipboard");
  }
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  window.history.replaceState(null, "", "/");
  setLocale("en-US");
});

function answer(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "content-type": "application/json" },
  });
}

function failure(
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

function mockLocationAssign() {
  return vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
}

function _mockClipboard(): ReturnType<typeof vi.fn> {
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
  return writeText;
}

function mockHostApi(options: {
  account?: TestAccount | null;
  loginAccount?: TestAccount;
  redeemAccount?: TestAccount;
  quota: number;
  consumed?: boolean;
  emailVerification?: boolean;
  initialCredit?: boolean;
  emailVerificationRequestFailures?: number;
  emailVerificationFailures?: number;
  passwordRequestStatus?: number;
  passwordResetGate?: Promise<void>;
  accounts?: TestAdminAccount[];
  spaces?: TestAdminSpace[];
  spaceDeleteStatus?: number;
  spaceDeleteCode?: string;
  spaceDeleteFailure?: Error;
  spaceDeleteGate?: Promise<void>;
  spaceEnterUrl?: string;
  spaceEnterStatus?: number;
  spaceEnterFailure?: Error;
  spaceEnterGate?: Promise<void>;
  spaceLeaveStatus?: number;
  spaceLeaveFailure?: Error;
  spaceLeaveGate?: Promise<void>;
  spaceLeaveImpact?: unknown;
  spaceLeaveImpactStatuses?: number[];
  spaceLeaveImpactGate?: Promise<void>;
  spaceMembers?: TestSpaceMember[];
  spaceMembersStatus?: number;
  spaceMembersFailure?: Error;
  spaceMembersGate?: Promise<void>;
  spaceMemberRemoveStatus?: number;
  spaceMemberRemoveCode?: string;
  spaceMemberRemoveFailure?: Error;
  spaceMemberRemoveGate?: Promise<void>;
  spaceMemberRemoveImpact?: unknown;
  spaceMemberRemoveImpactStatuses?: number[];
  spaceMemberRemoveImpactGate?: Promise<void>;
  spaceInvitations?: TestSpaceInvitation[];
  spaceInvitationsStatus?: number;
  spaceInvitationsFailure?: Error;
  spaceInvitationsGate?: Promise<void>;
  spaceInviteRevokeStatus?: number;
  spaceInviteRevokeCode?: string;
  spaceInviteRevokeFailure?: Error;
  spaceInviteRevokeGate?: Promise<void>;
  spaceRestoreStatus?: number;
  spaceRestoreFailure?: Error;
  spaceRestoreGate?: Promise<void>;
  spaceInvitationUrl?: string;
  spaceInviteLookupStatus?: number;
  spaceInviteLookup?: {
    space_name: string;
    space_address: string;
    inviter: string;
    role: "member";
  };
  spaceInviteAcceptStatus?: number;
  spaceInviteAcceptStatuses?: number[];
  spaceInviteAcceptUrl?: string;
  spaceInviteVerifyStatus?: number;
  spaceInviteRegisterStatus?: number;
  spaceInviteRegisterCode?: string;
  spaceInviteRegisterAccount?: TestAccount;
  spaceInviteRegisterUrl?: string;
  uxMode?: "single" | "multi";
  addressMode?: "single_origin" | "subdomain";
  deploymentMode?: "local" | "standalone" | "cluster";
  workersEnabled?: boolean;
  mailConfigured?: boolean;
  /** `null` omits the field, as an older Control Plane does. */
  clientDownloads?: {
    source: "hosted" | "mirror" | "official" | "unknown";
    disabled: boolean;
    version?: string;
    platforms: ("macos_arm64" | "macos_x64" | "windows_x64" | "android")[];
  } | null;

  hostedComputeRate?: number;
  hostedComputePaused?: boolean;
  consoleCapabilities?: Record<string, unknown>;
  receivedInvitations?: TestReceivedInvitation[];
  receivedInvitationsStatus?: number;
  receivedInvitationsCode?: string;
  receivedInvitationsGate?: Promise<void>;
  receivedAcceptStatus?: number;
  receivedAcceptNameTaken?: boolean;
  receivedAcceptUrl?: string;
  receivedDeclineStatus?: number;
}) {
  let account = options.account ?? null;
  let accounts = options.accounts ?? [];
  let spaces = options.spaces ?? [];
  let billingConfig = {
    managed_models_paused: false,
    hosted_compute_rate_micro_usd_per_hour: options.hostedComputeRate ?? 0,
    hosted_compute_paused: options.hostedComputePaused ?? false,
    default_initial_credit_micro_usd: 5_000_000,
    default_model_id: null as string | null,
    updated_at: 1_700_000_000_000_000,
  };
  const billingProviders = [
    {
      id: "hp-1",
      name: "OpenAI Hosted",
      protocol: "chat_completions",
      base_url: "https://api.openai.com/v1",
      vendor: "openai",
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
      space_id: "space-alpha",
      space_name: "Alpha Space",
      space_address: "alpha",
      space_status: "active",
      owner_email: "alpha@example.test",
      granted_micro_usd: 20_000_000,
      spent_micro_usd: 5_000_000,
      remaining_micro_usd: 15_000_000,
      suspended: false,
      updated_at: 1_700_000_000_000_000,
    },
  ];
  const billingGrants: Record<
    string,
    {
      id: string;
      space_id: string;
      kind: string;
      amount_micro_usd: number;
      note: string | null;
      created_by: string | null;
      created_at: number;
    }[]
  > = {};
  let members = options.spaceMembers ?? [];
  let spaceInvitations = options.spaceInvitations ?? [];
  let receivedInvitations = options.receivedInvitations ?? [];
  let emailVerificationRequestFailures = options.emailVerificationRequestFailures ?? 0;
  let emailVerificationFailures = options.emailVerificationFailures ?? 0;
  const spaceInviteAcceptStatuses = [...(options.spaceInviteAcceptStatuses ?? [])];
  const spaceLeaveImpactStatuses = [...(options.spaceLeaveImpactStatuses ?? [])];
  const spaceMemberRemoveImpactStatuses = [...(options.spaceMemberRemoveImpactStatuses ?? [])];
  return vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = String(input);
    const method = init?.method ?? "GET";
    if (path === "/api/host/config") {
      return answer({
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
        external_providers: [],
        account,
        ...(options.consoleCapabilities === undefined
          ? {}
          : { console: options.consoleCapabilities }),
      });
    }
    if (path === "/api/host/login") {
      if (options.loginAccount) account = options.loginAccount;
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
      const current = options.account ?? options.loginAccount;
      if (!current) throw new Error("email verification requires an Account");
      account = { ...current, email_verified: true };
      return answer(account);
    }
    if (path === "/api/host/invitations/verify") {
      return answer({ verification_required: options.emailVerification ?? false });
    }
    if (path === "/api/host/invitations/redeem") {
      const redeemed = options.redeemAccount ?? options.loginAccount ?? account;
      if (redeemed) account = redeemed;
      return answer(redeemed);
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
    if (path === "/api/host/invitations/lookup") {
      return answer({ quota: options.quota });
    }
    if (path === "/api/host/invitations/accept") {
      const accepted = options.loginAccount ?? account;
      const updated = accepted
        ? { ...accepted, space_quota: Math.max(accepted.space_quota, options.quota) }
        : null;
      if (updated) account = updated;
      return answer({ account: updated, consumed: options.consumed ?? true });
    }
    if (path === "/api/host/spaces" && method === "POST") {
      const body = JSON.parse(String(init?.body)) as { name: string; address?: string };
      const created: TestAdminSpace = {
        id: `space-${spaces.length + 1}`,
        owner_account_id: account?.id ?? "",
        address: body.address || body.name.toLowerCase(),
        name: body.name,
        owner_email: account?.email ?? "",
        status: "active",
        role: "owner",
      };
      spaces = [...spaces, created];
      return answer({ space: created });
    }
    if (path === "/api/host/spaces") return answer({ spaces });
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/enter") && method === "POST") {
      if (options.spaceEnterFailure) throw options.spaceEnterFailure;
      await options.spaceEnterGate;
      if (options.spaceEnterStatus) {
        return failure(
          options.spaceEnterStatus,
          "the Space is not available",
          options.spaceEnterStatus === 404 ? "not_found" : "forbidden",
        );
      }
      const id = decodeURIComponent(path.slice("/api/host/spaces/".length, -"/enter".length));
      return answer({
        url: options.spaceEnterUrl ?? `https://${id}.example.test/__auth?code=handoff-code`,
      });
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/delete")) {
      if (options.spaceDeleteFailure) throw options.spaceDeleteFailure;
      await options.spaceDeleteGate;
      const status = options.spaceDeleteStatus ?? 204;
      if (status === 204) {
        const id = decodeURIComponent(path.slice("/api/host/spaces/".length, -"/delete".length));
        spaces = spaces.filter((entry) => entry.id !== id);
        return new Response(null, { status: 204 });
      }
      return failure(
        status,
        status === 404 ? "the Space does not exist" : "the confirmation does not match",
        options.spaceDeleteCode ?? (status === 404 ? "not_found" : "confirmation_mismatch"),
      );
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/leave-impact")) {
      await options.spaceLeaveImpactGate;
      const status = spaceLeaveImpactStatuses.shift() ?? 200;
      if (status !== 200) return failure(status, "the departure impact is not available");
      return answer(options.spaceLeaveImpact ?? emptyDepartureImpact);
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/leave")) {
      if (options.spaceLeaveFailure) throw options.spaceLeaveFailure;
      await options.spaceLeaveGate;
      const status = options.spaceLeaveStatus ?? 204;
      if (status === 204) {
        const id = decodeURIComponent(path.slice("/api/host/spaces/".length, -"/leave".length));
        spaces = spaces.filter((entry) => entry.id !== id);
        return new Response(null, { status: 204 });
      }
      if (status === 503) {
        const id = decodeURIComponent(path.slice("/api/host/spaces/".length, -"/leave".length));
        spaces = spaces.filter((entry) => entry.id !== id);
        return failure(503, "你已离开，清理将在后台完成", "cleanup_pending");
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
      await options.spaceMemberRemoveImpactGate;
      const status = spaceMemberRemoveImpactStatuses.shift() ?? 200;
      if (status !== 200) return failure(status, "the departure impact is not available");
      return answer(options.spaceMemberRemoveImpact ?? emptyDepartureImpact);
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/members")) {
      if (options.spaceMembersFailure) throw options.spaceMembersFailure;
      await options.spaceMembersGate;
      if (options.spaceMembersStatus) {
        return failure(options.spaceMembersStatus, "the member list is not available");
      }
      return answer({ members });
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/remove")) {
      if (options.spaceMemberRemoveFailure) throw options.spaceMemberRemoveFailure;
      await options.spaceMemberRemoveGate;
      const status = options.spaceMemberRemoveStatus ?? 204;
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
        options.spaceMemberRemoveCode ??
          (status === 403 ? "forbidden" : status === 404 ? "not_found" : "refused"),
      );
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/space-invitations")) {
      if (options.spaceInvitationsFailure) throw options.spaceInvitationsFailure;
      await options.spaceInvitationsGate;
      if (options.spaceInvitationsStatus) {
        return failure(options.spaceInvitationsStatus, "the invitation list is not available");
      }
      return answer({ invitations: spaceInvitations });
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/revoke") && method === "POST") {
      if (options.spaceInviteRevokeFailure) throw options.spaceInviteRevokeFailure;
      await options.spaceInviteRevokeGate;
      const status = options.spaceInviteRevokeStatus ?? 204;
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
        options.spaceInviteRevokeCode ??
          (status === 404 ? "not_found" : status === 409 ? "invitation_not_pending" : "refused"),
      );
    }
    if (path.startsWith("/api/host/spaces/") && path.endsWith("/invitations")) {
      return answer({
        url: options.spaceInvitationUrl ?? "http://localhost:3000/space-invite#space-secret",
        invitation: {
          id: "space-invitation-1",
          space_id: "space-1",
          created_by: account?.id ?? "account-1",
          created_at: 1_700_000_000_000_000,
          expires_at: 1_700_000_900_000_000,
          used_at: null,
          used_by: null,
          revoked_at: null,
        },
      });
    }
    if (path === "/api/host/space-invitations/lookup") {
      if (options.spaceInviteLookupStatus) {
        return failure(
          options.spaceInviteLookupStatus,
          "the invitation is not valid or has expired",
        );
      }
      return answer(
        options.spaceInviteLookup ?? {
          space_name: "Work",
          space_address: "work",
          inviter: "Owner",
          role: "member",
        },
      );
    }
    if (path === "/api/host/space-invitations/verify") {
      if (options.spaceInviteVerifyStatus === 409) {
        return failure(
          409,
          "an Account already uses that email; sign in to accept the invitation",
          "account_exists",
        );
      }
      if (options.spaceInviteVerifyStatus) {
        return failure(
          options.spaceInviteVerifyStatus,
          "the invitation is not valid or has expired",
        );
      }
      return answer({ verification_required: options.emailVerification ?? false });
    }
    if (path === "/api/host/space-invitations/register") {
      const status = options.spaceInviteRegisterStatus;
      if (status === 409) {
        const code = options.spaceInviteRegisterCode ?? "name_taken";
        const created = options.spaceInviteRegisterAccount ?? options.loginAccount ?? account;
        if (code === "name_taken" && created) account = created;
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
        account: options.spaceInviteRegisterAccount ?? options.loginAccount ?? account,
        url: options.spaceInviteRegisterUrl ?? "https://work.example.test/__auth?code=handoff-code",
      });
    }
    if (path === "/api/host/space-invitations/accept") {
      const status = options.spaceInviteAcceptStatus ?? spaceInviteAcceptStatuses.shift();
      if (status === 409) {
        return failure(status, "choose another name for this Space", "name_taken");
      }
      if (status) {
        return failure(status, "the invitation is not valid or has expired");
      }
      return answer({
        url: options.spaceInviteAcceptUrl ?? "https://work.example.test/__auth?code=handoff-code",
      });
    }
    if (path === "/api/host/space-invitations/received" && method === "GET") {
      await options.receivedInvitationsGate;
      if (options.receivedInvitationsStatus) {
        return failure(
          options.receivedInvitationsStatus,
          options.receivedInvitationsStatus === 403
            ? "verify your email before reading invitations"
            : "the invitation list is not available",
          options.receivedInvitationsCode ??
            (options.receivedInvitationsStatus === 403 ? "email_unverified" : "refused"),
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
    if (path === "/api/host/invitations") return answer({ invitations: [] });
    if (path === "/api/host/me") {
      return answer({ ...(account ?? options.loginAccount), has_authenticator: false });
    }
    if (path === "/api/host/sessions") return answer([]);
    if (path === "/api/host/passkeys") return answer([]);
    if (path === "/api/host/admin/accounts") return answer({ accounts });
    if (
      path.startsWith("/api/host/admin/accounts/") &&
      path.endsWith("/reset-authenticator") &&
      method === "POST"
    ) {
      const id = decodeURIComponent(
        path.slice("/api/host/admin/accounts/".length, -"/reset-authenticator".length),
      );
      accounts = accounts.map((entry) =>
        entry.id === id ? { ...entry, has_authenticator: false } : entry,
      );
      return new Response(null, { status: 204 });
    }
    if (path.startsWith("/api/host/admin/accounts/") && method === "PATCH") {
      const id = decodeURIComponent(path.slice("/api/host/admin/accounts/".length));
      const current = accounts.find((entry) => entry.id === id);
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
      accounts = accounts.map((entry) => (entry.id === id ? updated : entry));
      return answer(updated);
    }
    if (path === "/api/host/admin/spaces") return answer({ spaces });
    if (path === "/api/host/admin/spaces/release-address" && method === "POST") {
      const body = JSON.parse(String(init?.body)) as { address: string };
      spaces = spaces.filter((entry) => entry.address !== body.address);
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
                platforms: ["macos_arm64", "macos_x64", "windows_x64", "android"],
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
        spaces = spaces.map((entry) =>
          entry.id === id ? { ...entry, status: "active", deleted_at: undefined } : entry,
        );
        return new Response(null, { status: 204 });
      }
      if (status === 404) spaces = spaces.filter((entry) => entry.id !== id);
      return failure(
        status,
        status === 404 ? "the Space is no longer retained" : "the Space could not be restored",
        status === 404 ? "not_found" : "refused",
      );
    }
    if (path.startsWith("/api/host/admin/spaces/") && method === "PATCH") {
      const id = decodeURIComponent(path.slice("/api/host/admin/spaces/".length));
      const current = spaces.find((entry) => entry.id === id);
      if (!current) throw new Error(`Unknown Space: ${id}`);
      const body = JSON.parse(String(init?.body)) as { disabled: boolean };
      const updated = { ...current, status: body.disabled ? "disabled" : "active" };
      spaces = spaces.map((entry) => (entry.id === id ? updated : entry));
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
        models: [
          { name: "atlas", display_name: "Atlas" },
          { name: "borealis", display_name: "Borealis" },
        ],
      });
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
      };
      return answer({ config: billingConfig });
    }
    if (path === "/api/host/admin/credits" && method === "GET") {
      const totalGranted = billingCredits.reduce((acc, row) => acc + row.granted_micro_usd, 0);
      const totalSpent = billingCredits.reduce((acc, row) => acc + row.spent_micro_usd, 0);
      const activeExposure = billingCredits
        .filter((row) => row.space_status !== "deleted")
        .reduce((acc, row) => acc + row.remaining_micro_usd, 0);
      const deletedFrozen = billingCredits
        .filter((row) => row.space_status === "deleted")
        .reduce((acc, row) => acc + row.remaining_micro_usd, 0);
      return answer({
        config: billingConfig,
        total_granted_micro_usd: totalGranted,
        total_spent_micro_usd: totalSpent,
        active_remaining_exposure_micro_usd: activeExposure,
        deleted_frozen_remaining_micro_usd: deletedFrozen,
        spaces: billingCredits,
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
        row.space_id === id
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
          space_id: id,
          kind: "grant",
          amount_micro_usd: body.amount_micro_usd,
          note: body.note ?? null,
          created_by: account?.id ?? null,
          created_at: Date.now() * 1_000,
        },
        ...(billingGrants[id] ?? []),
      ];
      return answer({ credit: billingCredits.find((row) => row.space_id === id) });
    }
    if (path.startsWith("/api/host/admin/credits/") && method === "GET") {
      const id = decodeURIComponent(path.slice("/api/host/admin/credits/".length));
      const row = billingCredits.find((entry) => entry.space_id === id);
      return answer({ space: row, grants: billingGrants[id] ?? [] });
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
    throw new Error(`Unexpected request: ${path}`);
  });
}

function buttonByText(container: HTMLElement, text: string): HTMLButtonElement | undefined {
  return [...container.querySelectorAll("button")].find(
    (button) => button.textContent?.trim() === text,
  );
}

function rowAction(row: HTMLElement, text: string): HTMLButtonElement | undefined {
  const direct = buttonByText(row, text);
  if (direct) return direct;
  const trigger = row.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
  if (!trigger) return undefined;
  if (trigger.getAttribute("aria-expanded") !== "true") flush(() => fireEvent.click(trigger));
  return buttonByText(row.ownerDocument.body, text);
}

function _rowMenuItem(row: HTMLElement, text: string): HTMLButtonElement | undefined {
  const trigger = row.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
  if (!trigger) return undefined;
  if (trigger.getAttribute("aria-expanded") !== "true") flush(() => fireEvent.click(trigger));
  const menu = document.querySelector<HTMLElement>(".action-menu");
  return menu
    ? Array.from(menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')).find(
        (known) => known.textContent?.trim() === text,
      )
    : undefined;
}

function required<T>(value: T | null | undefined, message: string): T {
  if (value === null || value === undefined) throw new Error(message);
  return value;
}

function inputBySelector(container: HTMLElement, selector: string): HTMLInputElement {
  return required(
    container.querySelector<HTMLInputElement>(selector),
    `the input ${selector} is missing`,
  );
}

function formWithInput(container: HTMLElement, selector: string): HTMLFormElement {
  return required(
    inputBySelector(container, selector).closest("form"),
    `the form containing ${selector} is missing`,
  );
}

/** Settles the fake clock and the Solid updates it scheduled. */
async function settle(milliseconds = 0): Promise<void> {
  await vi.advanceTimersByTimeAsync(milliseconds);
  flush();
}

async function _submitLogin(container: HTMLElement, account: TestAccount): Promise<void> {
  await waitFor(() =>
    expect(inputBySelector(container, 'input[autocomplete="current-password"]')).toBeTruthy(),
  );
  const form = formWithInput(container, 'input[autocomplete="current-password"]');
  flush(() =>
    fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
      target: { value: account.email },
    }),
  );
  flush(() =>
    fireEvent.input(inputBySelector(form, 'input[autocomplete="current-password"]'), {
      target: { value: "correct horse battery" },
    }),
  );
  flush(() => fireEvent.submit(form));
}

async function _openSpaceRegistration(container: HTMLElement): Promise<HTMLFormElement> {
  await waitFor(() => expect(buttonByText(container, "Create an account")).toBeTruthy());
  flush(() =>
    fireEvent.click(
      required(
        buttonByText(container, "Create an account"),
        "the Create an account action is missing",
      ),
    ),
  );
  return formWithInput(container, 'input[autocomplete="new-password"]');
}

function rowByText(container: HTMLElement, text: string): HTMLTableRowElement {
  const cell = [...container.querySelectorAll("td")].find((entry) =>
    entry.textContent?.includes(text),
  );
  return required(cell?.closest("tr"), `the row for ${text} is missing`);
}

function spaceRowByText(container: HTMLElement, text: string): HTMLLIElement {
  const row = [...container.querySelectorAll<HTMLLIElement>("li.host__space")].find((entry) =>
    entry.textContent?.includes(text),
  );
  return required(row, `the Space row for ${text} is missing`);
}

function _spaceMemberRowByEmail(container: HTMLElement, email: string): HTMLLIElement {
  const row = [...container.querySelectorAll<HTMLLIElement>("li.host__space-member")].find(
    (entry) => entry.textContent?.includes(email),
  );
  return required(row, `the member row for ${email} is missing`);
}

function _dialogCloseButton(dialog: HTMLElement): HTMLButtonElement {
  return required(
    dialog.querySelector<HTMLButtonElement>(".dialog__close"),
    "the Close action is missing",
  );
}

describe("ConsoleApp invitations", () => {
  const account: TestAccount = {
    id: "account-1",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: true,
    space_quota: 2,
  };

  it("keeps a sufficient invitation valid without an Accept action", async () => {
    window.history.replaceState(null, "", "/invite#token-123");
    mockHostApi({ account: { ...account, space_quota: 7 }, quota: 5 });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.baseElement.textContent).toContain("Space quota: 7 to 7"));
    expect(view.baseElement.textContent).toContain(
      "Your quota is already high enough. This invitation is still valid.",
    );
    expect(buttonByText(view.baseElement, "Accept invitation")).toBeUndefined();
  });

  it("reports when the acceptance response did not consume the invitation", async () => {
    window.history.replaceState(null, "", "/invite#token-123");
    mockHostApi({ account, quota: 5, consumed: false });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(buttonByText(view.baseElement, "Accept invitation")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(view.baseElement, "Accept invitation"),
          "the Accept action is missing",
        ),
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain(
        "Your quota is already high enough. The invitation was not consumed.",
      ),
    );
  });

  it("sends an invitation code and redeems with it when email verification is required", async () => {
    window.history.replaceState(null, "", "/invite#invite-secret");
    const fetchSpy = mockHostApi({
      account: null,
      redeemAccount: account,
      quota: 2,
      emailVerification: true,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(buttonByText(view.baseElement, "Send code")).toBeTruthy());
    const form = required(view.baseElement.querySelector("form"), "the invitation form is missing");
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
        target: { value: "member@example.test" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="name"]'), {
        target: { value: "Member" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="new-password"]'), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Send code"), "the Send code action is missing"),
      ),
    );

    await waitFor(() =>
      expect(inputBySelector(view.baseElement, 'input[autocomplete="one-time-code"]')).toBeTruthy(),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations/verify",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ token: "invite-secret", email: "member@example.test" }),
      }),
    );
    expect(view.baseElement.textContent).toContain("Code sent to member@example.test");

    flush(() =>
      fireEvent.input(inputBySelector(view.baseElement, 'input[autocomplete="one-time-code"]'), {
        target: { value: "654321" },
      }),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(view.baseElement.textContent).toContain("Your Account is ready."));
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations/redeem",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          token: "invite-secret",
          email: "member@example.test",
          display_name: "Member",
          password: "correct horse battery",
          code: "654321",
        }),
      }),
    );
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain("invite-secret");
      expect(String(url)).not.toContain("654321");
    }
    expect(window.location.pathname).toBe("/console/spaces");
    expect(window.location.hash).toBe("");
  });

  it("redeems without a code when email verification is off", async () => {
    window.history.replaceState(null, "", "/invite#invite-secret");
    const fetchSpy = mockHostApi({
      account: null,
      redeemAccount: account,
      quota: 2,
      emailVerification: false,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(buttonByText(view.baseElement, "Create account")).toBeTruthy());
    expect(buttonByText(view.baseElement, "Send code")).toBeUndefined();
    const form = required(view.baseElement.querySelector("form"), "the invitation form is missing");
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
        target: { value: "member@example.test" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="name"]'), {
        target: { value: "Member" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="new-password"]'), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(view.baseElement.textContent).toContain("Your Account is ready."));
    expect(view.baseElement.querySelector('input[autocomplete="one-time-code"]')).toBeNull();
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations/redeem",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({
          token: "invite-secret",
          email: "member@example.test",
          display_name: "Member",
          password: "correct horse battery",
        }),
      }),
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/invitations/verify"),
    ).toBe(false);
  });
});

describe("ConsoleApp Space invitation management", () => {
  const account: TestAccount = {
    id: "account-1",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: false,
    space_quota: 2,
  };
  const space: TestAdminSpace = {
    id: "space-1",
    owner_account_id: account.id,
    address: "work",
    name: "Work",
    owner_email: account.email,
    status: "active",
  };
  const _token = "space-secret";
  const _invitationUrl = "http://localhost:3000/space-invite#space-secret";
  const _handoffUrl = "https://work.example.test/__auth?code=handoff-code";

  it("shows a member Space without owner actions", async () => {
    const fetchSpy = mockHostApi({
      account: { ...account, id: "member-1", email: "member@example.test" },
      quota: 1,
      spaces: [space],
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const row = spaceRowByText(view.baseElement, space.name);
    expect(row.textContent).toContain("Member");
    expect(
      required(buttonByText(row, "Leave Space"), "the Leave Space action is missing").getAttribute(
        "aria-label",
      ),
    ).toBe(`Leave Space ${space.name}`);
    expect(buttonByText(row, "Invite")).toBeUndefined();
    expect(buttonByText(row, "Members")).toBeUndefined();
    expect(buttonByText(row, "Delete Space")).toBeUndefined();
    // A Member has no administration actions, so there is no ellipsis to open.
    expect(row.querySelector('[aria-haspopup="menu"]')).toBeNull();
    expect(required(buttonByText(row, "Open"), "the Open action is missing").disabled).toBe(false);
    expect(fetchSpy.mock.calls.some(([url]) => String(url).endsWith("/invitations"))).toBe(false);
  });

  it("counts only owned Spaces toward a member's zero quota", async () => {
    mockHostApi({
      account: { ...account, id: "member-1", space_quota: 0 },
      quota: 1,
      spaces: [space],
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.baseElement.textContent).toContain("0 of 0 Spaces");
    expect(spaceRowByText(view.baseElement, space.name).textContent).toContain("Member");
  });
});

describe("ConsoleApp Space deletion", () => {
  const account: TestAccount = {
    id: "account-1",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: false,
    space_quota: 2,
  };
  const space: TestAdminSpace = {
    id: "space-1",
    owner_account_id: account.id,
    address: "work",
    name: "Work",
    owner_email: account.email,
    status: "active",
  };

  function openDeleteDialog(container: HTMLElement) {
    const row = spaceRowByText(container, space.name);
    const action = required(rowAction(row, "Delete Space"), "the Delete Space action is missing");
    const trigger = required(
      row.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]'),
      "the Space actions trigger is missing",
    );
    flush(() => fireEvent.click(action));
    const dialog = required(
      container.querySelector<HTMLElement>('[role="dialog"]'),
      "the Space deletion dialog is missing",
    );
    return { trigger, dialog };
  }

  it("shows the Owner a named Delete Space action", async () => {
    mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const remove = required(
      rowAction(spaceRowByText(view.baseElement, space.name), "Delete Space"),
      "the Delete Space action is missing",
    );
    expect(remove.getAttribute("aria-label")).toBe("Delete Space Work");
    expect(
      buttonByText(spaceRowByText(view.baseElement, space.name), "Leave Space"),
    ).toBeUndefined();
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
  });

  it("closes the Space actions menu with Escape through the Host's dispatcher", async () => {
    mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const row = spaceRowByText(view.baseElement, space.name);
    const trigger = required(
      row.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]'),
      "the actions trigger is missing",
    );
    flush(() => fireEvent.click(trigger));
    expect(document.querySelector(".action-menu")).toBeTruthy();

    // The Host entry has no signed-in route; its own dispatcher must deliver
    // Escape to the shared shortcut layer the menu registered.
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(document.querySelector(".action-menu")).toBeNull());
  });

  it("opens on the name field and returns focus after Cancel and Escape", async () => {
    mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const first = openDeleteDialog(view.baseElement);
    expect(first.dialog.getAttribute("aria-modal")).toBe("true");
    expect(first.dialog.textContent).toContain("Delete Work?");
    expect(first.dialog.textContent).toContain("stops the Space immediately");
    expect(first.dialog.textContent).toContain("frees one Space from your quota");
    expect(first.dialog.textContent).toContain("address stays reserved");
    expect(first.dialog.textContent).toContain("an Operator may restore it within 7 days");
    const name = inputBySelector(first.dialog, "#host-space-delete-name");
    await waitFor(() => expect(document.activeElement).toBe(name));

    flush(() =>
      fireEvent.click(
        required(buttonByText(first.dialog, "Cancel"), "the Cancel action is missing"),
      ),
    );
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(first.trigger));

    const second = openDeleteDialog(view.baseElement);
    flush(() =>
      fireEvent.keyDown(inputBySelector(second.dialog, "#host-space-delete-name"), {
        key: "Escape",
      }),
    );
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(second.trigger));
  });

  it("refuses a mismatched name without sending a request", async () => {
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openDeleteDialog(view.baseElement);
    const name = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(name, { target: { value: "work" } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    await waitFor(() =>
      expect(dialog.textContent).toContain(
        "The name does not match. Type Work exactly to confirm.",
      ),
    );
    expect(name.getAttribute("aria-invalid")).toBe("true");
    expect(document.activeElement).toBe(name);
    expect(fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/delete"))).toHaveLength(0);
    expect(view.baseElement.textContent).toContain("1 of 2 Spaces");
  });

  it("keeps the dialog and confirmation after a server name mismatch", async () => {
    mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceDeleteStatus: 400,
      spaceDeleteCode: "confirmation_mismatch",
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openDeleteDialog(view.baseElement);
    const name = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(name, { target: { value: space.name } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    await waitFor(() =>
      expect(dialog.textContent).toContain(
        "The name does not match. Type Work exactly to confirm.",
      ),
    );
    expect(view.baseElement.querySelector('[role="dialog"]')).toBe(dialog);
    expect(name.value).toBe(space.name);
    expect(document.activeElement).toBe(name);
    expect(view.baseElement.textContent).toContain("1 of 2 Spaces");
    await waitFor(() =>
      expect(
        required(buttonByText(dialog, "Delete Space"), "the Delete Space action is missing")
          .disabled,
      ).toBe(false),
    );
  });

  it("offers a refresh when the Space no longer exists", async () => {
    mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceDeleteStatus: 404,
      spaceDeleteCode: "not_found",
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openDeleteDialog(view.baseElement);
    const name = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(name, { target: { value: space.name } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    await waitFor(() =>
      expect(dialog.textContent).toContain(
        "This Space no longer exists. Refresh the page to see your current Spaces.",
      ),
    );
    expect(view.baseElement.querySelector('[role="dialog"]')).toBe(dialog);
    expect(buttonByText(dialog, "Refresh")).toBeTruthy();
    expect(buttonByText(dialog, "Delete Space")).toBeUndefined();
    expect(view.baseElement.textContent).toContain("1 of 2 Spaces");
  });

  it("keeps the dialog and confirmation after a network failure", async () => {
    mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceDeleteFailure: new TypeError("Failed to fetch"),
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openDeleteDialog(view.baseElement);
    const name = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(name, { target: { value: space.name } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    await waitFor(() =>
      expect(dialog.textContent).toContain("The Space could not be deleted. Try again."),
    );
    expect(view.baseElement.querySelector('[role="dialog"]')).toBe(dialog);
    expect(name.value).toBe(space.name);
    expect(view.baseElement.textContent).toContain("1 of 2 Spaces");
    await waitFor(() =>
      expect(
        required(buttonByText(dialog, "Delete Space"), "the Delete Space action is missing")
          .disabled,
      ).toBe(false),
    );
  });
});

describe("ConsoleApp Space leaving", () => {
  const account: TestAccount = {
    id: "member-1",
    email: "member@example.test",
    email_verified: true,
    display_name: "Member",
    is_operator: false,
    space_quota: 2,
  };
  const space: TestAdminSpace = {
    id: "space-1",
    owner_account_id: "owner-1",
    address: "work",
    name: "Work",
    owner_email: "owner@example.test",
    status: "active",
  };

  function openLeaveDialog(container: HTMLElement) {
    const trigger = required(
      buttonByText(spaceRowByText(container, space.name), "Leave Space"),
      "the Leave Space action is missing",
    );
    flush(() => fireEvent.click(trigger));
    const dialog = required(
      container.querySelector<HTMLElement>('[role="dialog"]'),
      "the Space leaving dialog is missing",
    );
    return { trigger, dialog };
  }

  it("opens on Cancel, traps focus, and returns focus after Cancel and Escape", async () => {
    mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const first = openLeaveDialog(view.baseElement);
    expect(first.dialog.getAttribute("aria-modal")).toBe("true");
    expect(first.dialog.textContent).toContain("Leave Work?");
    expect(first.dialog.textContent).toContain("access to this Space immediately");
    expect(first.dialog.textContent).toContain("personal Bots, work, credentials, and Computers");
    expect(first.dialog.textContent).toContain("Shared Pages move to the Space Owner");
    expect(first.dialog.textContent).toContain("new invitation to return");
    const cancel = required(buttonByText(first.dialog, "Cancel"), "the Cancel action is missing");
    const confirm = required(
      buttonByText(first.dialog, "Leave Space"),
      "the confirmation action is missing",
    );
    expect(confirm.classList.contains("btn--danger")).toBe(true);
    await waitFor(() => expect(document.activeElement).toBe(cancel));

    confirm.focus();
    flush(() => fireEvent.keyDown(confirm, { key: "Tab" }));
    expect(document.activeElement).toBe(
      required(first.dialog.querySelector(".dialog__close"), "the Close action is missing"),
    );

    flush(() => fireEvent.click(cancel));
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(first.trigger));

    const second = openLeaveDialog(view.baseElement);
    flush(() =>
      fireEvent.keyDown(required(buttonByText(second.dialog, "Cancel"), "Cancel is missing"), {
        key: "Escape",
      }),
    );
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(second.trigger));
  });

  it("keeps Leave available when impact loading fails and retries the preview", async () => {
    // The transport retries a handoff status on its own, so a sustained outage
    // answers every attempt; the jitter is pinned low to keep the test quick.
    vi.spyOn(Math, "random").mockReturnValue(0);
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceLeaveImpactStatuses: [503, 503, 503],
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.baseElement.textContent).toContain("0 of 2 Spaces"));
    const { dialog } = openLeaveDialog(view.baseElement);
    await waitFor(() => expect(dialog.textContent).toContain("The impact is unknown."));
    expect(required(buttonByText(dialog, "Leave Space"), "Leave Space is missing").disabled).toBe(
      false,
    );

    flush(() => fireEvent.click(required(buttonByText(dialog, "Try again"), "Retry is missing")));
    await waitFor(() =>
      expect(dialog.textContent).toContain("No Bots, Pages, Groups, or Tasks will be affected."),
    );
    expect(
      fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/leave-impact")),
    ).toHaveLength(4);

    flush(() =>
      fireEvent.click(required(buttonByText(dialog, "Leave Space"), "Leave Space is missing")),
    );
    await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull());
    expect(view.baseElement.textContent).toContain("Work was removed from Your Spaces.");
  });

  it("treats cleanup_pending as a successful leave and removes the row", async () => {
    mockHostApi({ account, quota: 1, spaces: [space], spaceLeaveStatus: 503 });
    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.baseElement.textContent).toContain("0 of 2 Spaces"));
    const { dialog } = openLeaveDialog(view.baseElement);
    const form = required(dialog.querySelector("form"), "the leaving form is missing");
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull());
    expect(
      [...view.baseElement.querySelectorAll<HTMLLIElement>("li.host__space")].some((row) =>
        row.textContent?.includes(space.name),
      ),
    ).toBe(false);
    expect(view.baseElement.textContent).toContain(
      "You left; cleanup will finish in the background.",
    );
  });

  const failures: Array<{
    name: string;
    options: { spaceLeaveStatus?: number; spaceLeaveFailure?: Error };
    message: string;
    clearsConfirmation?: boolean;
  }> = [
    {
      name: "403",
      options: { spaceLeaveStatus: 403 },
      message: "This Account cannot leave this Space.",
    },
    {
      name: "404",
      options: { spaceLeaveStatus: 404 },
      message: "This Space is no longer available. Refresh the page and try again.",
    },
    {
      name: "network failure",
      options: { spaceLeaveFailure: new TypeError("Failed to fetch") },
      message: "The Space could not be left. Try again.",
    },
  ];

  it.each(failures)("keeps the dialog and Space after a $name", async ({ options, message }) => {
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [space], ...options });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openLeaveDialog(view.baseElement);
    const form = required(dialog.querySelector("form"), "the leaving form is missing");
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(dialog.textContent).toContain(message));
    expect(view.baseElement.querySelector('[role="dialog"]')).toBe(dialog);
    expect(spaceRowByText(view.baseElement, space.name).textContent).toContain("Work");
    expect(view.baseElement.textContent).toContain("0 of 2 Spaces");
    const confirm = required(
      buttonByText(dialog, "Leave Space"),
      "the Leave Space action is missing",
    );
    await waitFor(() => expect(confirm.disabled).toBe(false));
    expect(document.activeElement).toBe(confirm);
    expect(fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/leave"))).toHaveLength(1);
  });

  it("localizes the member action and confirmation in Chinese", async () => {
    setLocale("zh-CN");
    mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "你的 Space" })).toBeTruthy());
    const leave = required(
      buttonByText(spaceRowByText(view.baseElement, space.name), "离开 Space"),
      "the localized Leave Space action is missing",
    );
    expect(leave.getAttribute("aria-label")).toBe("离开 Space Work");
    flush(() => fireEvent.click(leave));
    const dialog = required(
      view.baseElement.querySelector<HTMLElement>('[role="dialog"]'),
      "the localized leaving dialog is missing",
    );
    expect(dialog.textContent).toContain("离开 Work？");
    expect(dialog.textContent).toContain("个人 Bot、工作、凭证和电脑");
    expect(dialog.textContent).toContain("共享页面将移交给 Space 所有者");
    expect(dialog.textContent).toContain("新的邀请才能回来");
    await waitFor(() => expect(dialog.textContent).toContain("离开将影响："));
    expect(dialog.textContent).toContain("不会影响任何 Bot、页面、群组或任务");
  });
});

describe("ConsoleApp Space return", () => {
  beforeEach(() => window.sessionStorage.clear());

  const account: TestAccount = {
    id: "account-1",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: true,
    space_quota: 2,
  };
  const space: TestAdminSpace = {
    id: "space-1",
    owner_account_id: account.id,
    address: "work",
    name: "Work",
    owner_email: account.email,
    status: "active",
  };
  const handoffUrl = "https://work.example.test/__auth?code=handoff-code";

  it("enters the requested Space directly when the Account is already signed in", async () => {
    window.history.replaceState(null, "", "/login?space=space-1");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceEnterUrl: handoffUrl,
    });
    render(() => <ConsoleApp />);

    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(fetchSpy.mock.calls.map(([url]) => String(url))).toEqual([
      "/api/host/config",
      "/api/host/spaces",
      "/api/host/spaces/space-1/enter",
    ]);
  });

  it("shows an error and loads Your Spaces when the requested Space is unavailable", async () => {
    window.history.replaceState(null, "", "/login?space=space-1");
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.getByRole("alert").textContent).toContain(
      "This Space is not available to your Account.",
    );
    expect(window.location.search).toBe("");
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/spaces/space-1/enter"),
    ).toBe(false);
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/spaces",
      expect.objectContaining({ method: "GET" }),
    );
  });

  it("stops when a return was just attempted and the page came back", async () => {
    window.history.replaceState(null, "", "/login?space=space-1");
    window.sessionStorage.setItem("neha.return.space-1", String(Date.now()));
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.getByRole("alert").textContent).toContain(
      "The Space could not finish signing you in.",
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/spaces/space-1/enter"),
    ).toBe(false);
    expect(window.location.search).toBe("");
  });

  it("stops after a failed handoff instead of entering the Space again", async () => {
    window.history.replaceState(null, "", "/login?space=space-1&failed=1");
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.getByRole("alert").textContent).toContain(
      "The Space could not finish signing you in.",
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/spaces/space-1/enter"),
    ).toBe(false);
    expect(window.location.search).toBe("");
  });

  it("enters a root-requested Space directly without replacing the entry first", async () => {
    window.history.replaceState(null, "", "/?space=space-1");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      spaces: [space],
      spaceEnterUrl: handoffUrl,
    });
    render(() => <ConsoleApp />);

    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(fetchSpy.mock.calls.map(([url]) => String(url))).toEqual([
      "/api/host/config",
      "/api/host/spaces",
      "/api/host/spaces/space-1/enter",
    ]);
  });

  it("keeps ?space= on the root entry while signed out and enters it after sign-in", async () => {
    window.history.replaceState(null, "", "/?space=space-1");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account: null,
      loginAccount: account,
      quota: 1,
      spaces: [space],
      spaceEnterUrl: handoffUrl,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(
        inputBySelector(view.baseElement, 'input[autocomplete="current-password"]'),
      ).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/");
    expect(window.location.search).toBe("?space=space-1");

    const form = formWithInput(view.baseElement, 'input[autocomplete="current-password"]');
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
        target: { value: account.email },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="current-password"]'), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config")).toHaveLength(
      2,
    );
  });

  it("shows a failed root return on Your Spaces instead of retrying the handoff", async () => {
    window.history.replaceState(null, "", "/?space=space-1&failed=1");
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.getByRole("alert").textContent).toContain(
      "The Space could not finish signing you in.",
    );
    expect(window.location.pathname).toBe("/console/spaces");
    expect(window.location.search).toBe("");
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/spaces/space-1/enter"),
    ).toBe(false);
  });

  it("enters the Space after signing in from a failed root return", async () => {
    window.history.replaceState(null, "", "/?space=space-1&failed=1");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account: null,
      loginAccount: account,
      quota: 1,
      spaces: [space],
      spaceEnterUrl: handoffUrl,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(
        inputBySelector(view.baseElement, 'input[autocomplete="current-password"]'),
      ).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/");
    expect(window.location.search).toBe("?space=space-1&failed=1");

    const form = formWithInput(view.baseElement, 'input[autocomplete="current-password"]');
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="email"]'), {
        target: { value: account.email },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(form, 'input[autocomplete="current-password"]'), {
        target: { value: "correct horse battery" },
      }),
    );
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoffUrl));
    expect(view.queryByRole("alert")).toBeNull();
    expect(fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config")).toHaveLength(
      2,
    );
  });
});

describe("ConsoleApp email verification", () => {
  const unverified: TestAccount = {
    id: "account-verify",
    email: "owner@example.test",
    email_verified: false,
    display_name: "Owner",
    is_operator: false,
    space_quota: 2,
  };

  it("does not prompt an Account whose email is already verified", async () => {
    mockHostApi({
      account: { ...unverified, email_verified: true },
      quota: 1,
      emailVerification: true,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.queryByRole("heading", { name: "Verify your email" })).toBeNull();
    expect(buttonByText(view.baseElement, "Send code")).toBeUndefined();
  });

  it("does not prompt or request a code when email verification is not configured", async () => {
    const fetchSpy = mockHostApi({ account: unverified, quota: 1, emailVerification: false });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.queryByRole("heading", { name: "Verify your email" })).toBeNull();
    expect(buttonByText(view.baseElement, "Send code")).toBeUndefined();
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url).startsWith("/api/host/email/verify")),
    ).toBe(false);
  });

  it("keeps the form open after a rejected code and localizes the recovery in Chinese", async () => {
    setLocale("zh-CN");
    const fetchSpy = mockHostApi({
      account: unverified,
      quota: 1,
      emailVerification: true,
      emailVerificationFailures: 1,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "验证邮箱" })).toBeTruthy());
    vi.useFakeTimers();
    try {
      flush(() =>
        fireEvent.click(
          required(buttonByText(view.baseElement, "发送验证码"), "the Send code action is missing"),
        ),
      );
      await settle();
      const codeInput = inputBySelector(view.baseElement, 'input[autocomplete="one-time-code"]');
      flush(() => fireEvent.input(codeInput, { target: { value: "000000" } }));
      const verify = required(
        buttonByText(view.baseElement, "验证"),
        "the Verify action is missing",
      );
      expect(verify.disabled).toBe(false);
      flush(() =>
        fireEvent.submit(formWithInput(view.baseElement, 'input[autocomplete="one-time-code"]')),
      );
      await settle();

      expect(view.baseElement.textContent).toContain(
        "验证码无效或已过期。请重新发送验证码后再试。",
      );
      expect(inputBySelector(view.baseElement, 'input[autocomplete="one-time-code"]')).toBe(
        codeInput,
      );

      // The resend waits out the window the first send opened.
      const cooling = required(
        buttonByText(view.baseElement, "重新发送验证码 (60s)"),
        "the cooling Resend code action is missing",
      );
      expect(cooling.disabled).toBe(true);
      await settle(60_000);
      const resend = required(
        buttonByText(view.baseElement, "重新发送验证码"),
        "the Resend code action is missing",
      );
      expect(resend.disabled).toBe(false);
      flush(() => fireEvent.click(resend));
      await settle();

      expect(
        fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/email/verify/request")
          .length,
      ).toBe(2);
      expect(codeInput.disabled).toBe(false);
      expect(codeInput.value).toBe("");
      flush(() => fireEvent.input(codeInput, { target: { value: "654321" } }));
      expect(verify.disabled).toBe(false);
      flush(() =>
        fireEvent.submit(formWithInput(view.baseElement, 'input[autocomplete="one-time-code"]')),
      );
      await settle();

      expect(view.baseElement.textContent).toContain("邮箱已验证。");
      expect(view.queryByRole("heading", { name: "验证邮箱" })).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("names the initial credit when a verified email unlocks one", async () => {
    mockHostApi({ account: unverified, quota: 1, emailVerification: true, initialCredit: true });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Verify your email" })).toBeTruthy(),
    );
    expect(view.baseElement.textContent).toContain(
      "Verify your email to reset your password and claim your initial Deployment credit.",
    );
  });

  it("does not start the verification cooldown when sending the code fails", async () => {
    const fetchSpy = mockHostApi({
      account: unverified,
      quota: 1,
      emailVerification: true,
      emailVerificationRequestFailures: 1,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Verify your email" })).toBeTruthy(),
    );
    const send = required(buttonByText(view.baseElement, "Send code"), "the Send code action");
    flush(() => fireEvent.click(send));
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("The code could not be sent. Try again."),
    );

    const retry = required(
      buttonByText(view.baseElement, "Send code"),
      "the Send code retry action",
    );
    expect(retry.disabled).toBe(false);
    flush(() => fireEvent.click(retry));
    await waitFor(() =>
      expect(view.baseElement.querySelector('input[autocomplete="one-time-code"]')).toBeTruthy(),
    );
    expect(
      fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/email/verify/request")
        .length,
    ).toBe(2);
  });

  it("reminds an unverified Operator to verify the email on the admin page", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({
      account: {
        id: "operator-verify",
        email: "operator@example.test",
        email_verified: false,
        display_name: "Operator",
        is_operator: true,
        space_quota: 3,
      },
      quota: 1,
      emailVerification: true,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("tab", { name: "Account invitations" })).toBeTruthy(),
    );
    const banner = required(
      view.baseElement.querySelector<HTMLElement>(".banner[role='status']"),
      "the verification banner is missing",
    );
    expect(banner.textContent).toContain("Verify your Operator email");
    expect(banner.textContent).toContain(
      "Password reset and Account recovery start from this address.",
    );
    const action = required(banner.querySelector("a"), "the Verify email link is missing");
    expect(action.getAttribute("href")).toBe("/console/account");
    expect(action.textContent?.trim()).toBe("Verify email");
  });

  it("leaves the admin page quiet for a verified Operator", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({
      account: {
        id: "operator-verify",
        email: "operator@example.test",
        email_verified: true,
        display_name: "Operator",
        is_operator: true,
        space_quota: 3,
      },
      quota: 1,
      emailVerification: true,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("tab", { name: "Account invitations" })).toBeTruthy(),
    );
    expect(view.baseElement.querySelector(".banner")).toBeNull();
  });
});

describe("ConsoleApp administration", () => {
  const operator: TestAccount = {
    id: "operator-1",
    email: "operator@example.test",
    email_verified: true,
    display_name: "Operator",
    is_operator: true,
    space_quota: 3,
  };
  const member: TestAdminAccount = {
    id: "account-2",
    email: "member@example.test",
    email_verified: true,
    display_name: "Member",
    is_operator: false,
    space_quota: 2,
    status: "active",
  };

  it("shows Operators six keyboard-navigable Admin tabs in multi-Space mode", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({ account: operator, quota: 1 });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("tab", { name: "Account invitations" })).toBeTruthy(),
    );
    const tabs = [...view.baseElement.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
    expect(tabs.map((tab) => tab.textContent?.trim())).toEqual([
      "Account invitations",
      "Accounts",
      "Spaces",
      "Models",
      "Credits",
      "System",
    ]);
    expect(tabs[0]?.getAttribute("aria-selected")).toBe("true");
    expect(
      fetchSpy.mock.calls.some(
        ([url, init]) => String(url) === "/api/host/invitations" && init?.method === "GET",
      ),
    ).toBe(true);
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/admin/accounts")).toBe(
      false,
    );
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/admin/spaces")).toBe(
      false,
    );
    expect(view.queryByRole("tab", { name: "Plugins" })).toBeNull();

    flush(() =>
      fireEvent.keyDown(required(tabs[0], "the Account invitations tab is missing"), {
        key: "ArrowRight",
      }),
    );
    await waitFor(() => expect(tabs[1]?.getAttribute("aria-selected")).toBe("true"));
    expect(document.activeElement).toBe(tabs[1]);
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(
          ([url, init]) => String(url) === "/api/host/admin/accounts" && init?.method === "GET",
        ),
      ).toBe(true),
    );
    flush(() =>
      fireEvent.keyDown(required(tabs[1], "the Accounts tab is missing"), { key: "End" }),
    );
    await waitFor(() => expect(tabs[5]?.getAttribute("aria-selected")).toBe("true"));
    expect(document.activeElement).toBe(tabs[5]);
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(
          ([url, init]) => String(url) === "/api/host/admin/system" && init?.method === "GET",
        ),
      ).toBe(true),
    );
  });

  it("shows the Plugins tab when the Control Plane offers it", async () => {
    window.history.replaceState(null, "", "/console/admin");
    mockHostApi({
      account: operator,
      quota: 1,
      consoleCapabilities: {
        default_section: "spaces",
        spaces: { visible: true, can_create: true },
        invitations: { received: false, can_join_by_link: false, pending_count: 0 },
        account: {
          credentials: true,
          email: true,
          external_identities: false,
          sessions: true,
          devices: true,
        },
        administration: {
          accounts: true,
          admission: true,
          account_invitations: true,
          spaces: true,
          models: true,
          plugins: true,
          credits: true,
          hosted_compute: false,
          system: true,
        },
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Plugins" })).toBeTruthy());
    const tabs = [...view.baseElement.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
    expect(tabs.map((tab) => tab.textContent?.trim())).toEqual([
      "Account invitations",
      "Accounts",
      "Spaces",
      "Models",
      "Plugins",
      "Credits",
      "System",
    ]);

    flush(() => fireEvent.click(view.getByRole("tab", { name: "Plugins" })));
    await waitFor(() => expect(window.location.pathname).toBe("/console/admin/plugins"));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Catalog & defaults"));
    expect(view.getByRole("tab", { name: "Plugins" }).getAttribute("aria-selected")).toBe("true");
  });

  it("refuses a non-Operator without requesting Admin data", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({
      account: { ...member, id: "member-1", email: "viewer@example.test" },
      quota: 1,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.baseElement.textContent).toContain("Operator access required"));
    expect(view.baseElement.textContent).toContain("Your Spaces");
    expect(view.baseElement.querySelector('[role="tab"]')).toBeNull();
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain("/api/host/admin/");
    }
  });

  it("loads each Administration tab's data when entered from Your Spaces", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    const fetchSpy = mockHostApi({ account: operator, quota: 1 });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("link", { name: "Administration" })));
    await waitFor(() => expect(window.location.pathname).toBe("/console/admin/invitations"));
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(
          ([url, init]) => String(url) === "/api/host/invitations" && init?.method === "GET",
        ),
      ).toBe(true),
    );
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/admin/accounts")).toBe(
      false,
    );
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/admin/spaces")).toBe(
      false,
    );

    const tabs: [string, string, string][] = [
      ["Accounts", "accounts", "/api/host/admin/accounts"],
      ["Spaces", "spaces", "/api/host/admin/spaces"],
      ["Models", "models", "/api/host/admin/models"],
      ["Credits", "credits", "/api/host/admin/credits"],
      ["System", "system", "/api/host/admin/system"],
    ];
    for (const [label, tab, endpoint] of tabs) {
      flush(() => fireEvent.click(view.getByRole("tab", { name: label })));
      await waitFor(() => expect(window.location.pathname).toBe(`/console/admin/${tab}`));
      await waitFor(() =>
        expect(
          fetchSpy.mock.calls.some(
            ([url, init]) => String(url) === endpoint && init?.method === "GET",
          ),
        ).toBe(true),
      );
      expect(view.getByRole("tab", { name: label }).getAttribute("aria-selected")).toBe("true");
    }
  });

  it("loads the Administration tab named by a history entry", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    const fetchSpy = mockHostApi({ account: operator, quota: 1 });
    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());

    window.history.pushState(null, "", "/console/admin/accounts");
    window.dispatchEvent(new PopStateEvent("popstate"));
    await waitFor(() =>
      expect(view.getByRole("tab", { name: "Accounts" }).getAttribute("aria-selected")).toBe(
        "true",
      ),
    );
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(
          ([url, init]) => String(url) === "/api/host/admin/accounts" && init?.method === "GET",
        ),
      ).toBe(true),
    );

    window.history.pushState(null, "", "/console/admin/spaces");
    window.dispatchEvent(new PopStateEvent("popstate"));
    await waitFor(() =>
      expect(view.getByRole("tab", { name: "Spaces" }).getAttribute("aria-selected")).toBe("true"),
    );
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(
          ([url, init]) => String(url) === "/api/host/admin/spaces" && init?.method === "GET",
        ),
      ).toBe(true),
    );
  });

  it("keeps the full Account identifier available while showing the compact table ID", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({ account: operator, quota: 1, accounts: [member] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(member.email));

    const row = rowByText(view.baseElement, member.email);
    const id = row.querySelector<HTMLElement>(".host__account-id");
    expect(id?.textContent).toBe(member.id);
    expect(id?.getAttribute("title")).toBeNull();
    vi.useFakeTimers();
    try {
      const anchor = id?.parentElement ?? (id as HTMLElement);
      fireEvent.mouseEnter(anchor);
      vi.advanceTimersByTime(400);
      flush();
      expect(document.querySelector('[role="tooltip"]')?.textContent).toBe(member.id);
      fireEvent.mouseLeave(anchor);
      flush();
    } finally {
      vi.useRealTimers();
    }
    expect(row.querySelector(".host__email")?.textContent).toBe(member.email);
  });

  it("confirms Account disable and resume PATCHes and updates the row", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({
      account: operator,
      quota: 1,
      accounts: [
        { ...operator, status: "active" },
        {
          id: "operator-2",
          email: "other-operator@example.test",
          email_verified: true,
          display_name: "Other Operator",
          is_operator: true,
          space_quota: 1,
          status: "active",
        },
        member,
      ],
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(member.email));

    const protectedRow = rowByText(view.baseElement, operator.email);
    expect(protectedRow.querySelector(".host__account-actions button")).toBeNull();
    expect(protectedRow.textContent).toContain("This is your Account");
    const otherOperatorRow = rowByText(view.baseElement, "other-operator@example.test");
    expect(otherOperatorRow.querySelector(".host__account-actions button")).toBeNull();
    expect(otherOperatorRow.textContent).toContain("Operator Accounts cannot be disabled");

    const row = rowByText(view.baseElement, member.email);
    const disable = required(
      row.querySelector(".host__account-actions button"),
      "the Disable action is missing",
    );
    flush(() => fireEvent.click(disable));
    const confirmDisable = required(
      buttonByText(row, "Confirm disable"),
      "the disable confirmation is missing",
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url).includes("/api/host/admin/accounts/")),
    ).toBe(false);

    flush(() => fireEvent.click(confirmDisable));
    await waitFor(() =>
      expect(rowByText(view.baseElement, member.email).textContent).toContain("Disabled"),
    );
    expect(view.baseElement.textContent).toContain("member@example.test was disabled.");
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/accounts/${member.id}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ disabled: true }) }),
    );

    const resume = required(
      rowByText(view.baseElement, member.email).querySelector(".host__account-actions button"),
      "the Resume action is missing",
    );
    flush(() => fireEvent.click(resume));
    const confirmResume = required(
      buttonByText(rowByText(view.baseElement, member.email), "Confirm resume"),
      "the resume confirmation is missing",
    );
    flush(() => fireEvent.click(confirmResume));
    await waitFor(() =>
      expect(rowByText(view.baseElement, member.email).textContent).toContain("Active"),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/accounts/${member.id}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ disabled: false }) }),
    );
  });

  it("edits an Account's Space quota inline with Cancel on the left", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({ account: operator, quota: 1, accounts: [member] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(member.email));

    let row = rowByText(view.baseElement, member.email);
    flush(() =>
      fireEvent.click(
        within(row).getByRole("button", { name: `Edit Space quota for ${member.email}` }),
      ),
    );
    row = rowByText(view.baseElement, member.email);
    const input = inputBySelector(row, 'input[type="number"]');
    expect(input.getAttribute("aria-label")).toBe(`Space quota for ${member.email}`);
    flush(() => fireEvent.input(input, { target: { value: "101" } }));
    expect(input.getAttribute("aria-invalid")).toBe("true");
    expect(row.querySelector('[role="alert"]')?.textContent).toContain("0 to 100");
    const actions = [...row.querySelectorAll<HTMLButtonElement>(".host__quota-actions button")];
    expect(actions.map((button) => button.textContent?.trim())).toEqual(["Cancel", "Save"]);
    expect(required(actions[1], "the quota Save action is missing").disabled).toBe(true);
    flush(() => fireEvent.click(required(actions[0], "the quota Cancel action is missing")));
    expect(
      rowByText(view.baseElement, member.email).querySelector('input[type="number"]'),
    ).toBeNull();
    expect(fetchSpy.mock.calls.some(([, init]) => init?.method === "PATCH")).toBe(false);

    row = rowByText(view.baseElement, member.email);
    flush(() =>
      fireEvent.click(
        within(row).getByRole("button", { name: `Edit Space quota for ${member.email}` }),
      ),
    );
    row = rowByText(view.baseElement, member.email);
    const again = inputBySelector(row, 'input[type="number"]');
    flush(() => fireEvent.input(again, { target: { value: "5" } }));
    const save = required(buttonByText(row, "Save"), "the quota Save action is missing");
    expect(save.disabled).toBe(false);
    flush(() => fireEvent.click(save));
    await waitFor(() => expect(view.baseElement.textContent).toContain("is now 5"));
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/accounts/${member.id}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ space_quota: 5 }) }),
    );
    await waitFor(() => {
      const current = rowByText(view.baseElement, member.email);
      expect(current.querySelector('input[type="number"]')).toBeNull();
      expect(current.textContent).toContain("5");
    });
  });

  it("clears an armed Account action after visiting another Admin tab", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({ account: operator, quota: 1, accounts: [member] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(member.email));
    const disable = required(
      rowByText(view.baseElement, member.email).querySelector(".host__account-actions button"),
      "the Disable action is missing",
    );
    flush(() => fireEvent.click(disable));
    expect(
      rowByText(view.baseElement, member.email).querySelector(".inline-confirm"),
    ).not.toBeNull();

    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(member.email));
    const again = required(
      rowByText(view.baseElement, member.email).querySelector(".host__account-actions button"),
      "the Disable action is missing",
    );
    expect(again.textContent?.trim()).toBe("Disable");
  });

  it("confirms Authenticator resets for other Accounts and updates the row", async () => {
    window.history.replaceState(null, "", "/admin");
    const otherOperator = {
      id: "operator-2",
      email: "other-operator@example.test",
      email_verified: true,
      display_name: "Other Operator",
      is_operator: true,
      space_quota: 1,
      status: "active",
      has_authenticator: true,
    };
    const fetchSpy = mockHostApi({
      account: operator,
      quota: 1,
      accounts: [
        { ...operator, status: "active", has_authenticator: true },
        otherOperator,
        { ...member, has_authenticator: true },
      ],
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(member.email));

    const selfRow = rowByText(view.baseElement, operator.email);
    expect(selfRow.textContent).toContain("Authenticator on");
    expect(selfRow.querySelector(".host__account-actions button")).toBeNull();

    const otherOperatorRow = rowByText(view.baseElement, otherOperator.email);
    expect(otherOperatorRow.textContent).toContain("Operator Accounts cannot be disabled");
    expect(buttonByText(otherOperatorRow, "Reset Authenticator")).toBeDefined();

    const memberRow = rowByText(view.baseElement, member.email);
    expect(memberRow.textContent).toContain("Authenticator on");
    const resetButton = required(
      buttonByText(memberRow, "Reset Authenticator"),
      "the Reset Authenticator action is missing",
    );
    flush(() => fireEvent.click(resetButton));
    const confirmReset = required(
      buttonByText(memberRow, "Confirm reset"),
      "the reset confirmation is missing",
    );
    expect(fetchSpy.mock.calls.some(([url]) => String(url).includes("/reset-authenticator"))).toBe(
      false,
    );

    flush(() => fireEvent.click(confirmReset));
    await waitFor(() =>
      expect(rowByText(view.baseElement, member.email).textContent).not.toContain(
        "Authenticator on",
      ),
    );
    expect(view.baseElement.textContent).toContain(`Authenticator reset for ${member.email}.`);
    expect(
      buttonByText(rowByText(view.baseElement, member.email), "Reset Authenticator"),
    ).toBeUndefined();
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/accounts/${member.id}/reset-authenticator`,
      expect.objectContaining({ method: "POST" }),
    );
  });

  it("confirms Space disable and resume PATCHes and updates the row", async () => {
    window.history.replaceState(null, "", "/admin");
    const space: TestAdminSpace = {
      id: "space-1",
      owner_account_id: member.id,
      address: "work",
      name: "Work",
      owner_email: member.email,
      status: "active",
    };
    const fetchSpy = mockHostApi({
      account: operator,
      quota: 1,
      accounts: [member],
      spaces: [space],
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Spaces" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("work.example.test"));

    const row = rowByText(view.baseElement, space.name);
    const disable = required(row.querySelector("button"), "the Disable action is missing");
    flush(() => fireEvent.click(disable));
    const confirmDisable = required(
      buttonByText(row, "Confirm disable"),
      "the disable confirmation is missing",
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url).includes("/api/host/admin/spaces/")),
    ).toBe(false);

    flush(() => fireEvent.click(confirmDisable));
    await waitFor(() =>
      expect(rowByText(view.baseElement, space.name).textContent).toContain("Disabled"),
    );
    expect(view.baseElement.textContent).toContain("Work was disabled.");
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/spaces/${space.id}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ disabled: true }) }),
    );

    const resume = required(
      rowByText(view.baseElement, space.name).querySelector("button"),
      "the Resume action is missing",
    );
    flush(() => fireEvent.click(resume));
    const confirmResume = required(
      buttonByText(rowByText(view.baseElement, space.name), "Confirm resume"),
      "the resume confirmation is missing",
    );
    flush(() => fireEvent.click(confirmResume));
    await waitFor(() =>
      expect(rowByText(view.baseElement, space.name).textContent).toContain("Active"),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/spaces/${space.id}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ disabled: false }) }),
    );
  });

  it("shows deleted Spaces with their deletion time and only a Restore action", async () => {
    window.history.replaceState(null, "", "/admin");
    const deletedAt = new Date(2026, 11, 4, 1, 2, 3).getTime() * 1_000;
    const deleted: TestAdminSpace = {
      id: "space-deleted",
      owner_account_id: member.id,
      address: "deleted",
      name: "Deleted Space",
      owner_email: member.email,
      status: "deleted",
      deleted_at: deletedAt,
    };
    const active: TestAdminSpace = {
      ...deleted,
      id: "space-active",
      address: "active",
      name: "Active Space",
      status: "active",
      deleted_at: undefined,
    };
    const disabled: TestAdminSpace = {
      ...deleted,
      id: "space-disabled",
      address: "disabled",
      name: "Disabled Space",
      status: "disabled",
      deleted_at: undefined,
    };
    mockHostApi({ account: operator, quota: 1, spaces: [deleted, active, disabled] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Spaces" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(deleted.name));

    const deletedRow = rowByText(view.baseElement, deleted.name);
    expect(deletedRow.querySelector(".host__status")?.textContent?.trim()).toBe("Deleted");
    const deletedTime = new Intl.DateTimeFormat("en-US", {
      dateStyle: "medium",
      timeStyle: "short",
      hourCycle: "h23",
    }).format(new Date(deletedAt / 1_000));
    expect(deletedRow.textContent).toContain(`Deleted ${deletedTime}`);
    expect(
      required(buttonByText(deletedRow, "Restore"), "the Restore action is missing").getAttribute(
        "aria-label",
      ),
    ).toBe(`Restore Space ${deleted.name}`);
    expect(
      required(
        buttonByText(deletedRow, "Release address"),
        "the Release address action is missing",
      ).getAttribute("aria-label"),
    ).toBe(`Release sealed address ${deleted.address}`);
    for (const action of ["Disable", "Resume", "Pause"]) {
      expect(buttonByText(deletedRow, action)).toBeUndefined();
    }

    const activeRow = rowByText(view.baseElement, active.name);
    expect(buttonByText(activeRow, "Disable")).toBeTruthy();
    expect(buttonByText(activeRow, "Restore")).toBeUndefined();
    const disabledRow = rowByText(view.baseElement, disabled.name);
    expect(buttonByText(disabledRow, "Resume")).toBeTruthy();
    expect(buttonByText(disabledRow, "Restore")).toBeUndefined();
  });

  it("reports expired retention after a restore 404 and refreshes Admin Spaces", async () => {
    window.history.replaceState(null, "", "/admin");
    const deleted: TestAdminSpace = {
      id: "space-deleted",
      owner_account_id: member.id,
      address: "deleted",
      name: "Deleted Space",
      owner_email: member.email,
      status: "deleted",
      deleted_at: new Date(2026, 11, 4, 1, 2, 3).getTime() * 1_000,
    };
    const fetchSpy = mockHostApi({
      account: operator,
      quota: 1,
      spaces: [deleted],
      spaceRestoreStatus: 404,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Spaces" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(deleted.name));
    const restore = required(
      buttonByText(rowByText(view.baseElement, deleted.name), "Restore"),
      "the Restore action is missing",
    );
    flush(() => fireEvent.click(restore));
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(rowByText(view.baseElement, deleted.name), "Confirm restore"),
          "the restore confirmation is missing",
        ),
      ),
    );

    await waitFor(() =>
      expect(view.baseElement.textContent).toContain(
        "The retention period has passed or this Space has been cleared.",
      ),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/spaces/${deleted.id}/restore`,
      expect.objectContaining({ method: "POST" }),
    );
    expect(
      fetchSpy.mock.calls.filter(
        ([url, init]) =>
          String(url) === "/api/host/admin/spaces" && (init?.method ?? "GET") === "GET",
      ),
    ).toHaveLength(2);
    await waitFor(() => expect(view.baseElement.textContent).not.toContain(deleted.name));
    expect(buttonByText(view.baseElement, "Restore")).toBeUndefined();
  });

  it("links Operators to Administration from the Console navigation", async () => {
    const fetchSpy = mockHostApi({ account: operator, quota: 1 });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const admin = required(
      view.baseElement.querySelector('nav a[href^="/console/admin"]'),
      "the Administration link is missing",
    );
    expect(admin.textContent?.trim()).toBe("Administration");
    expect(view.baseElement.textContent).not.toContain("Generate invitation");
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/invitations")).toBe(
      false,
    );
  });

  it("manages Deployment Models pricing, publishing, and global pause in Admin", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({ account: operator, quota: 1 });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Models" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Models" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("GPT-4o mini"));
    expect(
      rowByText(view.baseElement, "GPT-4o mini").querySelector(".host__badge.badge"),
    ).toBeTruthy();

    // Unpriced Model cannot be published until pricing is configured.
    const modelRow = rowByText(view.baseElement, "GPT-4o mini");
    const publishBefore = required(
      buttonByText(modelRow, "Publish"),
      "the Publish button is missing",
    );
    expect(publishBefore.disabled).toBe(true);

    // The Model config dialog's pricing unlocks publishing.
    flush(() =>
      fireEvent.click(within(modelRow).getByRole("button", { name: "Edit GPT-4o mini" })),
    );
    const dialog = required(
      document.querySelector<HTMLElement>(".dialog"),
      "the Model configuration dialog is missing",
    );
    flush(() =>
      fireEvent.input(inputBySelector(dialog, 'input[name="admin_model_pricing_input"]'), {
        target: { value: "0.15" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(dialog, 'input[name="admin_model_pricing_output"]'), {
        target: { value: "0.60" },
      }),
    );
    flush(() =>
      fireEvent.click(required(buttonByText(dialog, "Save"), "the Save button is missing")),
    );
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/models/hm-1",
        expect.objectContaining({ method: "PATCH" }),
      ),
    );
    await waitFor(() =>
      expect(buttonByText(rowByText(view.baseElement, "GPT-4o mini"), "Publish")?.disabled).toBe(
        false,
      ),
    );

    // The same dialog edits specs and capabilities. A spec-only save omits the
    // price schedule, so hidden rates survive.
    flush(() =>
      fireEvent.click(
        within(rowByText(view.baseElement, "GPT-4o mini")).getByRole("button", {
          name: "Edit GPT-4o mini",
        }),
      ),
    );
    const specDialog = required(document.querySelector<HTMLElement>(".dialog"), "dialog");
    flush(() =>
      fireEvent.input(inputBySelector(specDialog, 'input[name="admin_model_context_limit"]'), {
        target: { value: "64000" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(specDialog, 'input[name="admin_model_max_output"]'), {
        target: { value: "8192" },
      }),
    );
    flush(() =>
      fireEvent.click(inputBySelector(specDialog, 'input[name="admin_model_reads_images"]')),
    );
    flush(() => fireEvent.click(required(buttonByText(specDialog, "Save"), "Save")));
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/models/hm-1",
        expect.objectContaining({ method: "PATCH" }),
      ),
    );
    const specPatch = fetchSpy.mock.calls
      .filter(
        ([url, init]) => String(url) === "/api/host/admin/models/hm-1" && init?.method === "PATCH",
      )
      .at(-1);
    const specBody = JSON.parse(String(specPatch?.[1]?.body)) as Record<string, unknown>;
    expect(specBody.context_limit).toBe(64_000);
    expect(specBody.max_output).toBe(8_192);
    expect("pricing" in specBody).toBe(false);
    await waitFor(() => expect(document.querySelector(".dialog")).toBeNull());

    // Global emergency pause requires inline confirmation.
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Pause globally"), "Pause globally missing"),
      ),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Confirm pause"), "Confirm pause missing"),
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("Deployment Models are paused globally"),
    );
  });

  it("fetches hosted Provider Models and connects only the selected ones", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({ account: operator, quota: 1 });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Models" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Models" })));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Custom endpoint" })));
    flush(() =>
      fireEvent.input(inputBySelector(view.baseElement, 'input[name="deployment_provider_url"]'), {
        target: { value: "https://gateway.example.test/v1" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(view.baseElement, 'input[name="deployment_provider_key"]'), {
        target: { value: "sk-custom-secret" },
      }),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Fetch available models"), "fetch button"),
      ),
    );
    await waitFor(() => expect(view.getByLabelText("atlas")).toBeTruthy());
    flush(() => fireEvent.click(view.getByLabelText("atlas")));
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Connect Provider"), "connect button"),
      ),
    );
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/providers",
        expect.objectContaining({ method: "POST" }),
      ),
    );
    const addCall = fetchSpy.mock.calls.find(
      ([url, init]) => String(url) === "/api/host/admin/providers" && init?.method === "POST",
    );
    const body = JSON.parse(String(addCall?.[1]?.body)) as {
      discover?: boolean;
      selected_models?: string[];
      models?: unknown;
    };
    expect(body.discover).toBe(true);
    expect(body.selected_models).toEqual(["atlas"]);
    expect(body.models).toBeUndefined();
  });

  it("grants $100 Space credit with an audit note and displays the ledger in Credits", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({ account: operator, quota: 1 });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Credits" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Credits" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Alpha Space"));
    expect(view.baseElement.textContent).toContain("$15.00");

    const row = rowByText(view.baseElement, "Alpha Space");
    const amount = required(
      row.querySelector<HTMLInputElement>('input[placeholder="USD"]'),
      "USD amount input missing",
    );
    const note = required(
      row.querySelector<HTMLInputElement>('input[placeholder="Audit note"]'),
      "Audit note input missing",
    );
    flush(() => fireEvent.input(amount, { target: { value: "100" } }));
    flush(() => fireEvent.input(note, { target: { value: "Enterprise starter credit" } }));
    flush(() => fireEvent.click(required(buttonByText(row, "Grant"), "Grant button missing")));

    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/credits/space-alpha/grant",
        expect.objectContaining({ method: "POST" }),
      ),
    );
    await waitFor(() =>
      expect(rowByText(view.baseElement, "Alpha Space").textContent).toContain("$115.00"),
    );

    flush(() =>
      fireEvent.click(
        required(
          buttonByText(rowByText(view.baseElement, "Alpha Space"), "Ledger"),
          "Ledger missing",
        ),
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("Enterprise starter credit"),
    );
    expect(view.baseElement.textContent).toContain("+$100.00");
    expect(
      view.baseElement.querySelector(".host__ledger-item .host__badge.badge")?.textContent?.trim(),
    ).toBe("Grant");
  });

  it("releases a deleted Space's sealed address and sends a test email from System", async () => {
    window.history.replaceState(null, "", "/admin");
    const deleted: TestAdminSpace = {
      id: "space-del",
      owner_account_id: member.id,
      address: "retired",
      name: "Retired Space",
      owner_email: member.email,
      status: "deleted",
      deleted_at: 1_700_000_000_000_000,
    };
    const fetchSpy = mockHostApi({
      account: operator,
      quota: 1,
      spaces: [deleted],
      mailConfigured: true,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Spaces" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Retired Space"));

    const row = rowByText(view.baseElement, "Retired Space");
    flush(() =>
      fireEvent.click(required(buttonByText(row, "Release address"), "Release address missing")),
    );
    flush(() =>
      fireEvent.click(required(buttonByText(row, "Confirm release"), "Confirm release missing")),
    );
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/spaces/release-address",
        expect.objectContaining({ method: "POST" }),
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("Released address retired."),
    );

    flush(() => fireEvent.click(view.getByRole("tab", { name: "System" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("PostgreSQL"));
    expect(view.baseElement.textContent).toContain("SMTP · noreply@example.test");

    const mailInput = required(
      view.baseElement.querySelector<HTMLInputElement>('input[name="test_mail_to"]'),
      "test email input missing",
    );
    flush(() => fireEvent.input(mailInput, { target: { value: "ops@example.test" } }));
    flush(() => fireEvent.submit(required(mailInput.closest("form"), "mail form missing")));
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/mail/test",
        expect.objectContaining({ method: "POST" }),
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("Test email sent to ops@example.test."),
    );
  });

  it("names the client distribution on System without revealing where it is kept", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({
      account: operator,
      quota: 1,
      clientDownloads: {
        source: "hosted",
        disabled: false,
        version: "2026.12.1",
        // Only two slots are ready, so the row names them rather than the
        // whole platform set.
        platforms: ["macos_arm64", "android"],
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "System" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "System" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Client downloads"));

    const text = view.baseElement.textContent ?? "";
    expect(text).toContain("Hosted on this deployment");
    expect(text).toContain("v2026.12.1");
    expect(text).toContain("macOS (Apple Silicon)");
    expect(text).toContain("Android");
    // The row says what is distributed, never where the host keeps it.
    expect(text).not.toContain("/downloads");
    expect(text).not.toContain("/data");
  });

  it("names the whole platform set when every slot is ready", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({
      account: operator,
      quota: 1,
      // The shape an official release build reports: every slot is available.
      clientDownloads: {
        source: "official",
        disabled: false,
        version: "2026.12.1",
        platforms: ["macos_arm64", "macos_x64", "windows_x64", "android"],
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "System" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "System" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Client downloads"));

    // The most common state must still tell an Operator which platforms are
    // ready, rather than naming only the source and the version.
    const text = view.baseElement.textContent ?? "";
    expect(text).toContain("Official releases");
    expect(text).toContain("v2026.12.1");
    expect(text).toContain("macOS (Apple Silicon)");
    expect(text).toContain("Android");
  });

  it("separates an older Control Plane that does not report the field from one turned off", async () => {
    window.history.replaceState(null, "", "/admin");
    // An older Control Plane omits the field entirely. That is not the same as
    // an Operator who turned distribution off, and the row must not claim it is.
    mockHostApi({ account: operator, quota: 1, clientDownloads: null });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "System" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "System" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Client downloads"));

    const text = view.baseElement.textContent ?? "";
    expect(text).toContain("Not reported");
    expect(text).not.toContain("Off");
  });

  it("reports an unknown source as not reported rather than off", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({
      account: operator,
      quota: 1,
      // A Control Plane that does not know its own source is not an Operator
      // who turned distribution off.
      clientDownloads: { source: "unknown", disabled: false, platforms: [] },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "System" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "System" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Client downloads"));

    const text = view.baseElement.textContent ?? "";
    expect(text).toContain("Not reported");
    expect(text).not.toContain("Off");
  });

  it("shows the client distribution as off when the Operator turned it off", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({
      account: operator,
      quota: 1,
      clientDownloads: { source: "unknown", disabled: true, platforms: [] },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "System" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "System" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Client downloads"));
    expect(view.baseElement.textContent).toContain("Off");
  });

  it("renders a tailored 3-tab Administration for Standalone single-Space Operators", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({
      account: operator,
      accounts: [
        { ...operator, status: "active" },
        { ...member, status: "active" },
      ],
      quota: 0,
      uxMode: "single",
      addressMode: "single_origin",
      deploymentMode: "standalone",
      workersEnabled: true,
      hostedComputeRate: 500_000,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    expect(window.location.pathname).toBe("/console/admin");
    const tabs = [...view.baseElement.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
    expect(tabs.map((tab) => tab.textContent?.trim())).toEqual(["Accounts", "Access", "System"]);
    expect(tabs[0]?.getAttribute("aria-selected")).toBe("true");
    expect(view.baseElement.textContent).toContain("Back to Space");
    expect(view.baseElement.querySelector('a[href="/account"]')).toBeNull();
    expect(view.baseElement.textContent).not.toContain("Space quota");

    // Multi-Space administration endpoints must never be called in Standalone
    // single-Space mode. The Spaces directory is read for the one Space card
    // Your Spaces shows.
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toBe("/api/host/invitations");
      expect(String(url)).not.toBe("/api/host/admin/spaces");
    }

    // Access tab edits Registration mode without Space quota and points
    // Invite-only single-Space Operators to the Space's Members & invitations.
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Access" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Registration"));
    expect(view.baseElement.textContent).not.toContain("Default Space quota");
    expect(view.baseElement.textContent).toContain("Members & invitations");

    // System tab includes Hosted Compute controls when workers are enabled.
    flush(() => fireEvent.click(view.getByRole("tab", { name: "System" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Hosted Compute"));
    expect(view.baseElement.textContent).toContain("$0.50/hr");
  });

  it("lets a single-Space Operator open Account & security from the verification banner", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({
      account: { ...operator, email_verified: false },
      quota: 0,
      uxMode: "single",
      addressMode: "single_origin",
      deploymentMode: "standalone",
      emailVerification: true,
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    const banner = required(
      view.baseElement.querySelector<HTMLElement>(".banner[role='status']"),
      "the verification banner is missing",
    );
    const action = required(banner.querySelector("a"), "the Verify email link is missing");
    expect(action.getAttribute("href")).toBe("/console/account");
    expect(action.textContent?.trim()).toBe("Verify email");

    flush(() => fireEvent.click(action));
    await waitFor(() => expect(window.location.pathname).toBe("/console/account"));
    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Account & security" })).toBeTruthy(),
    );
  });
});

describe("ConsoleApp Invitations and creation", () => {
  const account: TestAccount = {
    id: "owner-join",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: false,
    space_quota: 2,
  };
  const space: TestAdminSpace = {
    id: "space-join",
    owner_account_id: account.id,
    address: "work",
    name: "Work",
    owner_email: account.email,
    status: "active",
  };

  function goInvitations() {
    history.replaceState({}, "", "/console/invitations");
  }

  function invitationField(view: ReturnType<typeof render>): HTMLInputElement {
    const field = view.baseElement.querySelector<HTMLInputElement>(
      'section[aria-labelledby="console-invitation-link-title"] input',
    );
    return required(field, "the invitation link field is missing");
  }

  function submitInvitation(view: ReturnType<typeof render>, value: string) {
    const field = invitationField(view);
    flush(() => fireEvent.input(field, { target: { value } }));
    const form = required(field.closest("form"), "the Invitations form is missing");
    flush(() => fireEvent.submit(form));
  }

  it("leaves joining to Invitations for an Account without a Space quota", async () => {
    mockHostApi({ account: { ...account, space_quota: 0 }, quota: 1 });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(buttonByText(view.baseElement, "Join a Space")).toBeUndefined();
    expect(view.baseElement.querySelector(".host__join-space")).toBeNull();
    expect(buttonByText(view.baseElement, "Create Space")).toBeUndefined();
    expect(view.baseElement.textContent).toContain(
      "No Space yet. Open Invitations to join with an invitation link.",
    );
  });

  it("creates the first Space, falls back after enter fails, and recreates directly after deletion", async () => {
    mockHostApi({ account, quota: 2, spaces: [], spaceEnterStatus: 503 });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const nameInput = await waitFor(() =>
      inputBySelector(view.baseElement, '.host__create input[placeholder="Work"]'),
    );
    expect(nameInput.value).toBe("Owner's Space");
    flush(() => fireEvent.input(nameInput, { target: { value: "Work" } }));
    const createForm = required(nameInput.closest("form"), "the Create Space form is missing");
    flush(() => fireEvent.submit(createForm));

    await waitFor(() => {
      const menu = view.baseElement.querySelector<HTMLButtonElement>(
        '.host__space [aria-haspopup="menu"]',
      );
      expect(menu).not.toBeNull();
      expect(menu?.disabled).toBe(false);
    });
    await waitFor(() => expect(view.baseElement.querySelector(".host__create form")).toBeNull());
    expect(view.baseElement.textContent).toContain(
      "Your Space was created, but it could not open. Open it from Your Spaces to try again.",
    );

    const deleteAction = required(
      rowAction(spaceRowByText(view.baseElement, "Work"), "Delete Space"),
      "the Delete Space action is missing",
    );
    flush(() => fireEvent.click(deleteAction));
    const dialog = required(
      view.baseElement.querySelector<HTMLElement>('[role="dialog"]'),
      "the Space deletion dialog is missing",
    );
    const confirmInput = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(confirmInput, { target: { value: "Work" } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    // Back to zero Spaces: the next creation starts on the same direct card.
    await waitFor(() =>
      expect(view.baseElement.querySelector(".host__create form")).not.toBeNull(),
    );
    expect(buttonByText(view.baseElement, "Create and start")).toBeDefined();
    expect(buttonByText(view.baseElement, "Cancel")).toBeUndefined();
  });

  it("keeps Create collapsed until toggled and restores focus on Cancel and Escape", async () => {
    mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.baseElement.querySelector(".host__create form")).toBeNull();
    expect(view.baseElement.querySelector(".host__join-space")).toBeNull();

    const makeTrigger = required(
      buttonByText(view.baseElement, "Create Space"),
      "the Create Space trigger is missing",
    );
    expect(makeTrigger.getAttribute("aria-controls")).toBeNull();
    flush(() => fireEvent.click(makeTrigger));
    expect(makeTrigger.getAttribute("aria-controls")).toBe("host-create-space-panel");
    expect(view.baseElement.querySelector(".host__create form")).not.toBeNull();

    const cancelCreate = required(
      buttonByText(
        required(view.baseElement.querySelector(".host__create"), "create card"),
        "Cancel",
      ),
      "the Cancel button is missing",
    );
    flush(() => fireEvent.click(cancelCreate));
    expect(view.baseElement.querySelector(".host__create form")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(makeTrigger));

    flush(() => fireEvent.click(makeTrigger));
    expect(view.baseElement.querySelector(".host__create form")).not.toBeNull();
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    expect(view.baseElement.querySelector(".host__create form")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(makeTrigger));
  });

  it("opens this deployment's Space invitation in place", async () => {
    goInvitations();
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.getByRole("heading", { name: "Invitations" })).toBeTruthy());

    submitInvitation(view, "/space-invite#secret");

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Join this Space" })).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/space-invite");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/space-invitations/lookup",
      expect.objectContaining({ method: "POST", body: JSON.stringify({ token: "secret" }) }),
    );
    // The route is a state of this page: the deployment was not read again.
    expect(fetchSpy.mock.calls.filter(([url]) => String(url) === "/api/host/config")).toHaveLength(
      1,
    );
  });

  it("opens an Account invitation for the signed-in Account in place", async () => {
    goInvitations();
    const fetchSpy = mockHostApi({ account, quota: 3 });
    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.getByRole("heading", { name: "Invitations" })).toBeTruthy());

    submitInvitation(view, "http://localhost:3000/invite#account-secret");

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Accept your invitation" })).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/invite");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/host/invitations/lookup",
      expect.objectContaining({
        method: "POST",
        body: JSON.stringify({ token: "account-secret" }),
      }),
    );
  });

  it("refuses a link from another origin on Invitations", async () => {
    goInvitations();
    const fetchSpy = mockHostApi({ account, quota: 1, spaces: [space] });
    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.getByRole("heading", { name: "Invitations" })).toBeTruthy());

    submitInvitation(view, "https://evil.example/space-invite#secret");

    expect(window.location.pathname).toBe("/console/invitations");
    expect(view.baseElement.textContent).toContain(
      "That is not an invitation link from localhost:3000.",
    );
    expect(invitationField(view).getAttribute("aria-invalid")).toBe("true");
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/space-invitations/lookup"),
    ).toBe(false);
  });
});

describe("Console navigation", () => {
  const account: TestAccount = {
    id: "account-1",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: false,
    space_quota: 2,
  };
  const operator: TestAccount = { ...account, is_operator: true, space_quota: 3 };

  const declared = (
    overrides: Partial<Record<"administration" | "invitations" | "spaces", unknown>> = {},
  ) => ({
    default_section: "spaces",
    spaces: { visible: true, can_create: true },
    invitations: { received: false, can_join_by_link: false, pending_count: 0 },
    account: {
      credentials: true,
      email: true,
      external_identities: false,
      sessions: true,
      devices: true,
    },
    administration: null,
    ...overrides,
  });

  it("opens the default section at the bare Console address", async () => {
    window.history.replaceState(null, "", "/console");
    const fetchSpy = mockHostApi({
      account,
      quota: 1,
      consoleCapabilities: declared(),
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(window.location.pathname).toBe("/console/spaces");
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/config")).toBe(true);
  });

  it("moves an earlier address to its Console section and keeps its query", async () => {
    window.history.replaceState(null, "", "/account?oauth_pending=wait-1");
    mockHostApi({ account, quota: 1, consoleCapabilities: declared() });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Account & security" })).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/console/account");
    expect(window.location.search).toBe("?oauth_pending=wait-1");
  });

  it("moves Your Spaces and Administration to their Console addresses", async () => {
    window.history.replaceState(null, "", "/your-spaces");
    mockHostApi({
      account: operator,
      quota: 1,
      consoleCapabilities: declared({
        administration: {
          accounts: true,
          admission: true,
          account_invitations: false,
          spaces: false,
          models: false,
          plugins: false,
          credits: false,
          hosted_compute: false,
          system: true,
        },
      }),
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(window.location.pathname).toBe("/console/spaces");

    flush(() => fireEvent.click(view.getByRole("link", { name: "Administration" })));
    await waitFor(() => expect(window.location.pathname).toBe("/console/admin/accounts"));
    expect(view.getByRole("tab", { name: "Accounts" }).getAttribute("aria-selected")).toBe("true");
  });

  it("shows only the sections the Control Plane offers", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    mockHostApi({
      account,
      quota: 0,
      consoleCapabilities: declared({
        spaces: { visible: true, can_create: false },
        invitations: { received: true, can_join_by_link: false, pending_count: 2 },
      }),
    });

    const shown = render(() => <ConsoleApp />);
    await waitFor(() => expect(shown.getByRole("link", { name: /^Invitations/ })).toBeTruthy());
    expect(shown.getByRole("link", { name: "Your Spaces" })).toBeTruthy();
    expect(shown.getByRole("link", { name: "Account & security" })).toBeTruthy();
    expect(shown.baseElement.textContent).toContain("2");
    expect(shown.baseElement.querySelector('nav a[href^="/console/admin"]')).toBeNull();
  });

  it("denies Administration to an Account without the capability", async () => {
    window.history.replaceState(null, "", "/console/admin");
    mockHostApi({ account, quota: 1, consoleCapabilities: declared() });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Operator access required" })).toBeTruthy(),
    );
    expect(window.location.pathname).toBe("/console/admin");
    expect(view.baseElement.querySelector('nav a[href^="/console/admin"]')).toBeNull();
  });

  const received = (
    overrides: Partial<{
      id: string;
      space_id: string;
      space_name: string;
      space_address: string;
      inviter: string;
      role: string;
      created_at: number;
      expires_at: number;
    }> = {},
  ) => ({
    id: "inv-1",
    space_id: "space-work",
    space_name: "Work",
    space_address: "work",
    inviter: "Ada",
    role: "member",
    created_at: 1_700_000_000_000_000,
    expires_at: 1_700_000_900_000_000,
    ...overrides,
  });

  function invitationRow(view: ReturnType<typeof render>, name: string): HTMLElement {
    const row = [...view.baseElement.querySelectorAll<HTMLElement>("li.host__invitation")].find(
      (entry) => entry.textContent?.includes(name),
    );
    if (!row) throw new Error(`no received invitation from ${name}`);
    return row;
  }

  it("lists received invitations and accepts one into its Space", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account,
      quota: 0,
      consoleCapabilities: declared({
        invitations: { received: true, can_join_by_link: false, pending_count: 2 },
      }),
      receivedInvitations: [
        received(),
        received({
          id: "inv-2",
          space_id: "space-home",
          space_name: "Home",
          space_address: "home",
          inviter: "Grace",
        }),
      ],
      receivedAcceptUrl: "https://work.example.test/__auth?code=handoff-code",
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Received invitations" })).toBeTruthy(),
    );
    await waitFor(() => expect(view.getByText("Home")).toBeTruthy());
    expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("2");
    expect(view.baseElement.textContent).toContain("From Ada · Member · Expires");
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/space-invitations/received"),
    ).toBe(true);

    const accept = required(
      buttonByText(invitationRow(view, "Work"), "Accept"),
      "the Accept action is missing",
    );
    flush(() => fireEvent.click(accept));

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("https://work.example.test/__auth?code=handoff-code"),
    );
    await waitFor(() => expect(view.queryByText("Work")).toBeNull());
    expect(view.getByText("Home")).toBeTruthy();
    await waitFor(() =>
      expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toContain("1"),
    );
    expect(view.getByRole("link", { name: /^Invitations/ }).textContent).not.toContain("2");
  });

  it("retries a received invitation acceptance with a chosen display name after name_taken", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account,
      quota: 0,
      consoleCapabilities: declared({
        invitations: { received: true, can_join_by_link: false, pending_count: 1 },
      }),
      receivedInvitations: [received()],
      receivedAcceptNameTaken: true,
      receivedAcceptUrl: "https://work.example.test/__auth?code=handoff-code",
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(invitationRow(view, "Work"), "Accept"),
          "the Accept action is missing",
        ),
      ),
    );

    const nameInput = await waitFor(() => view.getByLabelText("Display name in this Space"));
    expect(view.getByText("Choose another display name")).toBeTruthy();
    expect(assign).not.toHaveBeenCalled();

    flush(() => fireEvent.input(nameInput, { target: { value: "Ada H" } }));
    flush(() => fireEvent.submit(nameInput.closest("form") as HTMLFormElement));

    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith("https://work.example.test/__auth?code=handoff-code"),
    );
    await waitFor(() => expect(view.queryByText("Work")).toBeNull());
    await waitFor(() =>
      expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toBe("Invitations"),
    );
    const acceptCalls = fetchSpy.mock.calls.filter(
      ([url, init]) =>
        String(url) === "/api/host/space-invitations/received/inv-1/accept" &&
        init?.method === "POST",
    );
    expect(acceptCalls).toHaveLength(2);
    expect(acceptCalls[0]?.[1]?.body).toBeUndefined();
    expect(JSON.parse(String(acceptCalls[1]?.[1]?.body))).toEqual({ display_name: "Ada H" });
  });

  it("declines a received invitation and updates the nav count", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({
      account,
      quota: 0,
      consoleCapabilities: declared({
        invitations: { received: true, can_join_by_link: false, pending_count: 1 },
      }),
      receivedInvitations: [received()],
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByText("Work")).toBeTruthy());
    const decline = required(
      buttonByText(invitationRow(view, "Work"), "Decline"),
      "the Decline action is missing",
    );
    flush(() => fireEvent.click(decline));

    await waitFor(() => expect(view.queryByText("Work")).toBeNull());
    expect(view.getByText(/No invitations yet/)).toBeTruthy();
    await waitFor(() =>
      expect(view.getByRole("link", { name: /^Invitations/ }).textContent).toBe("Invitations"),
    );
    expect(assign).not.toHaveBeenCalled();
    expect(
      fetchSpy.mock.calls.some(
        ([url, init]) =>
          String(url) === "/api/host/space-invitations/received/inv-1/decline" &&
          init?.method === "POST",
      ),
    ).toBe(true);
  });

  it("asks an unverified Account to verify its email instead of showing an empty inbox", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    const fetchSpy = mockHostApi({
      account: { ...account, email_verified: false },
      quota: 0,
      consoleCapabilities: declared({
        invitations: { received: true, can_join_by_link: false, pending_count: 0 },
      }),
      receivedInvitationsStatus: 403,
      receivedInvitationsCode: "email_unverified",
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Received invitations" })).toBeTruthy(),
    );
    const link = await waitFor(() =>
      view.getByRole("link", { name: "Verify email in Account & security" }),
    );
    expect(link.getAttribute("href")).toBe("/console/account");
    expect(view.baseElement.textContent).toContain(
      "Verify your email address before accepting Space invitations.",
    );
    expect(view.queryByText(/No invitations yet/)).toBeNull();
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/space-invitations/received"),
    ).toBe(true);

    // The link moves to Account & security inside the Console instead of
    // loading the Console again.
    flush(() => fireEvent.click(link));
    await waitFor(() => expect(window.location.pathname).toBe("/console/account"));
    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Account & security" })).toBeTruthy(),
    );
  });

  it("keeps Invitations visible for a SingleOrigin Space that receives invitations", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    mockHostApi({
      account,
      quota: 0,
      uxMode: "single",
      addressMode: "single_origin",
      deploymentMode: "standalone",
      consoleCapabilities: declared({
        invitations: { received: true, can_join_by_link: false, pending_count: 0 },
      }),
      receivedInvitations: [],
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Received invitations" })).toBeTruthy(),
    );
    // The old condition needed a pending count; the received capability alone
    // keeps the section reachable.
    expect(view.getByRole("link", { name: /^Invitations/ })).toBeTruthy();
    await waitFor(() => expect(view.getByText(/No invitations yet/)).toBeTruthy());
    expect(view.queryByRole("heading", { name: "Join with an invitation link" })).toBeNull();
  });

  it("hides Invitations when the Deployment offers neither inbox nor link joining", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    mockHostApi({
      account,
      quota: 0,
      consoleCapabilities: declared({
        invitations: { received: false, can_join_by_link: false, pending_count: 0 },
      }),
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.queryByRole("link", { name: /^Invitations/ })).toBeNull();
  });

  it("joins by a pasted link from Invitations", async () => {
    window.history.replaceState(null, "", "/console/invitations");
    mockHostApi({
      account,
      quota: 1,
      consoleCapabilities: declared({
        invitations: { received: false, can_join_by_link: true, pending_count: 0 },
      }),
    });
    const view = render(() => <ConsoleApp />);

    const field = await waitFor(() => {
      const input = view.baseElement.querySelector<HTMLInputElement>(
        'section[aria-labelledby="console-invitation-link-title"] input',
      );
      expect(input).toBeTruthy();
      return input as HTMLInputElement;
    });
    flush(() =>
      fireEvent.input(field, {
        target: { value: "http://localhost:3000/space-invite#space-token" },
      }),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Join"), "the Join button is missing"),
      ),
    );

    expect(window.location.pathname).toBe("/space-invite");
    expect(window.location.hash).toBe("#space-token");
  });

  it("sends a Local Deployment's Console entry file back to the Space", async () => {
    window.history.replaceState(null, "", "/console.html");
    mockHostApi({
      account,
      quota: 1,
      uxMode: "single",
      addressMode: "single_origin",
      deploymentMode: "local",
    });
    const replace = vi.spyOn(browserLocation, "replace").mockImplementation(() => {});
    render(() => <ConsoleApp />);

    await waitFor(() => expect(replace).toHaveBeenCalledWith("/"));
  });

  it("returns to the one Space from a single-origin Console", async () => {
    window.history.replaceState(null, "", "/console/account");
    mockHostApi({
      account,
      quota: 1,
      uxMode: "single",
      addressMode: "single_origin",
      deploymentMode: "standalone",
      consoleCapabilities: { ...declared(), default_section: "account" },
    });
    const view = render(() => <ConsoleApp />);

    const back = await waitFor(() => {
      const link = view.baseElement.querySelector<HTMLAnchorElement>('a.console__back[href="/"]');
      expect(link).toBeTruthy();
      return link as HTMLAnchorElement;
    });
    expect(back.textContent).toContain("Back to Space");
  });

  it("leads the brand home to the single-origin Console's default section", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    mockHostApi({
      account,
      quota: 1,
      uxMode: "single",
      addressMode: "single_origin",
      deploymentMode: "standalone",
      consoleCapabilities: { ...declared(), default_section: "account" },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const brand = required(
      view.baseElement.querySelector<HTMLAnchorElement>("a.console__brand"),
      "the brand link is missing",
    );
    expect(brand.getAttribute("href")).toBe("/console/account");
    flush(() => fireEvent.click(brand));
    await waitFor(() => expect(window.location.pathname).toBe("/console/account"));
    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Account & security" })).toBeTruthy(),
    );
  });
});

describe("ConsoleApp Your Spaces first creation", () => {
  const account: TestAccount = {
    id: "owner-empty",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: false,
    space_quota: 2,
  };

  it("leads an empty Your Spaces with the prefilled creation card once the list is ready", async () => {
    mockHostApi({ account, quota: 2, spaces: [] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const name = await waitFor(() => view.getByLabelText<HTMLInputElement>("Name"));
    expect(name.value).toBe("Owner's Space");
    expect(view.baseElement.querySelector(".empty-state")).toBeNull();
    expect(view.baseElement.querySelector(".host__spaces-actions button")).toBeNull();
    expect(view.baseElement.querySelector(".host__address-domain")?.textContent).toBe(
      ".example.test",
    );
    expect(view.getByRole("button", { name: "Create and start" })).toBeTruthy();
    expect(buttonByText(view.baseElement, "Cancel")).toBeUndefined();
  });
});

describe("ConsoleApp return to Space", () => {
  const account: TestAccount = {
    id: "account-return",
    email: "owner@example.test",
    email_verified: true,
    display_name: "Owner",
    is_operator: false,
    space_quota: 2,
  };
  const work: TestAdminSpace = {
    id: "space-work",
    owner_account_id: account.id,
    address: "work",
    name: "Work",
    owner_email: account.email,
    status: "active",
  };
  const paused: TestAdminSpace = {
    id: "space-old",
    owner_account_id: account.id,
    address: "old",
    name: "Old",
    owner_email: account.email,
    status: "disabled",
  };

  beforeEach(() => window.sessionStorage.clear());
  afterEach(() => window.sessionStorage.clear());

  function backTo(name: string): HTMLButtonElement | null {
    return (
      Array.from(document.querySelectorAll<HTMLButtonElement>("button")).find((button) =>
        button.textContent?.includes(`Back to ${name}`),
      ) ?? null
    );
  }

  async function signIn(view: ReturnType<typeof render>, email: string): Promise<void> {
    await waitFor(() =>
      expect(
        inputBySelector(view.baseElement, 'input[autocomplete="current-password"]'),
      ).toBeTruthy(),
    );
    const form = formWithInput(view.baseElement, 'input[autocomplete="current-password"]');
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

  it("offers the active Space a subdomain Console link came from and opens it again", async () => {
    window.history.replaceState(null, "", "/console/account?from=work");
    const assign = mockLocationAssign();
    const fetchSpy = mockHostApi({ account, quota: 2, spaces: [work, paused] });
    const view = render(() => <ConsoleApp />);

    const back = await waitFor(() => {
      const found = backTo("Work");
      expect(found).toBeTruthy();
      return found as HTMLButtonElement;
    });
    expect(window.location.pathname).toBe("/console/account");
    expect(window.location.search).toBe("");
    expect(back.classList.contains("console__back")).toBe(true);

    flush(() => fireEvent.click(back));
    await waitFor(() =>
      expect(assign).toHaveBeenCalledWith(
        "https://space-work.example.test/__auth?code=handoff-code",
      ),
    );
    expect(
      fetchSpy.mock.calls.some(
        ([url, init]) =>
          String(url) === "/api/host/spaces/space-work/enter" && init?.method === "POST",
      ),
    ).toBe(true);
    expect(view.baseElement.querySelector(".console__back")).not.toBeNull();
  });

  it("ignores an unknown or inactive return Space", async () => {
    window.history.replaceState(null, "", "/console/spaces?from=old");
    mockHostApi({ account, quota: 2, spaces: [work, paused] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    await waitFor(() => expect(window.location.search).toBe(""));
    expect(backTo("Old")).toBeNull();
    expect(view.baseElement.querySelector(".console__back")).toBeNull();
  });

  it("remembers the return Space for the Account across Console pages in the tab", async () => {
    window.history.replaceState(null, "", "/console/account?from=work");
    mockHostApi({ account, quota: 2, spaces: [work] });
    const first = render(() => <ConsoleApp />);
    await waitFor(() => expect(backTo("Work")).toBeTruthy());
    first.unmount();

    window.history.replaceState(null, "", "/console/spaces");
    mockHostApi({ account, quota: 2, spaces: [work] });
    const second = render(() => <ConsoleApp />);
    await waitFor(() => expect(second.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    await waitFor(() => expect(backTo("Work")).toBeTruthy());
  });

  it("remembers the return Space after signing in from a Console Account link", async () => {
    window.history.replaceState(null, "", "/console/account?from=work");
    mockHostApi({ account: null, loginAccount: account, quota: 2, spaces: [work] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(
        inputBySelector(view.baseElement, 'input[autocomplete="current-password"]'),
      ).toBeTruthy(),
    );
    expect(window.location.search).toBe("?from=work");

    await signIn(view, account.email);
    await waitFor(() => expect(backTo("Work")).toBeTruthy());
    expect(window.location.pathname).toBe("/console/account");
    expect(window.location.search).toBe("");
  });

  it("strips from when login restores a return_to address", async () => {
    window.history.replaceState(
      null,
      "",
      `/login?return_to=${encodeURIComponent("/console/account?from=work")}`,
    );
    mockHostApi({ account: null, loginAccount: account, quota: 2, spaces: [work] });
    const view = render(() => <ConsoleApp />);

    await signIn(view, account.email);
    await waitFor(() => expect(backTo("Work")).toBeTruthy());
    expect(window.location.pathname).toBe("/console/account");
    expect(window.location.search).toBe("");
  });

  it("strips from when a signed-in return_to lands on the Console Account page", async () => {
    window.history.replaceState(
      null,
      "",
      `/login?return_to=${encodeURIComponent("/console/account?from=work")}`,
    );
    mockHostApi({ account, quota: 2, spaces: [work] });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Account & security" })).toBeTruthy(),
    );
    await waitFor(() => expect(backTo("Work")).toBeTruthy());
    expect(window.location.pathname).toBe("/console/account");
    expect(window.location.search).toBe("");
  });
});
