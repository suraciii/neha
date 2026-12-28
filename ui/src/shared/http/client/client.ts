import type {
  ChannelAuthPoll,
  ChannelAuthStarted,
  ChannelSummary,
  ChannelsResponse,
  TelegramAuthStarted,
} from "@/generated/channel";
import type { SpaceSettings } from "@/generated/commands";
import type {
  AuthenticatorSetup,
  BrowserConnectPolled,
  BrowserConnectStarted,
  ConnectPairResponse,
  ConnectPairState,
  DepartureImpact,
  DeploymentConfig,
  DeviceApprovalResponse,
  DirectPairResponse,
  DirectPairState,
  EmailChangeResponse,
  HostAccount,
  HostMe,
  IdentitiesResponse,
  LinkedIdentityResponse,
  SessionView,
  SpaceDirectoryInvitation,
  SpaceDirectoryInvitationCreated,
  SpaceDirectoryInvitationUrl,
  SpaceDirectoryMember,
  SpaceInvitationComplete,
  SpaceInvitationInfo,
  UrlResponse,
  PasskeyView as WirePasskeyView,
  SpaceInvitationKind as WireSpaceInvitationKind,
} from "@/generated/host";
import type { SpaceBootstrap } from "@/generated/space";
import type { FileSummary } from "@/generated/surface";
import type {
  Account,
  ApiErrorBody,
  ChannelSyncMode,
  ComputerPairToken,
  PushStatus,
  PushSubscriptionBody,
  SshUpgradeJob,
  SshUpgradeRequest,
  SshUpgradeStarted,
} from "../types";

export type { AddressMode, DeploymentMode, UxMode } from "@/generated/deployment";
export type {
  AdmissionSettings,
  BrowserConnectPolled,
  BrowserConnectStarted,
  ConnectPairResponse,
  ConnectPairState,
  DepartureImpact,
  DeploymentConfig,
  DirectPairResponse,
  DirectPairState,
  ExternalProviderView,
  HostAccount,
  HostMe,
  IdentitiesResponse,
  LinkedIdentityResponse,
  LinkedIdentityView,
  RegistrationMode,
  SessionView,
} from "@/generated/host";
export type { SpaceBootstrap } from "@/generated/space";

/**
 * A passkey as an older Space may answer it: the name, the current-session
 * mark, and the session count may be absent, and Settings falls back to its
 * generic row.
 */
export type PasskeyView = Omit<WirePasskeyView, "name" | "currentSession" | "sessionCount"> &
  Partial<Pick<WirePasskeyView, "name" | "currentSession" | "sessionCount">>;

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
export type LoginChallenge =
  | {
      authenticator_required: true;
      challenge: string;
    }
  | {
      totp_required: true;
      challenge: string;
    };

export type LoginResult = HostAccount | LoginChallenge;

export type EmailOtpResult = (HostAccount & { created?: boolean; url?: string }) | LoginChallenge;

export type OpenRegisterResult = HostAccount & { url?: string };

/** One speech Model the Space can run for dictation or read-aloud. */
export interface VoiceModelOption {
  provider_id: string;
  provider_name: string;
  provider_scope: "personal" | "space" | "deployment";
  model_id: string;
  model: string;
  display_name: string;
}

/** The speech-to-text choices GET /api/voice/config resolves for this reader. */
export interface VoiceConfig {
  available: boolean;
  auto: VoiceModelOption | null;
  models: VoiceModelOption[];
  /**
   * The text-to-speech choices the same answer carries from the V2 Space. An
   * older Space omits it, and Settings then shows no reading-aloud options.
   */
  tts?: VoiceTtsConfig;
}

/** The text-to-speech choices GET /api/voice/config resolves for this reader. */
export interface VoiceTtsConfig {
  available: boolean;
  auto: VoiceModelOption | null;
  models: VoiceModelOption[];
}

/**
 * One read-aloud request. The Provider and Model override the automatic speech
 * Model when both are present; the voice, message, and Bot are optional.
 */
export interface VoiceSpeechRequest {
  text: string;
  bot_id?: string;
  message_id?: string;
  provider?: string;
  model?: string;
  voice?: string;
  format?: "pcm" | "mp3";
}

/** One transcription answer: the raw transcript and its optional tidied text. */
export interface VoiceTranscribeResult {
  raw_text: string;
  text: string;
}

