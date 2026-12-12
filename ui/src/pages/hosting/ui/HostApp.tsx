import { createEffect, createSignal, onSettled, Show } from "solid-js";
import type { AdmissionSettings, HostAccount, RegistrationMode } from "@/shared/api";
import {
  fragmentToken,
  LoginView,
  ResetView,
  returnToFromLocation,
  SetupView,
  SpaceInviteView,
} from "@/shared/authentication";
import { t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import { closeShortcutLayer } from "@/shared/lib/shortcuts";
import { watchSystemTheme } from "@/shared/lib/theme";
import { TerminalApprovalPage } from "@/shared/terminal";
import Brand from "@/shared/ui/Brand";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import { createAdminActions } from "../model/adminActions";
import { createAdminBillingActions } from "../model/adminBillingActions";
import { createEmailVerification } from "../model/emailVerification";
import { call, HostError } from "../model/hostApi";
import {
  deviceCodeFromLocation,
  enterInvitationRoute,
  inviteTokenFromLocation,
  isAccountLocation,
  isAdminLocation,
  isDeviceLocation,
  isJoinLocation,
  isLoginLocation,
  isRegisterLocation,
  isResetLocation,
  isSpaceInviteLocation,
  spaceInviteTokenFromLocation,
  spaceReturnFailedFromLocation,
  spaceReturnFromLocation,
  tookReturnAttempt,
} from "../model/hostLocation";
import type {
  Account,
  Config,
  Invitation,
  Space,
  SpacesResponse,
  UrlResponse,
} from "../model/hostTypes";
import { createJoinFlow, type JoinRefs } from "../model/joinFlow";
import { createOperatorInvitations, type OperatorRefs } from "../model/operatorInvitations";
import { createSpaceActions, type SpaceActionRefs } from "../model/spaceActions";
import AdminView from "./AdminView";
import "./HostApp.css";
import HostAccountPage from "./HostAccountPage";
import JoinView from "./JoinView";
import OperatorInvitationControls from "./OperatorInvitationControls";
import { SpaceDeleteDialog, SpaceLeaveDialog } from "./SpaceDialogs";
import SpacesHome from "./SpacesHome";

type InvitationStatus = "pending" | "used" | "expired";

function invitationStatus(invitation: Invitation): InvitationStatus {
  if (invitation.used_at !== null) return "used";
  if (invitation.expires === true || invitation.expires_at <= Date.now() * 1_000) return "expired";
  return "pending";
}

export default function HostApp() {
  const [config, setConfig] = createSignal<Config | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [returning, setReturning] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [spaces, setSpaces] = createSignal<Space[]>([]);
  const [notice, setNotice] = createSignal<string | null>(null);
  const operatorRefs: OperatorRefs = {};
  const [admin, setAdmin] = createSignal(isAdminLocation());
  const [resetting, setResetting] = createSignal(isResetLocation());
  const [device, setDevice] = createSignal(isDeviceLocation());
  const [accountPage, setAccountPage] = createSignal(isAccountLocation());
  const [returnSpaceId, setReturnSpaceId] = createSignal(spaceReturnFromLocation());
  const [returnFailed, setReturnFailed] = createSignal(spaceReturnFailedFromLocation());
  const [loginReturnTo, setLoginReturnTo] = createSignal(returnToFromLocation());
  const [joining, setJoining] = createSignal(isJoinLocation());
  const [inviteToken, setInviteToken] = createSignal(inviteTokenFromLocation());
  const [loginJoin, setLoginJoin] = createSignal(
    isLoginLocation() && new URLSearchParams(window.location.search).get("join") === "1",
  );
  const [registering, setRegistering] = createSignal(isRegisterLocation());
  const [spaceJoining, setSpaceJoining] = createSignal(
    isSpaceInviteLocation() || isRegisterLocation(),
  );
  const [spaceInviteToken, setSpaceInviteToken] = createSignal(spaceInviteTokenFromLocation());
  const [sendingCode, setSendingCode] = createSignal<"invite" | "space" | null>(null);
  const [emailCode, setEmailCode] = createSignal("");
  const [emailCodeSent, setEmailCodeSent] = createSignal(false);
  const [emailCodeBusy, setEmailCodeBusy] = createSignal<"request" | "verify" | null>(null);
  const [emailVerificationError, setEmailVerificationError] = createSignal<string | null>(null);
  const account = () => config()?.account ?? null;
  // A browser sent to the root to sign in for one Space names it in `?space=`.
  // The provider round trip must come back to this same entry, or the callback
  // lands on Your Spaces and loses the Space the visitor was opening.
  const loginReturnTarget = () =>
    loginReturnTo() !== ""
      ? loginReturnTo()
      : returnSpaceId() !== ""
        ? `/login?space=${encodeURIComponent(returnSpaceId())}`
        : "";
  // A desktop connect that carried a Space invitation opens the device page
  // with the token in its fragment. An invite-only Deployment has no sign-up
  // of its own, so a new invited Account is sent to the invitation's own
  // registration route; the token keeps riding in the fragment there, and the
  // pending device code rides in the query so the join can return to it.
  const deviceCodeForInvite = () => {
    const direct = deviceCodeFromLocation();
    if (direct !== null) return direct;
    // The signed-out device route rewrites its address to /login?return_to=…
    // before the link is read back; the code then lives in that return target.
    const returnTo = loginReturnTo();
    if (returnTo === "") return null;
    const code = new URL(returnTo, window.location.origin).searchParams.get("code")?.trim() ?? "";
    return code === "" ? null : code;
  };
  const deviceInviteRegisterHref = () => {
    const token = spaceInviteToken();
    if (token === "" || config()?.registration_mode === "open") return undefined;
    const code = deviceCodeForInvite();
    const query = code === null ? "" : `?device=${encodeURIComponent(code)}`;
    return `/space-invite${query}#${encodeURIComponent(token)}`;
  };
  const joinRefs: JoinRefs = {};
  const spaceActionRefs: SpaceActionRefs = {};
  let emailCodeInput: HTMLInputElement | undefined;

  const {
    email,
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
  } = createJoinFlow({
    busy,
    withBusy,
    joining,
    joinToken: inviteToken,
    account,
    config,
    setConfig,
    setError,
    setNotice,
    setSendingCode,
    setInviteToken,
    setJoining,
    setAdmin,
    resetEmailVerification,
    loadAccountData,
    refs: joinRefs,
  });

  const {
    adminAccounts,
    setAdminAccounts,
    adminSpaces,
    setAdminSpaces,
    adminSystem,
    setAdminSystem,
    loadingSystem,
    adminTab,
    setAdminTab,
    armedAccount,
    setArmedAccount,
    armedResetAuthenticator,
    setArmedResetAuthenticator,
    armedSpace,
    setArmedSpace,
    armedReleaseAddress,
    setArmedReleaseAddress,
    loadAdminAccounts,
    loadAdminSpaces,
    loadAdminSystem,
    selectAdminTab,
    protectedAccount,
    toggleAccount,
    resetAccountAuthenticator,
    toggleSpace,
    restoreSpace,
    releaseSpaceAddress,
    sendTestEmail,
  } = createAdminActions({
    busy,
    withBusy,
    account,
    setSpaces,
    setNotice,
    setError,
  });
  const adminBilling = createAdminBillingActions({
    busy,
    withBusy,
    setNotice,
    setError,
  });

  const singleSpace = () => config()?.ux_mode === "single";

  function handleSelectAdminTab(tab: Parameters<typeof selectAdminTab>[0]) {
    selectAdminTab(tab);
    adminBilling.disarmBilling();
    if (tab === "models") void adminBilling.loadAdminModels();
    if (tab === "credits") {
      void adminBilling.loadAdminCredits();
      void adminBilling.loadAdminUsage();
    }
    if (tab === "system") {
      void loadAdminSystem();
      if (singleSpace()) void adminBilling.loadBillingConfig();
    }
  }

  async function saveAdmission(mode: RegistrationMode, defaultSpaceQuota: number): Promise<void> {
    await withBusy(async () => {
      const updated = await call<AdmissionSettings>("PATCH", "/api/host/admin/admission", {
        registration_mode: mode,
        default_space_quota: defaultSpaceQuota,
      });
      setConfig((current) =>
        current
          ? {
              ...current,
              registration_mode: updated.registration_mode,
              default_space_quota: updated.default_space_quota,
            }
          : current,
      );
      setNotice(t("host.admin.admission.saved"));
    });
  }

  const ownedSpaceCount = () =>
    spaces().filter((space) => space.owner_account_id === account()?.id).length;
  const ownsSpace = (space: Space) =>
    space.role === "owner" || space.owner_account_id === account()?.id;

  const {
    invitations,
    setInvitations,
    invitationQuota,
    setInvitationQuota,
    setGenerated,
    copyState,
    resetCopy,
    armedRevoke,
    setArmedRevoke,
    loadInvitations,
    generateInvitation,
    generatedLink,
    copyInvitation,
    revokeInvitation,
  } = createOperatorInvitations({
    busy,
    withBusy,
    setError,
    setNotice,
    invitationStatus,
    refs: operatorRefs,
  });

  const {
    spaceName,
    setSpaceName,
    spaceAddress,
    setSpaceAddress,
    renaming,
    setRenaming,
    renameTo,
    setRenameTo,
    deletingSpace,
    setDeletingSpace,
    leavingSpace,
    setLeavingSpace,
    create,
    rename,
    requestDeleteSpace,
    spaceDeleted,
    requestLeaveSpace,
    spaceLeft,
    submitRename,
    open,
  } = createSpaceActions({
    busy,
    withBusy,
    ownsSpace,
    setSpaces,
    setAdminSpaces,
    setNotice,
    loadSpaces,
    refs: spaceActionRefs,
  });

  const emailVerification = createEmailVerification({
    busy,
    withBusy,
    emailCode,
    setEmailCode,
    setEmailCodeSent,
    setEmailCodeBusy,
    setEmailVerificationError,
    setConfig,
    setAdminAccounts,
    resetEmailVerification,
    setNotice,
    refs: {
      get emailCode() {
        return emailCodeInput;
      },
      get spacesHeading() {
        return spaceActionRefs.spacesHeading;
      },
    },
  });

  function resetEmailVerification() {
    setEmailCode("");
    setEmailCodeSent(false);
    setEmailCodeBusy(null);
    setEmailVerificationError(null);
  }

  function syncRoute() {
    setJoining(isJoinLocation());
    setInviteToken(inviteTokenFromLocation());
    setLoginJoin(
      isLoginLocation() && new URLSearchParams(window.location.search).get("join") === "1",
    );
    setRegistering(isRegisterLocation());
    setSpaceJoining(isSpaceInviteLocation() || isRegisterLocation());
    setSpaceInviteToken(spaceInviteTokenFromLocation());
    setAdmin(isAdminLocation());
    setResetting(isResetLocation());
    setDevice(isDeviceLocation());
    setAccountPage(isAccountLocation());
    setReturnSpaceId(spaceReturnFromLocation());
    setReturnFailed(spaceReturnFailedFromLocation());
    setLoginReturnTo(returnToFromLocation());
  }

  async function load() {
    setLoading(true);
    setError(null);
    try {
      const value = await call<Config>("GET", "/api/host/config");
      setConfig(value);
      if (new URLSearchParams(window.location.search).get("notice") === "leave_pending") {
        setNotice(t("host.notice.leave_pending"));
      }
      resetEmailVerification();
      if (value.account && loginReturnTo() !== "") {
        window.history.replaceState(null, "", loginReturnTo());
        syncRoute();
        if (device() || accountPage()) return;
      }
      if (value.account && !spaceJoining() && !resetting() && !device() && !accountPage()) {
        await enterReturnSpace(value.account, value.ux_mode);
      } else {
        setSpaces([]);
        setInvitations([]);
        setGenerated(null);
        setAdminAccounts([]);
        setAdminSpaces([]);
        setAdminSystem(null);
        setArmedAccount(null);
        setArmedSpace(null);
        setArmedReleaseAddress(null);
      }
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : t("host.error.generic"));
    } finally {
      setLoading(false);
    }
  }

  async function loadSpaces() {
    const value = await call<SpacesResponse>("GET", "/api/host/spaces");
    setSpaces(value.spaces);
  }

  async function loadAccountData(
    value: Account,
    availableSpaces?: Space[],
    uxMode: Config["ux_mode"] | undefined = config()?.ux_mode,
  ) {
    if (availableSpaces !== undefined) setSpaces(availableSpaces);
    const single = uxMode === "single";
    const requests = !single && availableSpaces === undefined ? [loadSpaces()] : [];
    if (admin() && value.is_operator) {
      if (single) {
        if (adminTab() !== "accounts" && adminTab() !== "access" && adminTab() !== "system") {
          setAdminTab("accounts");
        }
        requests.push(loadAdminAccounts(), loadAdminSystem(), adminBilling.loadBillingConfig());
      } else {
        requests.push(loadInvitations(), loadAdminAccounts(), loadAdminSpaces());
      }
    }
    await Promise.all(requests);
  }

  function clearSpaceReturn() {
    setReturnSpaceId("");
    setReturnFailed(false);
    const url = new URL(window.location.href);
    url.searchParams.delete("space");
    url.searchParams.delete("failed");
    window.history.replaceState(null, "", `${url.pathname}${url.search}${url.hash}`);
  }

  async function enterReturnSpace(value: Account, uxMode?: Config["ux_mode"]) {
    const spaceId = returnSpaceId();
    if (!spaceId || returnFailed()) {
      const failed = returnFailed();
      clearSpaceReturn();
      setError(failed ? t("host.login.return_failed") : null);
      await loadAccountData(value, undefined, uxMode);
      return;
    }
    if (tookReturnAttempt(spaceId)) {
      clearSpaceReturn();
      setError(t("host.login.return_failed"));
      await loadAccountData(value, undefined, uxMode);
      return;
    }
    setReturning(true);
    setError(null);
    try {
      let availableSpaces: Space[] | undefined;
      let target: Space | undefined;
      try {
        const answer = await call<SpacesResponse>("GET", "/api/host/spaces");
        availableSpaces = answer.spaces;
        target = availableSpaces.find((space) => space.id === spaceId);
      } catch (reason) {
        setError(reason instanceof Error ? reason.message : t("host.error.generic"));
        clearSpaceReturn();
        await loadAccountData(value);
        return;
      }
      if (!target) {
        setError(t("host.login.return_unavailable"));
        clearSpaceReturn();
        await loadAccountData(value, availableSpaces);
        return;
      }
      try {
        const answer = await call<UrlResponse>(
          "POST",
          `/api/host/spaces/${encodeURIComponent(target.id)}/enter`,
        );
        browserLocation.assign(answer.url);
      } catch (reason) {
        setError(reason instanceof Error ? reason.message : t("host.error.generic"));
        clearSpaceReturn();
        await loadAccountData(value, availableSpaces);
      }
    } finally {
      setReturning(false);
    }
  }

  async function afterLogin(value: Account) {
    setConfig((current) => (current ? { ...current, account: value } : current));
    resetEmailVerification();
    if (loginReturnTo() !== "") {
      window.history.replaceState(null, "", loginReturnTo());
      syncRoute();
      if (device() || accountPage()) return;
    }
    if (returnSpaceId() !== "") {
      await enterReturnSpace(value);
      return;
    }
    if (singleSpace()) {
      if (!admin()) {
        browserLocation.assign("/");
        return;
      }
      window.history.replaceState(null, "", "/admin");
      syncRoute();
      await loadAccountData(value);
      return;
    }
    window.history.replaceState(null, "", "/your-spaces");
    syncRoute();
    await loadAccountData(value);
  }

  async function afterSetup(value: HostAccount) {
    setConfig((current) => (current ? { ...current, initialized: true, account: value } : current));
    if (singleSpace()) {
      if (!admin()) {
        browserLocation.assign("/");
        return;
      }
      window.history.replaceState(null, "", "/admin");
      syncRoute();
      await loadAccountData(value);
      return;
    }
    window.history.replaceState(null, "", "/your-spaces");
    syncRoute();
    await loadAccountData(value);
  }

  function logout() {
    void withBusy(async () => {
      await call("POST", "/api/host/logout", {});
      setConfig((current) => (current ? { ...current, account: null } : current));
      resetEmailVerification();
      setSpaces([]);
      setInvitations([]);
      setGenerated(null);
      resetCopy();
      setArmedRevoke(null);
      setAdminAccounts([]);
      setAdminSpaces([]);
      setAdminSystem(null);
      adminBilling.resetAdminBilling();
      setArmedAccount(null);
      setArmedResetAuthenticator(null);
      setArmedSpace(null);
      setArmedReleaseAddress(null);
    });
  }

  function signedOut() {
    setConfig((current) => (current ? { ...current, account: null } : current));
    setSpaces([]);
    setSessionsCleared();
    window.history.replaceState(null, "", "/login");
    syncRoute();
  }

  function setSessionsCleared() {
    setInvitations([]);
    setGenerated(null);
    setAdminAccounts([]);
    setAdminSpaces([]);
  }

  function joinInvitation(url: string) {
    setError(null);
    setNotice(null);
    enterInvitationRoute(url);
  }

  onSettled(() => {
    // The Host page draws the same theme as the client: while System is chosen
    // it follows the device instead of holding the preference it opened with.
    const stopTheme = watchSystemTheme();
    syncRoute();
    window.addEventListener("hashchange", syncRoute);
    window.addEventListener("popstate", syncRoute);
    void load();
    return () => {
      stopTheme();
      window.removeEventListener("hashchange", syncRoute);
      window.removeEventListener("popstate", syncRoute);
    };
  });

  createEffect(
    () => device() && !loading() && account() === null,
    (shouldRedirect) => {
      if (!shouldRedirect) return;
      const code = deviceCodeFromLocation();
      const target = `/device${code === null ? "" : `?code=${encodeURIComponent(code)}`}`;
      setLoginReturnTo(target);
      window.history.replaceState(null, "", `/login?return_to=${encodeURIComponent(target)}`);
    },
  );

  async function withBusy<T>(action: () => Promise<T>): Promise<T | undefined> {
    if (busy()) return undefined;
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      return await action();
    } catch (reason) {
      setError(
        reason instanceof HostError && reason.code === "freeze_incomplete"
          ? t("host.admin.accounts.freeze_incomplete")
          : reason instanceof HostError && reason.status === 503
            ? t("host.error.generic")
            : reason instanceof Error
              ? reason.message
              : t("host.error.generic"),
      );
      if (reason instanceof HostError && reason.code === "freeze_incomplete") {
        void loadAdminAccounts().catch(() => undefined);
      }
    } finally {
      setBusy(false);
    }
  }

  const invitationControls = () => (
    <OperatorInvitationControls
      busy={busy()}
      invitationQuota={invitationQuota()}
      setInvitationQuota={setInvitationQuota}
      generateInvitation={generateInvitation}
      generatedLink={generatedLink()}
      copyState={copyState()}
      copyInvitation={copyInvitation}
      invitations={invitations()}
      armedRevoke={armedRevoke()}
      setArmedRevoke={setArmedRevoke}
      revokeInvitation={revokeInvitation}
      invitationStatus={invitationStatus}
      setInviteUrl={(element) => {
        operatorRefs.inviteUrl = element;
      }}
    />
  );

  const spacesHomeState = {
    get account() {
      return account();
    },
    get spaces() {
      return spaces();
    },
    get ownedSpaceCount() {
      return ownedSpaceCount();
    },
    get busy() {
      return busy();
    },
    get spaceName() {
      return spaceName();
    },
    get spaceAddress() {
      return spaceAddress();
    },
    get renaming() {
      return renaming();
    },
    get renameTo() {
      return renameTo();
    },
    get emailVerification() {
      return config()?.email_delivery === true;
    },
    get initialCreditEnabled() {
      return config()?.initial_credit_enabled === true;
    },
    get emailCode() {
      return emailCode();
    },
    get emailCodeSent() {
      return emailCodeSent();
    },
    get emailCodeBusy() {
      return emailCodeBusy();
    },
    get emailVerificationError() {
      return emailVerificationError();
    },
  };
  const spacesHomeActions = {
    setSpaceName,
    setSpaceAddress,
    setRenaming,
    setRenameTo,
    setEmailCode,
    setEmailVerificationError,
    ownsSpace,
    create,
    rename,
    submitRename,
    requestEmailCode: emailVerification.requestEmailCode,
    verifyEmail: emailVerification.verifyEmail,
    requestDeleteSpace,
    requestLeaveSpace,
    open,
    joinInvitation,
  };

  // The Host entry has no signed-in route to own Escape, but its Space menu
  // and its dialogs register shortcut layers all the same.
  createEffect(
    () => undefined,
    () => {
      const onKey = (event: KeyboardEvent) => {
        if (event.key !== "Escape" || event.defaultPrevented) return;
        if (closeShortcutLayer()) event.preventDefault();
      };
      document.addEventListener("keydown", onKey);
      return () => document.removeEventListener("keydown", onKey);
    },
  );

  // AuthShell views (LoginView, SetupView, ResetView, SpaceInviteView, and
  // signed-out /device) render their own standalone single-line entry header;
  // omit HostApp's bar there so no double header stacks above the form.
  const hasOwnEntryHeader = () =>
    !loading() &&
    !returning() &&
    config() !== null &&
    ((joining() && inviteLogin() && !resetting()) ||
      (spaceJoining() && !resetting()) ||
      resetting() ||
      (device() && !account()) ||
      (!joining() &&
        !spaceJoining() &&
        !resetting() &&
        !device() &&
        (!config()?.initialized || !account())));

  return (
    <div class="host">
      <Show when={!hasOwnEntryHeader()}>
        <header class="host__bar">
          {/* One single-line head: the mark on the left is the way home, and the
              language switch stays on the right at every width. */}
          <a class="host__brand" href="/" aria-label="Neha">
            <Brand compact />
          </a>
          <div class="host__bar-actions">
            <Show when={account()}>
              {(known) => (
                <>
                  <span class="host__who">{known().display_name}</span>
                  <Show when={!singleSpace()}>
                    <a class="btn btn--quiet" href="/account">
                      {t("settings.section.account")}
                    </a>
                  </Show>
                  <button class="btn btn--quiet" type="button" onClick={logout} disabled={busy()}>
                    {t("host.logout")}
                  </button>
                </>
              )}
            </Show>
            <LocaleSwitch />
          </div>
        </header>
      </Show>
      <main
        class={`host__main${admin() ? " host__main--admin" : ""}${
          !account() ? " host__main--entry" : ""
        }${device() ? " host__main--device" : ""}`}
      >
        <Show
          when={!loading() && !returning() && config()}
          fallback={<p class="host__muted">{t(admin() ? "host.admin.loading" : "host.loading")}</p>}
        >
          {(known) => (
            <>
              <Show when={error()}>
                <div class="host__error" role="alert">
                  <span>{error()}</span>
                  <Show when={admin() && account()?.is_operator}>
                    <button
                      class="btn btn--quiet"
                      type="button"
                      onClick={() => void load()}
                      disabled={busy()}
                    >
                      {t("host.admin.retry")}
                    </button>
                  </Show>
                </div>
              </Show>
              <Show when={notice()}>
                {(message) => (
                  <p class="host__notice" role="status">
                    {message()}
                  </p>
                )}
              </Show>

              <Show when={joining() && inviteLogin() && !resetting()}>
                <LoginView
                  config={known()}
                  accountInvitationToken={inviteToken()}
                  clearFragmentOnSubmit
                  onAuthed={resumeAfterLogin}
                />
              </Show>

              <Show when={joining() && !inviteLogin() && !resetting()}>
                <JoinView
                  inviteToken={inviteToken()}
                  account={account()}
                  config={known()}
                  busy={busy()}
                  email={email()}
                  displayName={displayName()}
                  password={password()}
                  inviteCode={inviteCode()}
                  inviteCodeSent={inviteCodeSent()}
                  inviteQuota={inviteQuota()}
                  inviteQuotaTarget={inviteQuotaTarget()}
                  inviteQuotaEnough={inviteQuotaEnough()}
                  inviteQuotaFailed={inviteQuotaFailed()}
                  sendingCode={sendingCode()}
                  setDisplayName={setDisplayName}
                  setPassword={setPassword}
                  setInviteCode={setInviteCode}
                  setCodeInput={(element) => {
                    joinRefs.code = element;
                  }}
                  updateInviteEmail={updateInviteEmail}
                  sendInviteCode={sendInviteCode}
                  acceptInvitation={acceptInvitation}
                  redeemInvitation={redeemInvitation}
                  switchInviteMode={switchInviteMode}
                />
              </Show>

              <Show when={spaceJoining() && !resetting()}>
                <SpaceInviteView
                  config={known()}
                  token={spaceInviteToken()}
                  register={registering()}
                />
              </Show>

              <Show when={resetting()}>
                <ResetView config={known()} />
              </Show>

              <Show when={device()}>
                <Show
                  when={account()}
                  fallback={
                    <LoginView
                      config={known()}
                      returnTo={
                        loginReturnTo() ||
                        `/device${deviceCodeFromLocation() === null ? "" : `?code=${encodeURIComponent(deviceCodeFromLocation() ?? "")}`}`
                      }
                      inviteRegisterHref={deviceInviteRegisterHref()}
                      onAuthed={afterLogin}
                    />
                  }
                >
                  {(value) => (
                    <TerminalApprovalPage
                      account={value()}
                      code={deviceCodeFromLocation()}
                      onLeave={() => {
                        window.history.replaceState(null, "", "/your-spaces");
                        syncRoute();
                      }}
                      onOpenSessions={() => {
                        window.history.replaceState(null, "", "/account");
                        syncRoute();
                      }}
                    />
                  )}
                </Show>
              </Show>

              <Show
                when={
                  !joining() && !spaceJoining() && !resetting() && !device() && !known().initialized
                }
              >
                <SetupView config={known()} token={fragmentToken()} onAuthed={afterSetup} />
              </Show>

              <Show
                when={
                  !joining() &&
                  !spaceJoining() &&
                  !resetting() &&
                  !device() &&
                  known().initialized &&
                  !account()
                }
              >
                <LoginView
                  config={known()}
                  returnTo={loginReturnTarget()}
                  invitationToken={loginJoin() ? spaceInviteToken() : undefined}
                  onAuthed={afterLogin}
                />
              </Show>

              <Show when={accountPage() && account()}>
                <HostAccountPage
                  account={account() as HostAccount}
                  config={known()}
                  onSignedOut={signedOut}
                  onEmailChanged={(value) =>
                    setConfig((current) => (current ? { ...current, account: value } : current))
                  }
                />
              </Show>

              <Show
                when={
                  !singleSpace() &&
                  !joining() &&
                  !spaceJoining() &&
                  !resetting() &&
                  !device() &&
                  !accountPage() &&
                  account() &&
                  !admin()
                }
              >
                <SpacesHome
                  state={spacesHomeState}
                  actions={spacesHomeActions}
                  refs={{
                    setSpacesHeading: (element) => {
                      spaceActionRefs.spacesHeading = element;
                    },
                    setEmailCodeInput: (element) => {
                      emailCodeInput = element;
                    },
                  }}
                  domain={known().domain ?? ""}
                  origin={known().root_origin}
                />
              </Show>

              <Show
                when={
                  !joining() &&
                  !spaceJoining() &&
                  !resetting() &&
                  !device() &&
                  !accountPage() &&
                  admin() &&
                  account()
                }
              >
                <Show
                  when={account()?.is_operator}
                  fallback={
                    <section class="host__card">
                      <h1>{t("host.admin.forbidden.title")}</h1>
                      <p class="host__muted">{t("host.admin.forbidden.hint")}</p>
                      <a class="btn btn--quiet" href="/">
                        {t(singleSpace() ? "host.admin.backToSpace" : "host.admin.back")}
                      </a>
                    </section>
                  }
                >
                  <AdminView
                    singleSpace={singleSpace()}
                    adminTab={adminTab()}
                    onTab={handleSelectAdminTab}
                    adminAccounts={adminAccounts()}
                    adminSpaces={adminSpaces()}
                    adminSystem={adminSystem()}
                    loadingSystem={loadingSystem()}
                    operatorEmail={account()?.email}
                    busy={busy()}
                    domain={known().domain}
                    accountId={account()?.id}
                    armedAccount={armedAccount()}
                    armedResetAuthenticator={armedResetAuthenticator()}
                    armedSpace={armedSpace()}
                    armedReleaseAddress={armedReleaseAddress()}
                    onCancelAccount={() => setArmedAccount(null)}
                    onCancelResetAuthenticator={() => setArmedResetAuthenticator(null)}
                    onCancelSpace={() => setArmedSpace(null)}
                    onCancelReleaseAddress={() => setArmedReleaseAddress(null)}
                    protectedAccount={protectedAccount}
                    toggleAccount={toggleAccount}
                    resetAccountAuthenticator={resetAccountAuthenticator}
                    toggleSpace={toggleSpace}
                    restoreSpace={restoreSpace}
                    releaseSpaceAddress={releaseSpaceAddress}
                    onTestMail={sendTestEmail}
                    invitationControls={invitationControls}
                    billing={adminBilling}
                    registrationMode={known().registration_mode ?? "invite_only"}
                    defaultSpaceQuota={known().default_space_quota ?? 1}
                    onSaveAdmission={saveAdmission}
                    emailVerification={known()?.email_delivery === true}
                    accountEmailVerified={account()?.email_verified === true}
                  />
                </Show>
              </Show>
            </>
          )}
        </Show>
      </main>
      <Show when={deletingSpace()}>
        {(space) => (
          <SpaceDeleteDialog
            space={space()}
            restoreFocus={spaceActionRefs.deleteTrigger}
            onClose={() => setDeletingSpace(null)}
            onDeleted={spaceDeleted}
          />
        )}
      </Show>
      <Show when={leavingSpace()}>
        {(space) => (
          <SpaceLeaveDialog
            space={space()}
            restoreFocus={spaceActionRefs.leaveTrigger}
            onClose={() => setLeavingSpace(null)}
            onLeft={spaceLeft}
          />
        )}
      </Show>
    </div>
  );
}
