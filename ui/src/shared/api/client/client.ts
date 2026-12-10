import type {
  Account,
  ApiErrorBody,
  AuthenticatorSetup,
  FileSummary,
  PushStatus,
  PushSubscriptionBody,
  SpaceSettings,
} from "../wire";

export class ApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly body: unknown;

  constructor(status: number, code: string, message: string, body: unknown = null) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
    this.body = body;
  }
}

/** Step one of a sign-in for an account with an Authenticator. */
export interface LoginChallenge {
  totp_required: true;
  challenge: string;
}

export type LoginResult = HostAccount | LoginChallenge;

/** The Account identity held by the Control Plane, before a Space adds a role. */
export interface HostAccount {
  id: string;
  email: string | null;
  username: string | null;
  email_verified: boolean;
  display_name: string;
  is_operator: boolean;
  space_quota: number;
  status?: string;
  created_at?: number;
  has_authenticator?: boolean;
  has_password?: boolean;
}

export type RegistrationMode = "invite_only" | "open";

export interface AdmissionSettings {
  registration_mode: RegistrationMode;
  default_space_quota: number;
}

export type EmailOtpResult = (HostAccount & { created?: boolean; url?: string }) | LoginChallenge;

export type OpenRegisterResult = HostAccount & { url?: string };

/** Deployment capabilities read from the Control Plane, never guessed by the client. */
export interface DeploymentConfig {
  initialized: boolean;
  /**
   * How this Deployment runs: a Local Space on this machine, or a hosted one.
   * Absent while an older Space does not report it.
   */
  mode?: "local" | "hosted" | null;
  ux_mode: "single" | "multi";
  address_mode: "single_origin" | "subdomain";
  require_email: boolean;
  email_delivery: boolean;
  email_otp_enabled?: boolean;
  registration_mode?: RegistrationMode;
  default_space_quota?: number;
  passkey_enabled: boolean;
  default_space_id: string | null;
  root_origin: string;
  domain?: string;
  origin?: string;
  email_verification?: boolean;
  account?: HostAccount | null;
  space_id?: string | null;
  space_name?: string | null;
}

/** Builds the Space-page half of the deployment context without a root request. */
export function deploymentFromSpaceSettings(
  settings: SpaceSettings,
  origin: string,
): DeploymentConfig {
  const rootOrigin = settings.your_spaces_url ?? origin;
  let sameOrigin = false;
  try {
    sameOrigin = new URL(rootOrigin).origin === origin;
  } catch {
    sameOrigin = false;
  }
  let domain: string | undefined;
  try {
    domain = new URL(rootOrigin).hostname;
  } catch {
    domain = undefined;
  }
  return {
    initialized: true,
    ux_mode: sameOrigin ? "single" : "multi",
    address_mode: sameOrigin ? "single_origin" : "subdomain",
    require_email: true,
    email_delivery: false,
    passkey_enabled: false,
    default_space_id: sameOrigin ? (settings.space_id ?? null) : null,
    root_origin: rootOrigin,
    domain,
    origin,
    email_verification: false,
    account: null,
    space_id: settings.space_id ?? null,
    space_name: settings.space_name ?? null,
  };
}

export interface SpaceMember {
  local_user_id: string;
  account_id: string;
  email: string | null;
  username: string | null;
  display_name: string;
  role: "owner" | "admin" | "member";
  joined_at: number;
  is_owner: boolean;
  is_operator: boolean;
  has_authenticator: boolean;
}

export type SpaceInvitationStatus = "pending" | "used" | "expired" | "revoked";

export interface SpaceInvitation {
  id: string;
  created_at: number;
  expires_at: number;
  status: SpaceInvitationStatus;
  label: string | null;
  max_uses?: number;
  use_count?: number;
}

export interface CreatedSpaceInvitation {
  url: string | null;
  invitation: SpaceInvitation;
}

export interface DepartureImpact {
  owned_bots: number;
  shared_bots: number;
  affected_other_standing_work: number;
  shared_pages_to_archive: number;
  private_pages_deleted: number;
  groups_needing_successor: number;
}

