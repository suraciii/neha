//! The Console's error adapter over the shared HTTP client.

import { ApiError, apiRequest, type HostAccount } from "@/shared/api";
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
  try {
    return await apiRequest<T>(path, {
      method,
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
    });
  } catch (reason) {
    if (!(reason instanceof ApiError)) throw reason;
    const value = reason.body;
    let account: Account | null = null;
    if (value && typeof value === "object" && "account" in value) {
      const candidate = (value as { account?: unknown }).account;
      if (
        candidate &&
        typeof candidate === "object" &&
        "id" in candidate &&
        typeof candidate.id === "string" &&
        "display_name" in candidate &&
        typeof candidate.display_name === "string"
      ) {
        account = candidate as Account;
      }
    }
    throw new HostError(
      reason.message || t("console.error.generic"),
      reason.status,
      reason.code,
      account,
    );
  }
}
