import { createEffect, createSignal, For, onSettled, Show } from "solid-js";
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
import {
  type ConsoleSection,
  consoleHref,
  isConsolePath,
  ownsBareConsolePath,
  readConsoleAddress,
} from "../model/consoleRoute";
import { createEmailVerification } from "../model/emailVerification";
import { call, HostError } from "../model/hostApi";
import {
  deviceCodeFromLocation,
  enterInvitationRoute,
  inviteTokenFromLocation,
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
  ConsoleCapabilities,
  Invitation,
  Space,
  SpacesResponse,
  UrlResponse,
} from "../model/hostTypes";
import { createJoinFlow, type JoinRefs } from "../model/joinFlow";
import { createOperatorInvitations, type OperatorRefs } from "../model/operatorInvitations";
import { createSpaceActions, type SpaceActionRefs } from "../model/spaceActions";
import AdminView from "./AdminView";
import "./ConsoleApp.css";
import HostAccountPage from "./HostAccountPage";
import InvitationsView from "./InvitationsView";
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

export default function ConsoleApp() {
  const [config, setConfig] = createSignal<Config | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [returning, setReturning] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [spaces, setSpaces] = createSignal<Space[]>([]);
  const [notice, setNotice] = createSignal<string | null>(null);
  const operatorRefs: OperatorRefs = {};
  const [section, setSection] = createSignal<ConsoleSection | null>(null);
  const [resetting, setResetting] = createSignal(isResetLocation());
  const [device, setDevice] = createSignal(isDeviceLocation());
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
    onJoined: () => {
      window.history.replaceState(null, "", consoleHref("spaces"));
      syncRoute();
    },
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
  const singleOrigin = () => config()?.address_mode === "single_origin";
  const spaceLabel = () => config()?.space_name ?? t("console.spaceFallback");

  // The Control Plane states what the signed-in Account may see. An N-1
  // Control Plane predates the field, so the same shape is derived from the
  // topology it does send: the Console must keep working through a rolling
  // upgrade, and knows no Console section it may not show.
  function capabilitiesOf(value: Config | null): ConsoleCapabilities | null {
    if (!value) return null;
    const declared = (value as Config & { console?: ConsoleCapabilities | null }).console;
    if (declared) return declared;
    const single = value.ux_mode === "single";
    const operator = value.account?.is_operator === true;
    return {
      default_section: single ? "account" : "spaces",
      spaces: { visible: true, can_create: !single },
      invitations: { received: false, can_join_by_link: !single, pending_count: 0 },
      account: {
        credentials: true,
        email: value.require_email,
        external_identities: value.external_providers.length > 0,
        sessions: true,
        devices: true,
      },
      administration: operator
        ? {
            accounts: true,
            admission: true,
            account_invitations: !single,
            spaces: !single,
            models: !single,
            credits: !single,
            hosted_compute: !single,
            system: true,
          }
        : null,
    };
  }
  const capabilities = (): ConsoleCapabilities | null => capabilitiesOf(config());
  const defaultSection = (value: Config | null = config()): ConsoleSection =>
    capabilitiesOf(value)?.default_section ?? "spaces";
  const isOperator = () => capabilities()?.administration != null;

  const navigate = (path: string, replace = false): void => {
    if (replace) window.history.replaceState(null, "", path);
    else window.history.pushState(null, "", path);
    syncRoute();
  };

  type ConsoleNavItem = {
    section: ConsoleSection;
    label: string;
    badge?: number;
  };

  const navItems = (): ConsoleNavItem[] => {
    const value = capabilities();
    if (value === null) return [];
    const items: ConsoleNavItem[] = [];
    if (value.spaces.visible) {
      items.push({ section: "spaces", label: t("console.nav.spaces") });
    }
    const invitations = value.invitations;
    if (invitations.received || invitations.can_join_by_link || invitations.pending_count > 0) {
      items.push({
        section: "invitations",
        label: t("console.nav.invitations"),
        badge: invitations.pending_count,
      });
    }
    items.push({ section: "account", label: t("console.nav.account") });
    if (value.administration) {
      items.push({ section: "admin", label: t("console.nav.admin") });
    }
    return items;
  };

  function openSection(next: ConsoleSection): void {
    navigate(next === "admin" ? consoleHref("admin", adminTab()) : consoleHref(next));
  }

  function handleSelectAdminTab(tab: Parameters<typeof selectAdminTab>[0]) {
    selectAdminTab(tab);
    const href = consoleHref("admin", tab);
    if (window.location.pathname !== href) window.history.replaceState(null, "", href);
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
      setNotice(t("console.admin.admission.saved"));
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
    deletingSpace,
    setDeletingSpace,
    leavingSpace,
    setLeavingSpace,
    create,
    requestDeleteSpace,
    spaceDeleted,
    requestLeaveSpace,
    spaceLeft,
    open,
    openSettings,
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
    setResetting(isResetLocation());
    setDevice(isDeviceLocation());
    setReturnSpaceId(spaceReturnFromLocation());
    setReturnFailed(spaceReturnFailedFromLocation());
    setLoginReturnTo(returnToFromLocation());
    const address = readConsoleAddress();
    if (address.canonical !== null) {
      window.history.replaceState(null, "", address.canonical);
    }
    const current = address.canonical === null ? address : readConsoleAddress();
    setSection(current.section);
    if (current.adminTab !== null) selectAdminTab(current.adminTab);
  }

  async function load() {
    setLoading(true);
    setError(null);
    try {
      const value = await call<Config>("GET", "/api/host/config");
      // A Local Deployment has no Console. An old bookmark to its entry file
      // still reaches this bundle on the Space origin; return to the Space.
      if (value.deployment_mode === "local") {
        browserLocation.replace("/");
        return;
      }
      setConfig(value);
      if (new URLSearchParams(window.location.search).get("notice") === "leave_pending") {
        setNotice(t("console.notice.leave_pending"));
      }
      resetEmailVerification();
      const entry = consoleEntryTarget(value);
      if (entry !== null) {
        window.history.replaceState(null, "", entry);
        syncRoute();
      }
      if (value.account && loginReturnTo() !== "") {
        window.history.replaceState(null, "", loginReturnTo());
        syncRoute();
        if (device()) return;
      }
      if (value.account && !spaceJoining() && !resetting() && !device()) {
        await enterReturnSpace(value.account, value.ux_mode, value);
        // A signed-in visit to the root sign-in page (a failed Space return
        // lands there) opens the Deployment's default Console section.
        const path = window.location.pathname.replace(/\/+$/, "") || "/";
        if (path === "/login") {
          window.history.replaceState(null, "", consoleHref(defaultSection(value)));
          syncRoute();
        }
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
      setError(reason instanceof Error ? reason.message : t("console.error.generic"));
    } finally {
      setLoading(false);
    }
  }

  // A bare `/` or `/console` opens the Deployment's default section; a section
  // the Control Plane does not offer falls back to it. The requested section
  // is canonicalized even while signed out, so signing in returns to it.
  function consoleEntryTarget(value: Config): string | null {
    const path = window.location.pathname.replace(/\/+$/, "") || "/";
    if (path === "/") return consoleHref(defaultSection(value));
    if (!isConsolePath(path)) return null;
    const address = readConsoleAddress();
    if (address.section === null) return consoleHref(defaultSection(value));
    if (address.section === "admin") return null;
    const capabilities = capabilitiesOf(value);
    if (capabilities === null) return null;
    const available =
      address.section === "spaces"
        ? capabilities.spaces.visible
        : address.section === "invitations"
          ? capabilities.invitations.received ||
            capabilities.invitations.can_join_by_link ||
            capabilities.invitations.pending_count > 0
          : address.section === "account";
    return available ? null : consoleHref(defaultSection(value));
  }

  async function loadSpaces() {
    const value = await call<SpacesResponse>("GET", "/api/host/spaces");
    setSpaces(value.spaces);
  }

  async function loadAccountData(
    value: Account,
    availableSpaces?: Space[],
    uxMode: Config["ux_mode"] | undefined = config()?.ux_mode,
    configValue: Config | null = config(),
  ) {
    if (availableSpaces !== undefined) setSpaces(availableSpaces);
    const single = uxMode === "single";
    const requests = availableSpaces === undefined ? [loadSpaces()] : [];
    if (section() === "admin" && value.is_operator) {
      const administration = capabilitiesOf(configValue)?.administration;
      requests.push(loadAdminAccounts());
      if (administration?.system === true) requests.push(loadAdminSystem());
      if (administration?.account_invitations === true) {
        requests.push(loadInvitations(), loadAdminSpaces());
      }
      if (configValue?.address_mode === "single_origin") {
        requests.push(adminBilling.loadBillingConfig());
      }
      if (adminTab() === "models") requests.push(adminBilling.loadAdminModels());
      if (adminTab() === "credits") {
        requests.push(adminBilling.loadAdminCredits(), adminBilling.loadAdminUsage());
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

  async function enterReturnSpace(
    value: Account,
    uxMode?: Config["ux_mode"],
    configValue: Config | null = config(),
  ) {
    const spaceId = returnSpaceId();
    if (!spaceId || returnFailed()) {
      const failed = returnFailed();
      clearSpaceReturn();
      setError(failed ? t("console.login.return_failed") : null);
      await loadAccountData(value, undefined, uxMode, configValue);
      return;
    }
    if (tookReturnAttempt(spaceId)) {
      clearSpaceReturn();
      setError(t("console.login.return_failed"));
      await loadAccountData(value, undefined, uxMode, configValue);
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
        setError(reason instanceof Error ? reason.message : t("console.error.generic"));
        clearSpaceReturn();
        await loadAccountData(value, undefined, uxMode, configValue);
        return;
      }
      if (!target) {
        setError(t("console.login.return_unavailable"));
        clearSpaceReturn();
        await loadAccountData(value, availableSpaces, uxMode, configValue);
        return;
      }
      try {
        const answer = await call<UrlResponse>(
          "POST",
          `/api/host/spaces/${encodeURIComponent(target.id)}/enter`,
        );
        browserLocation.assign(answer.url);
      } catch (reason) {
        setError(reason instanceof Error ? reason.message : t("console.error.generic"));
        clearSpaceReturn();
        await loadAccountData(value, availableSpaces, uxMode, configValue);
      }
    } finally {
      setReturning(false);
    }
  }

  async function afterLogin(value: Account) {
    const current = config();
    const next = current ? { ...current, account: value } : null;
    setConfig(next);
    resetEmailVerification();
    if (loginReturnTo() !== "") {
      window.history.replaceState(null, "", loginReturnTo());
      syncRoute();
      if (device()) return;
    }
    if (returnSpaceId() !== "") {
      await enterReturnSpace(value, next?.ux_mode, next);
      return;
    }
    if (next === null) return;
    const entry = consoleEntryTarget(next);
    if (entry !== null) {
      window.history.replaceState(null, "", entry);
      syncRoute();
    }
    await loadAccountData(value, undefined, next.ux_mode, next);
  }

  async function afterSetup(value: HostAccount) {
    const current = config();
    const next = current ? { ...current, initialized: true, account: value } : null;
    setConfig(next);
    if (next === null) return;
    const entry = consoleEntryTarget(next);
    if (entry !== null) {
      window.history.replaceState(null, "", entry);
      syncRoute();
    }
    await loadAccountData(value, undefined, next.ux_mode, next);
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
          ? t("console.admin.accounts.freeze_incomplete")
          : reason instanceof HostError && reason.status === 503
            ? t("console.error.generic")
            : reason instanceof Error
              ? reason.message
              : t("console.error.generic"),
      );
      if (reason instanceof HostError && reason.code === "freeze_incomplete") {
        void loadAdminAccounts().catch(() => undefined);
      }
    } finally {
      setBusy(false);
    }
  }

  // The inbox owns the true pending count while it is open; keeping the
  // Console's capability in step makes the nav badge follow every accept and
  // decline without another config read.
  function setInvitationsPendingCount(count: number): void {
    setConfig((current) => {
      if (!current?.console) return current;
      if (current.console.invitations.pending_count === count) return current;
      return {
        ...current,
        console: {
          ...current.console,
          invitations: { ...current.console.invitations, pending_count: count },
        },
      };
    });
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
    get canCreate() {
      return capabilities()?.spaces.can_create ?? false;
    },
    get singleOrigin() {
      return singleOrigin();
    },
    get spaceName() {
      return spaceName();
    },
    get spaceAddress() {
      return spaceAddress();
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
    setEmailCode,
    setEmailVerificationError,
    ownsSpace,
    create,
    requestEmailCode: emailVerification.requestEmailCode,
    verifyEmail: emailVerification.verifyEmail,
    requestDeleteSpace,
    requestLeaveSpace,
    open,
    openSettings,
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
  // omit ConsoleApp's bar there so no double header stacks above the form.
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

  const chrome = () =>
    account() !== null &&
    section() !== null &&
    !joining() &&
    !spaceJoining() &&
    !resetting() &&
    !device();

  return (
    <div class="host console">
      <Show when={!hasOwnEntryHeader()}>
        <header class="host__bar console__bar">
          {/* One single-line head: the mark returns to Your Spaces, and the
              language switch stays on the right at every width. */}
          <a
            class="host__brand console__brand"
            href={consoleHref("spaces")}
            aria-label={t("console.brand")}
            onClick={(event) => {
              if (
                event.button !== 0 ||
                event.metaKey ||
                event.ctrlKey ||
                event.altKey ||
                event.shiftKey
              ) {
                return;
              }
              event.preventDefault();
              navigate(consoleHref("spaces"));
            }}
          >
            <Brand compact />
            <span class="console__brand-name">{t("console.brand")}</span>
          </a>
          <div class="host__bar-actions">
            <Show when={singleOrigin() && account()}>
              <a class="btn btn--quiet console__back" href="/">
                ← {t("console.backToSpace", { name: spaceLabel() })}
              </a>
            </Show>
            <Show when={account()}>
              {(known) => (
                <>
                  <span class="host__who">{known().display_name}</span>
                  <button class="btn btn--quiet" type="button" onClick={logout} disabled={busy()}>
                    {t("console.logout")}
                  </button>
                </>
              )}
            </Show>
            <LocaleSwitch />
          </div>
        </header>
      </Show>
      <div class={`console__body${chrome() ? " console__body--sections" : ""}`}>
        <Show when={chrome()}>
          <nav class="console__nav" aria-label={t("console.nav.label")}>
            <For each={navItems()}>
              {(item) => (
                <a
                  class="console__nav-item"
                  href={consoleHref(item.section, item.section === "admin" ? adminTab() : null)}
                  aria-current={section() === item.section ? "page" : undefined}
                  onClick={(event) => {
                    if (
                      event.button !== 0 ||
                      event.metaKey ||
                      event.ctrlKey ||
                      event.altKey ||
                      event.shiftKey
                    ) {
                      return;
                    }
                    event.preventDefault();
                    openSection(item.section);
                  }}
                >
                  <span>{item.label}</span>
                  <Show when={(item.badge ?? 0) > 0}>
                    <span class="console__nav-count">{item.badge}</span>
                  </Show>
                </a>
              )}
            </For>
          </nav>
        </Show>
        <main
          class={`host__main console__main${section() === "admin" ? " host__main--admin" : ""}${
            !account() ? " host__main--entry" : ""
          }${device() ? " host__main--device" : ""}`}
        >
          <Show
            when={!loading() && !returning() && config()}
            fallback={
              <p class="host__muted">
                {t(section() === "admin" ? "console.admin.loading" : "console.loading")}
              </p>
            }
          >
            {(known) => (
              <>
                <Show when={error()}>
                  <div class="host__error" role="alert">
                    <span>{error()}</span>
                    <Show when={section() === "admin" && isOperator()}>
                      <button
                        class="btn btn--quiet"
                        type="button"
                        onClick={() => void load()}
                        disabled={busy()}
                      >
                        {t("console.admin.retry")}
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
                          `/device${
                            deviceCodeFromLocation() === null
                              ? ""
                              : `?code=${encodeURIComponent(deviceCodeFromLocation() ?? "")}`
                          }`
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
                          navigate(consoleHref("spaces"), true);
                        }}
                        onOpenSessions={() => {
                          navigate(consoleHref("account"), true);
                        }}
                      />
                    )}
                  </Show>
                </Show>

                <Show
                  when={
                    !joining() &&
                    !spaceJoining() &&
                    !resetting() &&
                    !device() &&
                    !known().initialized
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

                <Show when={section() === "account" && account()}>
                  <HostAccountPage
                    account={account() as HostAccount}
                    config={known()}
                    onSignedOut={signedOut}
                    onEmailChanged={(value) =>
                      setConfig((current) => (current ? { ...current, account: value } : current))
                    }
                  />
                </Show>

                <Show when={section() === "spaces" && account() && capabilities()?.spaces.visible}>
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

                <Show when={section() === "invitations" && account() && capabilities()}>
                  {(value) => (
                    <InvitationsView
                      capabilities={value()}
                      rootOrigin={known().root_origin}
                      onJoin={joinInvitation}
                      onPendingCount={setInvitationsPendingCount}
                    />
                  )}
                </Show>

                <Show when={section() === "admin" && account()}>
                  <Show
                    when={isOperator() && capabilities()?.administration}
                    fallback={
                      <section class="host__card">
                        <h1>{t("console.admin.forbidden.title")}</h1>
                        <p class="host__muted">{t("console.admin.forbidden.hint")}</p>
                        <a class="btn btn--quiet" href="/">
                          {t(singleOrigin() ? "console.admin.backToSpace" : "console.admin.back")}
                        </a>
                      </section>
                    }
                  >
                    {(administration) => (
                      <AdminView
                        capabilities={administration()}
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
                    )}
                  </Show>
                </Show>
              </>
            )}
          </Show>
        </main>
      </div>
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
