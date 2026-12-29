//! The invitation join flow: redeem or create an account from an invite link.

import { type Accessor, createEffect, createSignal, type Setter } from "solid-js";
import { hostEndpoints } from "@/generated/endpoints";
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
  /** Moves the Console to the signed-in Account's Your Spaces page. */
  onJoined: () => void;
  resetEmailVerification: () => void;
  loadAccountData: () => Promise<void>;
  /** Starts the signed-in Account's session so earlier config reads are stale. */
  beginConfigSession: (accountId: string | null) => void;
  /** Re-reads the signed-in Account's config so the Console's capabilities follow. */
  refreshConfig: (expectedAccountId?: string | null) => Promise<Config | null>;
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
  const [inviteLookupStatus, setInviteLookupStatus] = createSignal<
    "idle" | "loading" | "ready" | "invalid" | "error"
  >("idle");
  const [inviteLookupAttempt, setInviteLookupAttempt] = createSignal(0);

  // The join answers with the Account, but the signed-out snapshot the page
  // loaded names no Console capabilities. A fresh config is the only source of
  // the signed-in counts and sections; if that read fails, drop the stale
  // Console block instead of presenting it as current.
  /**
   * Re-reads the joined Account's config. Returns false when the read was
   * superseded (including a null answer), so the caller stops instead of
   * continuing with a session that is no longer current.
   */
  async function refreshJoinedConfig(accountId: string): Promise<boolean> {
    try {
      return (await deps.refreshConfig(accountId)) !== null;
    } catch {
      deps.setConfig((current) =>
        current && current.account?.id === accountId ? { ...current, console: undefined } : current,
      );
      return deps.account()?.id === accountId;
    }
  }

  async function finishInvite(account: Account): Promise<boolean> {
    deps.beginConfigSession(account.id);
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
    setInviteLookupStatus("idle");
    deps.resetEmailVerification();
    deps.setJoining(false);
    deps.onJoined();
    return await refreshJoinedConfig(account.id);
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
        await call("POST", hostEndpoints.invitationsVerify, {
          token: value,
          email: address,
        });
        setInviteCode("");
        setInviteCodeSent(true);
        deps.setNotice(t("console.join.code_sent", { email: address }));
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
      const answer = await call<AcceptInvitationResponse>("POST", hostEndpoints.invitationsAccept, {
        token: value,
      });
      if (!answer.account) throw new HostError(t("console.error.generic"));
      if (!(await finishInvite(answer.account))) return;
      deps.setNotice(answer.consumed ? t("console.join.accepted") : t("console.join.not_consumed"));
      await deps.loadAccountData();
    });
  }

  async function resumeAfterLogin(value: Account): Promise<void> {
    deps.beginConfigSession(value.id);
    deps.setConfig((current) => (current ? { ...current, account: value } : current));
    setPassword("");
    deps.resetEmailVerification();
    setInviteLogin(false);
    if (!(await refreshJoinedConfig(value.id))) return;
  }

  function redeemInvitation(event: SubmitEvent) {
    event.preventDefault();
    const value = deps.joinToken();
    if (!value) return;
    void deps.withBusy(async () => {
      const requireEmail = deps.config()?.require_email !== false;
      const identifier = email().trim();
      const name = displayName().trim();
      const account = await call<Account>("POST", hostEndpoints.invitationsRedeem, {
        token: value,
        ...(requireEmail ? { email: identifier } : { username: identifier }),
        ...(name !== "" ? { display_name: name } : {}),
        password: password(),
        ...(requireEmail && deps.config()?.email_delivery === true
          ? { code: inviteCode().trim() }
          : {}),
      });
      if (!(await finishInvite(account))) return;
      deps.setNotice(t("console.join.redeemed"));
      await deps.loadAccountData();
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

  const inviteQuotaFailed = () => inviteLookupStatus() === "error";

  function retryInviteLookup() {
    setInviteLookupAttempt((attempt) => attempt + 1);
  }

  let inviteLookupGeneration = 0;
  createEffect(
    () => ({
      joining: deps.joining(),
      value: deps.joinToken(),
      attempt: inviteLookupAttempt(),
    }),
    ({ joining: isJoining, value }) => {
      const generation = ++inviteLookupGeneration;
      if (!isJoining || !value) {
        setInviteQuota(null);
        setInviteLookupStatus("idle");
        return;
      }

      setInviteQuota(null);
      setInviteLookupStatus("loading");
      void call<{ quota: number }>("POST", hostEndpoints.invitationsLookup, {
        token: value,
      })
        .then((answer) => {
          if (generation !== inviteLookupGeneration) return;
          if (!Number.isInteger(answer.quota) || answer.quota < 1) {
            setInviteLookupStatus("error");
            return;
          }
          setInviteQuota(answer.quota);
          setInviteLookupStatus("ready");
        })
        .catch((reason: unknown) => {
          if (generation !== inviteLookupGeneration) return;
          if (reason instanceof HostError && reason.status === 404) {
            setInviteLookupStatus("invalid");
          } else {
            setInviteLookupStatus("error");
          }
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
    inviteLookupStatus,
    inviteQuotaFailed,
    inviteQuotaTarget,
    inviteQuotaEnough,
    retryInviteLookup,
    switchInviteMode,
    updateInviteEmail,
    sendInviteCode,
    acceptInvitation,
    resumeAfterLogin,
    redeemInvitation,
  };
}
