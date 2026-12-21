//! The dialogs that delete or leave one Space.

import { createSignal, createUniqueId, For, onCleanup, onSettled, Show } from "solid-js";
import type { DepartureImpact } from "@/shared/api";
import { t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import { Field, Input } from "@/shared/ui/Field";
import { LoadingState } from "@/shared/ui/Spinner";
import { call, HostError } from "../model/hostApi";
import type { Space } from "../model/hostTypes";

interface SpaceDeleteDialogProps {
  space: Space;
  restoreFocus: HTMLButtonElement | undefined;
  onClose: () => void;
  onDeleted: (space: Space) => void;
}

const departureImpactFields = [
  { key: "owned_bots", label: "console.departure_impact.owned_bots" },
  { key: "shared_bots", label: "console.departure_impact.shared_bots" },
  {
    key: "affected_other_standing_work",
    label: "console.departure_impact.affected_other_standing_work",
  },
  {
    key: "shared_pages_to_archive",
    label: "console.departure_impact.shared_pages_to_archive",
  },
  { key: "private_pages_deleted", label: "console.departure_impact.private_pages_deleted" },
  { key: "groups_needing_successor", label: "console.departure_impact.groups_needing_successor" },
  { key: "open_tasks_to_cancel", label: "console.departure_impact.open_tasks_to_cancel" },
] as const;

interface DepartureImpactPreviewProps {
  id: string;
  title: "console.space_leave.impact_title" | "console.space_members.impact_title";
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
        <LoadingState label={t("console.departure_impact.loading")} />
      </Show>
      <Show when={!props.loading() && props.failed()}>
        <Banner tone="error" retryLabel={t("common.retry")} onRetry={props.onRetry}>
          {t("console.departure_impact.unavailable")}
        </Banner>
      </Show>
      <Show when={!props.loading() && !props.failed() && props.impact()}>
        {(impact) => (
          <div role="status">
            <p class="dialog__text">
              <strong>{t(props.title)}</strong>
            </p>
            <Show
              when={hasImpact()}
              fallback={<p class="dialog__text">{t("console.departure_impact.empty")}</p>}
            >
              <For each={departureImpactFields.filter(({ key }) => (impact()[key] ?? 0) > 0)}>
                {(field) => (
                  <p class="dialog__text">{t(field.label, { count: impact()[field.key] ?? 0 })}</p>
                )}
              </For>
            </Show>
          </div>
        )}
      </Show>
    </div>
  );
}

