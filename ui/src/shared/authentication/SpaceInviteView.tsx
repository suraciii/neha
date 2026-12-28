import { createEffect, createMemo, createSignal, Loading, onCleanup, Show } from "solid-js";
import type { DeploymentConfig, HostAccount, SpaceInvitationLookup } from "@/shared/api";
import {
  appDownloadStateFrom,
  GetAppsDialog,
  getAppsEntry,
  resolveAppGuide,
} from "@/shared/client-apps";
import { ApiError, api } from "@/shared/http";
import { t } from "@/shared/i18n";
import { currentClientEnvironment } from "@/shared/lib/browser";
import { browserLocation } from "@/shared/lib/navigation";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input } from "@/shared/ui/Field";
import PasswordInput from "@/shared/ui/PasswordInput";
import AlternateSpaceNameForm from "./AlternateSpaceNameForm";
import AuthShell from "./AuthShell";
import { createResendCooldown } from "./cooldown";
import ExternalProviders from "./ExternalProviders";
import { clearOAuthError, oauthErrorCode, oauthErrorText } from "./external";
import InAppBrowserNotice from "./InAppBrowserNotice";
import {
  accountLabel,
  authHomeHref,
  clearFragment,
  entryError,
  invitationError,
  normalizeCode,
  openAnswer,
} from "./model";

export interface SpaceInviteViewProps {
  config: DeploymentConfig | null;
  token: string;
  register?: boolean;
  onAuthed?: (account: HostAccount) => void | Promise<void>;
  onSignedOut?: () => void | Promise<void>;
}

// Which way the person last continued with an invitation. The first visit
// offers the desktop app, because an installed app is where they will keep
// working, and the browser stays one click away.
const PREFERENCE_KEY = "neha.invitation.preferred";

// A phone or touch-only browser cannot hand the invitation to a desktop app,
// so it opens on continuing in the browser instead.
function isLikelyMobileBrowser(): boolean {
  if (
    typeof navigator !== "undefined" &&
    /Android|iPhone|iPad|iPod|Mobile/i.test(navigator.userAgent)
  ) {
    return true;
  }
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(pointer: coarse) and (hover: none)").matches
  );
}

