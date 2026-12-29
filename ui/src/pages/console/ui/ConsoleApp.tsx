import { createEffect, createMemo, createSignal, For, Loading, onSettled, Show } from "solid-js";
import { hostEndpoints } from "@/generated/endpoints";
import type { AdmissionSettings, HostAccount, RegistrationMode } from "@/shared/api";
import {
  deviceLoginFromReturnTo,
  fragmentToken,
  LoginView,
  ResetView,
  returnToFromLocation,
  SetupView,
  SpaceInviteView,
} from "@/shared/authentication";
import {
  type AppGuide,
  appDownloadStateFrom,
  GetAppsDialog,
  getAppsEntry,
  resolveAppGuide,
} from "@/shared/client-apps";
import { t } from "@/shared/i18n";
import { clearPwaShellCache, currentClientEnvironment } from "@/shared/lib/browser";
import { messageFor } from "@/shared/lib/errors";
import { closeShortcutLayer, watchSystemTheme } from "@/shared/lib/interaction";
import { browserLocation } from "@/shared/lib/navigation";
import { TerminalApprovalPage } from "@/shared/terminal";
import Banner from "@/shared/ui/Banner";
import Brand from "@/shared/ui/Brand";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import PageHeader from "@/shared/ui/PageHeader";
import { LoadingState } from "@/shared/ui/Spinner";
import { createAdminActions } from "../model/adminActions";
import { createAdminBillingActions } from "../model/adminBillingActions";
import { activeAdminTab, adminTabs, defaultAdminTab } from "../model/adminTabs";
import {
  type ConsoleSection,
  consoleHref,
  isConsolePath,
  pushConsoleHistory,
  readConsoleAddress,
  replaceConsoleHistory,
  seedConsoleHistory,
} from "../model/consoleRoute";
import { createEmailVerification } from "../model/emailVerification";
import { call, HostError } from "../model/hostApi";
import {
  consumeReturnSpace,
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
  AdminTab,
  Config,
  ConsoleCapabilities,
  Invitation,
  Space,
  SpacesResponse,
  UrlResponse,
} from "../model/hostTypes";
import { createJoinFlow, type JoinRefs } from "../model/joinFlow";
import { createOperatorInvitations } from "../model/operatorInvitations";
import { createSpaceActions, type SpaceActionRefs } from "../model/spaceActions";
import AccountBillingView from "./AccountBillingView";
import AdminView from "./AdminView";
import "./ConsoleApp.css";
import HostAccountPage from "./HostAccountPage";
import InvitationsView from "./InvitationsView";
import JoinView from "./JoinView";
import OperatorInvitationControls from "./OperatorInvitationControls";
import { SpaceDeleteDialog, SpaceLeaveDialog } from "./SpaceDialogs";
import SpacesHome from "./SpacesHome";
// The Console entry is its own bundle: its pages and the shared auth views
// write raw primitive classes, so they load the co-located primitive sheets
// the main entry already reaches through the component modules.
import "@/shared/ui/Badge/Badge.css";
import "@/shared/ui/Banner/Banner.css";
import "@/shared/ui/Checkbox/Checkbox.css";
import "@/shared/ui/DetailRow/DetailRow.css";
import "@/shared/ui/Field/Field.css";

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
  const [suggestedAddress, setSuggestedAddress] = createSignal<string | null>(null);
  const [spacesLoaded, setSpacesLoaded] = createSignal(false);
  const [hasSeenSpaces, setHasSeenSpaces] = createSignal(false);
  // The Space this Console visit was opened from, remembered per Account in
  // this tab. It only ever names a Space the Space list confirms is active.
  const [returnAddress, setReturnAddress] = createSignal("");
  const [notice, setNotice] = createSignal<string | null>(null);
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
  // The one "Get the app / Add to Home Screen" dialog the bar opens. It is a
  // pure function of the browser, the page's own address, and the Deployment's
  // download plan, so it is resolved before it is drawn.
  const [appsOpen, setAppsOpen] = createSignal(false);
  const clientEnv = currentClientEnvironment();
  const pageLocation = {
    origin: window.location.origin,
    protocol: window.location.protocol,
    hostname: window.location.hostname,
    get href() {
      return window.location.href;
    },
  };
  const appDownloads = createMemo(() => appDownloadStateFrom(config()));
  const appGuide = createMemo<AppGuide | null>(() => {
    const known = config();
    return known === null
      ? null
      : resolveAppGuide({
          env: clientEnv,
          deployment: known,
          downloads: appDownloads(),
          location: pageLocation,
        });
  });
  const appEntry = createMemo(() => {
    const guide = appGuide();
    return guide === null ? null : getAppsEntry(clientEnv, guide);
  });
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
  const deviceReturnTarget = () =>
    loginReturnTo() ||
    `/device${
      deviceCodeFromLocation() === null
        ? ""
        : `?code=${encodeURIComponent(deviceCodeFromLocation() ?? "")}`
    }`;
  const deviceLogin = () =>
    deviceLoginFromReturnTo(
      device() ? deviceReturnTarget() : loginReturnTarget(),
      config(),
      spaceInviteToken() || fragmentToken(),
    );
  const joinRefs: JoinRefs = {};
  const spaceActionRefs: SpaceActionRefs = {};
  let emailCodeInput: HTMLInputElement | undefined;
  let reloadInvitationsInbox: (() => Promise<void>) | undefined;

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
      replaceConsoleHistory(consoleHref("spaces"));
      syncRoute();
    },
    resetEmailVerification,
    loadAccountData,
    beginConfigSession,
    refreshConfig,
    refs: joinRefs,
  });

  const {
    adminAccounts,
    setAdminAccounts,
    adminSpaces,
    setAdminSpaces,
    adminSystem,
    loadingSystem,
    adminTab,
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
    resetAdminActions,
    selectAdminTab,
    protectedAccount,
    toggleAccount,
    setAccountQuota,
    resetAccountAuthenticator,
    toggleSpace,
    restoreSpace,
    setSpaceDomain,
    releaseSpaceAddress,
    sendTestEmail,
  } = createAdminActions({
    busy,
    withBusy,
    account,
    setSpaces,
    setNotice,
    setError,
    onAdminForbidden: () => reconcileOperatorSession(),
  });
  const adminBilling = createAdminBillingActions({
    busy,
    withBusy,
    setNotice,
    setError,
    onAdminForbidden: () => reconcileOperatorSession(),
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
    if (value.console) return value.console;
    const single = value.ux_mode === "single";
    const operator = value.account?.is_operator === true;
    return {
      default_section: single ? "account" : "spaces",
      spaces: { visible: true, can_create: !single },
      invitations: { received: false, can_join_by_link: !single, pending_count: 0 },
      billing: { visible: !single },
      account: {
        credentials: true,
        email: value.require_email,
        external_identities: value.external_providers.length > 0,
        sessions: true,
        devices: true,
      },
      ...(operator
        ? {
            administration: {
              accounts: true,
              admission: true,
              account_invitations: !single,
              spaces: !single,
              models: !single,
              plugins: false,
              credits: !single,
              hosted_compute: !single,
              system: true,
            },
          }
        : {}),
    };
  }
  const capabilities = (): ConsoleCapabilities | null => capabilitiesOf(config());
  const defaultSection = (value: Config | null = config()): ConsoleSection =>
    capabilitiesOf(value)?.default_section ?? "spaces";
  const isOperator = () => capabilities()?.administration != null;

  function adminTabsFor(value: Config | null): AdminTab[] {
    return adminTabs(capabilitiesOf(value)?.administration);
  }

  function adminTabFor(value: Config | null = config()): AdminTab {
    return activeAdminTab(capabilitiesOf(value)?.administration, adminTab());
  }

  const navigate = (path: string, replace = false): void => {
    if (replace) replaceConsoleHistory(path);
    else pushConsoleHistory(path);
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
    if (value.billing?.visible) {
      items.push({ section: "billing", label: t("console.nav.billing") });
    }
    items.push({ section: "account", label: t("console.nav.account") });
    if (value.administration) {
      items.push({ section: "admin", label: t("console.nav.admin") });
    }
    return items;
  };

  function openSection(next: ConsoleSection): void {
    canonicalizedBareEntry = false;
    navigate(next === "admin" ? consoleHref("admin", adminTabFor()) : consoleHref(next));
  }

  function handleSelectAdminTab(tab: AdminTab) {
    if (!adminTabsFor(config()).includes(tab)) return;
    selectAdminTab(tab);
    const href = consoleHref("admin", tab);
    if (window.location.pathname !== href) replaceConsoleHistory(href);
    adminBilling.disarmBilling();
    void ensureAdminTabLoaded(tab, config());
  }

  async function saveAdmission(mode: RegistrationMode, defaultSpaceQuota: number): Promise<void> {
    await withBusy(async () => {
      const updated = await call<AdmissionSettings>("PATCH", hostEndpoints.adminAdmission, {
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
  const returnSpace = (): Space | null => {
    const address = returnAddress();
    if (address === "") return null;
    return spaces().find((space) => space.address === address && space.status === "active") ?? null;
  };

  function syncReturnSpace(accountId: string | null): void {
    setReturnAddress(accountId === null ? "" : consumeReturnSpace(accountId));
  }

  const {
    invitations,
    invitationQuota,
    setInvitationQuota,
    armedRevoke,
    setArmedRevoke,
    loadInvitations,
    resetInvitations,
    generateInvitation,
    generatedLink,
    revokeInvitation,
  } = createOperatorInvitations({
    busy,
    withBusy,
    setError,
    setNotice,
    invitationStatus,
  });

  const {
    spaceName,
    setSpaceName,
    spaceAddress,
    setSpaceAddress,
    spaceAddressError,
    spaceCustomHost,
    setSpaceCustomHost,
    spaceCustomHostError,
    resetCreate,
    deletingSpace,
    setDeletingSpace,
    leavingSpace,
    setLeavingSpace,
    create,
    requestDeleteSpace,
    spaceDeleted,
    requestLeaveSpace,
    spaceLeft,
    openingSpaceId,
    navigating,
    open,
    openSettings,
  } = createSpaceActions({
    busy,
    withBusy,
    ownsSpace,
    setSpaces,
    setAdminSpaces,
    setNotice,
    setError,
    loadSpaces,
    suggestedAddress,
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
    refreshConfig,
    onVerified: async () => {
      if (section() === "invitations") await reloadInvitationsInbox?.();
    },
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

  function errorText(reason: unknown): string {
    if (reason instanceof HostError) return messageFor(reason);
    return reason instanceof Error && reason.message !== ""
      ? reason.message
      : t("console.error.generic");
  }

  // The signed-in Account the page last committed, tracked explicitly so an
  // optimistic login or email change is visible without waiting for a render.
  let activeAccountId: string | null = null;
  let configGeneration = 0;
  let configEpoch = 0;
  let spacesGeneration = 0;
  let canonicalizedBareEntry = false;

  // A session transition (sign-in, sign-out, switch, initialization) makes
  // every config read already in flight stale.
  function invalidateConfigRefresh(): void {
    configEpoch += 1;
    configGeneration += 1;
  }

  function beginConfigSession(accountId: string | null = activeAccountId): number {
    if (accountId !== activeAccountId) setHasSeenSpaces(false);
    activeAccountId = accountId;
    invalidateConfigRefresh();
    setSpacesLoaded(false);
    return configEpoch;
  }

  function configStillCurrent(
    accountId: string | null,
    epoch: number,
    generationBefore: number,
  ): boolean {
    return (
      activeAccountId === accountId &&
      epoch === configEpoch &&
      generationBefore + 1 === configGeneration
    );
  }

  /**
   * Re-reads `GET /api/host/config`. A read that answers after a sign-out,
   * Account switch, or a newer refresh is discarded instead of writing the old
   * Account or Console capabilities back into the page. Returns null for that
   * stale answer.
   *
   * When the read belongs to the current session (`generation`, `epoch`, and
   * `activeAccountId` all still match) and the browser cookie now names a
   * different Account (for example after signing in on another tab), the
   * Console drops the previous Account's data and adopts the authoritative
   * Account instead of staying stuck on stale Operator views.
   */
  async function refreshConfig(
    expectedAccountId: string | null = activeAccountId,
    options?: { settleOnSwitch?: boolean },
  ): Promise<Config | null> {
    const generation = ++configGeneration;
    const epoch = configEpoch;
    const value = await call<Config>("GET", hostEndpoints.config);
    const nextAccountId = value.account?.id ?? null;
    if (
      generation !== configGeneration ||
      epoch !== configEpoch ||
      activeAccountId !== expectedAccountId
    ) {
      return null;
    }
    if (expectedAccountId !== null && nextAccountId === null) {
      // Another tab signed out or the session expired. With the same active
      // session and refresh this is the authoritative signed-out answer, so
      // drop the old Account's UI and data and return to sign-in.
      signedOut();
      return null;
    }
    if (expectedAccountId !== null && nextAccountId !== expectedAccountId) {
      // Callers that did not opt into adopting a cross-tab switch (such as
      // email verification or invite join) rely on `null` to detect that their
      // session was superseded and abort their own completion path.
      if (!options?.settleOnSwitch) return null;
      clearConsoleData();
      setError(null);
      setNotice(null);
      setConfig(value);
      activeAccountId = nextAccountId;
      syncReturnSpace(activeAccountId);
      const entry = consoleEntryTarget(value);
      if (entry !== null && window.location.pathname !== entry) {
        replaceConsoleHistory(entry);
      }
      syncRoute();
      void loadAccountData().catch(() => undefined);
      return value;
    }
    setConfig(value);
    activeAccountId = nextAccountId;
    return value;
  }

  // An Operator tab whose browser cookie was replaced in another tab (or whose
  // Operator role changed) receives 403 on admin endpoints. Re-read config once
  // so the UI follows the real session instead of staying stuck on stale admin
  // chrome.
  let reconcilingForbidden = false;
  function reconcileOperatorSession(): void {
    if (reconcilingForbidden || !isOperator()) return;
    const previousId = activeAccountId;
    reconcilingForbidden = true;
    void (async () => {
      try {
        const fresh = await refreshConfig(previousId, { settleOnSwitch: true });
        if (fresh !== null && capabilitiesOf(fresh)?.administration == null) {
          resetAdminActions();
          adminBilling.resetAdminBilling();
          resetInvitations();
          setError(null);
        }
      } catch {
        // Leave the original error visible when the config probe itself fails.
      } finally {
        reconcilingForbidden = false;
      }
    })();
  }

  // After the Account verifies its email, the capability counts and the
  // Administration banner come from a fresh config, and any inbox or Admin
  // list already loaded follows the verified Account.
  async function refreshVerifiedAccountData(): Promise<void> {
    const accountId = activeAccountId;
    if (accountId === null) return;
    const epoch = configEpoch;
    const generation = configGeneration;
    let fresh: Config | null = null;
    try {
      fresh = await refreshConfig(accountId);
      if (fresh === null) return;
    } catch (reason) {
      if (!configStillCurrent(accountId, epoch, generation)) return;
      setError(errorText(reason));
    }
    if (!configStillCurrent(accountId, epoch, generation)) return;
    const work: Promise<unknown>[] = [];
    if (section() === "invitations" && reloadInvitationsInbox !== undefined) {
      work.push(reloadInvitationsInbox());
    }
    if (capabilitiesOf(fresh ?? config())?.administration?.accounts) work.push(loadAdminAccounts());
    await Promise.allSettled(work);
  }

  // A sign-out or account switch must never leave the previous Account's
  // capabilities or Administration data in memory.
  function clearConfigAccount(): void {
    setConfig((current) => {
      if (!current) return current;
      return {
        ...current,
        account: null,
        console: current.console
          ? {
              ...current.console,
              administration: undefined,
              invitations: { ...current.console.invitations, pending_count: 0 },
            }
          : current.console,
      };
    });
  }

  function clearConsoleData(): void {
    reloadInvitationsInbox = undefined;
    spacesGeneration += 1;
    setSpacesLoaded(false);
    setHasSeenSpaces(false);
    resetCreate();
    resetEmailVerification();
    setSpaces([]);
    setSuggestedAddress(null);
    setReturnAddress("");
    resetInvitations();
    resetAdminActions();
    adminBilling.resetAdminBilling();
  }

  async function ensureAdminTabLoaded(
    tab: AdminTab,
    configValue: Config | null = config(),
  ): Promise<void> {
    const administration = capabilitiesOf(configValue)?.administration;
    if (!administration) return;
    const requests: Promise<unknown>[] = [];
    switch (tab) {
      case "invitations":
        if (administration.account_invitations) requests.push(loadInvitations());
        if (administration.models) void adminBilling.peekAdminModels();
        break;
      case "accounts":
        if (administration.accounts) requests.push(loadAdminAccounts());
        break;
      case "spaces":
        if (administration.spaces) requests.push(loadAdminSpaces());
        break;
      case "models":
        if (administration.models) requests.push(adminBilling.loadAdminModels());
        break;
      case "plugins":
        // The Plugins tab loads its own catalog settings and OAuth clients.
        break;
      case "credits":
        if (administration.credits) {
          requests.push(adminBilling.loadAdminCredits(), adminBilling.loadAdminUsage());
        }
        break;
      case "system":
        if (administration.system) {
          requests.push(loadAdminSystem());
          if (singleSpace()) requests.push(adminBilling.loadBillingConfig());
        }
        break;
      case "access":
        // Admission settings arrive with the Deployment config.
        break;
    }
    try {
      await Promise.all(requests);
    } catch (reason) {
      setError(errorText(reason));
      if (reason instanceof HostError && reason.status === 403 && isOperator()) {
        reconcileOperatorSession();
      }
    }
  }

  // Entering Administration (first load, navigation, or popstate) loads the
  // visible tab; an address naming a tab this Account lacks falls back to the
  // first tab the capabilities offer.
  function settleAdminSection(
    activeSection: ConsoleSection | null,
    requestedTab: AdminTab | null,
  ): void {
    if (activeSection !== "admin" || account() === null) return;
    const configValue = config();
    const administration = capabilitiesOf(configValue)?.administration;
    if (!administration) return;
    const available = adminTabs(administration);
    if (available.length === 0) return;
    const resolved =
      requestedTab === null
        ? defaultAdminTab(administration)
        : activeAdminTab(administration, requestedTab);
    if (adminTab() !== resolved) selectAdminTab(resolved);
    // A bare `/console/admin` keeps its address; a tab this Account lacks
    // moves to the first tab it may open.
    if (requestedTab !== null) {
      const href = consoleHref("admin", resolved);
      if (window.location.pathname !== href) replaceConsoleHistory(href);
    }
    void ensureAdminTabLoaded(resolved, configValue);
  }

  // A signed-in visitor left on a bare entry path (`/`, `/login`, or `/setup`)
  // opens the Deployment's default Console section instead of an empty page.
  function settleBarePath(value: Config | null = config()): void {
    const path = window.location.pathname.replace(/\/+$/, "") || "/";
    if (path !== "/" && path !== "/login" && path !== "/setup") return;
    replaceConsoleHistory(consoleHref(defaultSection(value)));
    syncRoute();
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
      replaceConsoleHistory(address.canonical);
    }
    const current = address.canonical === null ? address : readConsoleAddress();
    setSection(current.section);
    if (current.adminTab !== null) selectAdminTab(current.adminTab);
    if (current.section === "billing" && account() !== null && capabilities()?.billing?.visible) {
      void adminBilling.loadAccountBilling();
    }
    settleAdminSection(current.section, current.adminTab);
  }

  async function load() {
    const epoch = beginConfigSession();
    setLoading(true);
    setError(null);
    try {
      const value = await refreshConfig();
      if (value === null || epoch !== configEpoch) return;
      // A Local Deployment has no Console. An old bookmark to its entry file
      // still reaches this bundle on the Space origin; return to the Space.
      if (value.deployment_mode === "local") {
        browserLocation.replace("/");
        return;
      }
      syncReturnSpace(activeAccountId);
      if (new URLSearchParams(window.location.search).get("notice") === "leave_pending") {
        setNotice(t("console.notice.leave_pending"));
      }
      resetEmailVerification();
      syncRoute();
      const entry = consoleEntryTarget(value);
      if (entry !== null) {
        if (value.account === null) {
          canonicalizedBareEntry = true;
        }
        // Preserve `#TOKEN` when an uninitialized deployment canonicalizes `/`
        // so `/#TOKEN` keeps its setup token intact for SetupView.
        const preserveHash = !value.initialized ? window.location.hash : "";
        replaceConsoleHistory(`${entry}${preserveHash}`);
        syncRoute();
      }
      if (value.account && loginReturnTo() !== "") {
        replaceConsoleHistory(loginReturnTo());
        syncRoute();
        syncReturnSpace(activeAccountId);
        if (device()) return;
      }
      if (value.account && !spaceJoining() && !resetting() && !device()) {
        await enterReturnSpace();
        settleBarePath(value);
      } else {
        clearConsoleData();
      }
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      setLoading(false);
    }
  }

  // A bare `/` or `/console` opens the Deployment's default section; a section
  // the Control Plane does not offer falls back to it. The requested section
  // is canonicalized even while signed out, so signing in returns to it.
  function consoleEntryTarget(value: Config): string | null {
    const path = window.location.pathname.replace(/\/+$/, "") || "/";
    if (path === "/") {
      // A browser sent to the root to sign in for one Space names it in
      // `?space=` (with `failed=1` after a failed handoff). Keep that address
      // so enterReturnSpace can consume it after signing in.
      if (returnSpaceId() !== "") return null;
      return consoleHref(defaultSection(value));
    }
    if (!isConsolePath(path)) return null;
    const address = readConsoleAddress();
    if (address.section === null) return consoleHref(defaultSection(value));
    if (address.section === "admin") return null;
    if (address.section === "billing" && value.account === null) return null;
    const capabilities = capabilitiesOf(value);
    if (capabilities === null) return null;
    const available =
      address.section === "spaces"
        ? capabilities.spaces.visible
        : address.section === "invitations"
          ? capabilities.invitations.received ||
            capabilities.invitations.can_join_by_link ||
            capabilities.invitations.pending_count > 0
          : address.section === "billing"
            ? capabilities.billing?.visible === true
            : address.section === "account";
    return available ? null : consoleHref(defaultSection(value));
  }

  async function loadSpaces() {
    const generation = ++spacesGeneration;
    const accountId = activeAccountId;
    const epoch = configEpoch;
    const current = () =>
      generation === spacesGeneration &&
      accountId !== null &&
      activeAccountId === accountId &&
      epoch === configEpoch &&
      account()?.id === accountId;
    setSpacesLoaded(false);
    try {
      const value = await call<SpacesResponse>("GET", hostEndpoints.spaces);
      // A Spaces read that answers after a sign-out, Account switch, or a newer
      // read belongs to an earlier session and must not publish rows into this
      // one.
      if (!current()) return;
      setSpaces(value.spaces);
      if (value.spaces.length > 0) setHasSeenSpaces(true);
      setSuggestedAddress(value.suggested_address ?? null);
      setSpacesLoaded(true);
    } catch (reason) {
      if (current()) {
        setSuggestedAddress(null);
        setSpacesLoaded(false);
      }
      throw reason;
    }
  }

  async function loadAccountData(
    availableSpaces?: Space[],
    accountId: string | null = activeAccountId,
    epoch: number = configEpoch,
    generation: number = spacesGeneration,
    nextSuggestedAddress: string | null = null,
  ) {
    if (
      accountId === null ||
      activeAccountId !== accountId ||
      epoch !== configEpoch ||
      account()?.id !== accountId ||
      generation !== spacesGeneration
    ) {
      return;
    }
    if (availableSpaces !== undefined) {
      // This explicit list came from a fresh read in the return flow; retire any
      // older listing so it cannot overwrite the ready state afterwards.
      spacesGeneration += 1;
      setSpaces(availableSpaces);
      if (availableSpaces.length > 0) setHasSeenSpaces(true);
      setSuggestedAddress(nextSuggestedAddress);
      setSpacesLoaded(true);
      return;
    }
    await loadSpaces();
  }

  function clearSpaceReturn() {
    setReturnSpaceId("");
    setReturnFailed(false);
    const url = new URL(window.location.href);
    url.searchParams.delete("space");
    url.searchParams.delete("failed");
    replaceConsoleHistory(`${url.pathname}${url.search}${url.hash}`);
  }

  async function enterReturnSpace(
    spaceId: string = returnSpaceId(),
    failed: boolean = returnFailed(),
  ) {
    const accountId = activeAccountId;
    const epoch = configEpoch;
    const generation = spacesGeneration;
    if (!spaceId || failed) {
      clearSpaceReturn();
      setError(failed ? t("console.login.return_failed") : null);
      await loadAccountData();
      return;
    }
    if (tookReturnAttempt(spaceId)) {
      clearSpaceReturn();
      setError(t("console.login.return_failed"));
      await loadAccountData();
      return;
    }
    setReturning(true);
    setError(null);
    try {
      let availableSpaces: Space[] | undefined;
      let nextSuggestedAddress: string | null = null;
      let target: Space | undefined;
      try {
        const answer = await call<SpacesResponse>("GET", hostEndpoints.spaces);
        availableSpaces = answer.spaces;
        nextSuggestedAddress = answer.suggested_address ?? null;
        target = availableSpaces.find((space) => space.id === spaceId);
      } catch (reason) {
        setError(errorText(reason));
        clearSpaceReturn();
        await loadAccountData();
        return;
      }
      if (!target) {
        setError(t("console.login.return_unavailable"));
        clearSpaceReturn();
        await loadAccountData(availableSpaces, accountId, epoch, generation, nextSuggestedAddress);
        return;
      }
      try {
        const answer = await call<UrlResponse>("POST", hostEndpoints.spacesByIdEnter(target.id));
        browserLocation.assign(answer.url);
      } catch (reason) {
        setError(errorText(reason));
        clearSpaceReturn();
        await loadAccountData(availableSpaces, accountId, epoch, generation, nextSuggestedAddress);
      }
    } finally {
      setReturning(false);
    }
  }

  // After a sign-in or setup the Control Plane's fresh answer is the only
  // source of capabilities and pending counts; an unreachable re-read falls
  // back to the topology, never to the signed-out snapshot's Console block.
  async function latestConfig(
    fallbackAccount: Account,
    initialized?: boolean,
  ): Promise<Config | null> {
    const accountId = activeAccountId;
    const epoch = configEpoch;
    const generation = configGeneration;
    try {
      return await refreshConfig(accountId);
    } catch (reason) {
      if (!configStillCurrent(accountId, epoch, generation)) return null;
      setError(errorText(reason));
      const current = config();
      const next = current
        ? {
            ...current,
            ...(initialized === undefined ? {} : { initialized }),
            account: fallbackAccount,
            console: undefined,
          }
        : null;
      setConfig(next);
      return next;
    }
  }

  async function afterLogin(value: Account) {
    const epoch = beginConfigSession(value.id);
    // Shared sign-in helpers may clear the address bar before this runs; put
    // the Console's history state back if they did.
    seedConsoleHistory();
    resetEmailVerification();
    setError(null);
    const next = await latestConfig(value);
    if (epoch !== configEpoch) return;
    syncReturnSpace(activeAccountId);
    let routeSettled = false;
    if (loginReturnTo() !== "") {
      canonicalizedBareEntry = false;
      replaceConsoleHistory(loginReturnTo());
      syncRoute();
      syncReturnSpace(activeAccountId);
      routeSettled = true;
      if (device()) return;
    }
    if (returnSpaceId() !== "") {
      canonicalizedBareEntry = false;
      // LoginView.restoreReturn() already dropped `failed=1` from the address:
      // this sign-in is new, so retry the Space handoff instead of showing the
      // previous attempt's failure for a session that just succeeded.
      const spaceId = spaceReturnFromLocation() || returnSpaceId();
      const failed = spaceReturnFailedFromLocation();
      setReturnSpaceId(spaceId);
      setReturnFailed(failed);
      await enterReturnSpace(spaceId, failed);
      settleBarePath(next);
      return;
    }
    if (next === null) return;
    const entry = canonicalizedBareEntry
      ? consoleHref(defaultSection(next))
      : consoleEntryTarget(next);
    canonicalizedBareEntry = false;
    if (entry !== null && window.location.pathname !== entry) {
      replaceConsoleHistory(entry);
      routeSettled = false;
    }
    if (!routeSettled) syncRoute();
    settleBarePath(next);
    try {
      await loadAccountData();
    } catch (reason) {
      if (epoch === configEpoch) setError(errorText(reason));
    }
  }

  async function afterSetup(value: HostAccount) {
    const epoch = beginConfigSession(value.id);
    resetEmailVerification();
    canonicalizedBareEntry = false;
    setError(null);
    const next = await latestConfig(value, true);
    if (epoch !== configEpoch || next === null) return;
    syncReturnSpace(activeAccountId);
    const entry = consoleEntryTarget(next);
    if (entry !== null) replaceConsoleHistory(entry);
    syncRoute();
    settleBarePath(next);
    try {
      await loadAccountData();
    } catch (reason) {
      if (epoch === configEpoch) setError(errorText(reason));
    }
  }

  function logout() {
    void withBusy(async () => {
      invalidateConfigRefresh();
      try {
        await call("POST", hostEndpoints.logout, {});
      } catch (reason) {
        // The Session already ended: clear this client's Account view as a
        // successful sign-out would instead of leaving an error it cannot fix.
        if (!(reason instanceof HostError) || reason.status !== 401) throw reason;
      }
      // A Single-Origin Console shares this origin with the Space it manages;
      // a cached Space shell must not keep a name after this sign-out.
      void clearPwaShellCache();
      beginConfigSession(null);
      clearConfigAccount();
      clearConsoleData();
    });
  }

  function signedOut() {
    // A Session ended from the Account page (or already gone) leaves the same
    // Space shell cache behind on a Single-Origin deployment.
    void clearPwaShellCache();
    beginConfigSession(null);
    clearConfigAccount();
    clearConsoleData();
    replaceConsoleHistory("/login");
    syncRoute();
  }

  function joinInvitation(url: string) {
    setError(null);
    setNotice(null);
    enterInvitationRoute(url);
  }

  onSettled(() => {
    // Seed the Console's explicit history state before its first route write;
    // the Android shell reads it to step back inside the Console.
    seedConsoleHistory();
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
      replaceConsoleHistory(
        `/login?return_to=${encodeURIComponent(target)}${window.location.hash}`,
      );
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
            : errorText(reason),
      );
      if (reason instanceof HostError && reason.code === "freeze_incomplete") {
        void loadAdminAccounts().catch(() => undefined);
      }
      if (
        reason instanceof HostError &&
        reason.status === 403 &&
        section() === "admin" &&
        isOperator()
      ) {
        reconcileOperatorSession();
      }
    } finally {
      setBusy(false);
    }
  }

  // The inbox owns the true pending count while it is open; keeping the
  // Console's capability in step makes the nav badge follow every accept and
  // decline without another config read.
  function setInvitationsPendingCount(count: number, accountId?: string): void {
    // An inbox read that finishes after a sign-out or Account switch still
    // holds the earlier callback; only the Account that owns the current
    // session may move its pending badge.
    if (
      accountId === undefined ||
      activeAccountId === null ||
      accountId !== activeAccountId ||
      account()?.id !== activeAccountId
    ) {
      return;
    }
    setConfig((current) => {
      if (!current?.console || current.account?.id !== activeAccountId) return current;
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
      invitations={invitations()}
      armedRevoke={armedRevoke()}
      setArmedRevoke={setArmedRevoke}
      revokeInvitation={revokeInvitation}
      invitationStatus={invitationStatus}
    />
  );

  const spacesHomeState = {
    get account() {
      return account();
    },
    get spaces() {
      return spaces();
    },
    get spacesLoaded() {
      return spacesLoaded();
    },
    get ownedSpaceCount() {
      return ownedSpaceCount();
    },
    get busy() {
      return busy();
    },
    get openingSpaceId() {
      return openingSpaceId();
    },
    get navigating() {
      return navigating();
    },
    get canCreate() {
      return capabilities()?.spaces.can_create ?? false;
    },
    get singleOrigin() {
      return singleOrigin();
    },
    get suggestedAddress() {
      return suggestedAddress();
    },
    get firstSpaceFocus() {
      return firstSpaceFocus();
    },
    get canJoinInvitations() {
      const invites = capabilities()?.invitations;
      return Boolean(invites && (invites.can_join_by_link || invites.received));
    },
    get pendingInvitationsCount() {
      return capabilities()?.invitations.pending_count ?? 0;
    },
    get spaceName() {
      return spaceName();
    },
    get spaceAddress() {
      return spaceAddress();
    },
    get spaceAddressError() {
      return spaceAddressError();
    },
    get canSetCustomDomain() {
      return isOperator() && config()?.allow_custom_space_domains === true && !singleOrigin();
    },
    get spaceCustomHost() {
      return spaceCustomHost();
    },
    get spaceCustomHostError() {
      return spaceCustomHostError();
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
    setSpaceCustomHost,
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
    openInvitations: () => openSection("invitations"),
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

  const firstSpaceCandidate = () =>
    !singleOrigin() &&
    section() === "spaces" &&
    !hasSeenSpaces() &&
    capabilities()?.spaces.can_create === true &&
    (account()?.space_quota ?? 0) > 0 &&
    !isOperator();

  const firstSpaceFocus = () => firstSpaceCandidate() && spacesLoaded() && spaces().length === 0;

  const chrome = () =>
    account() !== null &&
    section() !== null &&
    !joining() &&
    !spaceJoining() &&
    !resetting() &&
    !device() &&
    !firstSpaceFocus() &&
    !(firstSpaceCandidate() && !spacesLoaded() && error() === null);

  return (
    <div class="host console">
      <Show when={!hasOwnEntryHeader()}>
        {/* One single-line head on the shared PageHeader rail: the mark returns
            to Your Spaces, and the language switch stays on the right at every
            width. */}
        <PageHeader
          variant="bar"
          measure="full"
          class="host__bar console__bar"
          start={
            <a
              class="host__brand console__brand"
              href={consoleHref(defaultSection())}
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
                navigate(consoleHref(defaultSection()));
              }}
            >
              <Brand compact />
              <span class="console__brand-name">{t("console.brand")}</span>
            </a>
          }
          actions={
            <div class="host__bar-actions">
              <Show when={singleOrigin() && account()}>
                <Button
                  variant="quiet"
                  class="console__back"
                  href="/"
                  ariaLabel={t("console.backToSpace", { name: spaceLabel() })}
                >
                  <Icon name="chevron-left" size="sm" class="console__back-icon" />
                  <span class="console__back-label">
                    {t("console.backToSpace", { name: spaceLabel() })}
                  </span>
                </Button>
              </Show>
              <Show when={!singleOrigin() && account() && returnSpace()}>
                {(space) => (
                  <Button
                    variant="quiet"
                    class="console__back"
                    ariaLabel={t("console.backToSpace", { name: space().name })}
                    disabled={busy()}
                    onClick={() => open(space())}
                  >
                    <Icon name="chevron-left" size="sm" class="console__back-icon" />
                    <span class="console__back-label">
                      {t("console.backToSpace", { name: space().name })}
                    </span>
                  </Button>
                )}
              </Show>
              <Show when={appEntry()}>
                {(entry) => (
                  <IconButton
                    icon={entry().icon}
                    label={t(entry().label)}
                    onClick={() => setAppsOpen(true)}
                  />
                )}
              </Show>
              <Show when={account()}>
                {(known) => (
                  <>
                    <span class="host__who">{known().display_name}</span>
                    <Button variant="quiet" onClick={logout} disabled={busy()}>
                      {t("console.logout")}
                    </Button>
                  </>
                )}
              </Show>
              <LocaleSwitch />
            </div>
          }
        />
      </Show>
      <div class={`console__body${chrome() ? " console__body--sections" : ""}`}>
        <Show when={chrome()}>
          <nav class="console__nav" aria-label={t("console.nav.label")}>
            <For each={navItems()}>
              {(item) => (
                <a
                  class="console__nav-item"
                  href={consoleHref(item.section, item.section === "admin" ? adminTabFor() : null)}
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
          class={`host__main console__main${chrome() ? " console__main--chrome" : ""}${
            section() === "admin" && !hasOwnEntryHeader() ? " host__main--admin" : ""
          }${!account() || firstSpaceFocus() ? " host__main--entry" : ""}${
            hasOwnEntryHeader() ? " host__main--own-header" : ""
          }${device() ? " host__main--device" : ""}`}
        >
          <Show
            when={!loading() && !returning() && config()}
            fallback={
              <LoadingState
                label={t(section() === "admin" ? "console.admin.loading" : "console.loading")}
              />
            }
          >
            {(known) => (
              <>
                <Show when={error()}>
                  <Banner
                    tone="error"
                    role="alert"
                    class="host__error"
                    action={
                      <Show when={section() === "admin" && isOperator()}>
                        <Button variant="quiet" onClick={() => void load()} disabled={busy()}>
                          {t("console.admin.retry")}
                        </Button>
                      </Show>
                    }
                  >
                    {error()}
                  </Banner>
                </Show>
                <Show when={notice()}>
                  {(message) => (
                    <Banner tone="success" role="status" class="host__notice">
                      {message()}
                    </Banner>
                  )}
                </Show>

                <Show when={joining() && inviteLogin() && !resetting()}>
                  <LoginView
                    config={known()}
                    accountInvitationToken={inviteToken()}
                    clearFragmentOnSubmit
                    onInviteRegister={() => switchInviteMode(false)}
                    onAuthed={async (value) => {
                      await resumeAfterLogin(value);
                      seedConsoleHistory();
                    }}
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
                    inviteLookupStatus={inviteLookupStatus()}
                    inviteQuotaTarget={inviteQuotaTarget()}
                    inviteQuotaEnough={inviteQuotaEnough()}
                    inviteQuotaFailed={inviteQuotaFailed()}
                    retryInviteLookup={retryInviteLookup}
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
                    onSignedOut={() => {
                      void clearPwaShellCache();
                      beginConfigSession(null);
                      clearConfigAccount();
                      clearConsoleData();
                    }}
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
                        deviceCode={deviceLogin().deviceCode}
                        returnTo={deviceReturnTarget()}
                        inviteRegisterHref={deviceLogin().inviteRegisterHref}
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
                    deviceCode={deviceLogin().deviceCode}
                    returnTo={loginReturnTarget()}
                    invitationToken={loginJoin() ? spaceInviteToken() : undefined}
                    inviteRegisterHref={deviceLogin().inviteRegisterHref}
                    onAuthed={afterLogin}
                  />
                </Show>

                <Show
                  when={section() === "billing" && account() && capabilities()?.billing?.visible}
                >
                  <AccountBillingView
                    overview={adminBilling.accountBilling()}
                    loading={adminBilling.loadingAccountBilling()}
                    period={adminBilling.accountBillingPeriod()}
                    domain={known().domain}
                    onPeriod={(period) => void adminBilling.loadAccountBilling(period)}
                  />
                </Show>

                <Show when={section() === "account" && account()}>
                  <HostAccountPage
                    account={account() as HostAccount}
                    config={known()}
                    onSignedOut={signedOut}
                    onEmailChanged={(value) => {
                      if (activeAccountId !== value.id) return;
                      const epoch = configEpoch;
                      const generation = configGeneration;
                      setConfig((current) =>
                        current && current.account?.id === value.id
                          ? { ...current, account: value }
                          : current,
                      );
                      void (async () => {
                        try {
                          await refreshConfig(value.id);
                        } catch (reason) {
                          if (configStillCurrent(value.id, epoch, generation)) {
                            setError(errorText(reason));
                          }
                        }
                      })();
                    }}
                    onEmailVerified={() => refreshVerifiedAccountData()}
                    pendingInvitationsCount={capabilities()?.invitations.pending_count ?? 0}
                    onOpenInvitations={() => openSection("invitations")}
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
                      emailDelivery={known().email_delivery === true}
                      hasExternalProviders={(known().external_providers?.length ?? 0) > 0}
                      hasEmail={(account()?.email ?? "") !== ""}
                      accountId={account()?.id ?? null}
                      onJoin={joinInvitation}
                      onOpenAccount={() => openSection("account")}
                      onPendingCount={setInvitationsPendingCount}
                      onReload={(reload) => {
                        reloadInvitationsInbox = reload ?? undefined;
                      }}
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
                        <Button
                          variant="quiet"
                          href={singleOrigin() ? "/" : consoleHref(defaultSection())}
                          onClick={(event) => {
                            if (
                              singleOrigin() ||
                              event.button !== 0 ||
                              event.metaKey ||
                              event.ctrlKey ||
                              event.altKey ||
                              event.shiftKey
                            ) {
                              return;
                            }
                            event.preventDefault();
                            navigate(consoleHref(defaultSection()));
                          }}
                        >
                          {t(singleOrigin() ? "console.admin.backToSpace" : "console.admin.back")}
                        </Button>
                      </section>
                    }
                  >
                    {(administration) => (
                      <AdminView
                        capabilities={administration()}
                        singleSpace={singleSpace()}
                        adminTab={adminTab()}
                        onTab={handleSelectAdminTab}
                        onOpenAccount={() => openSection("account")}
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
                        setAccountQuota={setAccountQuota}
                        resetAccountAuthenticator={resetAccountAuthenticator}
                        toggleSpace={toggleSpace}
                        restoreSpace={restoreSpace}
                        allowCustomSpaceDomains={known()?.allow_custom_space_domains === true}
                        setSpaceDomain={setSpaceDomain}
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
      <Show when={appsOpen() ? config() : null}>
        {(known) => (
          <Loading fallback={null}>
            <GetAppsDialog
              deployment={known()}
              downloads={appDownloads()}
              location={pageLocation}
              env={clientEnv}
              onClose={() => setAppsOpen(false)}
            />
          </Loading>
        )}
      </Show>
    </div>
  );
}
