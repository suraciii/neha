import type {
  ChannelAuthPoll,
  ChannelAuthStarted,
  ChannelSummary,
  ChannelsResponse,
  TelegramAuthStarted,
} from "@/generated/channel";
import type { SpaceSettings } from "@/generated/commands";
import { hostEndpoints, spaceEndpoints } from "@/generated/endpoints";
import type { ErrorCode } from "@/generated/error";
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
  HostErrorCode,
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
import type { VoiceConfig, VoiceSpeechRequest, VoiceTranscribeResult } from "@/generated/voice";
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
export type {
  VoiceClientFrame,
  VoiceConfig,
  VoiceModelOption,
  VoiceRoleConfig,
  VoiceServerFrame,
  VoiceSpeechRequest,
  VoiceTranscribeResult,
} from "@/generated/voice";

/**
 * A passkey as an older Space may answer it: the name, the current-session
 * mark, and the session count may be absent, and Settings falls back to its
 * generic row.
 */
export type PasskeyView = Omit<WirePasskeyView, "name" | "currentSession" | "sessionCount"> &
  Partial<Pick<WirePasskeyView, "name" | "currentSession" | "sessionCount">>;

/**
 * Known HTTP error codes from either the Space or Control Plane, client-side
 * HTTP fallbacks, and an open string fallback for unknown future server codes.
 */
export type ApiErrorCode =
  ErrorCode | HostErrorCode | "http_error" | "invalid_response" | (string & {});

export class ApiError extends Error {
  readonly status: number;
  readonly code: ApiErrorCode;
  readonly body: unknown;