export interface VoiceTranscribeOptions {
  polish: boolean;
  durationMs: number;
  provider?: string;
  model?: string;
  chat?: string;
  signal?: AbortSignal;
}

/**
 * What starts a provider sign-in. An invitation token is a secret, so a
 * sign-in that redeems one asks for the provider's address in a POST body
 * instead of putting the token in the start route's URL.
 */
export interface ExternalSignInRequest {
  providerId: string;
  returnTo?: string;
  invite?: string;
  spaceInvite?: string;
}

/** Builds the Space-page deployment context from `/api/space/bootstrap`. */
export function deploymentFromSpaceBootstrap(
  bootstrap: SpaceBootstrap,
  currentOrigin: string,
): DeploymentConfig & { allow_private_endpoints?: boolean; direct_invitations?: boolean } {
  const rootOrigin = bootstrap.root_origin || currentOrigin;
  const directInvitations = (bootstrap as SpaceBootstrap & { direct_invitations?: boolean })
    .direct_invitations;
  let domain: string;
  try {
    domain = new URL(rootOrigin).hostname;
  } catch {
    domain = "";
  }
  return {
    initialized: true,
    ux_mode: bootstrap.ux_mode,
    address_mode: bootstrap.address_mode,
    deployment_mode: bootstrap.deployment_mode,
    require_email: bootstrap.require_email ?? bootstrap.deployment_mode !== "local",
    email_delivery: false,
    email_otp_enabled: false,
    registration_mode: "invite_only",
    default_space_quota: 0,
    initial_credit_enabled: false,
    passkey_enabled: false,
    default_space_id: null,
    root_origin: rootOrigin,
    domain,
    password_login: true,
    external_providers: [],
    account: null,
    ...(directInvitations === undefined ? {} : { direct_invitations: directInvitations }),
    ...(bootstrap.allow_private_endpoints === undefined
      ? {}
      : { allow_private_endpoints: bootstrap.allow_private_endpoints }),
    // A Space page never calls the Control Plane's own config endpoint, so the
    // distribution plan rides along in the bootstrap. An absent field keeps the
    // Control Plane's default wording on a SingleOrigin deployment.
    ...(bootstrap.client_downloads === undefined
      ? {}
      : { client_downloads: bootstrap.client_downloads }),
    ...(bootstrap.client_downloads_disabled === undefined
      ? {}
      : { client_downloads_disabled: bootstrap.client_downloads_disabled }),
  };
}

/**
 * Whether the Space's bootstrap says its Deployment serves public Pages, so a
 * Page owner may offer a public read-only link. Absent from a Space built
 * before the field existed; the client reads that as false, so an older Space
 * offers no public link.
 */
export function spaceServesPublicPages(bootstrap: SpaceBootstrap | null): boolean {
  return bootstrap?.public_pages_enabled === true;
}

export type SpaceMember = SpaceDirectoryMember;
/** How a Space invitation admits a new Member. */
export type SpaceInvitationKind = WireSpaceInvitationKind;

/**
 * One Space invitation. A link invitation is shareable; a direct invitation
 * names the one recipient it admits. Older Spaces omit both new fields, so the
 * client derives the kind from the recipient.
 */
export type SpaceInvitation = Omit<
  SpaceDirectoryInvitation,
  "kind" | "recipient" | "can_manage"
> & {
  kind?: SpaceInvitationKind;
  recipient?: string | null;
  can_manage?: boolean;
};
export type CreatedSpaceInvitation = Omit<SpaceDirectoryInvitationCreated, "invitation"> & {
  invitation: SpaceInvitation;
};
export type SpaceInvitationLookup = SpaceInvitationInfo;
export type SpaceInvitationUrl = SpaceDirectoryInvitationUrl;
export type SpaceInvitationRegistration = SpaceInvitationComplete;
export type Session = SessionView;

/** What a pending device code reveals before anyone approves it. */
export interface DevicePreview {
  /** The terminal's self-reported name. */
  client: string;
  /** The remaining lifetime in whole seconds. */
  expires_in: number;
  /** The client kind that started the request; the desktop app sends `desktop`. */
  client_kind?: string;
  /**
   * Whether the request carried a Space invitation. It stays true after the
   * invitation is spent or expires, so the approval page can explain why the
   * Space's facts below are missing instead of showing a plain device prompt.
   */
  invitation?: boolean;
  /** The Space invitation this request joins with, when it carried one. */
  space?: {
    /** The Space's readable name. */
    space_name: string;
    /** The inviting Owner's display name. */
    inviter: string;
    /** The role the invitation grants. */
    role: string;
  };
}