export default function SpaceInviteView(props: SpaceInviteViewProps) {
  const [lookup, setLookup] = createSignal<SpaceInvitationLookup | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [failure, setFailure] = createSignal<ReturnType<typeof invitationError> | null>(null);
  const [attempt, setAttempt] = createSignal(0);
  const [identifier, setIdentifier] = createSignal("");
  const [displayName, setDisplayName] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [code, setCode] = createSignal("");
  const [codeSent, setCodeSent] = createSignal(false);
  const [verificationRequired, setVerificationRequired] = createSignal(false);
  const [nameTaken, setNameTaken] = createSignal(false);
  const [nameTakenAccount, setNameTakenAccount] = createSignal<HostAccount | null>(null);
  const [pending, setPending] = createSignal(false);
  const [provisionPending, setProvisionPending] = createSignal(false);
  const [provisionAccount, setProvisionAccount] = createSignal<HostAccount | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  const cooldown = createResendCooldown(60);
  // A desktop connect that carried this invitation names its pending code in
  // the query. Once the invitation is spent by a registration or acceptance,
  // the browser returns there so the approval can finish; otherwise the join
  // opens the Space and the desktop would wait out its request.
  const deviceCode = new URLSearchParams(window.location.search).get("device")?.trim() ?? "";
  const deviceReturnTo = () =>
    deviceCode === "" ? undefined : `/device?code=${encodeURIComponent(deviceCode)}`;
  const clientEnv = currentClientEnvironment();
  // The preference is cosmetic and never authority: a failed write keeps the
  // first-visit desktop offer on platforms that have a desktop app.
  const storedPreference = readPreference();
  const [prefersDesktop, setPrefersDesktop] = createSignal(
    storedPreference === "desktop" ||
      (storedPreference !== "browser" &&
        !isLikelyMobileBrowser() &&
        (clientEnv.platform === "macos" || clientEnv.platform === "windows")),
  );
  // Which action is in flight, so only the button the person used reports it.
  const [pendingAction, setPendingAction] = createSignal<"desktop" | "browser" | "signout" | null>(
    null,
  );
  const [desktopOpened, setDesktopOpened] = createSignal(false);
  // The reader who has no desktop app yet gets the same Get the app dialog the
  // signed-in pages open. A signed-out page knows its Deployment only through
  // the config the Control Plane answered, so that is every fact it hands on.
  const [appsOpen, setAppsOpen] = createSignal(false);
  const pageLocation = {
    origin: window.location.origin,
    protocol: window.location.protocol,
    hostname: window.location.hostname,
    get href() {
      return window.location.href;
    },
  };
  const downloads = createMemo(() => appDownloadStateFrom(props.config));
  const appGuide = createMemo(() =>
    resolveAppGuide({
      env: clientEnv,
      deployment: props.config ?? { root_origin: window.location.origin },
      downloads: downloads(),
      location: pageLocation,
    }),
  );
  const appEntry = createMemo(() => getAppsEntry(clientEnv, appGuide()));
  function readPreference(): string | null {
    try {
      return window.localStorage.getItem(PREFERENCE_KEY);
    } catch {
      return null;
    }
  }
  function rememberPreference(value: "desktop" | "browser"): void {
    try {
      window.localStorage.setItem(PREFERENCE_KEY, value);
    } catch {
      // A storage refusal only forgets the choice for next time.
    }
  }
  // A Deployment that turned password sign-in off creates this invitation's
  // Account through an identity provider instead of the password forms.
  const passwordLogin = () => props.config?.password_login !== false;
  // The callback lands on this page when its sign-in failed; show its reason
  // once, then drop it from the address bar so a reload stays quiet.
  const initialOAuthError = oauthErrorCode();
  const [oauthError] = createSignal(initialOAuthError);
  if (initialOAuthError !== null) clearOAuthError();
  let generation = 0;
  onCleanup(() => {
    generation += 1;
  });

  createEffect(
    () => identifier(),
    () => cooldown.reset(),
  );

  createEffect(
    () => [props.token, attempt()] as const,
    ([token]) => {
      const current = ++generation;
      setLookup(null);
      setFailure(null);
      setError(null);
      setDesktopOpened(false);
      if (token === "") {
        setLoading(false);
        setFailure("invalid");
        return;
      }
      setLoading(true);
      void api.spaceInvitationLookup(token).then(
        (answer) => {
          if (current !== generation) return;
          setLookup(answer);
          setLoading(false);
        },
        (reason: unknown) => {
          if (current !== generation) return;
          setFailure(invitationError(reason));
          setLoading(false);
        },
      );
    },
  );

  const tokenParam = () => (props.token === "" ? "" : `#${encodeURIComponent(props.token)}`);
  const deviceParam = () => (deviceCode === "" ? "" : `&device=${encodeURIComponent(deviceCode)}`);
  const registerHref = () =>
    `/register?invitation=${encodeURIComponent(lookup()?.space_address ?? "")}${deviceParam()}${tokenParam()}`;
  const loginHref = () => `/login?join=1${deviceParam()}${tokenParam()}`;
  // A join stays on the browser page the desktop opened when that page asked
  // for it; without a pending approval, the Space's own handoff is the target.
  function finishJoin(url: string): void {
    clearFragment();
    if (deviceCode === "") {
      openAnswer(url);
      return;
    }
    browserLocation.assign(`/device?code=${encodeURIComponent(deviceCode)}`);
  }
  // Append the wait to the button's own words rather than adding a pluralized
  // key, so each language keeps the wording it already uses.
  const sendCodeLabel = () => {
    const label = codeSent() ? t("auth.verification.resend") : t("auth.verification.send");
    return cooldown.active() ? `${label} (${cooldown.remaining()}s)` : label;
  };

  /// A Hosted registration can create the Account and Session before the
  /// Space owner finishes provisioning. The retry accepts with the same
  /// token instead of registering a second Account.
  function memberProvisionPending(reason: unknown): boolean {
    return (
      reason instanceof Error &&
      "code" in reason &&
      (reason as { code?: string }).code === "member_provision_pending"
    );
  }

  function recoverName(reason: unknown, fallbackAccount?: HostAccount | null): boolean {
    if (!(reason instanceof Error) || !("code" in reason) || reason.code !== "name_taken")
      return false;
    const body = "body" in reason ? reason.body : null;
    const account =
      body && typeof body === "object" && "account" in body
        ? ((body as { account?: HostAccount }).account ?? null)
        : (fallbackAccount ?? null);
    if (!account) return false;
    setNameTakenAccount(account);
    setNameTaken(true);
    setPassword("");
    setError(null);
    return true;
  }

  async function accept() {
    if (pending() || props.token === "") return;
    setPending(true);
    setError(null);
    try {
      finishJoin((await api.acceptSpaceInvitation(props.token)).url);
    } catch (reason) {
      if (memberProvisionPending(reason)) {
        setProvisionPending(true);
        return;
      }
      if (recoverName(reason, provisionAccount() ?? props.config?.account)) return;
      setError(entryError(reason, "space-invite", props.config?.require_email));
    } finally {
      setPending(false);
      setPendingAction(null);
    }
  }

  async function switchAccount() {
    if (pending()) return;
    setPending(true);
    setPendingAction("signout");
    setError(null);
    try {
      try {
        await api.logout(false);
      } catch (reason) {
        if (!(reason instanceof ApiError && reason.status === 401)) throw reason;
      }
      if (props.onSignedOut) {
        await props.onSignedOut();
      } else {
        browserLocation.reload();
      }
    } catch (reason) {
      setError(entryError(reason, "space-invite", props.config?.require_email));
    } finally {
      setPending(false);
      setPendingAction(null);
    }
  }

  /** Continues in this browser, and remembers that choice. */
  function joinInBrowser(): void {
    rememberPreference("browser");
    setPrefersDesktop(false);
    setDesktopOpened(false);
    setPendingAction("browser");
    void accept();
  }

  /**
   * The deployment origin the desktop should redeem at.
   *
   * A dual-origin page served over loopback hands over the external origin:
   * that is where the desktop can hold the Session the Space view uses.
   */
  function handoffOrigin(): string {
    const external = props.config?.external_origin;
    if (window.location.protocol === "http:" && typeof external === "string" && external !== "") {
      try {
        return new URL(external).origin;
      } catch {
        // A malformed recorded origin falls back to this page's own.
      }
    }
    return window.location.origin;
  }

  /**
   * Hands the invitation to the desktop app through one single-use code.
   *
   * The invitation itself never enters the link; the code is bound to this
   * Account and the invitation, and expires on its own.
   */
  async function openInDesktop(): Promise<void> {
    // A Desktop-started approval owns this page: the browser must return to
    // the approval instead of handing the invitation away.
    if (pending() || props.token === "" || deviceCode !== "") return;
    setPending(true);
    setPendingAction("desktop");
    setDesktopOpened(false);
    setError(null);
    try {
      const answer = await api.desktopHandoff(props.token);
      rememberPreference("desktop");
      setPrefersDesktop(true);
      setDesktopOpened(true);
      // Keep the fragment token intact while handing off to a custom URI
      // scheme: the browser stays on this page, so if the desktop app is not
      // installed or hits a Space name collision, returning here and choosing
      // "Join in browser" still recovers cleanly even after a reload.
      const origin = encodeURIComponent(handoffOrigin());
      browserLocation.assign(
        `neha://join?code=${encodeURIComponent(answer.code)}&origin=${origin}`,
      );
    } catch (reason) {
      setError(entryError(reason, "space-invite", props.config?.require_email));
    } finally {
      setPending(false);
      setPendingAction(null);
    }
  }

  async function sendCode() {
    if (pending() || props.token === "" || identifier().trim() === "") return;
    setPending(true);
    setError(null);
    try {
      const answer = await api.verifySpaceInvitation(props.token, identifier().trim());
      setVerificationRequired(answer.verification_required);
      setCodeSent(answer.verification_required);
      if (!answer.verification_required) setCode("");
      cooldown.start();
    } catch (reason) {
      if (recoverName(reason)) return;
      setError(entryError(reason, "register", props.config?.require_email));
    } finally {
      setPending(false);
    }
  }

  async function register(event: SubmitEvent) {
    event.preventDefault();
    if (pending() || props.token === "") return;
    setPending(true);
    setError(null);
    try {
      const answer = await api.registerSpaceInvitation({
        token: props.token,
        username: identifier().trim(),
        password: password(),
      });
      setPassword("");
      finishJoin(answer.url);
    } catch (reason) {
      if (recoverName(reason)) return;
      if (memberProvisionPending(reason)) {
        const body = "body" in (reason as object) ? (reason as { body?: unknown }).body : null;
        const account =
          body && typeof body === "object" && "account" in body
            ? ((body as { account?: HostAccount }).account ?? null)
            : null;
        if (account) setProvisionAccount(account);
        setProvisionPending(true);
        setPassword("");
        return;
      }
      setError(entryError(reason, "register", props.config?.require_email));
    } finally {
      setPending(false);
    }
  }

  async function registerHosted(event: SubmitEvent) {
    event.preventDefault();
    if (pending() || props.token === "") return;
    setPending(true);
    setError(null);
    try {
      const answer = await api.registerSpaceInvitation({
        token: props.token,
        email: identifier().trim(),
        display_name: displayName().trim(),
        password: password(),
        ...(verificationRequired() ? { code: code() } : {}),
      });
      setPassword("");
      finishJoin(answer.url);
    } catch (reason) {
      if (recoverName(reason)) return;
      if (memberProvisionPending(reason)) {
        const body = "body" in (reason as object) ? (reason as { body?: unknown }).body : null;
        const account =
          body && typeof body === "object" && "account" in body
            ? ((body as { account?: HostAccount }).account ?? null)
            : null;
        if (account) setProvisionAccount(account);
        setProvisionPending(true);
        setPassword("");
        return;
      }
      setError(entryError(reason, "register", props.config?.require_email));
    } finally {
      setPending(false);
    }
  }

  // The container or Bot this invitation lands the new Member on, when the
  // Space reports one. A deleted target omits the landing fields entirely.
  function landingLabel(value: SpaceInvitationLookup): string | null {
    if (
      value.landing_kind !== "board" &&
      value.landing_kind !== "group" &&
      value.landing_kind !== "bot"
    ) {
      return null;
    }
    const title = value.landing_title?.trim() ?? "";
    if (value.landing_kind === "board") {
      return title === ""
        ? t("auth.spaceInvite.landing.boardUntitled")
        : t("auth.spaceInvite.landing.board", { title });
    }
    if (value.landing_kind === "bot") {
      return title === ""
        ? t("auth.spaceInvite.landing.botUntitled")
        : t("auth.spaceInvite.landing.bot", { title });
    }
    return title === ""
      ? t("auth.spaceInvite.landing.groupUntitled")
      : t("auth.spaceInvite.landing.group", { title });
  }

  const failureText = () => {
    const value = failure();
    if (value === "used") return t("auth.spaceInvite.used");
    if (value === "expired") return t("auth.spaceInvite.expired");
    if (value === "revoked") return t("auth.spaceInvite.revoked");
    if (value === "invalid") return t("auth.spaceInvite.invalid");
    return t("auth.spaceInvite.lookupFailed");
  };

  const homeHref = () => authHomeHref(props.config);

  return (
    <AuthShell
      title={t("auth.spaceInvite.title")}
      hint={t("auth.spaceInvite.hint")}
      homeHref={homeHref()}
    >
      <InAppBrowserNotice />
      <Show when={loading()}>
        <Banner tone="info">{t("auth.spaceInvite.lookupLoading")}</Banner>
      </Show>
      {/* The callback returns here even when the invitation token cannot, so
          the reason renders above whatever the invitation lookup answered. */}
      <Show when={oauthError()}>
        {(code) => (
          <Banner tone="error" class="auth__oauth-error">
            {oauthErrorText(code(), props.config?.email_delivery)}
          </Banner>
        )}
      </Show>
      <Show when={!loading() && failure()}>
        <Banner
          tone="error"
          action={
            <>
              <Show when={failure() === "failed"}>
                <Button
                  variant="quiet"
                  type="button"
                  disabled={pending()}
                  onClick={() => setAttempt((value) => value + 1)}
                >
                  {t("common.retry")}
                </Button>
              </Show>
              <Button variant="quiet" href={homeHref()}>
                {t("auth.spaceInvite.back")}
              </Button>
            </>
          }
        >
          {failureText()}
        </Banner>
      </Show>
      <Show when={!loading() && lookup()}>
        {(known) => (
          <>
            <dl class="auth__details">
              <div>
                <dt>{t("auth.spaceInvite.space")}</dt>
                <dd>{known().space_name}</dd>
              </div>
              <div>
                <dt>{t("auth.spaceInvite.inviter")}</dt>
                <dd>{known().inviter}</dd>
              </div>
              <div>
                <dt>{t("auth.spaceInvite.role")}</dt>
                <dd>{t("auth.spaceInvite.role.member")}</dd>
              </div>
              <Show when={landingLabel(known())}>
                {(landing) => (
                  <div>
                    <dt>{t("auth.spaceInvite.landing")}</dt>
                    <dd>{landing()}</dd>
                  </div>
                )}
              </Show>
            </dl>
            <Show when={props.config?.account && !nameTaken() ? props.config.account : null}>
              {(account) => (
                <form
                  class="form"
                  aria-busy={pending() ? "true" : "false"}
                  onSubmit={(event) => {
                    event.preventDefault();
                    joinInBrowser();
                  }}
                >
                  <p class="auth__hint">
                    {t("auth.spaceInvite.signedIn", { account: accountLabel(account()) })}{" "}
                    <Button
                      variant="link"
                      type="button"
                      disabled={pending()}
                      onClick={() => void switchAccount()}
                    >
                      {t("auth.spaceInvite.switchAccount")}
                    </Button>
                  </p>
                  <Show when={error()}>
                    {(message) => <Banner tone="error">{message()}</Banner>}
                  </Show>
                  <Show when={desktopOpened()}>
                    <Banner tone="info">{t("auth.spaceInvite.desktopOpened")}</Banner>
                  </Show>
                  <Show
                    when={deviceCode === ""}
                    fallback={
                      <Button variant="primary" wide type="submit" disabled={pending()}>
                        {pending() ? t("auth.working") : t("auth.spaceInvite.joinBrowser")}
                      </Button>
                    }
                  >
                    <div class="auth__actions auth__actions--stack">
                      <Show
                        when={prefersDesktop()}
                        fallback={
                          <>
                            <Button variant="primary" wide type="submit" disabled={pending()}>
                              {pendingAction() === "browser"
                                ? t("auth.working")
                                : t("auth.spaceInvite.joinBrowser")}
                            </Button>
                            <Button
                              variant="quiet"
                              wide
                              type="button"
                              disabled={pending()}
                              onClick={() => void openInDesktop()}
                            >
                              {pendingAction() === "desktop"
                                ? t("auth.working")
                                : t("auth.spaceInvite.openDesktop")}
                            </Button>
                          </>
                        }
                      >
                        <Button
                          variant="primary"
                          wide
                          type="button"
                          disabled={pending()}
                          onClick={() => void openInDesktop()}
                        >
                          {pendingAction() === "desktop"
                            ? t("auth.working")
                            : t("auth.spaceInvite.openDesktop")}
                        </Button>
                        <Button variant="quiet" wide type="submit" disabled={pending()}>
                          {pendingAction() === "browser"
                            ? t("auth.working")
                            : t("auth.spaceInvite.joinBrowser")}
                        </Button>
                      </Show>
                    </div>
                    {/* The desktop action is drawn in both orders, so the
                        way to get the desktop app stays beside it either way:
                        a reader who last chose the browser may still want it. */}
                    <p class="auth__hint">
                      {t("auth.spaceInvite.desktopHint")}
                      <Show when={appEntry()}>
                        {" "}
                        <Button
                          variant="link"
                          type="button"
                          disabled={pending()}
                          onClick={() => setAppsOpen(true)}
                        >
                          {t("clientApps.invite.install")}
                        </Button>
                      </Show>
                    </p>
                  </Show>
                </form>
              )}
            </Show>
            <Show when={nameTaken() && nameTakenAccount()}>
              {(account) => <AlternateSpaceNameForm token={props.token} account={account()} />}
            </Show>
            <Show when={!props.config?.account && !nameTaken()}>
              <Show when={!passwordLogin()}>
                <p class="auth__hint">{t("auth.spaceInvite.externalOnly")}</p>
              </Show>
              <ExternalProviders
                providers={props.config?.external_providers ?? []}
                spaceInvite={props.token === "" ? undefined : props.token}
                returnTo={deviceReturnTo()}
                disabled={pending()}
              />
              <Show
                when={passwordLogin()}
                fallback={
                  <Button variant="link" href={loginHref()} class="auth__link">
                    {t("auth.spaceInvite.haveAccount")}
                  </Button>
                }
              >
                <Show
                  when={props.config?.require_email === true}
                  fallback={
                    <Show
                      when={!provisionPending()}
                      fallback={
                        <div class="form" aria-busy={pending() ? "true" : "false"}>
                          <Show when={error()}>
                            {(message) => <Banner tone="error">{message()}</Banner>}
                          </Show>
                          <p class="auth__hint" role="status">
                            {t("auth.spaceInvite.provisionPending")}
                          </p>
                          <Button
                            variant="primary"
                            wide
                            type="button"
                            disabled={pending()}
                            onClick={() => void accept()}
                          >
                            {t("auth.spaceInvite.provisionRetry")}
                          </Button>
                        </div>
                      }
                    >
                      <form
                        class="form"
                        aria-busy={pending() ? "true" : "false"}
                        onSubmit={(event) => void register(event)}
                      >
                        <Field label={t("auth.identifier.username")}>
                          <Input
                            name="username"
                            autocomplete="username"
                            autocapitalize="none"
                            spellcheck={false}
                            required
                            disabled={pending()}
                            value={identifier()}
                            onInput={(event) => setIdentifier(event.currentTarget.value)}
                          />
                        </Field>
                        <Field label={t("auth.password")}>
                          <PasswordInput
                            name="password"
                            autocomplete="new-password"
                            minlength={8}
                            required
                            disabled={pending()}
                            value={password()}
                            onInput={(event) => setPassword(event.currentTarget.value)}
                            showLabel={t("common.showSecret")}
                            hideLabel={t("common.hideSecret")}
                          />
                        </Field>
                        <Show when={error()}>
                          {(message) => <Banner tone="error">{message()}</Banner>}
                        </Show>
                        <Button variant="primary" wide type="submit" disabled={pending()}>
                          {pending() ? t("auth.working") : t("auth.spaceInvite.createAccount")}
                        </Button>
                        <Button variant="link" href={loginHref()} class="auth__link">
                          {t("auth.spaceInvite.haveAccount")}
                        </Button>
                      </form>
                    </Show>
                  }
                >
                  <Show
                    when={props.register === true}
                    fallback={
                      <div class="auth__actions auth__actions--stack">
                        <Button variant="primary" wide href={registerHref()}>
                          {t("auth.spaceInvite.createAccount")}
                        </Button>
                        <Button variant="quiet" wide href={loginHref()}>
                          {t("auth.spaceInvite.haveAccount")}
                        </Button>
                      </div>
                    }
                  >
                    <Show
                      when={!provisionPending()}
                      fallback={
                        <div class="form" aria-busy={pending() ? "true" : "false"}>
                          <Show when={error()}>
                            {(message) => <Banner tone="error">{message()}</Banner>}
                          </Show>
                          <p class="auth__hint" role="status">
                            {t("auth.spaceInvite.provisionPending")}
                          </p>
                          <Button
                            variant="primary"
                            wide
                            type="button"
                            disabled={pending()}
                            onClick={() => void accept()}
                          >
                            {t("auth.spaceInvite.provisionRetry")}
                          </Button>
                        </div>
                      }
                    >
                      <form
                        class="form"
                        aria-busy={pending() ? "true" : "false"}
                        onSubmit={(event) => void registerHosted(event)}
                      >
                        <Field
                          label={t("auth.identifier.email")}
                          hint={
                            props.config?.email_delivery === true
                              ? t("auth.verification.hint")
                              : undefined
                          }
                        >
                          <div class="auth__email-row">
                            <Input
                              class="auth__email-input"
                              name="email"
                              type="email"
                              autocomplete="email"
                              required
                              disabled={pending()}
                              value={identifier()}
                              onInput={(event) => {
                                setIdentifier(event.currentTarget.value);
                                setCodeSent(false);
                                setVerificationRequired(false);
                                setCode("");
                                cooldown.reset();
                              }}
                            />
                            <Show when={props.config?.email_delivery === true}>
                              <Button
                                class="auth__email-send"
                                variant={codeSent() ? "quiet" : "soft"}
                                type="button"
                                disabled={
                                  pending() || cooldown.active() || identifier().trim() === ""
                                }
                                onClick={() => void sendCode()}
                              >
                                {sendCodeLabel()}
                              </Button>
                            </Show>
                          </div>
                        </Field>
                        <Show when={codeSent()}>
                          <Field label={t("auth.verification.code")}>
                            <Input
                              class="mono"
                              name="verification_code"
                              inputmode="numeric"
                              autocomplete="one-time-code"
                              pattern="[0-9]{6}"
                              maxlength={6}
                              required
                              disabled={pending()}
                              value={code()}
                              onInput={(event) => setCode(normalizeCode(event.currentTarget.value))}
                            />
                          </Field>
                        </Show>
                        <Field label={t("auth.displayName")}>
                          <Input
                            name="display_name"
                            autocomplete="name"
                            maxlength={64}
                            required
                            disabled={pending()}
                            value={displayName()}
                            onInput={(event) => setDisplayName(event.currentTarget.value)}
                          />
                        </Field>
                        <Field label={t("auth.password")}>
                          <PasswordInput
                            name="password"
                            autocomplete="new-password"
                            minlength={8}
                            required
                            disabled={pending()}
                            value={password()}
                            onInput={(event) => setPassword(event.currentTarget.value)}
                            showLabel={t("common.showSecret")}
                            hideLabel={t("common.hideSecret")}
                          />
                        </Field>
                        <Show when={error()}>
                          {(message) => <Banner tone="error">{message()}</Banner>}
                        </Show>
                        <Button
                          variant="primary"
                          wide
                          type="submit"
                          disabled={
                            pending() || (props.config?.email_delivery === true && !codeSent())
                          }
                        >
                          {pending() ? t("auth.working") : t("auth.spaceInvite.createAccount")}
                        </Button>
                        <Button variant="link" href={loginHref()} class="auth__link">
                          {t("auth.spaceInvite.haveAccount")}
                        </Button>
                      </form>
                    </Show>
                  </Show>
                </Show>
              </Show>
            </Show>
          </>
        )}
      </Show>
      <Show when={appsOpen()}>
        <Loading fallback={null}>
          <GetAppsDialog
            deployment={props.config ?? { root_origin: window.location.origin }}
            downloads={downloads()}
            location={pageLocation}
            env={clientEnv}
            onClose={() => setAppsOpen(false)}
          />
        </Loading>
      </Show>
    </AuthShell>
  );
}
