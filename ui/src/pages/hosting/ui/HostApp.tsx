import {
  createEffect,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  onSettled,
  Show,
} from "solid-js";
import { locale, t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { dateTimeLabel } from "@/shared/lib/format";
import Brand from "@/shared/ui/Brand";
import Icon from "@/shared/ui/Icon";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";

interface Account {
  id: string;
  email: string;
  email_verified: boolean;
  display_name: string;
  is_operator: boolean;
  space_quota: number;
}

interface AdminAccount extends Account {
  status: string;
}

interface Space {
  id: string;
  owner_account_id: string;
  address: string;
  name: string;
  status: string;
}

interface SpaceMember {
  account_id: string;
  email: string;
  display_name: string;
  role: string;
  joined_at: number;
}

interface AdminSpace extends Space {
  owner_email: string;
  deleted_at?: number;
}

interface Config {
  initialized: boolean;
  domain: string;
  origin: string;
  email_verification: boolean;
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

interface SpaceInvitation {
  id: string;
  space_id: string;
  created_by: string;
  created_at: number;
  expires_at: number;
  used_at: number | null;
  used_by: string | null;
}

interface CreatedSpaceInvitation {
  url: string;
  invitation: SpaceInvitation;
}

interface SpaceInvitationLookup {
  space_name: string;
  space_address: string;
  inviter: string;
  role: "member";
}

interface SpaceInvitationVerification {
  verification_required: boolean;
}

interface RegisteredSpaceInvitation {
  account: Account;
  url: string;
}

interface AcceptedInvitation {
  account: Account;
  consumed: boolean;
}

type InvitationStatus = "pending" | "used" | "expired";
type AdminTab = "invitations" | "accounts" | "spaces";
type SpaceInviteMode = "login" | "register";

const adminTabs: AdminTab[] = ["invitations", "accounts", "spaces"];

const adminTabKeys = {
  invitations: "host.admin.tabs.invitations",
  accounts: "host.admin.tabs.accounts",
  spaces: "host.admin.tabs.spaces",
} as const;

const invitationStatusKeys = {
  pending: "host.operator.status.pending",
  used: "host.operator.status.used",
  expired: "host.operator.status.expired",
} as const;

class HostError extends Error {
  constructor(
    message: string,
    readonly status = 0,
    readonly code = "",
    readonly account: Account | null = null,
  ) {
    super(message);
    this.name = "HostError";
  }
}

function invitationStatus(invitation: Invitation): InvitationStatus {
  if (invitation.used_at !== null) return "used";
  if (invitation.expires === true || invitation.expires_at <= Date.now() * 1_000) return "expired";
  return "pending";
}

function invitationTime(microseconds: number): string {
  const date = new Date(Math.floor(microseconds / 1_000));
  return Number.isNaN(date.getTime()) ? "" : dateTimeLabel(date.toISOString(), locale());
}

function statusLabel(status: string): string {
  if (status === "active") return t("host.admin.status.active");
  if (status === "disabled") return t("host.admin.status.disabled");
  if (status === "deleted") return t("host.admin.status.deleted");
  if (status === "creating") return t("host.admin.status.creating");
  return status;
}

function isSpaceMember(value: unknown): value is SpaceMember {
  if (!value || typeof value !== "object") return false;
  const member = value as Partial<SpaceMember>;
  return (
    typeof member.account_id === "string" &&
    typeof member.email === "string" &&
    typeof member.display_name === "string" &&
    typeof member.role === "string" &&
    typeof member.joined_at === "number" &&
    Number.isFinite(member.joined_at)
  );
}

function spaceMemberRole(role: string): string {
  if (role === "owner") return t("host.space_members.role.owner");
  if (role === "admin") return t("host.space_members.role.admin");
  if (role === "member") return t("host.space_members.role.member");
  return role;
}

function isJoinLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/invite";
}

function isSpaceInviteLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/space-invite";
}

function isAdminLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/admin";
}

function isResetLocation(): boolean {
  return window.location.pathname.replace(/\/+$/, "") === "/reset";
}

function spaceReturnFromLocation(): string {
  const path = window.location.pathname.replace(/\/+$/, "") || "/";
  if (path !== "/" && path !== "/login") return "";
  return new URLSearchParams(window.location.search).get("space")?.trim() ?? "";
}

function spaceReturnFailedFromLocation(): boolean {
  const path = window.location.pathname.replace(/\/+$/, "") || "/";
  if (path !== "/" && path !== "/login") return false;
  return new URLSearchParams(window.location.search).get("failed") === "1";
}

/** Whether this browser just tried the same automatic return. */
function tookReturnAttempt(spaceId: string): boolean {
  const key = `neha.return.${spaceId}`;
  try {
    const previous = Number(window.sessionStorage.getItem(key) ?? "0");
    if (Number.isFinite(previous) && Date.now() - previous < 15_000) return true;
    window.sessionStorage.setItem(key, String(Date.now()));
  } catch {
    // Storage can be unavailable; the server-side failure page still stops.
  }
  return false;
}

function hashTokenFromLocation(): string {
  const token = window.location.hash.slice(1);
  if (!token) return "";
  try {
    return decodeURIComponent(token);
  } catch {
    return token;
  }
}

function inviteTokenFromLocation(): string {
  return isJoinLocation() ? hashTokenFromLocation() : "";
}

function spaceInviteTokenFromLocation(): string {
  return isSpaceInviteLocation() ? hashTokenFromLocation() : "";
}

async function call<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = {};
  if (body !== undefined) headers["content-type"] = "application/json";
  if (method !== "GET" && method !== "HEAD" && window.location.origin) {
    headers.Origin = window.location.origin;
  }
  const response = await fetch(path, {
    method,
    credentials: "same-origin",
    headers: Object.keys(headers).length > 0 ? headers : undefined,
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
    let code = "";
    let account: Account | null = null;
    const message =
      value && typeof value === "object" && "message" in value
        ? String((value as { message?: unknown }).message ?? "")
        : "";
    if (value && typeof value === "object" && "code" in value) {
      code = String((value as { code?: unknown }).code ?? "");
    }
    if (value && typeof value === "object" && "account" in value) {
      const candidate = (value as { account?: unknown }).account;
      if (
        candidate &&
        typeof candidate === "object" &&
        "id" in candidate &&
        typeof candidate.id === "string" &&
        "email" in candidate &&
        typeof candidate.email === "string" &&
        "display_name" in candidate &&
        typeof candidate.display_name === "string"
      ) {
        account = candidate as Account;
      }
    }
    throw new HostError(message || t("host.error.generic"), response.status, code, account);
  }
  return value as T;
}

interface SpaceDeleteDialogProps {
  space: Space;
  restoreFocus: HTMLButtonElement | undefined;
  onClose: () => void;
  onDeleted: (space: Space) => void;
}

function SpaceDeleteDialog(props: SpaceDeleteDialogProps) {
  const [confirmation, setConfirmation] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [notFound, setNotFound] = createSignal(false);
  let panel: HTMLDivElement | undefined;
  let nameInput: HTMLInputElement | undefined;
  let refreshButton: HTMLButtonElement | undefined;
  const titleId = createUniqueId();
  const descriptionId = createUniqueId();
  const hintId = createUniqueId();
  const errorId = createUniqueId();
  const restore = props.restoreFocus;

  function close() {
    if (!busy()) props.onClose();
  }

  function keydown(event: KeyboardEvent) {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    close();
  }

  onSettled(() => {
    nameInput?.focus();
    return holdFocusIn({ panel: () => panel, fallback: () => nameInput });
  });

  onCleanup(() => {
    if (restore?.isConnected) restore.focus();
  });

  function refuseConfirmation() {
    setError(
      t("host.space_delete.name_mismatch", {
        name: props.space.name,
      }),
    );
    queueMicrotask(() => {
      nameInput?.focus();
      nameInput?.select();
    });
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy()) return;
    if (confirmation() !== props.space.name) {
      refuseConfirmation();
      return;
    }

    setBusy(true);
    setError(null);
    setNotFound(false);
    try {
      await call("POST", `/api/host/spaces/${encodeURIComponent(props.space.id)}/delete`, {
        name: confirmation(),
      });
      props.onDeleted(props.space);
    } catch (reason) {
      if (
        reason instanceof HostError &&
        reason.status === 400 &&
        reason.code === "confirmation_mismatch"
      ) {
        refuseConfirmation();
        return;
      }
      if (reason instanceof HostError && reason.status === 404) {
        setNotFound(true);
        setError(t("host.space_delete.not_found"));
        queueMicrotask(() => refreshButton?.focus());
        return;
      }
      setError(t("host.space_delete.failed"));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div class="dialog-layer">
      <div
        class="dialog confirm-dialog host__space-delete"
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={descriptionId}
        aria-busy={busy() ? "true" : "false"}
        onKeyDown={keydown}
      >
        <div class="dialog__head">
          <h2 class="dialog__title" id={titleId}>
            {t("host.space_delete.title", { name: props.space.name })}
          </h2>
          <button
            class="dialog__close"
            type="button"
            aria-label={t("host.space_delete.close")}
            disabled={busy()}
            onClick={close}
          >
            <Icon name="x" size="sm" />
          </button>
        </div>
        <div class="confirm-dialog__body">
          <p class="confirm-dialog__text" id={descriptionId}>
            {t("host.space_delete.description")}
          </p>
          <form class="host__space-delete-form" onSubmit={submit}>
            <label class="field" for="host-space-delete-name">
              <span class="field__label">{t("host.space_delete.name")}</span>
              <input
                id="host-space-delete-name"
                ref={(element) => {
                  nameInput = element;
                }}
                class="input"
                type="text"
                value={confirmation()}
                onInput={(event) => {
                  setConfirmation(event.currentTarget.value);
                  setError(null);
                }}
                autocomplete="off"
                autocapitalize="off"
                spellcheck={false}
                aria-describedby={`${hintId}${error() ? ` ${errorId}` : ""}`}
                aria-invalid={error() ? "true" : undefined}
                disabled={busy() || notFound()}
                required
              />
              <span class="field__hint" id={hintId}>
                {t("host.space_delete.name_hint", { name: props.space.name })}
              </span>
            </label>
            <Show when={error()}>
              {(message) => (
                <p class="field__error" id={errorId} role="alert">
                  {message()}
                </p>
              )}
            </Show>
            <div class="confirm-dialog__actions host__space-delete-actions">
              <button class="btn btn--quiet" type="button" disabled={busy()} onClick={close}>
                {t("common.cancel")}
              </button>
              <Show
                when={notFound()}
                fallback={
                  <button class="btn btn--danger" type="submit" disabled={busy()}>
                    {busy() ? t("host.space_delete.deleting") : t("host.space_delete.action")}
                  </button>
                }
              >
                <button
                  ref={(element) => {
                    refreshButton = element;
                  }}
                  class="btn btn--primary"
                  type="button"
                  onClick={() => window.location.reload()}
                >
                  {t("host.space_delete.refresh")}
                </button>
              </Show>
            </div>
          </form>
        </div>
      </div>
    </div>
  );
}

