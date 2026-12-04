//! The Host App HTTP client and the error it raises.

import { t } from "@/shared/i18n";

import type { Account } from "./hostTypes";

export class HostError extends Error {
  constructor(
    message: string,
    readonly status = 0,
    readonly code = "",
    readonly account: Account | null = null,
  ) {
    super(message);
    this.name = "HostError";
  }
}

export async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = {};
  if (body !== undefined) headers["content-type"] = "application/json";
  if (method !== "GET" && method !== "HEAD" && window.location.origin) {
    headers.Origin = window.location.origin;
  }
  const response = await fetch(path, {
    method,
    credentials: "same-origin",
    headers: Object.keys(headers).length > 0 ? headers : undefined,
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  let value: unknown = null;
  try {
    value = text ? JSON.parse(text) : null;
  } catch {
    value = null;
  }
  if (!response.ok) {
    let code = "";
    let account: Account | null = null;
    const message =
      value && typeof value === "object" && "message" in value
        ? String((value as { message?: unknown }).message ?? "")
        : "";
    if (value && typeof value === "object" && "code" in value) {
      code = String((value as { code?: unknown }).code ?? "");
    }
    if (value && typeof value === "object" && "account" in value) {
      const candidate = (value as { account?: unknown }).account;
      if (
        candidate &&
        typeof candidate === "object" &&
        "id" in candidate &&
        typeof candidate.id === "string" &&
        "email" in candidate &&
        typeof candidate.email === "string" &&
        "display_name" in candidate &&
        typeof candidate.display_name === "string"
      ) {
        account = candidate as Account;
      }
    }
    throw new HostError(message || t("host.error.generic"), response.status, code, account);
  }
  return value as T;
}
