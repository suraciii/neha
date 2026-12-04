import { createSignal, createUniqueId, For, onCleanup, onSettled, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import Brand from "@/shared/ui/Brand";
import Icon from "@/shared/ui/Icon";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import { createAdminActions } from "../model/adminActions";
import { createEmailVerification } from "../model/emailVerification";
import { call, HostError } from "../model/hostApi";
import { invitationTime } from "../model/hostFormat";
import {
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
import type {
  Account,
  Config,
  Invitation,
  Space,
  SpaceInvitationSummary,
} from "../model/hostTypes";
import { createJoinFlow, type JoinRefs } from "../model/joinFlow";
import { createOperatorInvitations, type OperatorRefs } from "../model/operatorInvitations";
import { createSpaceActions, type SpaceActionRefs } from "../model/spaceActions";
import { createSpaceInviteFlow, type SpaceInviteRefs } from "../model/spaceInviteFlow";
import AdminView from "./AdminView";
import JoinView from "./JoinView";
import OperatorInvitationControls from "./OperatorInvitationControls";
import ResetView from "./ResetView";
import { SpaceDeleteDialog, SpaceLeaveDialog } from "./SpaceDialogs";
import SpaceInviteView from "./SpaceInviteView";
import SpaceMembersDialog from "./SpaceMembersDialog";
import SpacesHome from "./SpacesHome";

type InvitationStatus = "pending" | "used" | "expired";
type SpaceInvitationStatus = "pending" | "used" | "expired" | "revoked";

const spaceInvitationStatusKeys = {
  pending: "host.space_invitations.status.pending",
  used: "host.space_invitations.status.used",
  expired: "host.space_invitations.status.expired",
  revoked: "host.space_invitations.status.revoked",
} as const;

function invitationStatus(invitation: Invitation): InvitationStatus {
  if (invitation.used_at !== null) return "used";
  if (invitation.expires === true || invitation.expires_at <= Date.now() * 1_000) return "expired";
  return "pending";
}

function isSpaceInvitationSummary(value: unknown): value is SpaceInvitationSummary {
  if (!value || typeof value !== "object") return false;
  const invitation = value as Partial<SpaceInvitationSummary>;
  return (
    typeof invitation.id === "string" &&
    typeof invitation.created_by === "string" &&
    typeof invitation.created_at === "number" &&
    Number.isFinite(invitation.created_at) &&
    typeof invitation.expires_at === "number" &&
    Number.isFinite(invitation.expires_at) &&
    (invitation.used_at === null ||
      (typeof invitation.used_at === "number" && Number.isFinite(invitation.used_at))) &&
    (invitation.revoked_at === null ||
      (typeof invitation.revoked_at === "number" && Number.isFinite(invitation.revoked_at))) &&
    (invitation.status === "pending" ||
      invitation.status === "used" ||
      invitation.status === "expired" ||
      invitation.status === "revoked")
  );
}

function spaceInvitationStatusLabel(status: SpaceInvitationStatus): string {
  return t(spaceInvitationStatusKeys[status]);
}

interface SpaceInvitationsDialogProps {
  space: Space;
  viewerId: string | undefined;
  restoreFocus: HTMLButtonElement | undefined;
  onClose: () => void;
  onRevoked: (invitation: SpaceInvitationSummary) => void;
}

function SpaceInvitationsDialog(props: SpaceInvitationsDialogProps) {
  const [invitations, setInvitations] = createSignal<SpaceInvitationSummary[] | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [loadFailed, setLoadFailed] = createSignal(false);
  const [armedInvitation, setArmedInvitation] = createSignal<string | null>(null);
  const [revokingId, setRevokingId] = createSignal<string | null>(null);
  const [actionError, setActionError] = createSignal<string | null>(null);
  let panel: HTMLDivElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let cancelButton: HTMLButtonElement | undefined;
  let confirmButton: HTMLButtonElement | undefined;
  let armedTrigger: HTMLButtonElement | undefined;
  let alive = true;
  const titleId = createUniqueId();
  const hintId = createUniqueId();
  const errorId = createUniqueId();
  const restore = props.restoreFocus;

  function close() {
    if (revokingId() === null) props.onClose();
  }

  function keydown(event: KeyboardEvent) {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    if (revokingId() !== null) return;
    if (armedInvitation()) {
      cancelRevoke();
      return;
    }
    close();
  }

  onSettled(() => {
    closeButton?.focus();
    void loadInvitations();
    return holdFocusIn({ panel: () => panel, fallback: () => closeButton });
  });

  onCleanup(() => {
    alive = false;
    if (restore?.isConnected) restore.focus();
  });

  async function loadInvitations() {
    setLoading(true);
    setLoadFailed(false);
    try {
      const answer = await call<{ invitations: unknown }>(
        "GET",
        `/api/host/spaces/${encodeURIComponent(props.space.id)}/space-invitations`,
      );
      if (!alive) return;
      if (
        !answer ||
        !Array.isArray(answer.invitations) ||
        !answer.invitations.every(isSpaceInvitationSummary)
      ) {
        throw new HostError(t("host.error.generic"));
      }
      setInvitations(answer.invitations);
    } catch {
      if (alive) setLoadFailed(true);
    } finally {
      if (alive) setLoading(false);
    }
  }

  function armRevoke(invitation: SpaceInvitationSummary, trigger: HTMLButtonElement) {
    if (loading() || revokingId() !== null || invitation.status !== "pending") return;
    armedTrigger = trigger;
    setActionError(null);
    setArmedInvitation(invitation.id);
    queueMicrotask(() => cancelButton?.focus());
  }

  function cancelRevoke() {
    if (revokingId() !== null) return;
    const trigger = armedTrigger;
    setArmedInvitation(null);
    setActionError(null);
    queueMicrotask(() => {
      if (trigger?.isConnected && !trigger.disabled) trigger.focus();
      else closeButton?.focus();
    });
  }

  async function revoke(invitation: SpaceInvitationSummary) {
    if (revokingId() !== null || armedInvitation() !== invitation.id) return;
    setRevokingId(invitation.id);
    setActionError(null);
    try {
      await call(
        "POST",
        `/api/host/spaces/${encodeURIComponent(props.space.id)}/space-invitations/${encodeURIComponent(invitation.id)}/revoke`,
      );
      if (!alive) return;
      setInvitations(
        (current) =>
          current?.map((entry) =>
            entry.id === invitation.id
              ? { ...entry, status: "revoked", revoked_at: Date.now() * 1_000 }
              : entry,
          ) ?? current,
      );
      setArmedInvitation(null);
      props.onRevoked(invitation);
      queueMicrotask(() => closeButton?.focus());
    } catch (reason) {
      if (!alive) return;
      if (reason instanceof HostError && reason.status === 403) {
        setActionError(t("host.space_invitations.forbidden"));
      } else if (reason instanceof HostError && reason.status === 404) {
        setArmedInvitation(null);
        setActionError(t("host.space_invitations.not_found"));
        void loadInvitations();
      } else if (
        reason instanceof HostError &&
        reason.status === 409 &&
        reason.code === "invitation_not_pending"
      ) {
        setArmedInvitation(null);
        setActionError(t("host.space_invitations.not_pending"));
        void loadInvitations();
      } else {
        setActionError(t("host.space_invitations.failed"));
      }
      queueMicrotask(() => {
        if (armedInvitation() === null) closeButton?.focus();
        else confirmButton?.focus();
      });
    } finally {
      if (alive) setRevokingId(null);
    }
  }

  return (
    <div class="dialog-layer">
      <div
        class="dialog host__space-invitations"
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-busy={loading() || revokingId() !== null ? "true" : "false"}
        onKeyDown={keydown}
      >
        <div class="dialog__head">
          <h2 class="dialog__title" id={titleId}>
            {t("host.space_invitations.title", { name: props.space.name })}
          </h2>
          <button
            ref={closeButton}
            class="dialog__close"
            type="button"
            aria-label={t("host.space_invitations.close")}
            disabled={revokingId() !== null}
            onClick={close}
          >
            <Icon name="x" size="sm" />
          </button>
        </div>
        <div class="host__space-invitations__body">
          <Show when={loading() && invitations() === null}>
            <p class="host__muted" role="status">
              {t("host.space_invitations.loading")}
            </p>
          </Show>
          <Show when={loadFailed()}>
            <div class="host__space-invitations__error">
              <p role="alert">{t("host.space_invitations.load_failed")}</p>
              <button
                class="btn btn--quiet"
                type="button"
                onClick={() => void loadInvitations()}
                disabled={loading()}
              >
                {t("host.space_invitations.retry")}
              </button>
            </div>
          </Show>
          <Show when={!loading() && !loadFailed() && invitations()?.length === 0}>
            <p class="host__muted">{t("host.space_invitations.empty")}</p>
          </Show>
          <Show when={invitations()?.length ? invitations() : null}>
            {(rows) => (
              <ul
                class="host__space-invitations-list"
                aria-label={t("host.space_invitations.title", { name: props.space.name })}
              >
                <For each={rows()}>
                  {(invitation) => (
                    <li class="host__space-invitation">
                      <div class="host__space-invitation-main">
                        <div class="host__space-invitation-heading">
                          <strong class="mono">{invitation.id}</strong>
                          <span class="host__badge">
                            {spaceInvitationStatusLabel(invitation.status)}
                          </span>
                        </div>
                        <span class="host__space-invitation-time">
                          {t("host.space_invitations.created", {
                            time: invitationTime(invitation.created_at),
                          })}
                        </span>
                        <span class="host__space-invitation-time">
                          {t("host.space_invitations.creator", {
                            creator:
                              invitation.created_by === props.viewerId
                                ? t("host.space_invitations.you")
                                : invitation.created_by,
                          })}
                        </span>
                        <span class="host__space-invitation-time">
                          {t("host.space_invitations.expires", {
                            time: invitationTime(invitation.expires_at),
                          })}
                        </span>
                      </div>
                      <Show when={invitation.status === "pending"}>
                        <button
                          class="btn btn--quiet"
                          type="button"
                          aria-label={t("host.space_invitations.revoke_aria", {
                            id: invitation.id,
                          })}
                          disabled={loading() || revokingId() !== null}
                          onClick={(event) => armRevoke(invitation, event.currentTarget)}
                        >
                          {t("host.space_invitations.revoke")}
                        </button>
                      </Show>
                      <Show when={armedInvitation() === invitation.id}>
                        <fieldset class="inline-confirm">
                          <legend class="inline-confirm__hint" id={hintId}>
                            {t("host.space_invitations.revoke_hint")}
                          </legend>
                          <div class="inline-confirm__actions">
                            <button
                              ref={cancelButton}
                              class="btn btn--quiet"
                              type="button"
                              aria-describedby={hintId}
                              disabled={revokingId() !== null}
                              onClick={cancelRevoke}
                            >
                              {t("common.cancel")}
                            </button>
                            <button
                              ref={confirmButton}
                              class="btn btn--danger"
                              type="button"
                              aria-label={t("host.space_invitations.revoke_confirm_aria", {
                                id: invitation.id,
                              })}
                              aria-describedby={`${hintId}${actionError() ? ` ${errorId}` : ""}`}
                              disabled={revokingId() !== null}
                              onClick={() => void revoke(invitation)}
                            >
                              <Icon name="alert" size="sm" />
                              {revokingId() === invitation.id
                                ? t("host.space_invitations.revoking")
                                : t("host.space_invitations.revoke_confirm")}
                            </button>
                          </div>
                        </fieldset>
                      </Show>
                    </li>
                  )}
                </For>
              </ul>
            )}
          </Show>
          <Show when={actionError()}>
            {(message) => (
              <p class="field__error" id={errorId} role="alert">
                {message()}
              </p>
            )}
          </Show>
        </div>
      </div>
    </div>
  );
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
    generatedSpaceInvitation,
    setGeneratedSpaceInvitation,
    spaceInvitationCopied,
    setSpaceInvitationCopied,
    generatingSpaceInvitation,
    armedRevoke,
    setArmedRevoke,
    loadInvitations,
    generateInvitation,
    generatedLink,
    copyInvitation,
    generateSpaceInvitation,
    copySpaceInvitation,
    dismissSpaceInvitation,
    revokeInvitation,
  } = createOperatorInvitations({
    busy,
    withBusy,
    setError,
    setNotice,
    managesSpace,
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
    viewingMembers,
    setViewingMembers,
    viewingInvitations,
    setViewingInvitations,
    create,
    rename,
    requestDeleteSpace,
    spaceDeleted,
    requestLeaveSpace,
    spaceLeft,
    requestSpaceMembers,
    requestSpaceInvitations,
    spaceInvitationRevoked,
    spaceMemberRemoved,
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
    generatedSpaceInvitation,
    setGeneratedSpaceInvitation,
    setSpaceInvitationCopied,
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
        setGeneratedSpaceInvitation(null);
        setSpaceInvitationCopied(false);
        setAdminAccounts([]);
        setAdminSpaces([]);
        setArmedAccount(null);
        setArmedSpace(null);
        setViewingMembers(null);
        setViewingInvitations(null);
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
        window.location.assign(answer.url);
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
      setGeneratedSpaceInvitation(null);
      setSpaceInvitationCopied(false);
      setCopied(false);
      setArmedRevoke(null);
      setAdminAccounts([]);
      setAdminSpaces([]);
      setViewingMembers(null);
      setViewingInvitations(null);
      setArmedAccount(null);
      setArmedSpace(null);
      setViewingMembers(null);
      setViewingInvitations(null);
    });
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
      revokeInvitation={revokeInvitation}
      invitationStatus={invitationStatus}
      setInviteUrl={(element) => {
        operatorRefs.inviteUrl = element;
      }}
    />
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

      <main class={`host__main${admin() ? " host__main--admin" : ""}`}>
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

          <Show
            when={
              !joining() && !spaceJoining() && !resetting() && config()?.initialized && !account()
            }
          >
            <section class="host__card">
              <h1>{t("host.login.title")}</h1>
              <p class="host__muted">{t("host.login.hint")}</p>
              <Show when={returnSpaceId()}>
                <p class="host__muted">
                  {t(returnFailed() ? "host.login.return_failed" : "host.login.return_hint")}
                </p>
              </Show>
              <Show when={admin()}>
                <p class="host__muted">{t("host.admin.login_hint")}</p>
              </Show>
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
              <a class="host__forgot" href="/reset">
                {t("host.login.forgot")}
              </a>
            </section>
          </Show>

          <Show when={!joining() && !spaceJoining() && !resetting() && account() && !admin()}>
            <SpacesHome
              account={account()}
              spaces={spaces()}
              ownedSpaceCount={ownedSpaceCount()}
              busy={busy()}
              spaceName={spaceName()}
              spaceAddress={spaceAddress()}
              renaming={renaming()}
              renameTo={renameTo()}
              generatedSpaceInvitation={generatedSpaceInvitation()}
              generatingSpaceInvitation={generatingSpaceInvitation()}
              spaceInvitationCopied={spaceInvitationCopied()}
              emailVerification={config()?.email_verification === true}
              domain={config()?.domain ?? ""}
              emailCode={emailCode()}
              emailCodeSent={emailCodeSent()}
              emailCodeBusy={emailCodeBusy()}
              emailVerificationError={emailVerificationError()}
              invitationControls={() => invitationControls(true)}
              setSpaceName={setSpaceName}
              setSpaceAddress={setSpaceAddress}
              setRenaming={setRenaming}
              setRenameTo={setRenameTo}
              setEmailCode={setEmailCode}
              setEmailVerificationError={setEmailVerificationError}
              setSpacesHeading={(element: HTMLHeadingElement) => {
                spaceActionRefs.spacesHeading = element;
              }}
              setEmailCodeInput={(element: HTMLInputElement) => {
                emailCodeInput = element;
              }}
              setSpaceInviteUrl={(element: HTMLInputElement) => {
                operatorRefs.spaceInviteUrl = element;
              }}
              ownsSpace={ownsSpace}
              managesSpace={managesSpace}
              create={create}
              rename={rename}
              submitRename={submitRename}
              requestEmailCode={requestEmailCode}
              verifyEmail={verifyEmail}
              requestDeleteSpace={requestDeleteSpace}
              requestLeaveSpace={requestLeaveSpace}
              requestSpaceMembers={requestSpaceMembers}
              requestSpaceInvitations={requestSpaceInvitations}
              generateSpaceInvitation={generateSpaceInvitation}
              copySpaceInvitation={copySpaceInvitation}
              dismissSpaceInvitation={dismissSpaceInvitation}
              open={open}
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
                onTab={selectAdminTab}
                adminAccounts={adminAccounts()}
                adminSpaces={adminSpaces()}
                busy={busy()}
                domain={config()?.domain}
                accountId={account()?.id}
                armedAccount={armedAccount()}
                armedSpace={armedSpace()}
                protectedAccount={protectedAccount}
                toggleAccount={toggleAccount}
                toggleSpace={toggleSpace}
                restoreSpace={restoreSpace}
                invitationControls={invitationControls}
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
      <Show when={viewingMembers()}>
        {(space) => (
          <SpaceMembersDialog
            space={space()}
            restoreFocus={spaceActionRefs.membersTrigger}
            onClose={() => setViewingMembers(null)}
            onRemoved={spaceMemberRemoved}
          />
        )}
      </Show>
      <Show when={viewingInvitations()}>
        {(space) => (
          <SpaceInvitationsDialog
            space={space()}
            viewerId={account()?.id}
            restoreFocus={spaceActionRefs.invitationsTrigger}
            onClose={() => setViewingInvitations(null)}
            onRevoked={spaceInvitationRevoked}
          />
        )}
      </Show>
    </div>
  );
}