interface SpaceLeaveDialogProps {
  space: Space;
  restoreFocus: HTMLButtonElement | undefined;
  onClose: () => void;
  onLeft: (space: Space, cleanupPending?: boolean) => void;
}

function SpaceLeaveDialog(props: SpaceLeaveDialogProps) {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let panel: HTMLDivElement | undefined;
  let cancelButton: HTMLButtonElement | undefined;
  let confirmButton: HTMLButtonElement | undefined;
  const titleId = createUniqueId();
  const descriptionId = createUniqueId();
  const errorId = createUniqueId();
  const restore = props.restoreFocus;

  function close() {
    if (!busy()) props.onClose();
  }

  function keydown(event: KeyboardEvent) {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    close();
  }

  onSettled(() => {
    cancelButton?.focus();
    return holdFocusIn({ panel: () => panel, fallback: () => cancelButton });
  });

  onCleanup(() => {
    if (restore?.isConnected) restore.focus();
  });

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy()) return;
    setBusy(true);
    setError(null);
    let refused = false;
    try {
      await call("POST", `/api/host/spaces/${encodeURIComponent(props.space.id)}/leave`);
      props.onLeft(props.space);
    } catch (reason) {
      if (
        reason instanceof HostError &&
        reason.status === 503 &&
        reason.code === "cleanup_pending"
      ) {
        props.onLeft(props.space, true);
        return;
      }
      refused = true;
      if (reason instanceof HostError && reason.status === 403) {
        setError(t("host.space_leave.forbidden"));
      } else if (reason instanceof HostError && reason.status === 404) {
        setError(t("host.space_leave.not_found"));
      } else {
        setError(t("host.space_leave.failed"));
      }
    } finally {
      setBusy(false);
      if (refused) queueMicrotask(() => confirmButton?.focus());
    }
  }

  return (
    <div class="dialog-layer">
      <div
        class="dialog confirm-dialog host__space-leave"
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={`${descriptionId}${error() ? ` ${errorId}` : ""}`}
        aria-busy={busy() ? "true" : "false"}
        onKeyDown={keydown}
      >
        <div class="dialog__head">
          <h2 class="dialog__title" id={titleId}>
            {t("host.space_leave.title", { name: props.space.name })}
          </h2>
          <button
            class="dialog__close"
            type="button"
            aria-label={t("host.space_leave.close")}
            disabled={busy()}
            onClick={close}
          >
            <Icon name="x" size="sm" />
          </button>
        </div>
        <div class="confirm-dialog__body">
          <p class="confirm-dialog__text" id={descriptionId}>
            {t("host.space_leave.description")}
          </p>
          <form class="host__space-leave-form" onSubmit={submit}>
            <Show when={error()}>
              {(message) => (
                <p class="field__error" id={errorId} role="alert">
                  {message()}
                </p>
              )}
            </Show>
            <div class="confirm-dialog__actions host__space-leave-actions">
              <button
                ref={cancelButton}
                class="btn btn--quiet"
                type="button"
                disabled={busy()}
                onClick={close}
              >
                {t("common.cancel")}
              </button>
              <button ref={confirmButton} class="btn btn--danger" type="submit" disabled={busy()}>
                {busy() ? t("host.space_leave.leaving") : t("host.space_leave.action")}
              </button>
            </div>
          </form>
        </div>
      </div>
    </div>
  );
}

interface SpaceMembersDialogProps {
  space: Space;
  restoreFocus: HTMLButtonElement | undefined;
  onClose: () => void;
  onRemoved: (space: Space, member: SpaceMember, cleanupPending?: boolean) => void;
}