/** One ceremony the Space started: its identifier and the options to run. */
export interface PasskeyOptions {
  challenge: string;
  options: unknown;
}

/** Live byte progress for one File upload. */
export interface UploadFileProgress {
  loaded: number;
  total: number;
}

/** Optional progress callback and cancellation signal for `api.uploadFile`. */
export interface UploadFileOptions {
  onProgress?: (progress: UploadFileProgress) => void;
  signal?: AbortSignal;
}

/** Internal switches for the transport, not part of the Space's HTTP contract. */
interface TransportOptions {
  /** Repeat the request on a handoff or a network failure; only for safe requests. */
  retry?: boolean;
}

// A rolling deployment may answer with one of these while another node takes
// over; none of them carries the request's outcome.
const RETRYABLE_STATUS = new Set([421, 502, 503]);
// One repetition after a handoff or a dropped connection is usually enough;
// a third attempt covers a deployment that moved the Space twice.
const MAX_RETRIES = 2;
const RETRY_DELAY_MIN_MS = 200;
const RETRY_DELAY_MAX_MS = 500;

function retryDelayMs(): number {
  return RETRY_DELAY_MIN_MS + Math.random() * (RETRY_DELAY_MAX_MS - RETRY_DELAY_MIN_MS);
}

function abortReason(signal: AbortSignal): unknown {
  return signal.reason !== undefined
    ? signal.reason
    : new DOMException("The operation was aborted.", "AbortError");
}

