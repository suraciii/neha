//! The dialog that lists one Space's members and removes them.

import { createSignal, createUniqueId, For, onCleanup, onSettled, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import Icon from "@/shared/ui/Icon";
import { call, HostError } from "../model/hostApi";
import type { Space, SpaceMember } from "../model/hostTypes";
import { type DepartureImpact, DepartureImpactPreview, parseDepartureImpact } from "./SpaceDialogs";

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

interface SpaceMembersDialogProps {
  space: Space;
  restoreFocus: HTMLButtonElement | undefined;
  onClose: () => void;
  onRemoved: (space: Space, member: SpaceMember, cleanupPending?: boolean) => void;
}

export default function SpaceMembersDialog(props: SpaceMembersDialogProps) {
  const [members, setMembers] = createSignal<SpaceMember[] | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [loadFailed, setLoadFailed] = createSignal(false);
  const [armedMember, setArmedMember] = createSignal<SpaceMember | null>(null);
  const [removingId, setRemovingId] = createSignal<string | null>(null);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [impact, setImpact] = createSignal<DepartureImpact | null>(null);
  const [impactLoading, setImpactLoading] = createSignal(false);
  const [impactFailed, setImpactFailed] = createSignal(false);
  let panel: HTMLDivElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let cancelButton: HTMLButtonElement | undefined;
  let confirmButton: HTMLButtonElement | undefined;
  let armedTrigger: HTMLButtonElement | undefined;
  let alive = true;
  let impactRequest = 0;
  const titleId = createUniqueId();
  const hintId = createUniqueId();
  const impactId = createUniqueId();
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
    impactRequest += 1;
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
    void loadImpact(member);
    queueMicrotask(() => cancelButton?.focus());
  }

  async function loadImpact(member: SpaceMember) {
    const request = ++impactRequest;
    setImpact(null);
    setImpactLoading(true);
    setImpactFailed(false);
    try {
      const answer = await call<unknown>(
        "GET",
        `/api/host/spaces/${encodeURIComponent(props.space.id)}/members/${encodeURIComponent(member.account_id)}/remove-impact`,
      );
      if (!alive || request !== impactRequest) return;
      const parsed = parseDepartureImpact(answer);
      if (parsed) setImpact(parsed);
      else setImpactFailed(true);
    } catch {
      if (alive && request === impactRequest) setImpactFailed(true);
    } finally {
      if (alive && request === impactRequest) setImpactLoading(false);
    }
  }

  function cancelRemoval() {
    if (removingId() !== null) return;
    const trigger = armedTrigger;
    impactRequest += 1;
    setImpact(null);
    setImpactLoading(false);
    setImpactFailed(false);
    setArmedMember(null);
    setActionError(null);
    queueMicrotask(() => {
      if (trigger?.isConnected && !trigger.disabled) trigger.focus();
      else closeButton?.focus();
    });
  }

  function finishRemoval(member: SpaceMember, cleanupPending: boolean) {
    impactRequest += 1;
    setImpact(null);
    setImpactLoading(false);
    setImpactFailed(false);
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
                            <span class="host__badge badge">
                              {t("host.space_members.role.owner")}
                            </span>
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
                          <div class="inline-confirm__hint">
                            <DepartureImpactPreview
                              id={impactId}
                              title="host.space_members.impact_title"
                              impact={impact}
                              loading={impactLoading}
                              failed={impactFailed}
                              onRetry={() => void loadImpact(member)}
                            />
                          </div>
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
                              aria-describedby={`${hintId} ${impactId}${actionError() ? ` ${errorId}` : ""}`}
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