function SpaceMembersDialog(props: SpaceMembersDialogProps) {
  const [members, setMembers] = createSignal<SpaceMember[] | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [loadFailed, setLoadFailed] = createSignal(false);
  const [armedMember, setArmedMember] = createSignal<SpaceMember | null>(null);
  const [removingId, setRemovingId] = createSignal<string | null>(null);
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

  function isOwner(member: SpaceMember): boolean {
    return member.role === "owner" || member.account_id === props.space.owner_account_id;
  }

  function close() {
    if (removingId() === null) props.onClose();
  }

  function keydown(event: KeyboardEvent) {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    if (removingId() !== null) return;
    if (armedMember()) {
      cancelRemoval();
      return;
    }
    close();
  }

  onSettled(() => {
    closeButton?.focus();
    void loadMembers();
    return holdFocusIn({ panel: () => panel, fallback: () => closeButton });
  });

  onCleanup(() => {
    alive = false;
    if (restore?.isConnected) restore.focus();
  });

  async function loadMembers() {
    setLoading(true);
    setLoadFailed(false);
    try {
      const answer = await call<{ members: unknown }>(
        "GET",
        `/api/host/spaces/${encodeURIComponent(props.space.id)}/members`,
      );
      if (!alive) return;
      if (!answer || !Array.isArray(answer.members) || !answer.members.every(isSpaceMember)) {
        throw new HostError(t("host.error.generic"));
      }
      setMembers(answer.members);
    } catch {
      if (alive) setLoadFailed(true);
    } finally {
      if (alive) setLoading(false);
    }
  }

  function armRemoval(member: SpaceMember, trigger: HTMLButtonElement) {
    if (loading() || removingId() !== null || isOwner(member)) return;
    armedTrigger = trigger;
    setActionError(null);
    setArmedMember(member);
    queueMicrotask(() => cancelButton?.focus());
  }

  function cancelRemoval() {
    if (removingId() !== null) return;
    const trigger = armedTrigger;
    setArmedMember(null);
    setActionError(null);
    queueMicrotask(() => {
      if (trigger?.isConnected && !trigger.disabled) trigger.focus();
      else closeButton?.focus();
    });
  }

  function finishRemoval(member: SpaceMember, cleanupPending: boolean) {
    setMembers(
      (current) => current?.filter((entry) => entry.account_id !== member.account_id) ?? current,
    );
    setArmedMember(null);
    props.onRemoved(props.space, member, cleanupPending);
    queueMicrotask(() => closeButton?.focus());
  }

  async function remove(member: SpaceMember) {
    if (removingId() !== null || armedMember()?.account_id !== member.account_id) return;
    setRemovingId(member.account_id);
    setActionError(null);
    try {
      await call(
        "POST",
        `/api/host/spaces/${encodeURIComponent(props.space.id)}/members/${encodeURIComponent(member.account_id)}/remove`,
      );
      finishRemoval(member, false);
    } catch (reason) {
      if (
        reason instanceof HostError &&
        reason.status === 503 &&
        reason.code === "cleanup_pending"
      ) {
        finishRemoval(member, true);
        return;
      }
      if (reason instanceof HostError && reason.status === 403) {
        setActionError(t("host.space_members.forbidden"));
      } else if (reason instanceof HostError && reason.status === 404) {
        setActionError(t("host.space_members.not_found"));
      } else {
        setActionError(t("host.space_members.failed"));
      }
      queueMicrotask(() => confirmButton?.focus());
    } finally {
      setRemovingId(null);
    }
  }

  return (
    <div class="dialog-layer">
      <div
        class="dialog host__space-members"
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-busy={loading() || removingId() !== null ? "true" : "false"}
        onKeyDown={keydown}
      >
        <div class="dialog__head">
          <h2 class="dialog__title" id={titleId}>
            {t("host.space_members.title", { name: props.space.name })}
          </h2>
          <button
            ref={closeButton}
            class="dialog__close"
            type="button"
            aria-label={t("host.space_members.close")}
            disabled={removingId() !== null}
            onClick={close}
          >
            <Icon name="x" size="sm" />
          </button>
        </div>
        <div class="host__space-members__body">
          <Show when={loading() && members() === null}>
            <p class="host__muted" role="status">
              {t("host.space_members.loading")}
            </p>
          </Show>
          <Show when={loadFailed()}>
            <div class="host__space-members__error">
              <p role="alert">{t("host.space_members.load_failed")}</p>
              <button
                class="btn btn--quiet"
                type="button"
                onClick={() => void loadMembers()}
                disabled={loading()}
              >
                {t("host.space_members.retry")}
              </button>
            </div>
          </Show>
          <Show
            when={members()}
            fallback={
              <Show when={!loading() && !loadFailed()}>
                <p class="host__muted">{t("host.space_members.empty")}</p>
              </Show>
            }
          >
            {(roster) => (
              <ul
                class="host__space-members-list"
                aria-label={t("host.space_members.title", { name: props.space.name })}
              >
                <For each={roster()}>
                  {(member) => (
                    <li class="host__space-member">
                      <div class="host__space-member-main">
                        <div class="host__space-member-name">
                          <strong>{member.display_name}</strong>
                          <Show when={isOwner(member)}>
                            <span class="host__badge">{t("host.space_members.role.owner")}</span>
                          </Show>
                        </div>
                        <span class="host__space-member-email">{member.email}</span>
                      </div>
                      <Show when={!isOwner(member)}>
                        <div class="host__space-member-side">
                          <span class="host__space-member-role">
                            {spaceMemberRole(member.role)}
                          </span>
                          <button
                            class="btn btn--quiet"
                            type="button"
                            aria-label={t("host.space_members.remove_aria", {
                              name: props.space.name,
                              email: member.email,
                            })}
                            disabled={loading() || removingId() !== null}
                            onClick={(event) => armRemoval(member, event.currentTarget)}
                          >
                            {t("host.space_members.remove")}
                          </button>
                        </div>
                      </Show>
                      <Show when={armedMember()?.account_id === member.account_id}>
                        <fieldset class="inline-confirm">
                          <legend class="inline-confirm__hint" id={hintId}>
                            {t("host.space_members.remove_hint", {
                              name: props.space.name,
                              email: member.email,
                            })}
                          </legend>
                          <div class="inline-confirm__actions">
                            <button
                              ref={cancelButton}
                              class="btn btn--quiet"
                              type="button"
                              aria-describedby={hintId}
                              disabled={removingId() !== null}
                              onClick={cancelRemoval}
                            >
                              {t("common.cancel")}
                            </button>
                            <button
                              ref={confirmButton}
                              class="btn btn--danger"
                              type="button"
                              aria-label={t("host.space_members.remove_confirm_aria", {
                                email: member.email,
                              })}
                              aria-describedby={`${hintId}${actionError() ? ` ${errorId}` : ""}`}
                              disabled={removingId() !== null}
                              onClick={() => void remove(member)}
                            >
                              <Icon name="alert" size="sm" />
                              {removingId() === member.account_id
                                ? t("host.space_members.removing")
                                : t("host.space_members.remove_confirm")}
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
  const [invitations, setInvitations] = createSignal<Invitation[]>([]);
  const [invitationQuota, setInvitationQuota] = createSignal("1");
  const [generated, setGenerated] = createSignal<CreatedInvitation | null>(null);
  const [copied, setCopied] = createSignal(false);
  const [generatedSpaceInvitation, setGeneratedSpaceInvitation] = createSignal<
    (CreatedSpaceInvitation & { spaceName: string }) | null
  >(null);
  const [spaceInvitationCopied, setSpaceInvitationCopied] = createSignal(false);
  const [generatingSpaceInvitation, setGeneratingSpaceInvitation] = createSignal<string | null>(
    null,
  );
  const [armedRevoke, setArmedRevoke] = createSignal<string | null>(null);
  const [adminAccounts, setAdminAccounts] = createSignal<AdminAccount[]>([]);
  const [adminSpaces, setAdminSpaces] = createSignal<AdminSpace[]>([]);
  const [adminTab, setAdminTab] = createSignal<AdminTab>("invitations");
  const [armedAccount, setArmedAccount] = createSignal<string | null>(null);
  const [armedSpace, setArmedSpace] = createSignal<string | null>(null);
  const [admin, setAdmin] = createSignal(isAdminLocation());
  const [resetting, setResetting] = createSignal(isResetLocation());
  const [returnSpaceId, setReturnSpaceId] = createSignal(spaceReturnFromLocation());
  const [returnFailed, setReturnFailed] = createSignal(spaceReturnFailedFromLocation());

  const [token, setToken] = createSignal("");
  const [email, setEmail] = createSignal("");
  const [displayName, setDisplayName] = createSignal("");
  const [password, setPassword] = createSignal("");
  const [inviteCode, setInviteCode] = createSignal("");
  const [inviteCodeSent, setInviteCodeSent] = createSignal(false);
  const [sendingCode, setSendingCode] = createSignal<"invite" | "reset" | "space" | null>(null);
  const [inviteLogin, setInviteLogin] = createSignal(false);
  const [inviteQuota, setInviteQuota] = createSignal<number | null>(null);
  const [inviteQuotaFailed, setInviteQuotaFailed] = createSignal(false);
  const [joining, setJoining] = createSignal(isJoinLocation());
  const [inviteToken, setInviteToken] = createSignal(inviteTokenFromLocation());
  const [spaceJoining, setSpaceJoining] = createSignal(isSpaceInviteLocation());
  const [spaceInviteToken, setSpaceInviteToken] = createSignal(spaceInviteTokenFromLocation());
  const [spaceInviteLookup, setSpaceInviteLookup] = createSignal<SpaceInvitationLookup | null>(
    null,
  );
  const [spaceInviteLookupBusy, setSpaceInviteLookupBusy] = createSignal(false);
  const [spaceInviteLookupError, setSpaceInviteLookupError] = createSignal<
    "invalid" | "failed" | null
  >(null);
  const [spaceInviteLookupAttempt, setSpaceInviteLookupAttempt] = createSignal(0);
  const [spaceInviteNeedsName, setSpaceInviteNeedsName] = createSignal(false);
  const [spaceInviteName, setSpaceInviteName] = createSignal("");
  const [spaceInviteNameError, setSpaceInviteNameError] = createSignal<string | null>(null);
  const [spaceInviteMode, setSpaceInviteMode] = createSignal<SpaceInviteMode>("login");
  const [spaceRegisterCode, setSpaceRegisterCode] = createSignal("");
  const [spaceRegisterCodeSent, setSpaceRegisterCodeSent] = createSignal(false);

  const [resetEmail, setResetEmail] = createSignal("");
  const [resetCode, setResetCode] = createSignal("");
  const [resetNewPassword, setResetNewPassword] = createSignal("");
  const [resetConfirmPassword, setResetConfirmPassword] = createSignal("");
  const [resetCodeSent, setResetCodeSent] = createSignal(false);
  const [resetDone, setResetDone] = createSignal(false);

  const [emailCode, setEmailCode] = createSignal("");
  const [emailCodeSent, setEmailCodeSent] = createSignal(false);
  const [emailCodeBusy, setEmailCodeBusy] = createSignal<"request" | "verify" | null>(null);
  const [emailVerificationError, setEmailVerificationError] = createSignal<string | null>(null);

  const account = () => config()?.account ?? null;
  const ownedSpaceCount = () =>
    spaces().filter((space) => space.owner_account_id === account()?.id).length;

  function ownsSpace(space: Space): boolean {
    return space.owner_account_id === account()?.id;
  }

  let inviteUrlInput: HTMLInputElement | undefined;
  let spaceInviteUrlInput: HTMLInputElement | undefined;
  let spaceInviteTrigger: HTMLButtonElement | undefined;
  let spaceInviteNameInput: HTMLInputElement | undefined;
  let spaceInviteEmailInput: HTMLInputElement | undefined;
  let spaceRegisterPasswordInput: HTMLInputElement | undefined;
  let spaceRegisterCodeInput: HTMLInputElement | undefined;
  let inviteCodeInput: HTMLInputElement | undefined;
  let emailCodeInput: HTMLInputElement | undefined;
  let resetCodeInput: HTMLInputElement | undefined;
  let resetConfirmInput: HTMLInputElement | undefined;
  let resetBackLink: HTMLAnchorElement | undefined;
  let adminTabsElement: HTMLDivElement | undefined;
  let spacesHeading: HTMLHeadingElement | undefined;
  let spaceDeleteTrigger: HTMLButtonElement | undefined;
  let spaceLeaveTrigger: HTMLButtonElement | undefined;
  let spaceMembersTrigger: HTMLButtonElement | undefined;

  const [spaceName, setSpaceName] = createSignal("");
  const [spaceAddress, setSpaceAddress] = createSignal("");
  const [renaming, setRenaming] = createSignal<string | null>(null);
  const [renameTo, setRenameTo] = createSignal("");
  const [deletingSpace, setDeletingSpace] = createSignal<Space | null>(null);
  const [leavingSpace, setLeavingSpace] = createSignal<Space | null>(null);
  const [viewingMembers, setViewingMembers] = createSignal<Space | null>(null);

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

  async function loadAdminAccounts() {
    const value = await call<{ accounts: AdminAccount[] }>("GET", "/api/host/admin/accounts");
    setAdminAccounts(value.accounts);
  }

  async function loadAdminSpaces() {
    const value = await call<{ spaces: AdminSpace[] }>("GET", "/api/host/admin/spaces");
    setAdminSpaces(value.spaces);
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
        reason instanceof HostError && reason.status === 503
          ? t("host.reset.email_unconfigured")
          : reason instanceof Error
            ? reason.message
            : t("host.error.generic"),
      );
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
      setArmedAccount(null);
      setArmedSpace(null);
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

  function generateSpaceInvitation(space: Space, event: MouseEvent) {
    if (busy() || !ownsSpace(space) || space.status !== "active") return;
    spaceInviteTrigger = event.currentTarget as HTMLButtonElement;
    setGeneratedSpaceInvitation(null);
    setSpaceInvitationCopied(false);
    setGeneratingSpaceInvitation(space.id);
    void withBusy(async () => {
      try {
        const answer = await call<CreatedSpaceInvitation>(
          "POST",
          `/api/host/spaces/${encodeURIComponent(space.id)}/invitations`,
          {},
        );
        if (!answer || typeof answer.url !== "string" || !answer.url) {
          throw new HostError(t("host.error.generic"));
        }
        setGeneratedSpaceInvitation({ ...answer, spaceName: space.name });
        setNotice(t("host.space_invite.generated"));
        queueMicrotask(() => {
          spaceInviteUrlInput?.focus();
          spaceInviteUrlInput?.select();
        });
      } catch (reason) {
        if (reason instanceof HostError && (reason.status === 403 || reason.status === 404)) {
          setError(t("host.space_invite.forbidden"));
          return;
        }
        throw reason;
      }
    }).finally(() => setGeneratingSpaceInvitation(null));
  }

  async function copySpaceInvitation() {
    const link = generatedSpaceInvitation()?.url;
    if (!link) return;
    setError(null);
    setNotice(null);
    try {
      await navigator.clipboard.writeText(link);
      setSpaceInvitationCopied(true);
      setNotice(t("host.space_invite.copied"));
    } catch {
      spaceInviteUrlInput?.focus();
      spaceInviteUrlInput?.select();
      setError(t("host.space_invite.copy_failed"));
    }
  }

  function dismissSpaceInvitation() {
    setGeneratedSpaceInvitation(null);
    setSpaceInvitationCopied(false);
    setNotice(null);
    queueMicrotask(() => spaceInviteTrigger?.focus());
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

  function selectAdminTab(tab: AdminTab) {
    setAdminTab(tab);
    setArmedAccount(null);
    setArmedSpace(null);
  }

  function adminTabsKeydown(event: KeyboardEvent) {
    const current = adminTabs.indexOf(adminTab());
    let next = current;
    if (event.key === "ArrowRight") next = (current + 1) % adminTabs.length;
    else if (event.key === "ArrowLeft") next = (current - 1 + adminTabs.length) % adminTabs.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = adminTabs.length - 1;
    else return;
    event.preventDefault();
    const nextTab = adminTabs[next];
    if (!nextTab) return;
    selectAdminTab(nextTab);
    adminTabsElement?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[next]?.focus();
  }

  function protectedAccount(value: AdminAccount): boolean {
    return value.is_operator || value.id === account()?.id;
  }

  function toggleAccount(value: AdminAccount) {
    if (busy() || protectedAccount(value)) return;
    if (armedAccount() !== value.id) {
      setArmedAccount(value.id);
      return;
    }
    const disabled = value.status !== "disabled";
    void withBusy(async () => {
      setArmedAccount(null);
      const updated = await call<AdminAccount>(
        "PATCH",
        `/api/host/admin/accounts/${encodeURIComponent(value.id)}`,
        { disabled },
      );
      setAdminAccounts((current) =>
        current.map((entry) => (entry.id === updated.id ? updated : entry)),
      );
      setNotice(
        t(disabled ? "host.admin.accounts.disabled" : "host.admin.accounts.resumed", {
          email: updated.email,
        }),
      );
    });
  }

  function toggleSpace(value: AdminSpace) {
    if (busy() || (value.status !== "active" && value.status !== "disabled")) return;
    if (armedSpace() !== value.id) {
      setArmedSpace(value.id);
      return;
    }
    const disabled = value.status !== "disabled";
    void withBusy(async () => {
      setArmedSpace(null);
      const updated = await call<AdminSpace>(
        "PATCH",
        `/api/host/admin/spaces/${encodeURIComponent(value.id)}`,
        { disabled },
      );
      setAdminSpaces((current) =>
        current.map((entry) => (entry.id === updated.id ? updated : entry)),
      );
      setSpaces((current) =>
        current.map((entry) =>
          entry.id === updated.id ? { ...entry, status: updated.status } : entry,
        ),
      );
      setNotice(
        t(disabled ? "host.admin.spaces.disabled" : "host.admin.spaces.resumed", {
          name: updated.name,
        }),
      );
    });
  }

  function restoreSpace(value: AdminSpace) {
    if (busy() || value.status !== "deleted") return;
    if (armedSpace() !== value.id) {
      setArmedSpace(value.id);
      return;
    }
    void withBusy(async () => {
      setArmedSpace(null);
      try {
        await call("POST", `/api/host/admin/spaces/${encodeURIComponent(value.id)}/restore`);
      } catch (reason) {
        if (reason instanceof HostError && reason.status === 404) {
          setError(t("host.admin.spaces.restore_expired"));
          try {
            await loadAdminSpaces();
          } catch {
            // Keep the expired-retention message actionable if the refresh fails.
          }
          return;
        }
        throw reason;
      }
      setAdminSpaces((current) =>
        current.map((entry) =>
          entry.id === value.id ? { ...entry, status: "active", deleted_at: undefined } : entry,
        ),
      );
      setSpaces((current) =>
        current.map((entry) => (entry.id === value.id ? { ...entry, status: "active" } : entry)),
      );
      setNotice(t("host.admin.spaces.restored", { name: value.name }));
    });
  }

  function finishInvite(account: Account) {
    setConfig((current) => ({
      initialized: true,
      domain: current?.domain ?? "",
      origin: current?.origin ?? "",
      email_verification: current?.email_verification ?? false,
      account,
    }));
    setPassword("");
    setInviteCode("");
    setInviteCodeSent(false);
    setInviteToken("");
    setInviteLogin(false);
    setInviteQuota(null);
    setInviteQuotaFailed(false);
    resetEmailVerification();
    setJoining(false);
    setAdmin(false);
    window.history.replaceState(null, "", "/");
  }

  function switchInviteMode(login: boolean) {
    setError(null);
    setNotice(null);
    setPassword("");
    setInviteCode("");
    setInviteCodeSent(false);
    setInviteLogin(login);
  }

  function updateInviteEmail(value: string) {
    setEmail(value);
    setInviteCode("");
    setInviteCodeSent(false);
    setError(null);
    setNotice(null);
  }

  function sendInviteCode() {
    const value = inviteToken();
    if (!value || busy()) return;
    void withBusy(async () => {
      setSendingCode("invite");
      try {
        const address = email().trim();
        await call("POST", "/api/host/invitations/verify", {
          token: value,
          email: address,
        });
        setInviteCode("");
        setInviteCodeSent(true);
        setNotice(t("host.join.code_sent", { email: address }));
        queueMicrotask(() => inviteCodeInput?.focus());
      } finally {
        setSendingCode(null);
      }
    });
  }

  function updateResetEmail(value: string) {
    setResetEmail(value);
    setResetCode("");
    setResetNewPassword("");
    setResetConfirmPassword("");
    setResetCodeSent(false);
    setResetDone(false);
    setError(null);
    setNotice(null);
  }

  function requestReset(event: SubmitEvent) {
    event.preventDefault();
    void withBusy(async () => {
      setSendingCode("reset");
      try {
        const address = resetEmail().trim();
        await call("POST", "/api/host/password/request", { email: address });
        setResetCode("");
        setResetNewPassword("");
        setResetConfirmPassword("");
        setResetCodeSent(true);
        setResetDone(false);
        setNotice(t("host.reset.sent"));
        queueMicrotask(() => resetCodeInput?.focus());
      } finally {
        setSendingCode(null);
      }
    });
  }

  function resetPassword(event: SubmitEvent) {
    event.preventDefault();
    if (resetNewPassword() !== resetConfirmPassword()) {
      setNotice(null);
      setError(t("host.reset.password_mismatch"));
      resetConfirmInput?.focus();
      return;
    }
    void withBusy(async () => {
      await call("POST", "/api/host/password/reset", {
        email: resetEmail().trim(),
        code: resetCode().trim(),
        password: resetNewPassword(),
      });
      setResetEmail("");
      setResetCode("");
      setResetNewPassword("");
      setResetConfirmPassword("");
      setResetCodeSent(false);
      setResetDone(true);
      queueMicrotask(() => resetBackLink?.focus());
    });
  }

  function emailVerificationFailure(
    reason: unknown,
    fallback: "host.verify.request_failed" | "host.verify.failed",
  ): string {
    return reason instanceof HostError && reason.status === 503
      ? t("host.reset.email_unconfigured")
      : t(fallback);
  }

  function requestEmailCode() {
    if (busy()) return;
    void withBusy(async () => {
      setEmailVerificationError(null);
      setEmailCodeBusy("request");
      try {
        await call("POST", "/api/host/email/verify/request");
        setEmailCode("");
        setEmailCodeSent(true);
        return true;
      } catch (reason) {
        setEmailVerificationError(emailVerificationFailure(reason, "host.verify.request_failed"));
        return false;
      } finally {
        setEmailCodeBusy(null);
      }
    }).then((sent) => {
      if (sent) queueMicrotask(() => emailCodeInput?.focus());
    });
  }

  function verifyEmail(event: SubmitEvent) {
    event.preventDefault();
    if (busy()) return;
    const code = emailCode().trim();
    if (!/^[0-9]{6}$/.test(code)) {
      setEmailVerificationError(t("host.verify.failed"));
      queueMicrotask(() => emailCodeInput?.focus());
      return;
    }
    void withBusy(async () => {
      setEmailVerificationError(null);
      setEmailCodeBusy("verify");
      try {
        const updated = await call<Account>("POST", "/api/host/email/verify", { code });
        setConfig((current) => (current ? { ...current, account: updated } : current));
        setAdminAccounts((current) =>
          current.map((entry) => (entry.id === updated.id ? { ...entry, ...updated } : entry)),
        );
        resetEmailVerification();
        setNotice(t("host.verify.done"));
        queueMicrotask(() => spacesHeading?.focus());
      } catch (reason) {
        setEmailVerificationError(emailVerificationFailure(reason, "host.verify.failed"));
      } finally {
        setEmailCodeBusy(null);
      }
    });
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
      await loadAccountData(answer.account);
    });
  }

  function acceptSpaceInvitation(event: SubmitEvent) {
    event.preventDefault();
    const value = spaceInviteToken();
    if (!value || !spaceInviteLookup()) return;
    void withBusy(async () => {
      const named = spaceInviteNeedsName();
      const localName = spaceInviteName().trim();
      if (named && ([...localName].length < 1 || [...localName].length > 64)) {
        setSpaceInviteNameError(t("host.space_invite.name_invalid"));
        return;
      }
      setSpaceInviteNameError(null);
      let answer: { url: string };
      try {
        answer = await call<{ url: string }>("POST", "/api/host/space-invitations/accept", {
          token: value,
          ...(named ? { display_name: localName } : {}),
        });
      } catch (reason) {
        if (reason instanceof HostError && reason.status === 409 && reason.code === "name_taken") {
          if (!spaceInviteNeedsName()) {
            setSpaceInviteName(account()?.display_name.trim() ?? "");
          }
          setSpaceInviteNameError(t("host.space_invite.name_taken"));
          setSpaceInviteNeedsName(true);
          return;
        }
        if (
          reason instanceof HostError &&
          (reason.status === 400 || reason.status === 404 || reason.status === 410)
        ) {
          setSpaceInviteLookup(null);
          setSpaceInviteLookupError("invalid");
          return;
        }
        if (reason instanceof HostError && reason.status === 401) {
          setConfig((current) => (current ? { ...current, account: null } : current));
          setPassword("");
          setSpaceInviteNeedsName(false);
          setSpaceInviteName("");
          setSpaceInviteNameError(null);
          return;
        }
        throw reason;
      }
      if (!answer || typeof answer.url !== "string" || !answer.url) {
        throw new HostError(t("host.error.generic"));
      }
      setNotice(t("host.space_invite.opening"));
      window.location.assign(answer.url);
    }).finally(() => {
      if (spaceInviteNeedsName() && spaceInviteNameError()) {
        queueMicrotask(() => {
          spaceInviteNameInput?.focus();
          spaceInviteNameInput?.select();
        });
      }
    });
  }

  function switchSpaceInviteMode(mode: SpaceInviteMode) {
    setError(null);
    setNotice(null);
    setPassword("");
    setSpaceRegisterCode("");
    setSpaceRegisterCodeSent(false);
    setSpaceInviteMode(mode);
  }

  function updateSpaceRegisterEmail(value: string) {
    setEmail(value);
    setSpaceRegisterCode("");
    setSpaceRegisterCodeSent(false);
    setError(null);
    setNotice(null);
  }

  function useExistingSpaceAccount() {
    switchSpaceInviteMode("login");
    setError(t("host.space_register.account_exists"));
  }

  function invalidateSpaceInvitation() {
    setSpaceInviteLookup(null);
    setSpaceInviteLookupError("invalid");
  }

  function sendSpaceRegisterCode() {
    const value = spaceInviteToken();
    const address = email().trim();
    if (!value || busy()) return;
    if (!address) {
      setError(t("host.space_register.email_required"));
      queueMicrotask(() => spaceInviteEmailInput?.focus());
      return;
    }
    void withBusy(async () => {
      setSendingCode("space");
      try {
        const answer = await call<SpaceInvitationVerification>(
          "POST",
          "/api/host/space-invitations/verify",
          { token: value, email: address },
        );
        if (typeof answer?.verification_required !== "boolean") {
          throw new HostError(t("host.error.generic"));
        }
        setSpaceRegisterCode("");
        setSpaceRegisterCodeSent(answer.verification_required);
        if (!answer.verification_required) return false;
        setNotice(t("host.space_register.code_sent", { email: address }));
        return true;
      } catch (reason) {
        if (
          reason instanceof HostError &&
          reason.status === 409 &&
          reason.code === "account_exists"
        ) {
          useExistingSpaceAccount();
          return false;
        }
        if (reason instanceof HostError && reason.code === "invalid_email_code") {
          setError(t("host.space_register.code_invalid"));
          return false;
        }
        if (
          reason instanceof HostError &&
          (reason.status === 400 || reason.status === 404 || reason.status === 410)
        ) {
          invalidateSpaceInvitation();
          return false;
        }
        if (reason instanceof HostError && reason.status === 429) {
          setError(t("host.space_register.rate_limited"));
          return false;
        }
        throw reason;
      } finally {
        setSendingCode(null);
      }
    }).then((sent) => {
      if (sent) queueMicrotask(() => spaceRegisterCodeInput?.focus());
    });
  }

  function registerSpaceInvitation(event: SubmitEvent) {
    event.preventDefault();
    const value = spaceInviteToken();
    if (!value || busy()) return;
    const address = email().trim();
    const name = displayName().trim();
    const code = spaceRegisterCode().trim();
    if (!address) {
      setError(t("host.space_register.email_required"));
      queueMicrotask(() => spaceInviteEmailInput?.focus());
      return;
    }
    if (!name) {
      setError(t("host.space_register.name_required"));
      return;
    }
    if (password().length < 8) {
      setError(t("host.space_register.password_short"));
      queueMicrotask(() => spaceRegisterPasswordInput?.focus());
      return;
    }
    if (config()?.email_verification === true) {
      if (!spaceRegisterCodeSent()) {
        setError(t("host.space_register.code_required"));
        return;
      }
      if (!/^[0-9]{6}$/.test(code)) {
        setError(t("host.space_register.code_invalid"));
        queueMicrotask(() => spaceRegisterCodeInput?.focus());
        return;
      }
    }

    let focusEmail = false;
    let focusName = false;
    void withBusy(async () => {
      let answer: RegisteredSpaceInvitation;
      try {
        answer = await call<RegisteredSpaceInvitation>(
          "POST",
          "/api/host/space-invitations/register",
          {
            token: value,
            email: address,
            display_name: name,
            password: password(),
            ...(config()?.email_verification === true ? { code } : {}),
          },
        );
      } catch (reason) {
        if (
          reason instanceof HostError &&
          reason.status === 409 &&
          reason.code === "account_exists"
        ) {
          focusEmail = true;
          useExistingSpaceAccount();
          return;
        }
        if (reason instanceof HostError && reason.status === 409 && reason.code === "name_taken") {
          if (reason.account) {
            setConfig((current) => (current ? { ...current, account: reason.account } : current));
          } else {
            const refreshed = await call<Config>("GET", "/api/host/config").catch(() => null);
            if (refreshed) setConfig(refreshed);
          }
          setPassword("");
          setSpaceRegisterCode("");
          setSpaceRegisterCodeSent(false);
          setSpaceInviteMode("login");
          setSpaceInviteNeedsName(true);
          setSpaceInviteName(name || reason.account?.display_name || "");
          setSpaceInviteNameError(t("host.space_invite.name_taken"));
          focusName = true;
          return;
        }
        if (reason instanceof HostError && reason.code === "invalid_email_code") {
          setError(t("host.space_register.code_invalid"));
          return false;
        }
        if (
          reason instanceof HostError &&
          (reason.status === 400 || reason.status === 404 || reason.status === 410)
        ) {
          invalidateSpaceInvitation();
          return;
        }
        if (reason instanceof HostError && reason.status === 429) {
          setError(t("host.space_register.rate_limited"));
          return;
        }
        throw reason;
      }
      if (!answer || typeof answer.url !== "string" || !answer.url || !answer.account) {
        throw new HostError(t("host.error.generic"));
      }
      setNotice(t("host.space_invite.opening"));
      window.location.assign(answer.url);
    }).finally(() => {
      if (focusEmail) queueMicrotask(() => spaceInviteEmailInput?.focus());
      if (focusName)
        queueMicrotask(() => {
          spaceInviteNameInput?.focus();
          spaceInviteNameInput?.select();
        });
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
        ...(config()?.email_verification === true ? { code: inviteCode().trim() } : {}),
      });
      finishInvite(account);
      setNotice(t("host.join.redeemed"));
      await loadAccountData(account);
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
    if (busy() || !ownsSpace(space) || space.status !== "active") return;
    setRenaming(space.id);
    setRenameTo(space.name);
  }

  function requestDeleteSpace(space: Space, trigger: HTMLButtonElement) {
    if (busy() || !ownsSpace(space)) return;
    spaceDeleteTrigger = trigger;
    setDeletingSpace(space);
  }

  function spaceDeleted(space: Space) {
    setSpaces((current) => current.filter((entry) => entry.id !== space.id));
    setAdminSpaces((current) => current.filter((entry) => entry.id !== space.id));
    if (renaming() === space.id) setRenaming(null);
    setDeletingSpace(null);
    setNotice(t("host.space_delete.deleted", { name: space.name }));
    queueMicrotask(() => spacesHeading?.focus());
  }

  function requestLeaveSpace(space: Space, trigger: HTMLButtonElement) {
    if (busy() || ownsSpace(space)) return;
    spaceLeaveTrigger = trigger;
    setLeavingSpace(space);
  }

  function spaceLeft(space: Space, cleanupPending = false) {
    setSpaces((current) => current.filter((entry) => entry.id !== space.id));
    setAdminSpaces((current) => current.filter((entry) => entry.id !== space.id));
    setLeavingSpace(null);
    setNotice(
      cleanupPending
        ? t("host.space_leave.pending")
        : t("host.space_leave.left", { name: space.name }),
    );
    queueMicrotask(() => spacesHeading?.focus());
  }

  function requestSpaceMembers(space: Space, trigger: HTMLButtonElement) {
    if (busy() || !ownsSpace(space)) return;
    spaceMembersTrigger = trigger;
    setViewingMembers(space);
  }

  function spaceMemberRemoved(space: Space, member: SpaceMember, cleanupPending = false) {
    setNotice(
      cleanupPending
        ? t("host.space_members.pending", { name: space.name, email: member.email })
        : t("host.space_members.removed", { name: space.name, email: member.email }),
    );
  }

  function submitRename(event: SubmitEvent, space: Space) {
    event.preventDefault();
    if (busy() || !ownsSpace(space) || space.status !== "active") return;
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

  let spaceInviteLookupGeneration = 0;
  createEffect(
    () => ({
      joining: spaceJoining(),
      value: spaceInviteToken(),
      attempt: spaceInviteLookupAttempt(),
    }),
    ({ joining: isJoining, value }) => {
      const generation = ++spaceInviteLookupGeneration;
      setSpaceInviteLookup(null);
      setSpaceInviteLookupError(null);
      setSpaceInviteNeedsName(false);
      setSpaceInviteName("");
      setSpaceInviteNameError(null);
      setSpaceInviteMode("login");
      setSpaceRegisterCode("");
      setSpaceRegisterCodeSent(false);
      if (!isJoining || !value) {
        setSpaceInviteLookupBusy(false);
        return;
      }

      setSpaceInviteLookupBusy(true);
      void call<SpaceInvitationLookup>("POST", "/api/host/space-invitations/lookup", {
        token: value,
      })
        .then((answer) => {
          if (generation !== spaceInviteLookupGeneration) return;
          if (
            !answer ||
            typeof answer.space_name !== "string" ||
            typeof answer.space_address !== "string" ||
            typeof answer.inviter !== "string" ||
            answer.role !== "member"
          ) {
            throw new HostError(t("host.error.generic"));
          }
          setSpaceInviteLookup(answer);
        })
        .catch((reason: unknown) => {
          if (generation !== spaceInviteLookupGeneration) return;
          setSpaceInviteLookupError(
            reason instanceof HostError &&
              (reason.status === 400 || reason.status === 404 || reason.status === 410)
              ? "invalid"
              : "failed",
          );
        })
        .finally(() => {
          if (generation === spaceInviteLookupGeneration) setSpaceInviteLookupBusy(false);
        });
    },
  );

  const invitationControls = (showListHeading: boolean) => (
    <>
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

      <Show when={showListHeading}>
        <div class="host__invitations-head">
          <h3>{t("host.operator.list")}</h3>
        </div>
      </Show>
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
                      <span>{t("host.operator.quota_value", { count: invitation.quota })}</span>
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
    </>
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
                        <div class="host__email-field">
                          <label class="field">
                            <span class="field__label">{t("host.email")}</span>
                            <input
                              class="input"
                              type="email"
                              value={email()}
                              onInput={(event) => updateInviteEmail(event.currentTarget.value)}
                              autocomplete="email"
                              disabled={busy()}
                              required
                            />
                          </label>
                          <Show when={config()?.email_verification === true}>
                            <button
                              class="btn btn--quiet host__send-code"
                              type="button"
                              onClick={sendInviteCode}
                              disabled={busy()}
                              aria-controls={inviteCodeSent() ? "host-invite-code" : undefined}
                            >
                              {sendingCode() === "invite"
                                ? t("host.join.sending_code")
                                : inviteCodeSent()
                                  ? t("host.join.resend_code")
                                  : t("host.join.send_code")}
                            </button>
                          </Show>
                        </div>
                        <Show when={config()?.email_verification === true && inviteCodeSent()}>
                          <label class="field" for="host-invite-code">
                            <span class="field__label">{t("host.join.code")}</span>
                            <input
                              id="host-invite-code"
                              ref={(element) => {
                                inviteCodeInput = element;
                              }}
                              class="input host__code"
                              type="text"
                              inputmode="numeric"
                              pattern="[0-9]{6}"
                              maxlength={6}
                              value={inviteCode()}
                              onInput={(event) => setInviteCode(event.currentTarget.value)}
                              autocomplete="one-time-code"
                              aria-describedby="host-invite-code-hint"
                              disabled={busy()}
                              required
                            />
                            <span id="host-invite-code-hint" class="field__hint">
                              {t("host.join.code_hint")}
                            </span>
                          </label>
                        </Show>
                        <label class="field">
                          <span class="field__label">{t("host.display_name")}</span>
                          <input
                            class="input"
                            value={displayName()}
                            onInput={(event) => setDisplayName(event.currentTarget.value)}
                            autocomplete="name"
                            disabled={busy()}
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
                            disabled={busy()}
                            required
                          />
                        </label>
                        <button
                          class="btn btn--primary"
                          type="submit"
                          disabled={
                            busy() || (config()?.email_verification === true && !inviteCodeSent())
                          }
                        >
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

          <Show when={spaceJoining() && !resetting()}>
            <Show
              when={spaceInviteToken()}
              fallback={
                <section class="host__card">
                  <h1>{t("host.space_invite.title")}</h1>
                  <p class="host__error" role="alert">
                    {t("host.space_invite.missing")}
                  </p>
                  <a class="btn btn--quiet" href="/">
                    {t("host.space_invite.back")}
                  </a>
                </section>
              }
            >
              <section
                class="host__card host__space-invite"
                aria-busy={spaceInviteLookupBusy() || busy() ? "true" : "false"}
              >
                <h1>{t("host.space_invite.title")}</h1>
                <Show
                  when={spaceInviteLookupBusy()}
                  fallback={
                    <Show
                      when={spaceInviteLookupError() === "invalid"}
                      fallback={
                        <Show
                          when={spaceInviteLookupError() === "failed"}
                          fallback={
                            <Show when={spaceInviteLookup()}>
                              {(lookup) => (
                                <>
                                  <dl class="host__space-invite-details">
                                    <div>
                                      <dt>{t("host.space_invite.space")}</dt>
                                      <dd>{lookup().space_name}</dd>
                                    </div>
                                    <div>
                                      <dt>{t("host.space_invite.address")}</dt>
                                      <dd class="host__address">
                                        {config()?.domain
                                          ? `${lookup().space_address}.${config()?.domain}`
                                          : lookup().space_address}
                                      </dd>
                                    </div>
                                    <div>
                                      <dt>{t("host.space_invite.inviter")}</dt>
                                      <dd>{lookup().inviter}</dd>
                                    </div>
                                    <div>
                                      <dt>{t("host.space_invite.role")}</dt>
                                      <dd>{t("host.space_invite.role.member")}</dd>
                                    </div>
                                  </dl>
                                  <Show
                                    when={account()}
                                    fallback={
                                      <>
                                        <p class="host__muted">
                                          {t("host.space_register.login_hint")}
                                        </p>
                                        <fieldset
                                          class="host__join-switch"
                                          aria-label={t("host.space_register.tabs_label")}
                                        >
                                          <button
                                            class="btn btn--quiet"
                                            type="button"
                                            aria-pressed={
                                              spaceInviteMode() === "login" ? "true" : "false"
                                            }
                                            onClick={() => switchSpaceInviteMode("login")}
                                            disabled={busy()}
                                          >
                                            {t("host.login.action")}
                                          </button>
                                          <button
                                            class="btn btn--quiet"
                                            type="button"
                                            aria-pressed={
                                              spaceInviteMode() === "register" ? "true" : "false"
                                            }
                                            onClick={() => switchSpaceInviteMode("register")}
                                            disabled={busy()}
                                          >
                                            {t("host.space_register.create")}
                                          </button>
                                        </fieldset>
                                        <Show
                                          when={spaceInviteMode() === "login"}
                                          fallback={
                                            <form
                                              onSubmit={registerSpaceInvitation}
                                              aria-busy={busy() ? "true" : "false"}
                                            >
                                              <div class="host__email-field">
                                                <label class="field">
                                                  <span class="field__label">
                                                    {t("host.email")}
                                                  </span>
                                                  <input
                                                    ref={(element) => {
                                                      spaceInviteEmailInput = element;
                                                    }}
                                                    class="input"
                                                    type="email"
                                                    value={email()}
                                                    onInput={(event) =>
                                                      updateSpaceRegisterEmail(
                                                        event.currentTarget.value,
                                                      )
                                                    }
                                                    autocomplete="email"
                                                    disabled={busy()}
                                                    required
                                                  />
                                                </label>
                                                <Show when={config()?.email_verification === true}>
                                                  <button
                                                    class="btn btn--quiet host__send-code"
                                                    type="button"
                                                    onClick={sendSpaceRegisterCode}
                                                    disabled={busy()}
                                                    aria-controls={
                                                      spaceRegisterCodeSent()
                                                        ? "host-space-register-code"
                                                        : undefined
                                                    }
                                                  >
                                                    {sendingCode() === "space"
                                                      ? t("host.space_register.sending_code")
                                                      : spaceRegisterCodeSent()
                                                        ? t("host.space_register.resend_code")
                                                        : t("host.space_register.send_code")}
                                                  </button>
                                                </Show>
                                              </div>
                                              <Show
                                                when={
                                                  config()?.email_verification === true &&
                                                  spaceRegisterCodeSent()
                                                }
                                              >
                                                <label class="field" for="host-space-register-code">
                                                  <span class="field__label">
                                                    {t("host.space_register.code")}
                                                  </span>
                                                  <input
                                                    id="host-space-register-code"
                                                    ref={(element) => {
                                                      spaceRegisterCodeInput = element;
                                                    }}
                                                    class="input host__code"
                                                    type="text"
                                                    inputmode="numeric"
                                                    pattern="[0-9]{6}"
                                                    maxlength={6}
                                                    value={spaceRegisterCode()}
                                                    onInput={(event) => {
                                                      setSpaceRegisterCode(
                                                        event.currentTarget.value
                                                          .replace(/\D/g, "")
                                                          .slice(0, 6),
                                                      );
                                                      setError(null);
                                                    }}
                                                    autocomplete="one-time-code"
                                                    autocapitalize="off"
                                                    spellcheck={false}
                                                    aria-describedby="host-space-register-code-hint"
                                                    disabled={busy()}
                                                    required
                                                  />
                                                  <span
                                                    id="host-space-register-code-hint"
                                                    class="field__hint"
                                                  >
                                                    {t("host.space_register.code_hint")}
                                                  </span>
                                                </label>
                                              </Show>
                                              <label class="field">
                                                <span class="field__label">
                                                  {t("host.display_name")}
                                                </span>
                                                <input
                                                  class="input"
                                                  value={displayName()}
                                                  onInput={(event) =>
                                                    setDisplayName(event.currentTarget.value)
                                                  }
                                                  autocomplete="name"
                                                  maxlength={64}
                                                  disabled={busy()}
                                                  required
                                                />
                                              </label>
                                              <label class="field">
                                                <span class="field__label">
                                                  {t("host.password")}
                                                </span>
                                                <input
                                                  ref={(element) => {
                                                    spaceRegisterPasswordInput = element;
                                                  }}
                                                  class="input"
                                                  type="password"
                                                  value={password()}
                                                  onInput={(event) =>
                                                    setPassword(event.currentTarget.value)
                                                  }
                                                  autocomplete="new-password"
                                                  minlength={8}
                                                  aria-describedby="host-space-register-password-hint"
                                                  disabled={busy()}
                                                  required
                                                />
                                                <span
                                                  id="host-space-register-password-hint"
                                                  class="field__hint"
                                                >
                                                  {t("host.space_register.password_hint")}
                                                </span>
                                              </label>
                                              <button
                                                class="btn btn--primary"
                                                type="submit"
                                                disabled={
                                                  busy() ||
                                                  (config()?.email_verification === true &&
                                                    !spaceRegisterCodeSent())
                                                }
                                              >
                                                {sendingCode() === "space"
                                                  ? t("host.space_register.sending_code")
                                                  : busy()
                                                    ? t("host.space_register.creating")
                                                    : t("host.space_register.action")}
                                              </button>
                                            </form>
                                          }
                                        >
                                          <form
                                            onSubmit={login}
                                            aria-busy={busy() ? "true" : "false"}
                                          >
                                            <label class="field">
                                              <span class="field__label">{t("host.email")}</span>
                                              <input
                                                ref={(element) => {
                                                  spaceInviteEmailInput = element;
                                                }}
                                                class="input"
                                                type="email"
                                                value={email()}
                                                onInput={(event) => {
                                                  setEmail(event.currentTarget.value);
                                                  setError(null);
                                                }}
                                                autocomplete="email"
                                                disabled={busy()}
                                                required
                                              />
                                            </label>
                                            <label class="field">
                                              <span class="field__label">{t("host.password")}</span>
                                              <input
                                                class="input"
                                                type="password"
                                                value={password()}
                                                onInput={(event) =>
                                                  setPassword(event.currentTarget.value)
                                                }
                                                autocomplete="current-password"
                                                disabled={busy()}
                                                required
                                              />
                                            </label>
                                            <button
                                              class="btn btn--primary"
                                              type="submit"
                                              disabled={busy()}
                                            >
                                              {busy() ? t("host.working") : t("host.login.action")}
                                            </button>
                                          </form>
                                        </Show>
                                      </>
                                    }
                                  >
                                    <form
                                      onSubmit={acceptSpaceInvitation}
                                      aria-busy={busy() ? "true" : "false"}
                                    >
                                      <p class="host__join-account">
                                        {t("host.space_invite.current", {
                                          email: account()?.email ?? "",
                                        })}
                                      </p>
                                      <Show when={spaceInviteNeedsName()}>
                                        <label class="field" for="host-space-invite-name">
                                          <span class="field__label">
                                            {t("host.space_invite.name")}
                                          </span>
                                          <input
                                            id="host-space-invite-name"
                                            ref={(element) => {
                                              spaceInviteNameInput = element;
                                            }}
                                            class="input"
                                            type="text"
                                            value={spaceInviteName()}
                                            onInput={(event) => {
                                              setSpaceInviteName(event.currentTarget.value);
                                              setSpaceInviteNameError(null);
                                            }}
                                            autocomplete="off"
                                            minlength={1}
                                            aria-describedby="host-space-invite-name-hint"
                                            aria-invalid={
                                              spaceInviteNameError() ? "true" : undefined
                                            }
                                            disabled={busy()}
                                            required
                                          />
                                          <span
                                            id="host-space-invite-name-hint"
                                            class="field__hint"
                                          >
                                            {t("host.space_invite.name_hint")}
                                          </span>
                                        </label>
                                        <Show when={spaceInviteNameError()}>
                                          <p class="host__error" role="alert">
                                            {spaceInviteNameError()}
                                          </p>
                                        </Show>
                                      </Show>
                                      <button
                                        class="btn btn--primary"
                                        type="submit"
                                        disabled={busy()}
                                      >
                                        {busy()
                                          ? t("host.space_invite.joining")
                                          : spaceInviteNeedsName()
                                            ? t("host.space_invite.retry_name")
                                            : t("host.space_invite.join")}
                                      </button>
                                    </form>
                                  </Show>
                                </>
                              )}
                            </Show>
                          }
                        >
                          <p class="host__error" role="alert">
                            {t("host.space_invite.lookup_failed")}
                          </p>
                          <div class="host__space-invite-actions">
                            <button
                              class="btn btn--primary"
                              type="button"
                              onClick={() => setSpaceInviteLookupAttempt((current) => current + 1)}
                              disabled={busy()}
                            >
                              {t("host.space_invite.retry")}
                            </button>
                            <a class="btn btn--quiet" href="/">
                              {t("host.space_invite.back")}
                            </a>
                          </div>
                        </Show>
                      }
                    >
                      <p class="host__error" role="alert">
                        {t("host.space_invite.invalid")}
                      </p>
                      <a class="btn btn--quiet" href="/">
                        {t("host.space_invite.back")}
                      </a>
                    </Show>
                  }
                >
                  <p class="host__muted" role="status">
                    {t("host.space_invite.lookup_loading")}
                  </p>
                </Show>
              </section>
            </Show>
          </Show>

          <Show when={resetting()}>
            <Show
              when={resetDone()}
              fallback={
                <section class="host__card host__reset">
                  <h1>{t("host.reset.title")}</h1>
                  <p class="host__muted">{t("host.reset.hint")}</p>
                  <form onSubmit={requestReset} aria-busy={busy() ? "true" : "false"}>
                    <div class="host__email-field">
                      <label class="field">
                        <span class="field__label">{t("host.email")}</span>
                        <input
                          class="input"
                          type="email"
                          value={resetEmail()}
                          onInput={(event) => updateResetEmail(event.currentTarget.value)}
                          autocomplete="email"
                          disabled={busy()}
                          required
                        />
                      </label>
                      <button
                        class="btn btn--quiet host__send-code"
                        type="submit"
                        disabled={busy()}
                        aria-controls={resetCodeSent() ? "host-reset-code" : undefined}
                      >
                        {sendingCode() === "reset"
                          ? t("host.reset.sending_code")
                          : resetCodeSent()
                            ? t("host.reset.resend_code")
                            : t("host.reset.send_code")}
                      </button>
                    </div>
                  </form>
                  <Show when={resetCodeSent()}>
                    <form onSubmit={resetPassword} aria-busy={busy() ? "true" : "false"}>
                      <label class="field" for="host-reset-code">
                        <span class="field__label">{t("host.reset.code")}</span>
                        <input
                          id="host-reset-code"
                          ref={(element) => {
                            resetCodeInput = element;
                          }}
                          class="input host__code"
                          type="text"
                          inputmode="numeric"
                          pattern="[0-9]{6}"
                          maxlength={6}
                          value={resetCode()}
                          onInput={(event) => setResetCode(event.currentTarget.value)}
                          autocomplete="one-time-code"
                          aria-describedby="host-reset-code-hint"
                          disabled={busy()}
                          required
                        />
                        <span id="host-reset-code-hint" class="field__hint">
                          {t("host.reset.code_hint")}
                        </span>
                      </label>
                      <label class="field">
                        <span class="field__label">{t("host.reset.new_password")}</span>
                        <input
                          class="input"
                          type="password"
                          value={resetNewPassword()}
                          onInput={(event) => setResetNewPassword(event.currentTarget.value)}
                          autocomplete="new-password"
                          minlength={8}
                          disabled={busy()}
                          required
                        />
                      </label>
                      <label class="field">
                        <span class="field__label">{t("host.reset.confirm_password")}</span>
                        <input
                          ref={(element) => {
                            resetConfirmInput = element;
                          }}
                          class="input"
                          type="password"
                          value={resetConfirmPassword()}
                          onInput={(event) => setResetConfirmPassword(event.currentTarget.value)}
                          autocomplete="new-password"
                          minlength={8}
                          disabled={busy()}
                          required
                        />
                      </label>
                      <button class="btn btn--primary" type="submit" disabled={busy()}>
                        {busy() ? t("host.reset.resetting") : t("host.reset.action")}
                      </button>
                    </form>
                  </Show>
                </section>
              }
            >
              <section class="host__card host__reset">
                <h1>{t("host.reset.title")}</h1>
                <p class="host__notice" role="status">
                  {t("host.reset.done")}
                </p>
                <a
                  ref={(element) => {
                    resetBackLink = element;
                  }}
                  class="btn btn--primary"
                  href="/"
                >
                  {t("host.reset.back")}
                </a>
              </section>
            </Show>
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
            <section class="host__section">
              <div class="host__section-head">
                <h1
                  ref={(element) => {
                    spacesHeading = element;
                  }}
                  tabindex="-1"
                >
                  {t("host.spaces.title")}
                </h1>
                <span class="host__muted">
                  {t("host.spaces.quota", {
                    used: ownedSpaceCount(),
                    total: account()?.space_quota ?? 0,
                  })}
                </span>
              </div>
              <Show
                when={config()?.email_verification === true && account()?.email_verified === false}
              >
                <section
                  class="host__verify"
                  aria-labelledby="host-verify-title"
                  aria-busy={busy() ? "true" : "false"}
                >
                  <div class="host__verify-head">
                    <div class="host__verify-copy">
                      <h2 id="host-verify-title">{t("host.verify.title")}</h2>
                      <p class="host__muted">{t("host.verify.hint")}</p>
                    </div>
                    <Show when={!emailCodeSent()}>
                      <button
                        class="btn btn--primary"
                        type="button"
                        onClick={requestEmailCode}
                        disabled={busy()}
                      >
                        {emailCodeBusy() === "request"
                          ? t("host.verify.sending")
                          : t("host.verify.send")}
                      </button>
                    </Show>
                  </div>
                  <Show when={emailCodeSent()}>
                    <form
                      id="host-verify-form"
                      class="host__verify-form"
                      onSubmit={verifyEmail}
                      aria-busy={busy() ? "true" : "false"}
                    >
                      <p class="host__muted host__verify-sent" role="status">
                        {t("host.verify.sent", { email: account()?.email ?? "" })}
                      </p>
                      <label class="field host__verify-code" for="host-verify-code">
                        <span class="field__label">{t("host.verify.code")}</span>
                        <input
                          id="host-verify-code"
                          ref={(element) => {
                            emailCodeInput = element;
                          }}
                          class="input host__code"
                          type="text"
                          inputmode="numeric"
                          pattern="[0-9]{6}"
                          maxlength={6}
                          value={emailCode()}
                          onInput={(event) => {
                            setEmailCode(event.currentTarget.value.replace(/\D/g, "").slice(0, 6));
                            setEmailVerificationError(null);
                          }}
                          autocomplete="one-time-code"
                          autocapitalize="off"
                          spellcheck={false}
                          aria-describedby="host-verify-code-hint"
                          disabled={busy()}
                          required
                        />
                        <span id="host-verify-code-hint" class="field__hint">
                          {t("host.verify.code_hint")}
                        </span>
                      </label>
                      <div class="host__verify-actions">
                        <button class="btn btn--primary" type="submit" disabled={busy()}>
                          {emailCodeBusy() === "verify"
                            ? t("host.verify.verifying")
                            : t("host.verify.action")}
                        </button>
                        <button
                          class="btn btn--quiet"
                          type="button"
                          onClick={requestEmailCode}
                          disabled={busy()}
                        >
                          {emailCodeBusy() === "request"
                            ? t("host.verify.sending")
                            : t("host.verify.resend")}
                        </button>
                      </div>
                    </form>
                  </Show>
                  <Show when={emailVerificationError()}>
                    <p class="host__verify-error" role="alert">
                      {emailVerificationError()}
                    </p>
                  </Show>
                </section>
              </Show>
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
                          <Show when={space.status !== "active"}>
                            <span class="host__badge">{t("host.spaces.paused")}</span>
                          </Show>
                        </div>
                        <Show
                          when={
                            renaming() === space.id && ownsSpace(space) && space.status === "active"
                          }
                          fallback={
                            <div class="host__space-actions">
                              <Show when={!ownsSpace(space)}>
                                <span class="host__badge">
                                  {t("host.space_invite.role.member")}
                                </span>
                                <button
                                  class="btn btn--quiet"
                                  type="button"
                                  onClick={(event) => requestLeaveSpace(space, event.currentTarget)}
                                  disabled={busy()}
                                  aria-label={t("host.space_leave.aria", { name: space.name })}
                                >
                                  {t("host.space_leave.action")}
                                </button>
                              </Show>
                              <Show when={ownsSpace(space)}>
                                <button
                                  class="btn btn--quiet"
                                  type="button"
                                  onClick={(event) =>
                                    requestSpaceMembers(space, event.currentTarget)
                                  }
                                  disabled={busy()}
                                  aria-label={t("host.space_members.aria", { name: space.name })}
                                >
                                  {t("host.space_members.action")}
                                </button>
                                <button
                                  class="btn btn--quiet"
                                  type="button"
                                  onClick={(event) => generateSpaceInvitation(space, event)}
                                  disabled={busy() || space.status !== "active"}
                                  aria-label={t("host.space_invite.invite_aria", {
                                    name: space.name,
                                  })}
                                >
                                  {generatingSpaceInvitation() === space.id
                                    ? t("host.space_invite.generating")
                                    : t("host.space_invite.invite")}
                                </button>
                                <button
                                  class="btn btn--quiet"
                                  type="button"
                                  onClick={() => rename(space)}
                                  disabled={busy() || space.status !== "active"}
                                >
                                  {t("host.spaces.rename")}
                                </button>
                                <button
                                  class="btn btn--danger"
                                  type="button"
                                  onClick={(event) =>
                                    requestDeleteSpace(space, event.currentTarget)
                                  }
                                  disabled={busy()}
                                  aria-label={t("host.space_delete.aria", { name: space.name })}
                                >
                                  {t("host.space_delete.action")}
                                </button>
                              </Show>
                              <button
                                class="btn btn--primary"
                                type="button"
                                onClick={() => open(space)}
                                disabled={busy() || space.status !== "active"}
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
              <Show when={generatedSpaceInvitation()}>
                {(generated) => (
                  <section
                    class="host__space-invite-link"
                    aria-labelledby="host-space-invite-link-title"
                  >
                    <div class="host__space-invite-link-head">
                      <div>
                        <h2 id="host-space-invite-link-title">
                          {t("host.space_invite.link_title")}
                        </h2>
                        <p class="host__muted">
                          {t("host.space_invite.link_hint", {
                            space: generated().spaceName,
                          })}
                        </p>
                      </div>
                      <button
                        class="btn btn--quiet"
                        type="button"
                        onClick={dismissSpaceInvitation}
                        disabled={busy()}
                      >
                        {t("host.space_invite.done")}
                      </button>
                    </div>
                    <label class="field">
                      <span class="field__label">{t("host.space_invite.link")}</span>
                      <input
                        ref={(element) => {
                          spaceInviteUrlInput = element;
                        }}
                        class="input host__space-invite-url mono"
                        readonly
                        value={generated().url}
                        onFocus={(event) => event.currentTarget.select()}
                        spellcheck={false}
                      />
                    </label>
                    <p class="host__muted">{t("host.space_invite.once")}</p>
                    <div class="host__space-invite-link-actions">
                      <button
                        class="btn btn--primary"
                        type="button"
                        onClick={() => void copySpaceInvitation()}
                        disabled={busy()}
                      >
                        {spaceInvitationCopied()
                          ? t("host.space_invite.copied")
                          : t("host.space_invite.copy")}
                      </button>
                    </div>
                  </section>
                )}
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
                  <a class="btn btn--quiet" href="/admin">
                    {t("host.admin.title")}
                  </a>
                </div>
                <p class="host__muted">{t("host.operator.hint")}</p>
                {invitationControls(true)}
              </section>
            </Show>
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
              <section class="host__admin" aria-busy={busy() ? "true" : "false"}>
                <div class="host__admin-head">
                  <div>
                    <h1>{t("host.admin.title")}</h1>
                    <p class="host__muted">{t("host.admin.hint")}</p>
                  </div>
                  <a class="btn btn--quiet" href="/">
                    {t("host.admin.back")}
                  </a>
                </div>

                <div
                  ref={(element) => {
                    adminTabsElement = element;
                  }}
                  class="host__tabs"
                  role="tablist"
                  aria-label={t("host.admin.tabs_label")}
                  onKeyDown={adminTabsKeydown}
                >
                  <For each={adminTabs}>
                    {(tab) => (
                      <button
                        class="host__tab"
                        type="button"
                        role="tab"
                        id={`host-admin-tab-${tab}`}
                        aria-selected={adminTab() === tab ? "true" : "false"}
                        aria-controls={`host-admin-panel-${tab}`}
                        tabindex={adminTab() === tab ? 0 : -1}
                        onClick={() => selectAdminTab(tab)}
                      >
                        {t(adminTabKeys[tab])}
                      </button>
                    )}
                  </For>
                </div>

                <Show when={adminTab() === "invitations"}>
                  <div
                    id="host-admin-panel-invitations"
                    role="tabpanel"
                    aria-labelledby="host-admin-tab-invitations"
                    tabindex={0}
                  >
                    <section class="host__section host__operator">
                      <h2>{t("host.admin.invitations.title")}</h2>
                      <p class="host__muted">{t("host.admin.invitations.hint")}</p>
                      {invitationControls(false)}
                    </section>
                  </div>
                </Show>

                <Show when={adminTab() === "accounts"}>
                  <div
                    id="host-admin-panel-accounts"
                    role="tabpanel"
                    aria-labelledby="host-admin-tab-accounts"
                    tabindex={0}
                  >
                    <section class="host__section" aria-labelledby="host-admin-accounts-title">
                      <h2 id="host-admin-accounts-title">{t("host.admin.accounts.title")}</h2>
                      <p class="host__muted">{t("host.admin.accounts.hint")}</p>
                      <Show
                        when={adminAccounts().length > 0}
                        fallback={<p class="host__muted">{t("host.admin.accounts.empty")}</p>}
                      >
                        <div class="host__table-wrap">
                          <table class="host__table">
                            <thead>
                              <tr>
                                <th scope="col">{t("host.admin.accounts.id")}</th>
                                <th scope="col">{t("host.admin.accounts.email")}</th>
                                <th scope="col">{t("host.admin.accounts.name")}</th>
                                <th scope="col">{t("host.admin.accounts.role")}</th>
                                <th scope="col">{t("host.admin.accounts.status")}</th>
                                <th scope="col">{t("host.admin.accounts.quota")}</th>
                                <th scope="col">{t("host.admin.accounts.action")}</th>
                              </tr>
                            </thead>
                            <tbody>
                              <For each={adminAccounts()}>
                                {(entry) => {
                                  const resuming = entry.status === "disabled";
                                  return (
                                    <tr>
                                      <td data-label={t("host.admin.accounts.id")}>
                                        <code class="host__id">{entry.id}</code>
                                      </td>
                                      <td data-label={t("host.admin.accounts.email")}>
                                        <span class="host__email">{entry.email}</span>
                                      </td>
                                      <td data-label={t("host.admin.accounts.name")}>
                                        {entry.display_name}
                                      </td>
                                      <td data-label={t("host.admin.accounts.role")}>
                                        {t(
                                          entry.is_operator
                                            ? "host.admin.role.operator"
                                            : "host.admin.role.account",
                                        )}
                                      </td>
                                      <td data-label={t("host.admin.accounts.status")}>
                                        <span class={`host__status host__status--${entry.status}`}>
                                          {statusLabel(entry.status)}
                                        </span>
                                      </td>
                                      <td data-label={t("host.admin.accounts.quota")}>
                                        {entry.space_quota}
                                      </td>
                                      <td data-label={t("host.admin.accounts.action")}>
                                        <Show
                                          when={protectedAccount(entry)}
                                          fallback={
                                            <Show
                                              when={
                                                entry.status === "active" ||
                                                entry.status === "disabled"
                                              }
                                            >
                                              <button
                                                class={`btn ${resuming ? "btn--quiet" : "btn--danger"}`}
                                                type="button"
                                                onClick={() => toggleAccount(entry)}
                                                disabled={busy()}
                                                aria-label={
                                                  armedAccount() === entry.id
                                                    ? t(
                                                        resuming
                                                          ? "host.admin.accounts.resume_confirm_aria"
                                                          : "host.admin.accounts.disable_confirm_aria",
                                                        { email: entry.email },
                                                      )
                                                    : t(
                                                        resuming
                                                          ? "host.admin.accounts.resume_aria"
                                                          : "host.admin.accounts.disable_aria",
                                                        { email: entry.email },
                                                      )
                                                }
                                              >
                                                {busy()
                                                  ? t("host.admin.working")
                                                  : armedAccount() === entry.id
                                                    ? t(
                                                        resuming
                                                          ? "host.admin.accounts.resume_armed"
                                                          : "host.admin.accounts.disable_armed",
                                                      )
                                                    : t(
                                                        resuming
                                                          ? "host.admin.accounts.resume"
                                                          : "host.admin.accounts.disable",
                                                      )}
                                              </button>
                                            </Show>
                                          }
                                        >
                                          <span class="host__protected">
                                            {t(
                                              entry.id === account()?.id
                                                ? "host.admin.accounts.protected_self"
                                                : "host.admin.accounts.protected",
                                            )}
                                          </span>
                                        </Show>
                                      </td>
                                    </tr>
                                  );
                                }}
                              </For>
                            </tbody>
                          </table>
                        </div>
                      </Show>
                    </section>
                  </div>
                </Show>

                <Show when={adminTab() === "spaces"}>
                  <div
                    id="host-admin-panel-spaces"
                    role="tabpanel"
                    aria-labelledby="host-admin-tab-spaces"
                    tabindex={0}
                  >
                    <section class="host__section" aria-labelledby="host-admin-spaces-title">
                      <h2 id="host-admin-spaces-title">{t("host.admin.spaces.title")}</h2>
                      <p class="host__muted">{t("host.admin.spaces.hint")}</p>
                      <Show
                        when={adminSpaces().length > 0}
                        fallback={<p class="host__muted">{t("host.admin.spaces.empty")}</p>}
                      >
                        <div class="host__table-wrap">
                          <table class="host__table">
                            <thead>
                              <tr>
                                <th scope="col">{t("host.admin.spaces.id")}</th>
                                <th scope="col">{t("host.admin.spaces.address")}</th>
                                <th scope="col">{t("host.admin.spaces.name")}</th>
                                <th scope="col">{t("host.admin.spaces.owner")}</th>
                                <th scope="col">{t("host.admin.spaces.status")}</th>
                                <th scope="col">{t("host.admin.spaces.action")}</th>
                              </tr>
                            </thead>
                            <tbody>
                              <For each={adminSpaces()}>
                                {(entry) => {
                                  const resuming = entry.status === "disabled";
                                  const restoreHintId = createUniqueId();
                                  return (
                                    <tr>
                                      <td data-label={t("host.admin.spaces.id")}>
                                        <code class="host__id">{entry.id}</code>
                                      </td>
                                      <td data-label={t("host.admin.spaces.address")}>
                                        <span class="host__address">
                                          {entry.address}.{config()?.domain}
                                        </span>
                                      </td>
                                      <td data-label={t("host.admin.spaces.name")}>{entry.name}</td>
                                      <td data-label={t("host.admin.spaces.owner")}>
                                        <span class="host__email">{entry.owner_email}</span>
                                      </td>
                                      <td data-label={t("host.admin.spaces.status")}>
                                        <span class={`host__status host__status--${entry.status}`}>
                                          {statusLabel(entry.status)}
                                        </span>
                                        <Show
                                          when={
                                            entry.status === "deleted" &&
                                            entry.deleted_at !== undefined
                                          }
                                        >
                                          <span class="host__delete-time">
                                            {t("host.admin.spaces.delete_time", {
                                              time: invitationTime(entry.deleted_at ?? 0),
                                            })}
                                          </span>
                                        </Show>
                                      </td>
                                      <td data-label={t("host.admin.spaces.action")}>
                                        <Show
                                          when={entry.status === "deleted"}
                                          fallback={
                                            <Show
                                              when={
                                                entry.status === "active" ||
                                                entry.status === "disabled"
                                              }
                                            >
                                              <button
                                                class={`btn ${resuming ? "btn--quiet" : "btn--danger"}`}
                                                type="button"
                                                onClick={() => toggleSpace(entry)}
                                                disabled={busy()}
                                                aria-busy={busy() ? "true" : "false"}
                                                aria-label={
                                                  armedSpace() === entry.id
                                                    ? t(
                                                        resuming
                                                          ? "host.admin.spaces.resume_confirm_aria"
                                                          : "host.admin.spaces.disable_confirm_aria",
                                                        { name: entry.name },
                                                      )
                                                    : t(
                                                        resuming
                                                          ? "host.admin.spaces.resume_aria"
                                                          : "host.admin.spaces.disable_aria",
                                                        { name: entry.name },
                                                      )
                                                }
                                              >
                                                {busy()
                                                  ? t("host.admin.working")
                                                  : armedSpace() === entry.id
                                                    ? t(
                                                        resuming
                                                          ? "host.admin.spaces.resume_armed"
                                                          : "host.admin.spaces.disable_armed",
                                                      )
                                                    : t(
                                                        resuming
                                                          ? "host.admin.spaces.resume"
                                                          : "host.admin.spaces.disable",
                                                      )}
                                              </button>
                                            </Show>
                                          }
                                        >
                                          <div class="host__space-admin-action">
                                            <button
                                              class="btn btn--quiet"
                                              type="button"
                                              onClick={() => restoreSpace(entry)}
                                              disabled={busy()}
                                              aria-busy={busy() ? "true" : "false"}
                                              aria-label={t(
                                                armedSpace() === entry.id
                                                  ? "host.admin.spaces.restore_confirm_aria"
                                                  : "host.admin.spaces.restore_aria",
                                                { name: entry.name },
                                              )}
                                              aria-describedby={
                                                armedSpace() === entry.id
                                                  ? restoreHintId
                                                  : undefined
                                              }
                                            >
                                              {busy()
                                                ? t("host.admin.working")
                                                : armedSpace() === entry.id
                                                  ? t("host.admin.spaces.restore_armed")
                                                  : t("host.admin.spaces.restore")}
                                            </button>
                                            <Show when={armedSpace() === entry.id}>
                                              <p class="host__restore-hint" id={restoreHintId}>
                                                {t("host.admin.spaces.restore_hint")}
                                              </p>
                                            </Show>
                                          </div>
                                        </Show>
                                      </td>
                                    </tr>
                                  );
                                }}
                              </For>
                            </tbody>
                          </table>
                        </div>
                      </Show>
                    </section>
                  </div>
                </Show>
              </section>
            </Show>
          </Show>
        </Show>
      </main>
      <Show when={deletingSpace()}>
        {(space) => (
          <SpaceDeleteDialog
            space={space()}
            restoreFocus={spaceDeleteTrigger}
            onClose={() => setDeletingSpace(null)}
            onDeleted={spaceDeleted}
          />
        )}
      </Show>
      <Show when={leavingSpace()}>
        {(space) => (
          <SpaceLeaveDialog
            space={space()}
            restoreFocus={spaceLeaveTrigger}
            onClose={() => setLeavingSpace(null)}
            onLeft={spaceLeft}
          />
        )}
      </Show>
      <Show when={viewingMembers()}>
        {(space) => (
          <SpaceMembersDialog
            space={space()}
            restoreFocus={spaceMembersTrigger}
            onClose={() => setViewingMembers(null)}
            onRemoved={spaceMemberRemoved}
          />
        )}
      </Show>
    </div>
  );
}
