import type { Account, ApiErrorBody, FileSummary, PushStatus, PushSubscriptionBody } from "../wire";

export class ApiError extends Error {
  readonly status: number;
  readonly code: string;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.code = code;
  }
}

/** Step one of a sign-in for an account with an Authenticator. */
export interface LoginChallenge {
  mfa_required: true;
  challenge: string;
}

export type LoginResult = Account | LoginChallenge;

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

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch(path, {
    credentials: "same-origin",
    headers: { "content-type": "application/json", ...(init?.headers ?? {}) },
    ...init,
  });
  if (!response.ok) {
    let body: ApiErrorBody = { code: "http_error", message: `Request failed (${response.status})` };
    try {
      body = (await response.json()) as ApiErrorBody;
    } catch {
      // The auth endpoints can answer with a plain-text rejection.
    }
    throw new ApiError(response.status, body.code, body.message);
  }
  return (await response.json()) as T;
}

async function requestVoid(path: string, init?: RequestInit): Promise<void> {
  const response = await fetch(path, {
    credentials: "same-origin",
    headers: { "content-type": "application/json", ...(init?.headers ?? {}) },
    ...init,
  });
  if (!response.ok) {
    let body: ApiErrorBody = { code: "http_error", message: `Request failed (${response.status})` };
    try {
      body = (await response.json()) as ApiErrorBody;
    } catch {
      // A refusal without a body still carries its status.
    }
    throw new ApiError(response.status, body.code, body.message);
  }
}

export const api = {
  me: () => request<Account>("/api/me"),
  // Ends this client's session, or every session of the account, and clears
  // the session cookie the browser holds.
  logout: (all: boolean) =>
    request<{ signed_out: boolean }>("/api/logout", {
      method: "POST",
      body: JSON.stringify({ all }),
    }),
  join: async (secret: string, displayName: string, password: string): Promise<Account> =>
    request<Account>("/api/join", {
      method: "POST",
      body: JSON.stringify({ secret, display_name: displayName, password }),
    }),
  login: async (displayName: string, password: string): Promise<LoginResult> =>
    request<LoginResult>("/api/login", {
      method: "POST",
      body: JSON.stringify({ display_name: displayName, password }),
    }),
  loginChallenge: async (displayName: string, challenge: string, totp: string): Promise<Account> =>
    request<Account>("/api/login", {
      method: "POST",
      body: JSON.stringify({ display_name: displayName, challenge, totp }),
    }),
  passkeys: () => request<PasskeyView[]>("/api/passkey"),
  removePasskey: (id: string) =>
    requestVoid(`/api/passkey/${encodeURIComponent(id)}`, { method: "DELETE" }),
  renamePasskey: (id: string, name: string) =>
    requestVoid(`/api/passkey/${encodeURIComponent(id)}`, {
      method: "PATCH",
      body: JSON.stringify({ name }),
    }),
  passkeyRegisterStart: () =>
    request<PasskeyOptions>("/api/passkey/register/start", { method: "POST" }),
  passkeyRegisterFinish: (challenge: string, credential: unknown, name?: string) =>
    request<PasskeyView>("/api/passkey/register/finish", {
      method: "POST",
      body: JSON.stringify({ challenge, credential, ...(name === undefined ? {} : { name }) }),
    }),
  passkeyLoginStart: (displayName: string) =>
    request<PasskeyOptions>("/api/passkey/login/start", {
      method: "POST",
      body: JSON.stringify({ displayName }),
    }),
  passkeyLoginFinish: (displayName: string, challenge: string, credential: unknown) =>
    request<Account>("/api/passkey/login/finish", {
      method: "POST",
      body: JSON.stringify({ displayName, challenge, credential }),
    }),
  // The bytes are the body; the name and media type ride in the query.
  uploadFile: async (
    chat: string,
    file: Blob,
    name: string,
    mediaType: string,
  ): Promise<FileSummary> =>
    request<FileSummary>(
      `/api/chats/${encodeURIComponent(chat)}/files?${new URLSearchParams({ name, media_type: mediaType })}`,
      { method: "POST", body: file, headers: { "content-type": mediaType } },
    ),
  pushStatus: () => request<PushStatus>("/api/push"),
  subscribePush: (body: PushSubscriptionBody) =>
    request<{ subscribed: boolean }>("/api/push/subscriptions", {
      method: "POST",
      body: JSON.stringify(body),
    }),
  unsubscribePush: (endpoint: string) =>
    request<{ subscribed: boolean }>("/api/push/subscriptions", {
      method: "DELETE",
      body: JSON.stringify({ endpoint }),
    }),
};
