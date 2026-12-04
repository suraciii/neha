//! The dialogs that delete or leave one Space.

import { createSignal, createUniqueId, For, onCleanup, onSettled, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import Icon from "@/shared/ui/Icon";
import { call, HostError } from "../model/hostApi";
import type { Space } from "../model/hostTypes";

interface SpaceDeleteDialogProps {
  space: Space;
  restoreFocus: HTMLButtonElement | undefined;
  onClose: () => void;
  onDeleted: (space: Space) => void;
}

export interface DepartureImpact {
  owned_bots: number;
  shared_bots: number;
  affected_other_standing_work: number;
  shared_pages_to_archive: number;
  private_pages_deleted: number;
  groups_needing_successor: number;
}

const departureImpactFields = [
  { key: "owned_bots", label: "host.departure_impact.owned_bots" },
  { key: "shared_bots", label: "host.departure_impact.shared_bots" },
  {
    key: "affected_other_standing_work",
    label: "host.departure_impact.affected_other_standing_work",
  },
  {
    key: "shared_pages_to_archive",
    label: "host.departure_impact.shared_pages_to_archive",
  },
  { key: "private_pages_deleted", label: "host.departure_impact.private_pages_deleted" },
  { key: "groups_needing_successor", label: "host.departure_impact.groups_needing_successor" },
] as const;

export function parseDepartureImpact(value: unknown): DepartureImpact | null {
  if (!value || typeof value !== "object") return null;
  const candidate = value as Record<string, unknown>;
  const impact: DepartureImpact = {
    owned_bots: 0,
    shared_bots: 0,
    affected_other_standing_work: 0,
    shared_pages_to_archive: 0,
    private_pages_deleted: 0,
    groups_needing_successor: 0,
  };
  for (const { key } of departureImpactFields) {
    const count = candidate[key];
    if (typeof count !== "number" || !Number.isSafeInteger(count) || count < 0) return null;
    impact[key] = count;
  }
  return impact;
}

interface DepartureImpactPreviewProps {
  id: string;
  title: "host.space_leave.impact_title" | "host.space_members.impact_title";
  impact: () => DepartureImpact | null;
  loading: () => boolean;
  failed: () => boolean;
  onRetry: () => void;
}

export function DepartureImpactPreview(props: DepartureImpactPreviewProps) {
  const hasImpact = () =>
    props.impact() !== null &&
    departureImpactFields.some(({ key }) => (props.impact()?.[key] ?? 0) > 0);

  return (
    <div id={props.id}>
      <Show when={props.loading()}>
        <p class="host__muted" role="status">
          {t("host.departure_impact.loading")}
        </p>
      </Show>
      <Show when={!props.loading() && props.failed()}>
        <div class="host__space-members__error">
          <p role="alert">{t("host.departure_impact.unavailable")}</p>
          <button class="btn btn--quiet" type="button" onClick={props.onRetry}>
            {t("common.retry")}
          </button>
        </div>
      </Show>
      <Show when={!props.loading() && !props.failed() && props.impact()}>
        {(impact) => (
          <div role="status">
            <p class="confirm-dialog__text">
              <strong>{t(props.title)}</strong>
            </p>
            <Show
              when={hasImpact()}
              fallback={<p class="confirm-dialog__text">{t("host.departure_impact.empty")}</p>}
            >
              <For each={departureImpactFields.filter(({ key }) => impact()[key] > 0)}>
                {(field) => (
                  <p class="confirm-dialog__text">
                    {t(field.label, { count: impact()[field.key] })}
                  </p>
                )}
              </For>
            </Show>
          </div>
        )}
      </Show>
    </div>
  );
}

export function SpaceDeleteDialog(props: SpaceDeleteDialogProps) {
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

export function SpaceLeaveDialog(props: SpaceLeaveDialogProps) {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [impact, setImpact] = createSignal<DepartureImpact | null>(null);
  const [impactLoading, setImpactLoading] = createSignal(true);
  const [impactFailed, setImpactFailed] = createSignal(false);
  let panel: HTMLDivElement | undefined;
  let cancelButton: HTMLButtonElement | undefined;
  let confirmButton: HTMLButtonElement | undefined;
  let alive = true;
  let impactRequest = 0;
  const titleId = createUniqueId();
  const descriptionId = createUniqueId();
  const impactId = createUniqueId();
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
    void loadImpact();
    return holdFocusIn({ panel: () => panel, fallback: () => cancelButton });
  });

  onCleanup(() => {
    alive = false;
    impactRequest += 1;
    if (restore?.isConnected) restore.focus();
  });

  async function loadImpact() {
    const request = ++impactRequest;
    setImpact(null);
    setImpactLoading(true);
    setImpactFailed(false);
    try {
      const answer = await call<unknown>(
        "GET",
        `/api/host/spaces/${encodeURIComponent(props.space.id)}/leave-impact`,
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
        aria-describedby={`${descriptionId} ${impactId}${error() ? ` ${errorId}` : ""}`}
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
          <DepartureImpactPreview
            id={impactId}
            title="host.space_leave.impact_title"
            impact={impact}
            loading={impactLoading}
            failed={impactFailed}
            onRetry={() => void loadImpact()}
          />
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
