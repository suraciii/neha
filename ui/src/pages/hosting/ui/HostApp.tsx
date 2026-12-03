import { createEffect, createSignal, For, onSettled, Show } from "solid-js";
import { locale, t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import Brand from "@/shared/ui/Brand";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";

interface Account {
  id: string;
  email: string;
  display_name: string;
  is_operator: boolean;
  space_quota: number;
}

interface Space {
  id: string;
  address: string;
  name: string;
  status: string;
}

interface Config {
  initialized: boolean;
  domain: string;
  origin: string;
  account: Account | null;
}

interface Invitation {
  id: string;
  quota: number;
  created_at: number;
  expires_at: number;
  used_at: number | null;
  used_by: string | null;
  expires?: boolean;
}

interface CreatedInvitation {
  url: string;
  invitation: Invitation;
}

interface AcceptedInvitation {
  account: Account;
  consumed: boolean;
}

type InvitationStatus = "pending" | "used" | "expired";

const invitationStatusKeys = {
  pending: "host.operator.status.pending",
  used: "host.operator.status.used",
  expired: "host.operator.status.expired",
} as const;

class HostError extends Error {}

function invitationStatus(invitation: Invitation): InvitationStatus {
  if (invitation.used_at !== null) return "used";
  if (invitation.expires === true || invitation.expires_at <= Date.now() * 1_000) return "expired";
  return "pending";
}

function invitationTime(microseconds: number): string {
  const date = new Date(Math.floor(microseconds / 1_000));
  return Number.isNaN(date.getTime()) ? "" : dateTimeLabel(date.toISOString(), locale());
}

function isJoinLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/invite";
}

function inviteTokenFromLocation(): string {
  if (!isJoinLocation()) return "";
  const token = window.location.hash.slice(1);
  if (!token) return "";
  try {
    return decodeURIComponent(token);
  } catch {
    return token;
  }
}

async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  const response = await fetch(path, {
    method,
    credentials: "same-origin",
    headers: body === undefined ? undefined : { "content-type": "application/json" },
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
    const message =
      value && typeof value === "object" && "message" in value
        ? String((value as { message?: unknown }).message ?? "")
        : "";
    throw new HostError(message || t("host.error.generic"));
  }
  return value as T;
}