export interface SpaceInvitationLookup {
  space_name: string;
  space_address: string;
  inviter: string;
  role: "member";
  label?: string | null;
}

export interface SpaceInvitationRegistration {
  account: HostAccount;
  url: string;
}

/** One ceremony the Space started: its identifier and the options to run. */
export interface PasskeyOptions {
  challenge: string;
  options: unknown;
}

/** A passkey the account holds, as Settings lists it. */
export interface PasskeyView {
  id: string;
  createdAt: number;
  // Older Spaces omit these fields; Settings keeps a generic, uncounted row.
  name?: string | null;
  currentSession?: boolean;
  sessionCount?: number;
}

export async function apiRequest<T>(path: string, init?: RequestInit): Promise<T> {
  const method = init?.method?.toUpperCase() ?? "GET";
  const headers = new Headers(init?.headers);
  if (!headers.has("content-type")) headers.set("content-type", "application/json");
  if (method !== "GET" && method !== "HEAD" && typeof window !== "undefined") {
    headers.set("Origin", window.location.origin);
  }
  const response = await fetch(path, {
    ...init,
    credentials: "include",
    headers,
  });
  if (!response.ok) {
    let body: ApiErrorBody = { code: "http_error", message: `Request failed (${response.status})` };
    try {
      body = (await response.json()) as ApiErrorBody;
    } catch {
      // The auth endpoints can answer with a plain-text rejection.
    }
    throw new ApiError(response.status, body.code, body.message, body);
  }
  if (response.status === 204) return null as T;
  const text = await response.text();
  if (text === "") return null as T;
  return JSON.parse(text) as T;
}

export async function apiRequestVoid(path: string, init?: RequestInit): Promise<void> {
  const method = init?.method?.toUpperCase() ?? "GET";
  const headers = new Headers(init?.headers);
  if (!headers.has("content-type")) headers.set("content-type", "application/json");
  if (method !== "GET" && method !== "HEAD" && typeof window !== "undefined") {
    headers.set("Origin", window.location.origin);
  }
  const response = await fetch(path, {
    ...init,
    credentials: "include",
    headers,
  });
  if (!response.ok) {
    let body: ApiErrorBody = { code: "http_error", message: `Request failed (${response.status})` };
    try {
      body = (await response.json()) as ApiErrorBody;
    } catch {
      // A refusal without a body still carries its status.
    }
    throw new ApiError(response.status, body.code, body.message, body);
  }
}

interface HostSession {
  id: string;
  kind: string;
  name: string;
  createdAt: number;
  lastSeen: number;
  current: boolean;
}

/** One Control Plane Session as the Account security panel lists it. */
export interface Session {
  id: string;
  kind: string;
  name: string;
  created_at: number;
  last_seen: number;
  current: boolean;
}

