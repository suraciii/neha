//! The invitation join flow: redeem or create an account from an invite link.

import { type Accessor, createEffect, createSignal, type Setter } from "solid-js";
import { t } from "@/shared/i18n";
import { call, HostError } from "./hostApi";
import type { AcceptInvitationResponse, Account, Config } from "./hostTypes";

export interface JoinRefs {
  code?: HTMLInputElement;
}

export interface JoinFlowDeps {
  busy: Accessor<boolean>;
  withBusy: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  joining: Accessor<boolean>;
  joinToken: Accessor<string>;
  account: Accessor<Account | null>;
  config: Accessor<Config | null>;
  setConfig: Setter<Config | null>;
  setError: (message: string | null) => void;
  setNotice: (message: string | null) => void;
  setSendingCode: (value: "invite" | "space" | null) => void;
  setInviteToken: (value: string) => void;
  setJoining: (value: boolean) => void;
  setAdmin: (value: boolean) => void;
  resetEmailVerification: () => void;
  loadAccountData: (account: Account) => Promise<void>;
  refs: JoinRefs;
}

export function createJoinFlow(deps: JoinFlowDeps) {
  const [email, setEmail] = createSignal("");
  const [displayName, setDisplayName] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [inviteCode, setInviteCode] = createSignal("");
  const [inviteCodeSent, setInviteCodeSent] = createSignal(false);
  const [inviteLogin, setInviteLogin] = createSignal(false);
  const [inviteQuota, setInviteQuota] = createSignal<number | null>(null);
  const [inviteQuotaFailed, setInviteQuotaFailed] = createSignal(false);

  function finishInvite(account: Account) {
    deps.setConfig((current) => ({
      ...(current ?? {
        initialized: true,
        ux_mode: "multi",
        address_mode: "subdomain",
        require_email: true,
        email_delivery: false,
        email_otp_enabled: false,
        registration_mode: "invite_only",
        default_space_quota: 0,
        passkey_enabled: false,
        default_space_id: null,
        root_origin: window.location.origin,
        domain: "",
        origin: window.location.origin,
        email_verification: false,
        password_login: true,
        external_providers: [],
        account: null,
      }),
      initialized: true,
      account,
    }));
    setPassword("");
    setInviteCode("");
    setInviteCodeSent(false);
    deps.setInviteToken("");
    setInviteLogin(false);
    setInviteQuota(null);
    setInviteQuotaFailed(false);
    deps.resetEmailVerification();
    deps.setJoining(false);
    deps.setAdmin(false);
    window.history.replaceState(null, "", "/");
  }

  function switchInviteMode(login: boolean) {
    deps.setError(null);
    deps.setNotice(null);
    setPassword("");
    setInviteCode("");
    setInviteCodeSent(false);
    setInviteLogin(login);
  }

  function updateInviteEmail(value: string) {
    setEmail(value);
    setInviteCode("");
    setInviteCodeSent(false);
    deps.setError(null);
    deps.setNotice(null);
  }

  async function sendInviteCode(): Promise<boolean> {
    const value = deps.joinToken();
    if (!value || deps.busy()) return false;
    const sent = await deps.withBusy(async () => {
      deps.setSendingCode("invite");
      try {
        const address = email().trim();
        await call("POST", "/api/host/invitations/verify", {
          token: value,
          email: address,
        });
        setInviteCode("");
        setInviteCodeSent(true);
        deps.setNotice(t("host.join.code_sent", { email: address }));
        queueMicrotask(() => deps.refs.code?.focus());
        return true;
      } finally {
        deps.setSendingCode(null);
      }
    });
    return sent === true;
  }

  function acceptInvitation(event: SubmitEvent) {
    event.preventDefault();
    const value = deps.joinToken();
    if (!value) return;
    void deps.withBusy(async () => {
      const answer = await call<AcceptInvitationResponse>("POST", "/api/host/invitations/accept", {
        token: value,
      });
      if (!answer.account) throw new HostError(t("host.error.generic"));
      finishInvite(answer.account);
      deps.setNotice(answer.consumed ? t("host.join.accepted") : t("host.join.not_consumed"));
      await deps.loadAccountData(answer.account);
    });
  }

  function resumeAfterLogin(value: Account): void {
    deps.setConfig((current) => (current ? { ...current, account: value } : current));
    setPassword("");
    deps.resetEmailVerification();
    setInviteLogin(false);
  }

  function redeemInvitation(event: SubmitEvent) {
    event.preventDefault();
    const value = deps.joinToken();
    if (!value) return;
    void deps.withBusy(async () => {
      const account = await call<Account>("POST", "/api/host/invitations/redeem", {
        token: value,
        email: email().trim(),
        display_name: displayName().trim(),
        password: password(),
        ...(deps.config()?.email_verification === true ? { code: inviteCode().trim() } : {}),
      });
      finishInvite(account);
      deps.setNotice(t("host.join.redeemed"));
      await deps.loadAccountData(account);
    });
  }

  const inviteQuotaTarget = () => {
    const quota = inviteQuota();
    return quota === null ? null : Math.max(deps.account()?.space_quota ?? 0, quota);
  };

  const inviteQuotaEnough = () => {
    const quota = inviteQuota();
    return quota !== null && (deps.account()?.space_quota ?? 0) >= quota;
  };

  let inviteLookupGeneration = 0;
  createEffect(
    () => ({
      accountId: deps.account()?.id ?? null,
      joining: deps.joining(),
      value: deps.joinToken(),
    }),
    ({ accountId, joining: isJoining, value }) => {
      const generation = ++inviteLookupGeneration;
      if (!isJoining || !accountId || !value) {
        setInviteQuota(null);
        setInviteQuotaFailed(false);
        return;
      }

      setInviteQuota(null);
      setInviteQuotaFailed(false);
      void call<{ quota: number }>("POST", "/api/host/invitations/lookup", {
        token: value,
      })
        .then((answer) => {
          if (generation !== inviteLookupGeneration) return;
          if (!Number.isInteger(answer.quota) || answer.quota < 1) {
            setInviteQuotaFailed(true);
            return;
          }
          setInviteQuota(answer.quota);
        })
        .catch(() => {
          if (generation === inviteLookupGeneration) setInviteQuotaFailed(true);
        });
    },
  );

  return {
    email,
    setEmail,
    displayName,
    setDisplayName,
    password,
    setPassword,
    inviteCode,
    setInviteCode,
    inviteCodeSent,
    inviteLogin,
    inviteQuota,
    inviteQuotaFailed,
    inviteQuotaTarget,
    inviteQuotaEnough,
    switchInviteMode,
    updateInviteEmail,
    sendInviteCode,
    acceptInvitation,
    resumeAfterLogin,
    redeemInvitation,
  };
}