export default function HostApp() {
  const [config, setConfig] = createSignal<Config | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [spaces, setSpaces] = createSignal<Space[]>([]);
  const [notice, setNotice] = createSignal<string | null>(null);
  const [invitations, setInvitations] = createSignal<Invitation[]>([]);
  const [invitationQuota, setInvitationQuota] = createSignal("1");
  const [generated, setGenerated] = createSignal<CreatedInvitation | null>(null);
  const [copied, setCopied] = createSignal(false);
  const [armedRevoke, setArmedRevoke] = createSignal<string | null>(null);

  const [token, setToken] = createSignal("");
  const [email, setEmail] = createSignal("");
  const [displayName, setDisplayName] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [inviteLogin, setInviteLogin] = createSignal(false);
  const [inviteQuota, setInviteQuota] = createSignal<number | null>(null);
  const [inviteQuotaFailed, setInviteQuotaFailed] = createSignal(false);
  const [joining, setJoining] = createSignal(isJoinLocation());
  const [inviteToken, setInviteToken] = createSignal(inviteTokenFromLocation());

  const account = () => config()?.account ?? null;

  let inviteUrlInput: HTMLInputElement | undefined;

  const [spaceName, setSpaceName] = createSignal("");
  const [spaceAddress, setSpaceAddress] = createSignal("");
  const [renaming, setRenaming] = createSignal<string | null>(null);
  const [renameTo, setRenameTo] = createSignal("");

  async function load() {
    setLoading(true);
    setError(null);
    try {
      const value = await call<Config>("GET", "/api/host/config");
      setConfig(value);
      if (value.account) {
        await Promise.all([
          loadSpaces(),
          value.account.is_operator ? loadInvitations() : Promise.resolve(),
        ]);
      } else {
        setSpaces([]);
        setInvitations([]);
        setGenerated(null);
      }
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : t("host.error.generic"));
    } finally {
      setLoading(false);
    }
  }

  async function loadSpaces() {
    const value = await call<{ spaces: Space[] }>("GET", "/api/host/spaces");
    setSpaces(value.spaces);
  }

  async function loadInvitations() {
    const value = await call<{ invitations: Invitation[] }>("GET", "/api/host/invitations");
    setInvitations(value.invitations);
  }

  onSettled(() => {
    const syncInvite = () => {
      setJoining(isJoinLocation());
      setInviteToken(inviteTokenFromLocation());
    };
    window.addEventListener("hashchange", syncInvite);
    window.addEventListener("popstate", syncInvite);
    void load();
    return () => {
      window.removeEventListener("hashchange", syncInvite);
      window.removeEventListener("popstate", syncInvite);
    };
  });

  async function withBusy(action: () => Promise<void>) {
    if (busy()) return;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      await action();
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : t("host.error.generic"));
    } finally {
      setBusy(false);
    }
  }

  function setup(event: SubmitEvent) {
    event.preventDefault();
    void withBusy(async () => {
      const account = await call<Account>("POST", "/api/host/setup", {
        token: token().trim(),
        email: email().trim(),
        display_name: displayName().trim(),
        password: password(),
      });
      setConfig({ ...(config() as Config), initialized: true, account });
      setPassword("");
      await Promise.all([loadSpaces(), loadInvitations()]);
    });
  }

  function login(event: SubmitEvent) {
    event.preventDefault();
    void withBusy(async () => {
      const account = await call<Account>("POST", "/api/host/login", {
        email: email().trim(),
        password: password(),
      });
      setConfig({ ...(config() as Config), account });
      setPassword("");
      await Promise.all([
        loadSpaces(),
        account.is_operator ? loadInvitations() : Promise.resolve(),
      ]);
    });
  }

  function logout() {
    void withBusy(async () => {
      await call("POST", "/api/host/logout", {});
      setConfig({ ...(config() as Config), account: null });
      setSpaces([]);
      setInvitations([]);
      setGenerated(null);
      setCopied(false);
      setArmedRevoke(null);
    });
  }

  function generateInvitation(event: SubmitEvent) {
    event.preventDefault();
    void withBusy(async () => {
      const quota = Number(invitationQuota());
      if (!Number.isInteger(quota) || quota < 1 || quota > 100) {
        setError(t("host.operator.quota_invalid"));
        return;
      }
      setGenerated(null);
      setCopied(false);
      setArmedRevoke(null);
      const answer = await call<CreatedInvitation>("POST", "/api/host/invitations", { quota });
      setGenerated(answer);
      setInvitations((current) => [
        answer.invitation,
        ...current.filter((invitation) => invitation.id !== answer.invitation.id),
      ]);
      setNotice(t("host.operator.generated"));
    });
  }

  const generatedLink = () => {
    const answer = generated();
    if (!answer) return null;
    const known = invitations().find((invitation) => invitation.id === answer.invitation.id);
    if (!known || invitationStatus(known) !== "pending") return null;
    return answer.url;
  };

  async function copyInvitation() {
    const link = generatedLink();
    if (!link) return;
    try {
      await navigator.clipboard.writeText(link);
      setCopied(true);
      setNotice(t("host.operator.copied"));
    } catch {
      inviteUrlInput?.focus();
      inviteUrlInput?.select();
      setNotice(t("host.operator.copy_failed"));
    }
  }

  function revokeInvitation(invitation: Invitation) {
    if (busy()) return;
    if (armedRevoke() !== invitation.id) {
      setArmedRevoke(invitation.id);
      return;
    }
    void withBusy(async () => {
      setArmedRevoke(null);
      await call("DELETE", `/api/host/invitations/${encodeURIComponent(invitation.id)}`);
      setInvitations((current) => current.filter((known) => known.id !== invitation.id));
      if (generated()?.invitation.id === invitation.id) {
        setGenerated(null);
        setCopied(false);
      }
      setNotice(t("host.operator.revoked"));
    });
  }

  function finishInvite(account: Account) {
    setConfig((current) => ({
      initialized: true,
      domain: current?.domain ?? "",
      origin: current?.origin ?? "",
      account,
    }));
    setPassword("");
    setInviteToken("");
    setInviteLogin(false);
    setInviteQuota(null);
    setInviteQuotaFailed(false);
    setJoining(false);
    window.history.replaceState(null, "", "/");
  }

  function switchInviteMode(login: boolean) {
    setError(null);
    setNotice(null);
    setPassword("");
    setInviteLogin(login);
  }

  function acceptInvitation(event: SubmitEvent) {
    event.preventDefault();
    const value = inviteToken();
    if (!value) return;
    void withBusy(async () => {
      const answer = await call<AcceptedInvitation>("POST", "/api/host/invitations/accept", {
        token: value,
      });
      if (!answer.account) throw new HostError(t("host.error.generic"));
      finishInvite(answer.account);
      setNotice(answer.consumed ? t("host.join.accepted") : t("host.join.not_consumed"));
      await Promise.all([
        loadSpaces(),
        answer.account.is_operator ? loadInvitations() : Promise.resolve(),
      ]);
    });
  }

  function redeemInvitation(event: SubmitEvent) {
    event.preventDefault();
    const value = inviteToken();
    if (!value) return;
    void withBusy(async () => {
      const account = await call<Account>("POST", "/api/host/invitations/redeem", {
        token: value,
        email: email().trim(),
        display_name: displayName().trim(),
        password: password(),
      });
      finishInvite(account);
      setNotice(t("host.join.redeemed"));
      await loadSpaces();
      if (account.is_operator) await loadInvitations();
    });
  }

  function create(event: SubmitEvent) {
    event.preventDefault();
    void withBusy(async () => {
      const address = spaceAddress().trim();
      await call("POST", "/api/host/spaces", {
        name: spaceName().trim(),
        ...(address ? { address } : {}),
      });
      setSpaceName("");
      setSpaceAddress("");
      await loadSpaces();
    });
  }

  function rename(space: Space) {
    setRenaming(space.id);
    setRenameTo(space.name);
  }

  function submitRename(event: SubmitEvent, space: Space) {
    event.preventDefault();
    void withBusy(async () => {
      await call("PATCH", `/api/host/spaces/${space.id}`, { name: renameTo().trim() });
      setRenaming(null);
      await loadSpaces();
    });
  }

  function open(space: Space) {
    void withBusy(async () => {
      const value = await call<{ url: string }>("POST", `/api/host/spaces/${space.id}/enter`);
      window.location.assign(value.url);
    });
  }

  const inviteQuotaTarget = () => {
    const quota = inviteQuota();
    return quota === null ? null : Math.max(account()?.space_quota ?? 0, quota);
  };

  const inviteQuotaEnough = () => {
    const quota = inviteQuota();
    return quota !== null && (account()?.space_quota ?? 0) >= quota;
  };

  let inviteLookupGeneration = 0;
  createEffect(
    () => ({
      accountId: account()?.id ?? null,
      joining: joining(),
      value: inviteToken(),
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
      void call<{ quota: number }>(
        "GET",
        `/api/host/invitations/lookup?token=${encodeURIComponent(value)}`,
      )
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

  return (
    <div class="host">
      <header class="host__bar">
        <Brand compact />
        <div class="host__bar-actions">
          <Show when={account()}>
            <span class="host__who">{account()?.display_name}</span>
            <button class="btn btn--quiet" type="button" onClick={logout} disabled={busy()}>
              {t("host.logout")}
            </button>
          </Show>
          <LocaleSwitch />
        </div>
      </header>

      <main class="host__main">
        <Show when={!loading()} fallback={<p class="host__muted">{t("host.loading")}</p>}>
          <Show when={error()}>
            <p class="host__error" role="alert">
              {error()}
            </p>
          </Show>

          <Show when={notice()}>
            <p class="host__notice" role="status">
              {notice()}
            </p>
          </Show>

          <Show when={joining()}>
            <Show
              when={inviteToken()}
              fallback={
                <section class="host__card">
                  <h1>{t("host.join.title")}</h1>
                  <p class="host__muted">{t("host.join.missing")}</p>
                  <a class="btn btn--quiet" href="/">
                    {t("host.join.back")}
                  </a>
                </section>
              }
            >
              <section class="host__card host__join">
                <h1>{account() ? t("host.join.title") : t("host.join.redeem_title")}</h1>
                <p class="host__muted">
                  {account() ? t("host.join.hint") : t("host.join.redeem_hint")}
                </p>
                <Show
                  when={account()}
                  fallback={
                    <Show
                      when={!inviteLogin()}
                      fallback={
                        <>
                          <p class="host__muted">{t("host.join.login_hint")}</p>
                          <form onSubmit={login} aria-busy={busy() ? "true" : "false"}>
                            <label class="field">
                              <span class="field__label">{t("host.email")}</span>
                              <input
                                class="input"
                                type="email"
                                value={email()}
                                onInput={(event) => setEmail(event.currentTarget.value)}
                                autocomplete="email"
                                required
                              />
                            </label>
                            <label class="field">
                              <span class="field__label">{t("host.password")}</span>
                              <input
                                class="input"
                                type="password"
                                value={password()}
                                onInput={(event) => setPassword(event.currentTarget.value)}
                                autocomplete="current-password"
                                required
                              />
                            </label>
                            <button class="btn btn--primary" type="submit" disabled={busy()}>
                              {busy() ? t("host.working") : t("host.login.action")}
                            </button>
                          </form>
                          <div class="host__join-switch">
                            <button
                              class="btn btn--quiet"
                              type="button"
                              onClick={() => switchInviteMode(false)}
                              disabled={busy()}
                            >
                              {t("host.join.create")}
                            </button>
                          </div>
                        </>
                      }
                    >
                      <form onSubmit={redeemInvitation} aria-busy={busy() ? "true" : "false"}>
                        <label class="field">
                          <span class="field__label">{t("host.email")}</span>
                          <input
                            class="input"
                            type="email"
                            value={email()}
                            onInput={(event) => setEmail(event.currentTarget.value)}
                            autocomplete="email"
                            required
                          />
                        </label>
                        <label class="field">
                          <span class="field__label">{t("host.display_name")}</span>
                          <input
                            class="input"
                            value={displayName()}
                            onInput={(event) => setDisplayName(event.currentTarget.value)}
                            autocomplete="name"
                            required
                          />
                        </label>
                        <label class="field">
                          <span class="field__label">{t("host.password")}</span>
                          <input
                            class="input"
                            type="password"
                            value={password()}
                            onInput={(event) => setPassword(event.currentTarget.value)}
                            autocomplete="new-password"
                            minlength={8}
                            required
                          />
                        </label>
                        <button class="btn btn--primary" type="submit" disabled={busy()}>
                          {busy() ? t("host.join.creating") : t("host.join.create")}
                        </button>
                      </form>
                      <div class="host__join-switch">
                        <button
                          class="btn btn--quiet"
                          type="button"
                          onClick={() => switchInviteMode(true)}
                          disabled={busy()}
                        >
                          {t("host.join.login_switch")}
                        </button>
                      </div>
                    </Show>
                  }
                >
                  <form onSubmit={acceptInvitation} aria-busy={busy() ? "true" : "false"}>
                    <p class="host__join-account">
                      {t("host.join.current", { email: account()?.email ?? "" })}
                    </p>
                    <Show when={inviteQuota() !== null}>
                      <p class="host__join-account" role="status">
                        {t("host.join.quota_preview", {
                          current: account()?.space_quota ?? 0,
                          max: inviteQuotaTarget() ?? 0,
                        })}
                      </p>
                    </Show>
                    <Show when={inviteQuotaFailed()}>
                      <p class="host__error" role="alert">
                        {t("host.error.generic")}
                      </p>
                    </Show>
                    <Show when={inviteQuotaEnough()}>
                      <p class="host__notice" role="status">
                        {t("host.join.already_enough")}
                      </p>
                    </Show>
                    <Show when={!inviteQuotaEnough()}>
                      <button class="btn btn--primary" type="submit" disabled={busy()}>
                        {busy() ? t("host.join.accepting") : t("host.join.accept")}
                      </button>
                    </Show>
                  </form>
                </Show>
              </section>
            </Show>
          </Show>

          <Show when={!joining() && config() && !config()?.initialized}>
            <section class="host__card">
              <h1>{t("host.setup.title")}</h1>
              <p class="host__muted">{t("host.setup.hint")}</p>
              <form onSubmit={setup}>
                <label class="field">
                  <span class="field__label">{t("host.setup.token")}</span>
                  <input
                    class="input"
                    value={token()}
                    onInput={(event) => setToken(event.currentTarget.value)}
                    autocomplete="one-time-code"
                    required
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("host.email")}</span>
                  <input
                    class="input"
                    type="email"
                    value={email()}
                    onInput={(event) => setEmail(event.currentTarget.value)}
                    autocomplete="email"
                    required
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("host.display_name")}</span>
                  <input
                    class="input"
                    value={displayName()}
                    onInput={(event) => setDisplayName(event.currentTarget.value)}
                    autocomplete="name"
                    required
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("host.password")}</span>
                  <input
                    class="input"
                    type="password"
                    value={password()}
                    onInput={(event) => setPassword(event.currentTarget.value)}
                    autocomplete="new-password"
                    minlength={8}
                    required
                  />
                </label>
                <button class="btn btn--primary" type="submit" disabled={busy()}>
                  {busy() ? t("host.working") : t("host.setup.action")}
                </button>
              </form>
            </section>
          </Show>

          <Show when={!joining() && config()?.initialized && !account()}>
            <section class="host__card">
              <h1>{t("host.login.title")}</h1>
              <p class="host__muted">{t("host.login.hint")}</p>
              <form onSubmit={login}>
                <label class="field">
                  <span class="field__label">{t("host.email")}</span>
                  <input
                    class="input"
                    type="email"
                    value={email()}
                    onInput={(event) => setEmail(event.currentTarget.value)}
                    autocomplete="email"
                    required
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("host.password")}</span>
                  <input
                    class="input"
                    type="password"
                    value={password()}
                    onInput={(event) => setPassword(event.currentTarget.value)}
                    autocomplete="current-password"
                    required
                  />
                </label>
                <button class="btn btn--primary" type="submit" disabled={busy()}>
                  {busy() ? t("host.working") : t("host.login.action")}
                </button>
              </form>
            </section>
          </Show>

          <Show when={!joining() && account()}>
            <section class="host__section">
              <div class="host__section-head">
                <h1>{t("host.spaces.title")}</h1>
                <span class="host__muted">
                  {t("host.spaces.quota", {
                    used: spaces().filter((space) => space.status === "active").length,
                    total: account()?.space_quota ?? 0,
                  })}
                </span>
              </div>
              <Show
                when={spaces().length > 0}
                fallback={<p class="host__muted">{t("host.spaces.empty")}</p>}
              >
                <ul class="host__spaces">
                  <For each={spaces()}>
                    {(space) => (
                      <li class="host__space">
                        <div class="host__space-main">
                          <strong>{space.name}</strong>
                          <span class="host__address">
                            {space.address}.{config()?.domain}
                          </span>
                        </div>
                        <Show
                          when={renaming() === space.id}
                          fallback={
                            <div class="host__space-actions">
                              <button
                                class="btn btn--quiet"
                                type="button"
                                onClick={() => rename(space)}
                                disabled={busy()}
                              >
                                {t("host.spaces.rename")}
                              </button>
                              <button
                                class="btn btn--primary"
                                type="button"
                                onClick={() => open(space)}
                                disabled={busy()}
                              >
                                {t("host.spaces.open")}
                              </button>
                            </div>
                          }
                        >
                          <form
                            class="host__rename"
                            onSubmit={(event) => submitRename(event, space)}
                          >
                            <input
                              class="input"
                              value={renameTo()}
                              onInput={(event) => setRenameTo(event.currentTarget.value)}
                              required
                            />
                            <button class="btn btn--primary" type="submit" disabled={busy()}>
                              {t("host.spaces.rename_action")}
                            </button>
                            <button
                              class="btn btn--quiet"
                              type="button"
                              onClick={() => setRenaming(null)}
                            >
                              {t("common.cancel")}
                            </button>
                          </form>
                        </Show>
                      </li>
                    )}
                  </For>
                </ul>
              </Show>
            </section>

            <section class="host__card host__create">
              <h2>{t("host.create.title")}</h2>
              <p class="host__muted">{t("host.create.hint")}</p>
              <form onSubmit={create}>
                <label class="field">
                  <span class="field__label">{t("host.create.name")}</span>
                  <input
                    class="input"
                    value={spaceName()}
                    onInput={(event) => setSpaceName(event.currentTarget.value)}
                    placeholder={t("host.create.name_hint")}
                    required
                  />
                </label>
                <label class="field">
                  <span class="field__label">{t("host.create.address")}</span>
                  <input
                    class="input"
                    value={spaceAddress()}
                    onInput={(event) => setSpaceAddress(event.currentTarget.value)}
                    placeholder={t("host.create.address_hint")}
                    pattern="[a-z0-9][a-z0-9-]*[a-z0-9]"
                  />
                </label>
                <button class="btn btn--primary" type="submit" disabled={busy()}>
                  {busy() ? t("host.working") : t("host.create.action")}
                </button>
              </form>
            </section>

            <Show when={account()?.is_operator}>
              <section class="host__section host__operator" aria-labelledby="host-operator-title">
                <div class="host__section-head">
                  <h2 id="host-operator-title">{t("host.operator.title")}</h2>
                </div>
                <p class="host__muted">{t("host.operator.hint")}</p>
                <form
                  class="host__invite-form"
                  onSubmit={generateInvitation}
                  aria-busy={busy() ? "true" : "false"}
                >
                  <label class="field host__quota">
                    <span class="field__label">{t("host.operator.quota")}</span>
                    <input
                      class="input"
                      type="number"
                      min="1"
                      max="100"
                      step="1"
                      inputmode="numeric"
                      value={invitationQuota()}
                      onInput={(event) => setInvitationQuota(event.currentTarget.value)}
                      required
                    />
                    <span class="field__hint">{t("host.operator.quota_hint")}</span>
                  </label>
                  <button class="btn btn--primary" type="submit" disabled={busy()}>
                    {busy() ? t("host.operator.generating") : t("host.operator.generate")}
                  </button>
                </form>

                <Show when={generatedLink()}>
                  {(link) => (
                    <div class="host__generated">
                      <label class="field">
                        <span class="field__label">{t("host.operator.link")}</span>
                        <input
                          ref={(element) => {
                            inviteUrlInput = element;
                          }}
                          class="input host__invite-url mono"
                          readonly
                          value={link()}
                          onFocus={(event) => event.currentTarget.select()}
                        />
                      </label>
                      <p class="host__muted">{t("host.operator.once")}</p>
                      <div class="host__generated-actions">
                        <button
                          class="btn btn--quiet"
                          type="button"
                          onClick={() => void copyInvitation()}
                          disabled={busy()}
                        >
                          {copied() ? t("host.operator.copied") : t("host.operator.copy")}
                        </button>
                      </div>
                    </div>
                  )}
                </Show>

                <div class="host__invitations-head">
                  <h3>{t("host.operator.list")}</h3>
                </div>
                <Show
                  when={invitations().length > 0}
                  fallback={<p class="host__muted">{t("host.operator.empty")}</p>}
                >
                  <ul class="host__invitations">
                    <For each={invitations()}>
                      {(invitation) => {
                        const status = invitationStatus(invitation);
                        return (
                          <li class="host__invitation">
                            <div class="host__invitation-main">
                              <code class="host__invitation-id">{invitation.id}</code>
                              <div class="host__invitation-meta">
                                <span class={`host__status host__status--${status}`}>
                                  {t(invitationStatusKeys[status])}
                                </span>
                                <span>
                                  {t("host.operator.quota_value", { count: invitation.quota })}
                                </span>
                                <span>
                                  {t("host.operator.expires", {
                                    time: invitationTime(invitation.expires_at),
                                  })}
                                </span>
                              </div>
                            </div>
                            <Show when={status === "pending"}>
                              <button
                                class={`btn ${armedRevoke() === invitation.id ? "btn--danger" : "btn--quiet"}`}
                                type="button"
                                onClick={() => revokeInvitation(invitation)}
                                disabled={busy()}
                                aria-label={t("host.operator.revoke_aria", { id: invitation.id })}
                              >
                                {armedRevoke() === invitation.id
                                  ? t("host.operator.revoke_armed")
                                  : t("host.operator.revoke")}
                              </button>
                            </Show>
                          </li>
                        );
                      }}
                    </For>
                  </ul>
                </Show>
              </section>
            </Show>
          </Show>
        </Show>
      </main>
    </div>
  );
}