function pause(ms: number, signal?: AbortSignal | null): Promise<void> {
  if (signal?.aborted) return Promise.reject(abortReason(signal));
  return new Promise((resolve, reject) => {
    const onAbort = () => {
      clearTimeout(timer);
      reject(abortReason(signal as AbortSignal));
    };
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

function isAbortError(error: unknown): boolean {
  return (
    (error instanceof DOMException || error instanceof Error) &&
    (error.name === "AbortError" || error.name === "TimeoutError")
  );
}

/**
 * Fetches, repeating a request the Space can safely answer twice when a
 * handoff status or a network failure interrupts it. The final response is
 * returned untouched, so its parsing and `ApiError` stay the caller's.
 */
async function fetchWithRetry(path: string, init: RequestInit, retries: number): Promise<Response> {
  const signal = init.signal;
  let attempt = 0;
  for (;;) {
    try {
      const response = await fetch(path, init);
      if (attempt >= retries || !RETRYABLE_STATUS.has(response.status)) return response;
      // Release the discarded handoff response body before retrying or failing.
      void response.body?.cancel().catch(() => undefined);
    } catch (error) {
      // A cancelled or timed-out request is the caller's decision, not a handoff.
      if (attempt >= retries || signal?.aborted || isAbortError(error)) throw error;
    }
    if (signal?.aborted) throw abortReason(signal);
    attempt += 1;
    await pause(retryDelayMs(), signal);
  }
}

function sendFileXhr(
  path: string,
  file: Blob,
  mediaType: string,
  options: UploadFileOptions,
): Promise<{ status: number; text: string }> {
  const signal = options.signal;
  if (signal?.aborted) return Promise.reject(abortReason(signal));
  return new Promise((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    xhr.open("POST", path, true);
    xhr.withCredentials = true;
    xhr.setRequestHeader("content-type", mediaType);
    const cleanup = () => {
      signal?.removeEventListener("abort", onAbort);
    };
    const onAbort = () => {
      xhr.abort();
      cleanup();
      reject(abortReason(signal as AbortSignal));
    };
    signal?.addEventListener("abort", onAbort, { once: true });
    xhr.upload.addEventListener("progress", (event) => {
      const total = event.lengthComputable && event.total > 0 ? event.total : file.size;
      if (total > 0) {
        options.onProgress?.({ loaded: Math.min(event.loaded, total), total });
      }
    });
    xhr.addEventListener("load", () => {
      cleanup();
      resolve({ status: xhr.status, text: xhr.responseText ?? "" });
    });
    xhr.addEventListener("error", () => {
      cleanup();
      reject(new TypeError("Failed to upload file"));
    });
    xhr.addEventListener("abort", () => {
      cleanup();
      reject(
        signal?.aborted
          ? abortReason(signal)
          : new DOMException("The operation was aborted.", "AbortError"),
      );
    });
    xhr.send(file);
  });
}

async function uploadFileWithProgress(
  path: string,
  file: Blob,
  mediaType: string,
  options: UploadFileOptions,
): Promise<FileSummary> {
  const signal = options.signal;
  let attempt = 0;
  let result: { status: number; text: string };
  for (;;) {
    try {
      result = await sendFileXhr(path, file, mediaType, options);
      if (attempt >= MAX_RETRIES || !RETRYABLE_STATUS.has(result.status)) break;
    } catch (error) {
      if (attempt >= MAX_RETRIES || signal?.aborted || isAbortError(error)) throw error;
    }
    if (signal?.aborted) throw abortReason(signal);
    attempt += 1;
    await pause(retryDelayMs(), signal);
  }
  if (result.status < 200 || result.status >= 300) {
    let body: ApiErrorBody = { code: "http_error", message: `Request failed (${result.status})` };
    try {
      const parsed: unknown = JSON.parse(result.text);
      if (
        parsed !== null &&
        typeof parsed === "object" &&
        "code" in parsed &&
        typeof parsed.code === "string" &&
        "message" in parsed &&
        typeof parsed.message === "string"
      ) {
        body = parsed as ApiErrorBody;
      }
    } catch {
      // Plain-text or proxy rejections keep the default ApiErrorBody shape.
    }
    throw new ApiError(result.status, body.code, body.message, body);
  }
  return JSON.parse(result.text) as FileSummary;
}

export async function apiRequest<T>(
  path: string,
  init?: RequestInit,
  options?: TransportOptions,
): Promise<T> {
  const method = init?.method?.toUpperCase() ?? "GET";
  const headers = new Headers(init?.headers);
  if (!headers.has("content-type")) headers.set("content-type", "application/json");
  if (method !== "GET" && method !== "HEAD" && typeof window !== "undefined") {
    headers.set("Origin", window.location.origin);
  }
  // A GET or HEAD reads without side effects, so the transport repeats it by
  // default. A method with side effects only repeats when its caller says the
  // Space dedupes it.
  const retries = (options?.retry ?? (method === "GET" || method === "HEAD")) ? MAX_RETRIES : 0;
  const response = await fetchWithRetry(
    path,
    {
      ...init,
      credentials: "include",
      headers,
    },
    retries,
  );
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

/**
 * Asks the Space to synthesize speech and returns the streaming answer
 * untouched, so the caller reads the audio bytes itself. A refusal becomes an
 * `ApiError` like every other API answer. There is no automatic retry: the
 * audio stream is a POST with side effects and the reader's Stop or next click
 * decides what happens.
 */
export async function synthesizeSpeech(
  body: VoiceSpeechRequest,
  signal?: AbortSignal,
): Promise<Response> {
  const headers = new Headers({ "content-type": "application/json" });
  if (typeof window !== "undefined") headers.set("Origin", window.location.origin);
  const response = await fetch("/api/voice/speech", {
    method: "POST",
    credentials: "include",
    headers,
    body: JSON.stringify(body),
    ...(signal === undefined ? {} : { signal }),
  });
  if (!response.ok) {
    let errorBody: ApiErrorBody = {
      code: "http_error",
      message: `Request failed (${response.status})`,
    };
    try {
      errorBody = (await response.json()) as ApiErrorBody;
    } catch {
      // A refusal without a JSON body still carries its status.
    }
    throw new ApiError(response.status, errorBody.code, errorBody.message, errorBody);
  }
  return response;
}

// One-shot startup prefetches started by the browser entry point while the
// initial catalog and stylesheet chunks finish loading. Each promise is
// consumed at most once by the first matching `api.spaceBootstrap()` /
// `api.me()` call and cleared when `bootApp()` finishes, so retries and direct
// unit tests see standard request semantics.
let prefetchedSpaceBootstrap: Promise<SpaceBootstrap> | null = null;
let prefetchedMe: Promise<Account> | null = null;

export function prefetchSpaceBoot(includeMe: boolean): void {
  if (prefetchedSpaceBootstrap === null) {
    const request = apiRequest<SpaceBootstrap>("/api/space/bootstrap");
    void request.catch(() => {});
    prefetchedSpaceBootstrap = request;
  }
  if (includeMe && prefetchedMe === null) {
    const request = apiRequest<Account>("/api/me");
    void request.catch(() => {});
    prefetchedMe = request;
  }
}

export function clearSpaceBootPrefetch(): void {
  prefetchedSpaceBootstrap = null;
  prefetchedMe = null;
}

export const api = {
  me: () => {
    if (prefetchedMe !== null) {
      const pending = prefetchedMe;
      prefetchedMe = null;
      return pending;
    }
    return apiRequest<Account>("/api/me");
  },
  spaceBootstrap: () => {
    if (prefetchedSpaceBootstrap !== null) {
      const pending = prefetchedSpaceBootstrap;
      prefetchedSpaceBootstrap = null;
      return pending;
    }
    return apiRequest<SpaceBootstrap>("/api/space/bootstrap");
  },
  deploymentConfig: () => apiRequest<DeploymentConfig>("/api/host/config"),
  hostMe: () => apiRequest<HostMe>("/api/host/me"),
  // The external identities this Account linked, oldest first. Linking one is
  // a browser navigation: the answer names the provider URL to hand the
  // browser to.
  identities: () => apiRequest<IdentitiesResponse>("/api/host/identities"),
  // Starts a provider sign-in whose invitation must stay out of every URL.
  // The answer names the provider's address; handing the browser to it is the
  // caller's part, exactly as for a link.
  startExternalSignIn: (request: ExternalSignInRequest) =>
    apiRequest<UrlResponse>(`/api/host/oauth/${encodeURIComponent(request.providerId)}/start`, {
      method: "POST",
      body: JSON.stringify({
        ...(request.returnTo === undefined ? {} : { return_to: request.returnTo }),
        ...(request.invite === undefined ? {} : { invite: request.invite }),
        ...(request.spaceInvite === undefined ? {} : { space_invite: request.spaceInvite }),
      }),
    }),
  linkIdentity: (providerId: string) =>
    apiRequest<UrlResponse>(`/api/host/oauth/${encodeURIComponent(providerId)}/link`, {
      method: "POST",
    }),
  // Finishes a link the provider just proved. The callback cannot check the
  // Session cookie across sites, so it hands the one-time value back to the
  // page that started the link; that same-origin request carries the cookie.
  completeIdentityLink: (token: string) =>
    apiRequest<LinkedIdentityResponse>("/api/host/identities/link/complete", {
      method: "POST",
      body: JSON.stringify({ token }),
    }),
  unlinkIdentity: (id: string) =>
    apiRequestVoid(`/api/host/identities/${encodeURIComponent(id)}`, { method: "DELETE" }),
  // Ends this client's session, or every session of the account, and clears
  // the session cookie the browser holds.
  logout: (all: boolean) =>
    apiRequest<{ signed_out: boolean }>("/api/host/logout", {
      method: "POST",
      body: JSON.stringify({ all }),
    }),
  logoutSpace: () =>
    // The Space requires a JSON body on this POST; an empty object keeps the
    // request valid while ending only this Space Session.
    apiRequestVoid("/api/logout/space", { method: "POST", body: "{}" }),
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
  loginAuthenticator: async (challenge: string, code: string): Promise<HostAccount> => {
    const body = JSON.stringify({ challenge, code });
    try {
      return await apiRequest<HostAccount>("/api/host/login/authenticator", {
        method: "POST",
        body,
      });
    } catch (error) {
      if (error instanceof ApiError && error.status === 404) {
        return apiRequest<HostAccount>("/api/host/login/totp", {
          method: "POST",
          body,
        });
      }
      throw error;
    }
  },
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
  passkeyLoginStart: (identifier?: string) => {
    const trimmed = identifier?.trim() ?? "";
    return apiRequest<PasskeyOptions>("/api/host/passkeys/login/start", {
      method: "POST",
      body: JSON.stringify(trimmed === "" ? {} : { identifier: trimmed }),
    });
  },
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
  sessions: () => apiRequest<Session[]>("/api/host/sessions"),
  revokeSession: (id: string) =>
    apiRequestVoid(`/api/host/sessions/${encodeURIComponent(id)}`, { method: "DELETE" }),
  revokeOtherSessions: () => apiRequestVoid("/api/host/sessions/revoke-others", { method: "POST" }),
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
  // Asks for the Account's email to change. A deployment with email delivery
  // answers `{sent: true, account: null}` and a code goes to the new address; a
  // deployment without it changes the address at once and answers the updated
  // Account with `sent: false`.
  requestEmailChange: (body: { email: string; password?: string; authenticator?: string }) =>
    apiRequest<EmailChangeResponse>("/api/host/email/change/request", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  // Spends the code sent to the new address. The Space may answer 202 with
  // `{notification: "pending"}` when ending the other Sessions is still in
  // flight, so callers refresh the identity instead of reading the body.
  confirmEmailChange: (body: { email: string; code: string }) =>
    apiRequest<HostAccount | { notification: "pending" }>("/api/host/email/change/confirm", {
      method: "POST",
      body: JSON.stringify({ email: body.email, code: body.code }),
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
    apiRequest<UrlResponse>("/api/host/space-invitations/accept", {
      method: "POST",
      body: JSON.stringify({ token, ...(displayName ? { display_name: displayName } : {}) }),
    }),
  // Hands one live invitation to the Neha desktop app through a single-use
  // code. The invitation itself never enters the link.
  desktopHandoff: (token: string) =>
    apiRequest<{ code: string; expires_in: number }>(
      "/api/host/space-invitations/desktop-handoff",
      {
        method: "POST",
        body: JSON.stringify({ token }),
      },
    ),
  spaceMembers: () => apiRequest<SpaceMember[]>("/api/space/members"),
  renameSpace: (name: string) =>
    apiRequest<{ name: string }>("/api/space/name", {
      method: "PATCH",
      body: JSON.stringify({ name }),
    }),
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
  spaceInvitations: () => apiRequest<SpaceInvitation[]>("/api/space/invitations"),
  createSpaceInvitation: (
    label: string,
    requestId: string,
    maxUses?: number,
    recipient?: string,
    landing?: { kind: string; id: string },
  ) => {
    // The note is optional: a blank note leaves the label off the request
    // instead of sending an empty value the Space refuses.
    const note = label.trim();
    return apiRequest<CreatedSpaceInvitation>("/api/space/invitations", {
      method: "POST",
      body: JSON.stringify({
        ...(note === "" ? {} : { label: note }),
        request_id: requestId,
        ...(maxUses !== undefined ? { max_uses: maxUses } : {}),
        ...(recipient !== undefined ? { recipient } : {}),
        ...(landing !== undefined ? { landing_kind: landing.kind, landing_id: landing.id } : {}),
      }),
    });
  },
  spaceInvitationStatus: (id: string) =>
    apiRequest<SpaceInvitation>(`/api/space/invitations/${encodeURIComponent(id)}`),
  spaceInvitationUrl: (id: string) =>
    apiRequest<SpaceInvitationUrl>(`/api/space/invitations/${encodeURIComponent(id)}/url`),
  revokeSpaceInvitation: (id: string) =>
    apiRequestVoid(`/api/space/invitations/${encodeURIComponent(id)}/revoke`, {
      method: "POST",
    }),
  // Browser connect: a phone starts a request and polls it until a signed-in
  // computer approves it. The server sets the binding cookie on start and the
  // Session cookie on approval, so the browser never handles either token.
  connectStart: (pair?: string | null) =>
    apiRequest<BrowserConnectStarted>("/api/host/connect/start", {
      method: "POST",
      body: JSON.stringify({ pair: pair ?? null }),
    }),
  connectPoll: (device: string) =>
    apiRequest<BrowserConnectPolled>(`/api/host/connect/${encodeURIComponent(device)}/poll`, {
      method: "POST",
    }),
  // The signed-in computer's half: one QR link, then its state while a phone
  // waits for a decision.
  connectPair: () => apiRequest<ConnectPairResponse>("/api/host/connect/pair", { method: "POST" }),
  // A short-lived self-hosted direct code. Unavailable unless the deployment
  // runs `--direct`; the caller may ignore that failure and keep the web flow.
  directPair: (computerPair = false) =>
    apiRequest<DirectPairResponse>("/api/host/direct/pair", {
      method: "POST",
      body: JSON.stringify({ computer_pair: computerPair }),
    }),
  // Whether a device redeemed a direct code. The opaque id answers only the
  // session that minted it; any other reader, and a code the Space forgot,
  // is a 404 the caller reads as expired.
  directPairState: (pairId: string) =>
    apiRequest<DirectPairState>(`/api/host/direct/pair/${encodeURIComponent(pairId)}`),
  connectPairState: (nonce: string) =>
    apiRequest<ConnectPairState>(`/api/host/connect/pair/${encodeURIComponent(nonce)}`),
  devicePreview: (code: string) =>
    apiRequest<DevicePreview>("/api/host/devices/preview", {
      method: "POST",
      body: JSON.stringify({ code }),
    }),
  deviceApprove: (code: string) =>
    apiRequest<DeviceApprovalResponse>("/api/host/devices/approve", {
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
    options?: UploadFileOptions,
  ): Promise<FileSummary> => {
    const path = `/api/chats/${encodeURIComponent(chat)}/files?${new URLSearchParams({ name, media_type: mediaType })}`;
    if (options?.onProgress !== undefined && typeof XMLHttpRequest !== "undefined") {
      return uploadFileWithProgress(path, file, mediaType, options);
    }
    return apiRequest<FileSummary>(
      path,
      {
        method: "POST",
        body: file,
        headers: { "content-type": mediaType },
        ...(options?.signal === undefined ? {} : { signal: options.signal }),
      },
      // The Space records an upload by (sha256, name, media_type), so repeating
      // one is safe even though the method is POST.
      { retry: true },
    );
  },
  // The Space resolves which speech-to-text Models this reader can use. The
  // answer is never cached: availability changes as Providers connect or
  // disconnect in Settings.
  voiceConfig: () => apiRequest<VoiceConfig>("/api/voice/config"),
  // The recording bytes are the body; polish, duration, and the optional
  // Provider/Model/Chat rides in the query. There is no automatic retry: a
  // failed attempt keeps its Blob so the reader's Retry re-sends it once.
  transcribeAudio: (blob: Blob, options: VoiceTranscribeOptions) => {
    const query = new URLSearchParams();
    query.set("polish", options.polish ? "true" : "false");
    query.set("duration_ms", String(Math.max(0, Math.round(options.durationMs))));
    if (options.provider !== undefined && options.provider !== "") {
      query.set("provider", options.provider);
    }
    if (options.model !== undefined && options.model !== "") {
      query.set("model", options.model);
    }
    if (options.chat !== undefined && options.chat !== "") {
      query.set("chat", options.chat);
    }
    return apiRequest<VoiceTranscribeResult>(`/api/voice/transcribe?${query.toString()}`, {
      method: "POST",
      body: blob,
      headers: { "content-type": blob.type || "audio/webm" },
      ...(options.signal === undefined ? {} : { signal: options.signal }),
    });
  },
  // The audio bytes are the body of the streaming answer; the player reads
  // them, so the transport returns the Response without consuming it.
  synthesizeSpeech,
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
  // The signed-in User's Chat channels. The Space reads and writes only their
  // own connection; the bot token never crosses this boundary.
  channels: () => apiRequest<ChannelsResponse>("/api/channels"),
  startChannelAuth: (body: { target_bot_id?: string } = {}) =>
    apiRequest<ChannelAuthStarted>("/api/channels/weixin/auth/start", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  pollChannelAuth: (authId: string) =>
    apiRequest<ChannelAuthPoll>(`/api/channels/weixin/auth/${encodeURIComponent(authId)}`),
  startTelegramAuth: (body: { bot_token: string; target_bot_id?: string }) =>
    apiRequest<TelegramAuthStarted>("/api/channels/telegram/auth/start", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  pollTelegramAuth: (authId: string) =>
    apiRequest<ChannelAuthPoll>(`/api/channels/telegram/auth/${encodeURIComponent(authId)}`),
  patchChannel: (
    kind: string,
    body: { target_bot_id?: string; sync_mode?: ChannelSyncMode; follow_primary?: boolean },
  ) =>
    apiRequest<ChannelSummary>(`/api/channels/${encodeURIComponent(kind)}`, {
      method: "PATCH",
      body: JSON.stringify(body),
    }),
  disconnectChannel: (kind: string) =>
    apiRequestVoid(`/api/channels/${encodeURIComponent(kind)}`, { method: "DELETE" }),
  setMyLocale: (locale: "en-US" | "zh-CN") =>
    apiRequest<{ locale: "en-US" | "zh-CN" }>("/api/me/locale", {
      method: "PUT",
      body: JSON.stringify({ locale }),
    }),
  // One-way pairing: a signed-in User mints a ten-minute token here, and the
  // machine that redeems it becomes a Local Computer without a second approval.
  // The answer carries the token once; the Space keeps only its digest.
  createComputerPairToken: () =>
    apiRequest<ComputerPairToken>("/api/computers/pair-token", {
      method: "POST",
      body: JSON.stringify({}),
    }),
  // Upgrading an SSH Computer: the confirmation is part of the request body,
  // and the Space runs the work in the background while the client polls the
  // job it answers.
  startSshUpgrade: (computer: string, request: SshUpgradeRequest) =>
    apiRequest<SshUpgradeStarted>(`/api/computers/${encodeURIComponent(computer)}/ssh-upgrade`, {
      method: "POST",
      body: JSON.stringify(request),
    }),
  sshUpgradeJob: (computer: string, job: string) =>
    apiRequest<SshUpgradeJob>(
      `/api/computers/${encodeURIComponent(computer)}/ssh-upgrade/${encodeURIComponent(job)}`,
    ),
};

// Space policy fields the Space-origin bootstrap may carry while an older
// Control Plane config answer omits them.
export type DeploymentPolicy = {
  allow_private_endpoints?: boolean;
  direct_invitations?: boolean;
  /** The installers the Deployment distributes; absent on a SingleOrigin answer. */
  client_downloads?: DeploymentConfig["client_downloads"];
  /** Whether the Operator turned every native download off. */
  client_downloads_disabled?: DeploymentConfig["client_downloads_disabled"];
};

/**
 * Resolves the effective Deployment configuration for one Space from its own
 * bootstrap or the Control Plane config.
 */
export async function resolveDeployment(
  space: SpaceSettings,
): Promise<DeploymentConfig & DeploymentPolicy> {
  let bootstrap: SpaceBootstrap | null = null;
  try {
    bootstrap = await api.spaceBootstrap();
  } catch (reason) {
    if (!(reason instanceof ApiError) || (reason.status !== 404 && reason.status !== 503)) {
      throw reason;
    }
  }
  if (bootstrap !== null && bootstrap.address_mode === "subdomain") {
    const derived = deploymentFromSpaceBootstrap(bootstrap, location.origin);
    return space.space_name ? { ...derived, space_name: space.space_name } : derived;
  }
  const bootstrapPolicy = bootstrap as (SpaceBootstrap & DeploymentPolicy) | null;
  const config = await api.deploymentConfig();
  // The SingleOrigin host answer predates these Space policy fields; the
  // bootstrap read above is the one that carries their effective values.
  const policy: DeploymentPolicy = {};
  if (bootstrapPolicy?.allow_private_endpoints !== undefined) {
    policy.allow_private_endpoints = bootstrapPolicy.allow_private_endpoints;
  }
  if (bootstrapPolicy?.direct_invitations !== undefined) {
    policy.direct_invitations = bootstrapPolicy.direct_invitations;
  }
  // A Space bootstrap carries the distribution plan; the root-domain config
  // answer may omit it on a deployment that also serves a Console.
  const bootstrapDownloads = (bootstrap as SpaceBootstrap | null)?.client_downloads;
  if (bootstrapDownloads !== undefined) {
    policy.client_downloads = bootstrapDownloads;
  }
  const bootstrapDownloadsDisabled = (bootstrap as SpaceBootstrap | null)
    ?.client_downloads_disabled;
  if (bootstrapDownloadsDisabled !== undefined) {
    policy.client_downloads_disabled = bootstrapDownloadsDisabled;
  }
  const resolved = Object.keys(policy).length === 0 ? config : { ...config, ...policy };
  // The Space's own settings answer names it even when the deployment config
  // came from a host that did not repeat the name.
  return space.space_name ? { ...resolved, space_name: space.space_name } : resolved;
}
