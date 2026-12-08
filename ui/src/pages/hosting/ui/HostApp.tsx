import { createEffect, createSignal, onSettled, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import { closeShortcutLayer } from "@/shared/lib/shortcuts";
import { watchSystemTheme } from "@/shared/lib/theme";
import Brand from "@/shared/ui/Brand";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import { createAdminActions } from "../model/adminActions";
import { createAdminBillingActions } from "../model/adminBillingActions";
import { createEmailVerification } from "../model/emailVerification";
import { call, HostError } from "../model/hostApi";
import {
  enterInvitationRoute,
  inviteTokenFromLocation,
  isAdminLocation,
  isJoinLocation,
  isResetLocation,
  isSpaceInviteLocation,
  spaceInviteTokenFromLocation,
  spaceReturnFailedFromLocation,
  spaceReturnFromLocation,
  tookReturnAttempt,
} from "../model/hostLocation";
import type { Account, Config, Invitation, Space } from "../model/hostTypes";
import { createJoinFlow, type JoinRefs } from "../model/joinFlow";
import { createOperatorInvitations, type OperatorRefs } from "../model/operatorInvitations";
import { createSpaceActions, type SpaceActionRefs } from "../model/spaceActions";
import { createSpaceInviteFlow, type SpaceInviteRefs } from "../model/spaceInviteFlow";
import AdminView from "./AdminView";
import JoinView from "./JoinView";
import LoginView from "./LoginView";
import OperatorInvitationControls from "./OperatorInvitationControls";
import ResetView from "./ResetView";
import SetupView from "./SetupView";
import { SpaceDeleteDialog, SpaceLeaveDialog } from "./SpaceDialogs";
import SpaceInviteView from "./SpaceInviteView";
import SpacesHome from "./SpacesHome";
import "./HostApp.css";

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
  const [returnSpaceId, setReturnSpaceId] = createSignal(spaceReturnFromLocation());
  const [returnFailed, setReturnFailed] = createSignal(spaceReturnFailedFromLocation());

  const [token, setToken] = createSignal("");
  const [sendingCode, setSendingCode] = createSignal<"invite" | "space" | null>(null);
  const [resetEmail, setResetEmail] = createSignal("");
  const [resetCode, setResetCode] = createSignal("");
  const [resetNewPassword, setResetNewPassword] = createSignal("");
  const [resetConfirmPassword, setResetConfirmPassword] = createSignal("");
  const [resetCodeSent, setResetCodeSent] = createSignal(false);
  const [resetDone, setResetDone] = createSignal(false);
  const [resetSending, setResetSending] = createSignal(false);
  const resetRefs: {
    code?: HTMLInputElement;
    confirm?: HTMLInputElement;
    back?: HTMLAnchorElement;
  } = {};
  const [joining, setJoining] = createSignal(isJoinLocation());
  const [inviteToken, setInviteToken] = createSignal(inviteTokenFromLocation());
  const [spaceJoining, setSpaceJoining] = createSignal(isSpaceInviteLocation());
  const [spaceInviteToken, setSpaceInviteToken] = createSignal(spaceInviteTokenFromLocation());

  const [emailCode, setEmailCode] = createSignal("");
  const [emailCodeSent, setEmailCodeSent] = createSignal(false);
  const [emailCodeBusy, setEmailCodeBusy] = createSignal<"request" | "verify" | null>(null);
  const [emailVerificationError, setEmailVerificationError] = createSignal<string | null>(null);

  const account = () => config()?.account ?? null;

  const joinRefs: JoinRefs = {};
  const {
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
  const spaceInviteRefs: SpaceInviteRefs = {};

  const {
    spaceInviteLookup,
    spaceInviteLookupBusy,
    spaceInviteLookupError,
    setSpaceInviteLookupAttempt,
    spaceInviteNeedsName,
    spaceInviteName,
    setSpaceInviteName,
    spaceInviteNameError,
    setSpaceInviteNameError,
    spaceInviteMode,
    spaceRegisterCode,
    setSpaceRegisterCode,
    spaceRegisterCodeSent,
    switchSpaceInviteMode,
    updateSpaceRegisterEmail,
    acceptSpaceInvitation,
    sendSpaceRegisterCode,
    registerSpaceInvitation,
  } = createSpaceInviteFlow({
    busy,
    withBusy,
    spaceJoining,
    spaceToken: spaceInviteToken,
    account,
    config,
    setConfig,
    email,
    setEmail,
    displayName,
    password,
    setPassword,
    setError,
    setNotice,
    setSendingCode,
    refs: spaceInviteRefs,
  });
  const {
    adminAccounts,
    setAdminAccounts,
    adminSpaces,
    setAdminSpaces,
    adminTab,
    armedAccount,
    setArmedAccount,
    armedSpace,
    setArmedSpace,
    loadAdminAccounts,
    loadAdminSpaces,
    selectAdminTab,
    protectedAccount,
    toggleAccount,
    toggleSpace,
    restoreSpace,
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

  function handleSelectAdminTab(tab: Parameters<typeof selectAdminTab>[0]) {
    selectAdminTab(tab);
    adminBilling.disarmBilling();
    if (tab === "models") void adminBilling.loadAdminModels();
    if (tab === "credits") void adminBilling.loadAdminCredits();
  }
  const ownedSpaceCount = () =>
    spaces().filter((space) => space.owner_account_id === account()?.id).length;

  function ownsSpace(space: Space): boolean {
    return space.role === "owner" || space.owner_account_id === account()?.id;
  }

  function managesSpace(space: Space): boolean {
    return space.role === "admin" || ownsSpace(space);
  }

  const {
    invitations,
    setInvitations,
    invitationQuota,
    setInvitationQuota,
    setGenerated,
    copied,
    setCopied,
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
  const spaceActionRefs: SpaceActionRefs = {};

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
    managesSpace,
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
  const { requestEmailCode, verifyEmail } = emailVerification;
  let emailCodeInput: HTMLInputElement | undefined;

  function resetEmailVerification() {
    setEmailCode("");
    setEmailCodeSent(false);
    setEmailCodeBusy(null);
    setEmailVerificationError(null);
  }

  async function load() {
    setLoading(true);
    setError(null);
    try {
      const value = await call<Config>("GET", "/api/host/config");
      setConfig(value);
      resetEmailVerification();
      if (value.account && !spaceJoining()) {
        await enterReturnSpace(value.account);
      } else {
        setSpaces([]);
        setInvitations([]);
        setGenerated(null);
        setAdminAccounts([]);
        setAdminSpaces([]);
        setArmedAccount(null);
        setArmedSpace(null);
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

  async function loadAccountData(value: Account, availableSpaces?: Space[]) {
    if (availableSpaces !== undefined) setSpaces(availableSpaces);
    const requests = availableSpaces === undefined ? [loadSpaces()] : [];
    if (value.is_operator) requests.push(loadInvitations());
    if (admin() && value.is_operator) {
      requests.push(loadAdminAccounts(), loadAdminSpaces());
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

  async function enterReturnSpace(value: Account) {
    const spaceId = returnSpaceId();
    if (!spaceId || returnFailed()) {
      const failed = returnFailed();
      clearSpaceReturn();
      setError(failed ? t("host.login.return_failed") : null);
      await loadAccountData(value);
      return;
    }

    if (tookReturnAttempt(spaceId)) {
      clearSpaceReturn();
      setError(t("host.login.return_failed"));
      await loadAccountData(value);
      return;
    }

    setReturning(true);
    setError(null);
    try {
      let availableSpaces: Space[] | undefined;
      let target: Space | undefined;
      try {
        const answer = await call<{ spaces: Space[] }>("GET", "/api/host/spaces");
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
        const answer = await call<{ url: string }>(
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

  onSettled(() => {
    // The Host page draws the same theme as the client: while System is chosen
    // it follows the device instead of holding the preference it opened with.
    const stopTheme = watchSystemTheme();
    const syncInvite = () => {
      setJoining(isJoinLocation());
      setInviteToken(inviteTokenFromLocation());
      setSpaceJoining(isSpaceInviteLocation());
      setSpaceInviteToken(spaceInviteTokenFromLocation());
      setAdmin(isAdminLocation());
      setResetting(isResetLocation());
    };
    window.addEventListener("hashchange", syncInvite);
    window.addEventListener("popstate", syncInvite);
    void load();
    return () => {
      stopTheme();
      window.removeEventListener("hashchange", syncInvite);
      window.removeEventListener("popstate", syncInvite);
    };
  });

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
            ? t("host.reset.email_unconfigured")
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
      resetEmailVerification();
      setPassword("");
      await loadAccountData(account);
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
      resetEmailVerification();
      setPassword("");
      if (spaceJoining()) return;
      await enterReturnSpace(account);
    });
  }

  function logout() {
    void withBusy(async () => {
      await call("POST", "/api/host/logout", {});
      setConfig({ ...(config() as Config), account: null });
      resetEmailVerification();
      setSpaces([]);
      setInvitations([]);
      setGenerated(null);
      setCopied(false);
      setArmedRevoke(null);
      setAdminAccounts([]);
      setAdminSpaces([]);
      adminBilling.resetAdminBilling();
      setArmedAccount(null);
      setArmedSpace(null);
    });
  }

  // The Host home's Join field reads a link with the same rule the Space menu
  // uses. An accepted link opens its invitation page in place: the route is a
  // state of this page, so the Account already signed in keeps its session.
  function joinInvitation(url: string) {
    setError(null);
    setNotice(null);
    enterInvitationRoute(url);
  }

  const invitationControls = (showListHeading: boolean) => (
    <OperatorInvitationControls
      showListHeading={showListHeading}
      busy={busy()}
      invitationQuota={invitationQuota()}
      setInvitationQuota={setInvitationQuota}
      generateInvitation={generateInvitation}
      generatedLink={generatedLink()}
      copied={copied()}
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
      return config()?.email_verification === true;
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
    managesSpace,
    create,
    rename,
    submitRename,
    requestEmailCode,
    verifyEmail,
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

  return (
    <div class="host">
      <header class="host__bar">
        {/* One single-line head: the mark on the left is the way home, and the
            language switch stays on the right at every width. */}
        <a class="host__brand" href="/" aria-label="Neha">
          <Brand compact />
        </a>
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

      <main
        class={`host__main${admin() ? " host__main--admin" : ""}${
          !account() ? " host__main--entry" : ""
        }`}
      >
        <Show
          when={!loading() && !returning()}
          fallback={<p class="host__muted">{t(admin() ? "host.admin.loading" : "host.loading")}</p>}
        >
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
            <p class="host__notice" role="status">
              {notice()}
            </p>
          </Show>

          <Show when={joining() && !resetting()}>
            <JoinView
              inviteToken={inviteToken()}
              inviteLogin={inviteLogin()}
              login={login}
              setEmail={setEmail}
              account={account()}
              config={config()}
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
              setCodeInput={(element: HTMLInputElement) => {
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
              spaceInviteToken={spaceInviteToken()}
              spaceInviteLookup={spaceInviteLookup()}
              spaceInviteLookupBusy={spaceInviteLookupBusy()}
              spaceInviteLookupError={spaceInviteLookupError()}
              spaceInviteNeedsName={spaceInviteNeedsName()}
              spaceInviteName={spaceInviteName()}
              spaceInviteNameError={spaceInviteNameError()}
              spaceInviteMode={spaceInviteMode()}
              spaceRegisterCode={spaceRegisterCode()}
              spaceRegisterCodeSent={spaceRegisterCodeSent()}
              account={account()}
              config={config()}
              busy={busy()}
              email={email()}
              displayName={displayName()}
              password={password()}
              sendingCode={sendingCode()}
              setSpaceRegisterCode={setSpaceRegisterCode}
              setDisplayName={setDisplayName}
              setPassword={setPassword}
              setSpaceInviteName={setSpaceInviteName}
              setSpaceInviteNameError={setSpaceInviteNameError}
              setSpaceInviteLookupAttempt={setSpaceInviteLookupAttempt}
              setError={setError}
              setEmail={setEmail}
              setEmailInput={(element: HTMLInputElement) => {
                spaceInviteRefs.email = element;
              }}
              setRegisterCodeInput={(element: HTMLInputElement) => {
                spaceInviteRefs.registerCode = element;
              }}
              setRegisterPasswordInput={(element: HTMLInputElement) => {
                spaceInviteRefs.registerPassword = element;
              }}
              setNameInput={(element: HTMLInputElement) => {
                spaceInviteRefs.name = element;
              }}
              switchSpaceInviteMode={switchSpaceInviteMode}
              updateSpaceRegisterEmail={updateSpaceRegisterEmail}
              sendSpaceRegisterCode={sendSpaceRegisterCode}
              registerSpaceInvitation={registerSpaceInvitation}
              acceptSpaceInvitation={acceptSpaceInvitation}
              login={login}
            />
          </Show>
          <Show when={resetting()}>
            <ResetView
              email={resetEmail()}
              setEmail={setResetEmail}
              code={resetCode()}
              setCode={setResetCode}
              newPassword={resetNewPassword()}
              setNewPassword={setResetNewPassword}
              confirmPassword={resetConfirmPassword()}
              setConfirmPassword={setResetConfirmPassword}
              codeSent={resetCodeSent()}
              setCodeSent={setResetCodeSent}
              done={resetDone()}
              setDone={setResetDone}
              refs={resetRefs}
              sending={resetSending()}
              setSending={setResetSending}
              busy={busy}
              withBusy={withBusy}
              setError={setError}
              setNotice={setNotice}
            />
          </Show>
          <Show
            when={
              !joining() && !spaceJoining() && !resetting() && config() && !config()?.initialized
            }
          >
            <SetupView
              token={token}
              setToken={setToken}
              email={email}
              setEmail={setEmail}
              displayName={displayName}
              setDisplayName={setDisplayName}
              password={password}
              setPassword={setPassword}
              busy={busy}
              onSubmit={setup}
            />
          </Show>

          <Show
            when={
              !joining() && !spaceJoining() && !resetting() && config()?.initialized && !account()
            }
          >
            <LoginView
              email={email}
              setEmail={setEmail}
              password={password}
              setPassword={setPassword}
              busy={busy}
              returnSpaceId={returnSpaceId}
              returnFailed={returnFailed}
              admin={admin}
              onSubmit={login}
            />
          </Show>

          <Show when={!joining() && !spaceJoining() && !resetting() && account() && !admin()}>
            <SpacesHome
              state={spacesHomeState}
              actions={spacesHomeActions}
              refs={{
                setSpacesHeading: (element: HTMLHeadingElement) => {
                  spaceActionRefs.spacesHeading = element;
                },
                setEmailCodeInput: (element: HTMLInputElement) => {
                  emailCodeInput = element;
                },
              }}
              invitationControls={() => invitationControls(true)}
              domain={config()?.domain ?? ""}
              origin={config()?.origin ?? window.location.origin}
            />
          </Show>
          <Show when={!joining() && !spaceJoining() && !resetting() && admin() && account()}>
            <Show
              when={account()?.is_operator}
              fallback={
                <section class="host__card">
                  <h1>{t("host.admin.forbidden.title")}</h1>
                  <p class="host__muted">{t("host.admin.forbidden.hint")}</p>
                  <a class="btn btn--quiet" href="/">
                    {t("host.admin.back")}
                  </a>
                </section>
              }
            >
              <AdminView
                adminTab={adminTab()}
                onTab={handleSelectAdminTab}
                adminAccounts={adminAccounts()}
                adminSpaces={adminSpaces()}
                busy={busy()}
                domain={config()?.domain}
                accountId={account()?.id}
                armedAccount={armedAccount()}
                armedSpace={armedSpace()}
                onCancelAccount={() => setArmedAccount(null)}
                onCancelSpace={() => setArmedSpace(null)}
                protectedAccount={protectedAccount}
                toggleAccount={toggleAccount}
                toggleSpace={toggleSpace}
                restoreSpace={restoreSpace}
                invitationControls={invitationControls}
                billing={adminBilling}
              />
            </Show>
          </Show>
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