export const api = {
  me: () => apiRequest<Account>("/api/me"),
  deploymentConfig: () => apiRequest<DeploymentConfig>("/api/host/config"),
  hostMe: () =>
    apiRequest<HostAccount & { has_authenticator: boolean; has_password?: boolean }>(
      "/api/host/me",
    ),
  // Ends this client's session, or every session of the account, and clears
  // the session cookie the browser holds.
  logout: (all: boolean) =>
    apiRequest<{ signed_out: boolean }>("/api/host/logout", {
      method: "POST",
      body: JSON.stringify({ all }),
    }),
  logoutSpace: () => apiRequestVoid("/api/logout/space", { method: "POST" }),
  setup: (body: { token: string; username?: string; email?: string; password: string }) =>
    apiRequest<HostAccount | LoginChallenge>("/api/host/setup", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  login: (identifier: string, password: string): Promise<LoginResult> =>
    apiRequest<LoginResult>("/api/host/login", {
      method: "POST",
      body: JSON.stringify({ identifier, password }),
    }),
  loginTotp: (challenge: string, code: string): Promise<HostAccount> =>
    apiRequest<HostAccount>("/api/host/login/totp", {
      method: "POST",
      body: JSON.stringify({ challenge, code }),
    }),
  requestLoginCode: (email: string) =>
    apiRequest<{ sent: boolean }>("/api/host/login/code/request", {
      method: "POST",
      body: JSON.stringify({ email }),
    }),
  verifyLoginCode: (email: string, code: string, displayName?: string): Promise<EmailOtpResult> =>
    apiRequest<EmailOtpResult>("/api/host/login/code/verify", {
      method: "POST",
      body: JSON.stringify({
        email,
        code,
        ...(displayName ? { display_name: displayName } : {}),
      }),
    }),
  registerOpen: (body: {
    email?: string;
    username?: string;
    display_name?: string;
    password: string;
    code?: string;
  }): Promise<OpenRegisterResult> =>
    apiRequest<OpenRegisterResult>("/api/host/register", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  adminAdmission: () => apiRequest<AdmissionSettings>("/api/host/admin/admission"),
  updateAdminAdmission: (patch: {
    registration_mode?: RegistrationMode;
    default_space_quota?: number;
  }) =>
    apiRequest<AdmissionSettings>("/api/host/admin/admission", {
      method: "PATCH",
      body: JSON.stringify(patch),
    }),
  passkeys: () => apiRequest<PasskeyView[]>("/api/host/passkeys"),
  removePasskey: (id: string) =>
    apiRequestVoid(`/api/host/passkeys/${encodeURIComponent(id)}`, { method: "DELETE" }),
  renamePasskey: (id: string, name: string) =>
    apiRequestVoid(`/api/host/passkeys/${encodeURIComponent(id)}`, {
      method: "PATCH",
      body: JSON.stringify({ name }),
    }),
  passkeyRegisterStart: () =>
    apiRequest<PasskeyOptions>("/api/host/passkeys/register/start", { method: "POST" }),
  passkeyRegisterFinish: (challenge: string, credential: unknown, name?: string) =>
    apiRequest<PasskeyView>("/api/host/passkeys/register/finish", {
      method: "POST",
      body: JSON.stringify({ challenge, credential, ...(name === undefined ? {} : { name }) }),
    }),
  passkeyLoginStart: (displayName: string) =>
    apiRequest<PasskeyOptions>("/api/host/passkeys/login/start", {
      method: "POST",
      body: JSON.stringify({ identifier: displayName }),
    }),
  passkeyLoginFinish: (challenge: string, credential: unknown) =>
    apiRequest<HostAccount>("/api/host/passkeys/login/finish", {
      method: "POST",
      body: JSON.stringify({ challenge, credential }),
    }),
  authenticatorStart: () =>
    apiRequest<AuthenticatorSetup>("/api/host/authenticator/start", { method: "POST" }),
  authenticatorConfirm: (code: string) =>
    apiRequestVoid("/api/host/authenticator/confirm", {
      method: "POST",
      body: JSON.stringify({ code }),
    }),
  authenticatorRemove: (code: string) =>
    apiRequestVoid("/api/host/authenticator/remove", {
      method: "POST",
      body: JSON.stringify({ code }),
    }),
  sessions: async (): Promise<Session[]> => {
    const rows = await apiRequest<HostSession[]>("/api/host/sessions");
    return rows.map((row) => ({
      id: row.id,
      kind: row.kind,
      name: row.name,
      created_at: row.createdAt,
      last_seen: row.lastSeen,
      current: row.current,
    }));
  },
  revokeSession: (id: string) =>
    apiRequestVoid(`/api/host/sessions/${encodeURIComponent(id)}`, { method: "DELETE" }),
  changePassword: (current: string, next: string) =>
    apiRequestVoid("/api/host/password/change", {
      method: "POST",
      body: JSON.stringify({ current, new: next }),
    }),
  requestPasswordReset: (email: string) =>
    apiRequest<{ sent: boolean }>("/api/host/password/request", {
      method: "POST",
      body: JSON.stringify({ email }),
    }),
  resetPassword: (email: string, code: string, password: string) =>
    apiRequestVoid("/api/host/password/reset", {
      method: "POST",
      body: JSON.stringify({ email, code, password }),
    }),
  requestEmailVerification: () =>
    apiRequest<{ sent: boolean }>("/api/host/email/verify/request", { method: "POST" }),
  verifyEmail: (code: string) =>
    apiRequest<HostAccount>("/api/host/email/verify", {
      method: "POST",
      body: JSON.stringify({ code }),
    }),
  spaceInvitationLookup: (token: string) =>
    apiRequest<SpaceInvitationLookup>("/api/host/space-invitations/lookup", {
      method: "POST",
      body: JSON.stringify({ token }),
    }),
  verifySpaceInvitation: (token: string, email: string) =>
    apiRequest<{ verification_required: boolean }>("/api/host/space-invitations/verify", {
      method: "POST",
      body: JSON.stringify({ token, email }),
    }),
  registerSpaceInvitation: (body: {
    token: string;
    username?: string;
    email?: string;
    display_name?: string;
    password: string;
    code?: string;
  }) =>
    apiRequest<SpaceInvitationRegistration>("/api/host/space-invitations/register", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  acceptSpaceInvitation: (token: string, displayName?: string) =>
    apiRequest<{ url: string }>("/api/host/space-invitations/accept", {
      method: "POST",
      body: JSON.stringify({ token, ...(displayName ? { display_name: displayName } : {}) }),
    }),
  spaceMembers: () => apiRequest<SpaceMember[]>("/api/space/members"),
  memberRemoveImpact: (localUserId: string) =>
    apiRequest<DepartureImpact>(
      `/api/space/members/${encodeURIComponent(localUserId)}/remove-impact`,
      { method: "POST" },
    ),
  removeMember: (localUserId: string) =>
    apiRequestVoid(`/api/space/members/${encodeURIComponent(localUserId)}/remove`, {
      method: "POST",
    }),
  leaveImpact: () => apiRequest<DepartureImpact>("/api/space/leave-impact", { method: "POST" }),
  leaveSpace: () => apiRequestVoid("/api/space/leave", { method: "POST" }),
  resetMemberAuthenticator: (localUserId: string) =>
    apiRequestVoid(`/api/space/members/${encodeURIComponent(localUserId)}/reset-authenticator`, {
      method: "POST",
    }),
  spaceInvitations: () => apiRequest<SpaceInvitation[]>("/api/space/invitations"),
  createSpaceInvitation: (label: string, requestId: string, maxUses?: number) =>
    apiRequest<CreatedSpaceInvitation>("/api/space/invitations", {
      method: "POST",
      body: JSON.stringify({
        label,
        request_id: requestId,
        ...(maxUses !== undefined ? { max_uses: maxUses } : {}),
      }),
    }),
  revokeSpaceInvitation: (id: string) =>
    apiRequestVoid(`/api/space/invitations/${encodeURIComponent(id)}/revoke`, {
      method: "POST",
    }),
  devicePreview: (code: string) =>
    apiRequest<{ client: string; expires_in: number }>("/api/host/devices/preview", {
      method: "POST",
      body: JSON.stringify({ code }),
    }),
  deviceApprove: (code: string) =>
    apiRequest<{ account: HostAccount; already_bound: boolean }>("/api/host/devices/approve", {
      method: "POST",
      body: JSON.stringify({ code }),
    }),
  deviceDeny: (code: string) =>
    apiRequestVoid("/api/host/devices/deny", {
      method: "POST",
      body: JSON.stringify({ code }),
    }),
  // The bytes are the body; the name and media type ride in the query.
  uploadFile: async (
    chat: string,
    file: Blob,
    name: string,
    mediaType: string,
  ): Promise<FileSummary> =>
    apiRequest<FileSummary>(
      `/api/chats/${encodeURIComponent(chat)}/files?${new URLSearchParams({ name, media_type: mediaType })}`,
      { method: "POST", body: file, headers: { "content-type": mediaType } },
    ),
  pushStatus: () => apiRequest<PushStatus>("/api/push"),
  subscribePush: (body: PushSubscriptionBody) =>
    apiRequest<{ subscribed: boolean }>("/api/push/subscriptions", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  unsubscribePush: (endpoint: string) =>
    apiRequest<{ subscribed: boolean }>("/api/push/subscriptions", {
      method: "DELETE",
      body: JSON.stringify({ endpoint }),
    }),
};