  constructor(status: number, code: ApiErrorCode, message: string, body: unknown = null) {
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

// The client-side options for POST /api/voice/transcribe: the query fields the
// Space reads beside the recorded body.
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
  /**
   * Per-attempt timeout. Omitted uses the ordinary 15-second default; `null`
   * leaves the request without a fixed total timeout (for file uploads, whose
   * progress path owns its own idle timeout instead).
   */
  timeoutMs?: number | null;
}

/** A Boot read must answer quickly so an unreachable Space reaches Offline. */
export const BOOT_REQUEST_TIMEOUT_MS = 8_000;
/** An ordinary request is bounded so a stalled connection cannot hang forever. */
export const REQUEST_TIMEOUT_MS = 15_000;
/** A file upload may take as long as it makes progress; this is the quiet gap that fails it. */
export const UPLOAD_IDLE_TIMEOUT_MS = 30_000;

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

interface AttemptSignal {
  signal: AbortSignal | undefined;
  timedOut: () => boolean;
  cleanup: () => void;
}

// One attempt's signal: the caller's signal and this attempt's timeout combined,
// so a slow attempt aborts without cancelling the caller's own work.
function attemptSignal(
  caller: AbortSignal | null | undefined,
  timeoutMs: number | null,
): AttemptSignal {
  if (timeoutMs === null) {
    return { signal: caller ?? undefined, timedOut: () => false, cleanup: () => {} };
  }
  if (caller?.aborted) {
    return { signal: caller, timedOut: () => false, cleanup: () => {} };
  }
  const controller = new AbortController();
  let timedOut = false;
  const onAbort = () => controller.abort(abortReason(caller as AbortSignal));
  caller?.addEventListener("abort", onAbort, { once: true });
  const timer = setTimeout(() => {
    timedOut = true;
    controller.abort(new DOMException("The request timed out.", "TimeoutError"));
  }, timeoutMs);
  return {
    signal: controller.signal,
    timedOut: () => timedOut,
    cleanup: () => {
      clearTimeout(timer);
      caller?.removeEventListener("abort", onAbort);
    },
  };
}

/**
 * Fetches, repeating a request the Space can safely answer twice when a
 * handoff status or a network failure interrupts it. Each attempt has its own
 * timeout combined with the caller's signal; the timeout stays active while
 * the caller consumes the response body and is released by its cleanup.
 */
async function fetchWithRetry(
  path: string,
  init: RequestInit,
  retries: number,
  timeoutMs: number | null,
): Promise<{ response: Response; cleanup: () => void }> {
  const caller = init.signal;
  for (let attempt = 0; ; attempt += 1) {
    if (caller?.aborted) throw abortReason(caller);
    const gate = attemptSignal(caller, timeoutMs);
    let response: Response;
    try {
      response = await fetch(path, { ...init, signal: gate.signal });
    } catch (error) {
      gate.cleanup();
      // A cancelled or timed-out request is the caller's decision, not a handoff.
      if (attempt >= retries || caller?.aborted || gate.timedOut() || isAbortError(error)) {
        throw error;
      }
      await pause(retryDelayMs(), caller);
      continue;
    }
    if (attempt < retries && RETRYABLE_STATUS.has(response.status)) {
      // Release the discarded handoff response body before retrying or failing.
      void response.body?.cancel().catch(() => undefined);
      gate.cleanup();
      if (caller?.aborted) throw abortReason(caller);
      await pause(retryDelayMs(), caller);
      continue;
    }
    return { response, cleanup: gate.cleanup };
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
    let idleTimer: ReturnType<typeof setTimeout> | null = null;
    let timedOut = false;
    const clearIdle = () => {
      if (idleTimer !== null) {
        clearTimeout(idleTimer);
        idleTimer = null;
      }
    };
    const resetIdle = () => {
      clearIdle();
      idleTimer = setTimeout(() => {
        idleTimer = null;
        timedOut = true;
        xhr.abort();
      }, UPLOAD_IDLE_TIMEOUT_MS);
    };
    const cleanup = () => {
      clearIdle();
      signal?.removeEventListener("abort", onAbort);
    };
    const onAbort = () => {
      xhr.abort();
      cleanup();
      reject(abortReason(signal as AbortSignal));
    };
    signal?.addEventListener("abort", onAbort, { once: true });
    resetIdle();
    xhr.upload.addEventListener("progress", (event) => {
      resetIdle();
      const total = event.lengthComputable && event.total > 0 ? event.total : file.size;
      if (total > 0) {
        options.onProgress?.({ loaded: Math.min(event.loaded, total), total });
      }
    });
    xhr.addEventListener("progress", resetIdle);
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
        timedOut
          ? new DOMException("The upload timed out.", "TimeoutError")
          : signal?.aborted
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
  const timeoutMs = options?.timeoutMs === undefined ? REQUEST_TIMEOUT_MS : options.timeoutMs;
  const { response, cleanup } = await fetchWithRetry(
    path,
    {
      ...init,
      credentials: "include",
      headers,
    },
    retries,
    timeoutMs,
  );
  try {
    if (!response.ok) {
      let body: ApiErrorBody = {
        code: "http_error",
        message: `Request failed (${response.status})`,
      };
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
  } finally {
    cleanup();
  }
}

export async function apiRequestVoid(path: string, init?: RequestInit): Promise<void> {
  const method = init?.method?.toUpperCase() ?? "GET";
  const headers = new Headers(init?.headers);
  if (!headers.has("content-type")) headers.set("content-type", "application/json");
  if (method !== "GET" && method !== "HEAD" && typeof window !== "undefined") {
    headers.set("Origin", window.location.origin);
  }
  const { response, cleanup } = await fetchWithRetry(
    path,
    {
      ...init,
      credentials: "include",
      headers,
    },
    0,
    REQUEST_TIMEOUT_MS,
  );
  try {
    if (!response.ok) {
      let body: ApiErrorBody = {
        code: "http_error",
        message: `Request failed (${response.status})`,
      };
      try {
        body = (await response.json()) as ApiErrorBody;
      } catch {
        // A refusal without a body still carries its status.
      }
      throw new ApiError(response.status, body.code, body.message, body);
    }
  } finally {
    cleanup();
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
  const response = await fetch(spaceEndpoints.voiceSpeech, {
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
    const request = apiRequest<SpaceBootstrap>(spaceEndpoints.spaceBootstrap, undefined, {
      timeoutMs: BOOT_REQUEST_TIMEOUT_MS,
    });
    void request.catch(() => {});
    prefetchedSpaceBootstrap = request;
  }
  if (includeMe && prefetchedMe === null) {
    const request = apiRequest<Account>(spaceEndpoints.me, undefined, {
      timeoutMs: BOOT_REQUEST_TIMEOUT_MS,
    });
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
    return apiRequest<Account>(spaceEndpoints.me, undefined, {
      timeoutMs: BOOT_REQUEST_TIMEOUT_MS,
    });
  },
  spaceBootstrap: () => {
    if (prefetchedSpaceBootstrap !== null) {
      const pending = prefetchedSpaceBootstrap;
      prefetchedSpaceBootstrap = null;
      return pending;
    }
    return apiRequest<SpaceBootstrap>(spaceEndpoints.spaceBootstrap, undefined, {
      timeoutMs: BOOT_REQUEST_TIMEOUT_MS,
    });
  },
  deploymentConfig: () =>
    apiRequest<DeploymentConfig>(hostEndpoints.config, undefined, {
      timeoutMs: BOOT_REQUEST_TIMEOUT_MS,
    }),
  hostMe: () => apiRequest<HostMe>(hostEndpoints.me),
  // The external identities this Account linked, oldest first. Linking one is
  // a browser navigation: the answer names the provider URL to hand the
  // browser to.
  identities: () => apiRequest<IdentitiesResponse>(hostEndpoints.identities),
  // Starts a provider sign-in whose invitation must stay out of every URL.
  // The answer names the provider's address; handing the browser to it is the
  // caller's part, exactly as for a link.
  startExternalSignIn: (request: ExternalSignInRequest) =>
    apiRequest<UrlResponse>(hostEndpoints.oauthByProviderStart(request.providerId), {
      method: "POST",
      body: JSON.stringify({
        ...(request.returnTo === undefined ? {} : { return_to: request.returnTo }),
        ...(request.invite === undefined ? {} : { invite: request.invite }),
        ...(request.spaceInvite === undefined ? {} : { space_invite: request.spaceInvite }),
      }),
    }),
  linkIdentity: (providerId: string) =>
    apiRequest<UrlResponse>(hostEndpoints.oauthByProviderLink(providerId), {
      method: "POST",
    }),
  // Finishes a link the provider just proved. The callback cannot check the
  // Session cookie across sites, so it hands the one-time value back to the
  // page that started the link; that same-origin request carries the cookie.
  completeIdentityLink: (token: string) =>
    apiRequest<LinkedIdentityResponse>(hostEndpoints.identitiesLinkComplete, {
      method: "POST",
      body: JSON.stringify({ token }),
    }),
  unlinkIdentity: (id: string) =>
    apiRequestVoid(hostEndpoints.identitiesById(id), { method: "DELETE" }),
  // Ends this client's session, or every session of the account, and clears
  // the session cookie the browser holds.
  logout: (all: boolean) =>
    apiRequest<{ signed_out: boolean }>(hostEndpoints.logout, {
      method: "POST",
      body: JSON.stringify({ all }),
    }),
  logoutSpace: () =>
    // The Space requires a JSON body on this POST; an empty object keeps the
    // request valid while ending only this Space Session.
    apiRequestVoid(spaceEndpoints.logoutSpace, { method: "POST", body: "{}" }),
  setup: (body: { token: string; username?: string; email?: string; password: string }) =>
    apiRequest<HostAccount | LoginChallenge>(hostEndpoints.setup, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  login: (identifier: string, password: string): Promise<LoginResult> =>
    apiRequest<LoginResult>(hostEndpoints.login, {
      method: "POST",
      body: JSON.stringify({ identifier, password }),
    }),
  loginAuthenticator: async (challenge: string, code: string): Promise<HostAccount> => {
    const body = JSON.stringify({ challenge, code });
    try {
      return await apiRequest<HostAccount>(hostEndpoints.loginAuthenticator, {
        method: "POST",
        body,
      });
    } catch (error) {
      if (error instanceof ApiError && error.status === 404) {
        return apiRequest<HostAccount>(hostEndpoints.loginTotp, {
          method: "POST",
          body,
        });
      }
      throw error;
    }
  },
  requestLoginCode: (email: string) =>
    apiRequest<{ sent: boolean }>(hostEndpoints.loginCodeRequest, {
      method: "POST",
      body: JSON.stringify({ email }),
    }),
  verifyLoginCode: (email: string, code: string, displayName?: string): Promise<EmailOtpResult> =>
    apiRequest<EmailOtpResult>(hostEndpoints.loginCodeVerify, {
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
    apiRequest<OpenRegisterResult>(hostEndpoints.register, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  passkeys: () => apiRequest<PasskeyView[]>(hostEndpoints.passkeys),
  removePasskey: (id: string) =>
    apiRequestVoid(hostEndpoints.passkeysById(id), { method: "DELETE" }),
  renamePasskey: (id: string, name: string) =>
    apiRequestVoid(hostEndpoints.passkeysById(id), {
      method: "PATCH",
      body: JSON.stringify({ name }),
    }),
  passkeyRegisterStart: () =>
    apiRequest<PasskeyOptions>(hostEndpoints.passkeysRegisterStart, { method: "POST" }),
  passkeyRegisterFinish: (challenge: string, credential: unknown, name?: string) =>
    apiRequest<PasskeyView>(hostEndpoints.passkeysRegisterFinish, {
      method: "POST",
      body: JSON.stringify({ challenge, credential, ...(name === undefined ? {} : { name }) }),
    }),
  passkeyLoginStart: (identifier?: string) => {
    const trimmed = identifier?.trim() ?? "";
    return apiRequest<PasskeyOptions>(hostEndpoints.passkeysLoginStart, {
      method: "POST",
      body: JSON.stringify(trimmed === "" ? {} : { identifier: trimmed }),
    });
  },
  passkeyLoginFinish: (challenge: string, credential: unknown) =>
    apiRequest<HostAccount>(hostEndpoints.passkeysLoginFinish, {
      method: "POST",
      body: JSON.stringify({ challenge, credential }),
    }),
  authenticatorStart: () =>
    apiRequest<AuthenticatorSetup>(hostEndpoints.authenticatorStart, { method: "POST" }),
  authenticatorConfirm: (code: string) =>
    apiRequestVoid(hostEndpoints.authenticatorConfirm, {
      method: "POST",
      body: JSON.stringify({ code }),
    }),
  authenticatorRemove: (code: string) =>
    apiRequestVoid(hostEndpoints.authenticatorRemove, {
      method: "POST",
      body: JSON.stringify({ code }),
    }),
  sessions: () => apiRequest<Session[]>(hostEndpoints.sessions),
  revokeSession: (id: string) =>
    apiRequestVoid(hostEndpoints.sessionsById(id), { method: "DELETE" }),
  revokeOtherSessions: () => apiRequestVoid(hostEndpoints.sessionsRevokeOthers, { method: "POST" }),
  changePassword: (current: string, next: string) =>
    apiRequestVoid(hostEndpoints.passwordChange, {
      method: "POST",
      body: JSON.stringify({ current, new: next }),
    }),
  requestPasswordReset: (email: string) =>
    apiRequest<{ sent: boolean }>(hostEndpoints.passwordRequest, {
      method: "POST",
      body: JSON.stringify({ email }),
    }),
  resetPassword: (email: string, code: string, password: string) =>
    apiRequestVoid(hostEndpoints.passwordReset, {
      method: "POST",
      body: JSON.stringify({ email, code, password }),
    }),
  requestEmailVerification: () =>
    apiRequest<{ sent: boolean }>(hostEndpoints.emailVerifyRequest, { method: "POST" }),
  verifyEmail: (code: string) =>
    apiRequest<HostAccount>(hostEndpoints.emailVerify, {
      method: "POST",
      body: JSON.stringify({ code }),
    }),
  // Asks for the Account's email to change. A deployment with email delivery
  // answers `{sent: true, account: null}` and a code goes to the new address; a
  // deployment without it changes the address at once and answers the updated
  // Account with `sent: false`.
  requestEmailChange: (body: { email: string; password?: string; authenticator?: string }) =>
    apiRequest<EmailChangeResponse>(hostEndpoints.emailChangeRequest, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  // Spends the code sent to the new address. The Space may answer 202 with
  // `{notification: "pending"}` when ending the other Sessions is still in
  // flight, so callers refresh the identity instead of reading the body.
  confirmEmailChange: (body: { email: string; code: string }) =>
    apiRequest<HostAccount | { notification: "pending" }>(hostEndpoints.emailChangeConfirm, {
      method: "POST",
      body: JSON.stringify({ email: body.email, code: body.code }),
    }),
  spaceInvitationLookup: (token: string) =>
    apiRequest<SpaceInvitationLookup>(hostEndpoints.spaceInvitationsLookup, {
      method: "POST",
      body: JSON.stringify({ token }),
    }),
  verifySpaceInvitation: (token: string, email: string) =>
    apiRequest<{ verification_required: boolean }>(hostEndpoints.spaceInvitationsVerify, {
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
    apiRequest<SpaceInvitationRegistration>(hostEndpoints.spaceInvitationsRegister, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  acceptSpaceInvitation: (token: string, displayName?: string) =>
    apiRequest<UrlResponse>(hostEndpoints.spaceInvitationsAccept, {
      method: "POST",
      body: JSON.stringify({ token, ...(displayName ? { display_name: displayName } : {}) }),
    }),
  // Hands one live invitation to the Neha desktop app through a single-use
  // code. The invitation itself never enters the link.
  desktopHandoff: (token: string) =>
    apiRequest<{ code: string; expires_in: number }>(hostEndpoints.spaceInvitationsDesktopHandoff, {
      method: "POST",
      body: JSON.stringify({ token }),
    }),
  spaceMembers: () => apiRequest<SpaceMember[]>(spaceEndpoints.spaceMembers),
  renameSpace: (name: string) =>
    apiRequest<{ name: string }>(spaceEndpoints.spaceName, {
      method: "PATCH",
      body: JSON.stringify({ name }),
    }),
  memberRemoveImpact: (localUserId: string) =>
    apiRequest<DepartureImpact>(spaceEndpoints.spaceMembersByLocalUserIdRemoveImpact(localUserId), {
      method: "POST",
    }),
  removeMember: (localUserId: string) =>
    apiRequestVoid(spaceEndpoints.spaceMembersByLocalUserIdRemove(localUserId), {
      method: "POST",
    }),
  leaveImpact: () =>
    apiRequest<DepartureImpact>(spaceEndpoints.spaceLeaveImpact, { method: "POST" }),
  leaveSpace: () => apiRequestVoid(spaceEndpoints.spaceLeave, { method: "POST" }),
  spaceInvitations: () => apiRequest<SpaceInvitation[]>(spaceEndpoints.spaceInvitations),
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
    return apiRequest<CreatedSpaceInvitation>(spaceEndpoints.spaceInvitations, {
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
    apiRequest<SpaceInvitation>(spaceEndpoints.spaceInvitationsByInvitationId(id)),
  spaceInvitationUrl: (id: string) =>
    apiRequest<SpaceInvitationUrl>(spaceEndpoints.spaceInvitationsByInvitationIdUrl(id)),
  revokeSpaceInvitation: (id: string) =>
    apiRequestVoid(spaceEndpoints.spaceInvitationsByInvitationIdRevoke(id), {
      method: "POST",
    }),
  // Browser connect: a phone starts a request and polls it until a signed-in
  // computer approves it. The server sets the binding cookie on start and the
  // Session cookie on approval, so the browser never handles either token.
  connectStart: (pair?: string | null) =>
    apiRequest<BrowserConnectStarted>(hostEndpoints.connectStart, {
      method: "POST",
      body: JSON.stringify({ pair: pair ?? null }),
    }),
  connectPoll: (device: string) =>
    apiRequest<BrowserConnectPolled>(hostEndpoints.connectByDevicePoll(device), {
      method: "POST",
    }),
  // The signed-in computer's half: one QR link, then its state while a phone
  // waits for a decision.
  connectPair: () => apiRequest<ConnectPairResponse>(hostEndpoints.connectPair, { method: "POST" }),
  // A short-lived self-hosted direct code. Unavailable unless the deployment
  // runs `--direct`; the caller may ignore that failure and keep the web flow.
  directPair: (computerPair = false) =>
    apiRequest<DirectPairResponse>(hostEndpoints.directPair, {
      method: "POST",
      body: JSON.stringify({ computer_pair: computerPair }),
    }),
  // Whether a device redeemed a direct code. The opaque id answers only the
  // session that minted it; any other reader, and a code the Space forgot,
  // is a 404 the caller reads as expired.
  directPairState: (pairId: string) =>
    apiRequest<DirectPairState>(hostEndpoints.directPairByPairId(pairId)),
  connectPairState: (nonce: string) =>
    apiRequest<ConnectPairState>(hostEndpoints.connectPairByNonce(nonce)),
  devicePreview: (code: string) =>
    apiRequest<DevicePreview>(hostEndpoints.devicesPreview, {
      method: "POST",
      body: JSON.stringify({ code }),
    }),
  deviceApprove: (code: string) =>
    apiRequest<DeviceApprovalResponse>(hostEndpoints.devicesApprove, {
      method: "POST",
      body: JSON.stringify({ code }),
    }),
  deviceDeny: (code: string) =>
    apiRequestVoid(hostEndpoints.devicesDeny, {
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
    const path = `${spaceEndpoints.chatsByChatFiles(chat)}?${new URLSearchParams({ name, media_type: mediaType })}`;
    if (typeof XMLHttpRequest !== "undefined") {
      return uploadFileWithProgress(path, file, mediaType, options ?? {});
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
      // one is safe even though the method is POST. A file upload is not bound
      // by the ordinary 15-second request timeout: the progress path above owns
      // the idle-progress timeout, and a large file may legitimately take long.
      { retry: true, timeoutMs: null },
    );
  },
  // The Space resolves which speech-to-text Models this reader can use. The
  // answer is never cached: availability changes as Providers connect or
  // disconnect in Settings.
  voiceConfig: () => apiRequest<VoiceConfig>(spaceEndpoints.voiceConfig),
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
    return apiRequest<VoiceTranscribeResult>(
      `${spaceEndpoints.voiceTranscribe}?${query.toString()}`,
      {
        method: "POST",
        body: blob,
        headers: { "content-type": blob.type || "audio/webm" },
        ...(options.signal === undefined ? {} : { signal: options.signal }),
      },
    );
  },
  // The audio bytes are the body of the streaming answer; the player reads
  // them, so the transport returns the Response without consuming it.
  synthesizeSpeech,
  pushStatus: () => apiRequest<PushStatus>(spaceEndpoints.push),
  subscribePush: (body: PushSubscriptionBody) =>
    apiRequest<{ subscribed: boolean }>(spaceEndpoints.pushSubscriptions, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  unsubscribePush: (endpoint: string) =>
    apiRequest<{ subscribed: boolean }>(spaceEndpoints.pushSubscriptions, {
      method: "DELETE",
      body: JSON.stringify({ endpoint }),
    }),
  // The signed-in User's Chat channels. The Space reads and writes only their
  // own connection; the bot token never crosses this boundary.
  channels: () => apiRequest<ChannelsResponse>(spaceEndpoints.channels),
  startChannelAuth: (body: { target_bot_id?: string } = {}) =>
    apiRequest<ChannelAuthStarted>(spaceEndpoints.channelsWeixinAuthStart, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  pollChannelAuth: (authId: string) =>
    apiRequest<ChannelAuthPoll>(spaceEndpoints.channelsWeixinAuthByAuth(authId)),
  startTelegramAuth: (body: { bot_token: string; target_bot_id?: string }) =>
    apiRequest<TelegramAuthStarted>(spaceEndpoints.channelsTelegramAuthStart, {
      method: "POST",
      body: JSON.stringify(body),
    }),
  pollTelegramAuth: (authId: string) =>
    apiRequest<ChannelAuthPoll>(spaceEndpoints.channelsTelegramAuthByAuth(authId)),
  patchChannel: (
    kind: string,
    body: { target_bot_id?: string; sync_mode?: ChannelSyncMode; follow_primary?: boolean },
  ) =>
    apiRequest<ChannelSummary>(spaceEndpoints.channelsByKind(kind), {
      method: "PATCH",
      body: JSON.stringify(body),
    }),
  disconnectChannel: (kind: string) =>
    apiRequestVoid(spaceEndpoints.channelsByKind(kind), { method: "DELETE" }),
  setMyLocale: (locale: "en-US" | "zh-CN") =>
    apiRequest<{ locale: "en-US" | "zh-CN" }>(spaceEndpoints.meLocale, {
      method: "PUT",
      body: JSON.stringify({ locale }),
    }),
  // One-way pairing: a signed-in User mints a ten-minute token here, and the
  // machine that redeems it becomes a Local Computer without a second approval.
  // The answer carries the token once; the Space keeps only its digest.
  createComputerPairToken: () =>
    apiRequest<ComputerPairToken>(spaceEndpoints.computersPairToken, {
      method: "POST",
      body: JSON.stringify({}),
    }),
  // Upgrading an SSH Computer: the confirmation is part of the request body,
  // and the Space runs the work in the background while the client polls the
  // job it answers.
  startSshUpgrade: (computer: string, request: SshUpgradeRequest) =>
    apiRequest<SshUpgradeStarted>(spaceEndpoints.computersByComputerSshUpgrade(computer), {
      method: "POST",
      body: JSON.stringify(request),
    }),
  sshUpgradeJob: (computer: string, job: string) =>
    apiRequest<SshUpgradeJob>(spaceEndpoints.computersByComputerSshUpgradeByJob(computer, job)),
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