// Space deletion stays on DialogShell: it owns a typed-name confirmation form
// and a custom refresh footer when the Space is already gone.
export function SpaceDeleteDialog(props: SpaceDeleteDialogProps) {
  const [confirmation, setConfirmation] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [notFound, setNotFound] = createSignal(false);
  let nameInput: HTMLInputElement | undefined;
  let refreshButton: HTMLButtonElement | undefined;
  const descriptionId = createUniqueId();
  const hintId = createUniqueId();
  const errorId = createUniqueId();

  function close() {
    if (!busy()) props.onClose();
  }

  function refuseConfirmation() {
    setError(
      t("console.space_delete.name_mismatch", {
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
        setError(t("console.space_delete.not_found"));
        queueMicrotask(() => refreshButton?.focus());
        return;
      }
      setError(t("console.space_delete.failed"));
    } finally {
      setBusy(false);
    }
  }

  return (
    <DialogShell
      title={t("console.space_delete.title", { name: props.space.name })}
      closeLabel={t("console.space_delete.close")}
      size="sm"
      describedBy={descriptionId}
      busy={busy()}
      class="host__space-delete"
      bodyClass="dialog__stack"
      footerClass="host__space-delete-actions"
      initialFocus={() => nameInput}
      restoreFocus={props.restoreFocus}
      onClose={close}
      onSubmit={submit}
      footer={
        notFound()
          ? undefined
          : {
              cancel: {
                label: t("common.cancel"),
                disabled: busy(),
                onClick: close,
              },
              confirm: {
                label: busy()
                  ? t("console.space_delete.deleting")
                  : t("console.space_delete.action"),
                tone: "danger",
                disabled: busy(),
              },
            }
      }
      customFooter={
        <Show when={notFound()}>
          <footer class="dialog__foot host__space-delete-actions">
            <Button variant="quiet" disabled={busy()} onClick={close}>
              {t("common.cancel")}
            </Button>
            <Button
              ref={(element) => {
                refreshButton = element;
              }}
              variant="primary"
              onClick={() => window.location.reload()}
            >
              {t("console.space_delete.refresh")}
            </Button>
          </footer>
        </Show>
      }
    >
      <p class="dialog__text" id={descriptionId}>
        {t("console.space_delete.description")}
      </p>
      <Field
        label={t("console.space_delete.name")}
        forId="host-space-delete-name"
        hintId={hintId}
        hint={t("console.space_delete.name_hint", { name: props.space.name })}
        errorId={errorId}
        error={error() ?? undefined}
      >
        <Input
          id="host-space-delete-name"
          ref={(element) => {
            nameInput = element;
          }}
          type="text"
          value={confirmation()}
          onInput={(event) => {
            setConfirmation(event.currentTarget.value);
            setError(null);
          }}
          autocomplete="off"
          autocapitalize="off"
          spellcheck={false}
          disabled={busy() || notFound()}
          required
        />
      </Field>
    </DialogShell>
  );
}

interface SpaceLeaveDialogProps {
  space: Space;
  restoreFocus: HTMLButtonElement | undefined;
  onClose: () => void;
  onLeft: (space: Space, cleanupPending?: boolean) => void;
}

// Space leaving stays on DialogShell: it previews live departure impact and
// submits its own form.
export function SpaceLeaveDialog(props: SpaceLeaveDialogProps) {
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [impact, setImpact] = createSignal<DepartureImpact | null>(null);
  const [impactLoading, setImpactLoading] = createSignal(true);
  const [impactFailed, setImpactFailed] = createSignal(false);
  let cancelButton: HTMLButtonElement | undefined;
  let confirmButton: HTMLButtonElement | undefined;
  let alive = true;
  let impactRequest = 0;
  const descriptionId = createUniqueId();
  const impactId = createUniqueId();
  const errorId = createUniqueId();

  function close() {
    if (!busy()) props.onClose();
  }

  onSettled(() => {
    void loadImpact();
  });

  onCleanup(() => {
    alive = false;
    impactRequest += 1;
  });

  async function loadImpact() {
    const request = ++impactRequest;
    setImpact(null);
    setImpactLoading(true);
    setImpactFailed(false);
    try {
      const impact = await call<DepartureImpact>(
        "GET",
        `/api/host/spaces/${encodeURIComponent(props.space.id)}/leave-impact`,
      );
      if (!alive || request !== impactRequest) return;
      setImpact(impact);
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
        setError(t("console.space_leave.forbidden"));
      } else if (reason instanceof HostError && reason.status === 404) {
        setError(t("console.space_leave.not_found"));
      } else {
        setError(t("console.space_leave.failed"));
      }
    } finally {
      setBusy(false);
      if (refused) queueMicrotask(() => confirmButton?.focus());
    }
  }

  return (
    <DialogShell
      title={t("console.space_leave.title", { name: props.space.name })}
      closeLabel={t("console.space_leave.close")}
      size="sm"
      describedBy={`${descriptionId} ${impactId}${error() ? ` ${errorId}` : ""}`}
      busy={busy()}
      class="host__space-leave"
      bodyClass="dialog__stack"
      footerClass="host__space-leave-actions"
      initialFocus={() => cancelButton}
      cancelRef={(element) => {
        cancelButton = element;
      }}
      confirmRef={(element) => {
        confirmButton = element;
      }}
      restoreFocus={props.restoreFocus}
      onClose={close}
      onSubmit={submit}
      footer={{
        cancel: {
          label: t("common.cancel"),
          disabled: busy(),
          onClick: close,
        },
        confirm: {
          label: busy() ? t("console.space_leave.leaving") : t("console.space_leave.action"),
          tone: "danger",
          disabled: busy(),
        },
      }}
    >
      <p class="dialog__text" id={descriptionId}>
        {t("console.space_leave.description")}
      </p>
      <DepartureImpactPreview
        id={impactId}
        title="console.space_leave.impact_title"
        impact={impact}
        loading={impactLoading}
        failed={impactFailed}
        onRetry={() => void loadImpact()}
      />
      <Show when={error()}>
        {(message) => (
          <p class="field__error" id={errorId} role="alert">
            {message()}
          </p>
        )}
      </Show>
    </DialogShell>
  );
}
