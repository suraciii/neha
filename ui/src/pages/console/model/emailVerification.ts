//! Requesting and verifying a Host account's email code.

import type { Accessor } from "solid-js";
import { hostEndpoints } from "@/generated/endpoints";
import { t } from "@/shared/i18n";
import { call, HostError } from "./hostApi";
import type { Account, Config } from "./hostTypes";

export interface EmailVerificationDeps {
  busy: Accessor<boolean>;
  withBusy: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  emailCode: Accessor<string>;
  setEmailCode: (value: string) => void;
  setEmailCodeSent: (value: boolean) => void;
  setEmailCodeBusy: (value: "request" | "verify" | null) => void;
  setEmailVerificationError: (message: string | null) => void;
  setConfig: (update: (current: Config | null) => Config | null) => void;
  setAdminAccounts: (update: (current: Account[]) => Account[]) => void;
  /** Re-reads `GET /api/host/config` so capabilities and the pending badge stay true. */
  refreshConfig: (expectedAccountId?: string | null) => Promise<Config | null>;
  /** Runs after the verified Account's config and inbox are refreshed. */
  onVerified?: () => void | Promise<void>;
  resetEmailVerification: () => void;
  setNotice: (message: string | null) => void;
  refs: { emailCode?: HTMLInputElement; spacesHeading?: HTMLHeadingElement };
}

function emailVerificationFailure(
  reason: unknown,
  fallback: "console.verify.request_failed" | "console.verify.failed",
): string {
  return reason instanceof HostError && reason.status === 503
    ? t("console.reset.email_unconfigured")
    : t(fallback);
}

export function createEmailVerification(deps: EmailVerificationDeps) {
  async function requestEmailCode(): Promise<boolean> {
    if (deps.busy()) return false;
    const sent = await deps.withBusy(async () => {
      deps.setEmailVerificationError(null);
      deps.setEmailCodeBusy("request");
      try {
        await call("POST", hostEndpoints.emailVerifyRequest);
        deps.setEmailCode("");
        deps.setEmailCodeSent(true);
        return true;
      } catch (reason) {
        deps.setEmailVerificationError(
          emailVerificationFailure(reason, "console.verify.request_failed"),
        );
        return false;
      } finally {
        deps.setEmailCodeBusy(null);
      }
    });
    if (sent === true) {
      queueMicrotask(() => deps.refs.emailCode?.focus());
      return true;
    }
    return false;
  }

  function verifyEmail(event: SubmitEvent) {
    event.preventDefault();
    if (deps.busy()) return;
    const code = deps.emailCode().trim();
    if (!/^[0-9]{6}$/.test(code)) {
      deps.setEmailVerificationError(t("console.verify.failed"));
      queueMicrotask(() => deps.refs.emailCode?.focus());
      return;
    }
    void deps.withBusy(async () => {
      deps.setEmailVerificationError(null);
      deps.setEmailCodeBusy("verify");
      try {
        const updated = await call<Account>("POST", hostEndpoints.emailVerify, { code });
        let refreshed: Config | null = null;
        let superseded = false;
        try {
          refreshed = await deps.refreshConfig(updated.id);
          if (refreshed === null) superseded = true;
        } catch {
          // The verification itself succeeded; keep its Account when the
          // follow-up read fails so the page never claims it did not verify.
          refreshed = null;
        }
        // A newer session or refresh superseded this read: the verified
        // Account is no longer the page's, so leave its state alone.
        if (superseded) return;
        if (refreshed === null) {
          deps.setConfig((current) =>
            current && current.account?.id === updated.id
              ? { ...current, account: updated }
              : current,
          );
        }
        deps.setAdminAccounts((current) =>
          current.map((entry) => (entry.id === updated.id ? { ...entry, ...updated } : entry)),
        );
        deps.resetEmailVerification();
        deps.setNotice(t("console.verify.done"));
        await deps.onVerified?.();
        queueMicrotask(() => deps.refs.spacesHeading?.focus());
      } catch (reason) {
        deps.setEmailVerificationError(emailVerificationFailure(reason, "console.verify.failed"));
      } finally {
        deps.setEmailCodeBusy(null);
      }
    });
  }

  return { requestEmailCode, verifyEmail };
}
