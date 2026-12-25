import { createEffect, createSignal, createUniqueId, For, Show } from "solid-js";
import { computerComputeSupported } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { hostedWorkerStateLabel } from "@/shared/lib/computers";
import { formatCreditsHourlyRate, formatHourlyRate } from "@/shared/lib/usage";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import DetailRow from "@/shared/ui/DetailRow";
import { Field, Input } from "@/shared/ui/Field";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import type { AdminComputer, DesktopCapability, SettingsReadStatus } from "../../model/store";
import type { createSpaceComputersSectionState } from "./sectionState";
import "./SpaceComputersSection.css";

const MAX_QUOTA = 4_294_967_295;

function parseQuota(draft: string): number | null {
  if (draft.trim() === "") return null;
  const value = Number(draft);
  return Number.isInteger(value) && value >= 1 && value <= MAX_QUOTA ? value : null;
}

function rowActionLabel(action: string, name: string): string {
  return t("settings.rowAction", { action, name });
}

function quotaCount(count: number): string {
  return count === 1
    ? t("settings.computers.quotas.count.one", { count })
    : t("settings.computers.quotas.count", { count });
}

export default function SpaceComputersSection(props: {
  state: ReturnType<typeof createSpaceComputersSectionState>;
  capability: DesktopCapability;
  adminComputers: AdminComputer[];
  status: SettingsReadStatus;
  /** A Local Deployment bills no Hosted Compute, so no rate is shown. */
  isLocalDeployment?: boolean;
  onRefresh: () => Promise<void>;
  busy: boolean;
  onSetDesktopQuotas: (perUser: number, perSpace: number) => Promise<boolean>;
  onStopAdminComputer: (computer: string) => Promise<boolean>;
  onNote: (note: MessageKey | null) => void;
}) {
  const {
    editingQuotas,
    setEditingQuotas,
    quotaUserDraft,
    setQuotaUserDraft,
    quotaSpaceDraft,
    setQuotaSpaceDraft,
    armedAdminStop,
    setArmedAdminStop,
  } = props.state;
  const quotaUserErrorId = createUniqueId();
  const quotaSpaceErrorId = createUniqueId();
  const quotaRelationErrorId = createUniqueId();
  const [savingQuotas, setSavingQuotas] = createSignal(false);
  let quotaTrigger: HTMLButtonElement | undefined;
  let quotaInput: HTMLInputElement | undefined;
  let quotaForm: HTMLFieldSetElement | undefined;
  let dialog: HTMLElement | null = null;

  createEffect(
    () => savingQuotas(),
    (saving) => {
      if (!saving) return;
      const blockEscape = (event: KeyboardEvent) => {
        if (event.key !== "Escape") return;
        event.preventDefault();
        event.stopImmediatePropagation();
      };
      document.addEventListener("keydown", blockEscape, true);
      return () => document.removeEventListener("keydown", blockEscape, true);
    },
  );

  function focusDialogClose() {
    const target = dialog?.isConnected ? dialog.querySelector<HTMLElement>(".dialog__close") : null;
    if (target?.isConnected) target.focus();
  }

  function focusQuotaTrigger() {
    queueMicrotask(() => {
      if (quotaTrigger?.isConnected && !quotaTrigger.disabled) quotaTrigger.focus();
      else focusDialogClose();
    });
  }

  function focusQuotaInput() {
    queueMicrotask(() => {
      if (quotaInput?.isConnected) quotaInput.focus();
    });
  }

  function setQuotaInput(element: HTMLInputElement | undefined) {
    quotaInput = element ?? undefined;
    if (element?.isConnected) focusQuotaInput();
  }

  function quotaEditorOwnsFocus() {
    return (
      quotaForm?.isConnected === true &&
      (document.activeElement === document.body || quotaForm.contains(document.activeElement))
    );
  }

  function beginQuotas() {
    dialog = quotaTrigger?.closest<HTMLElement>(".dialog") ?? dialog;
    setQuotaUserDraft(String(props.capability.limit));
    setQuotaSpaceDraft(String(props.capability.space_limit));
    setEditingQuotas(true);
    focusQuotaInput();
  }

  function cancelQuotas() {
    setEditingQuotas(false);
    focusQuotaTrigger();
  }

  function closeQuotas(restoreFocus: boolean) {
    setEditingQuotas(false);
    if (restoreFocus) focusQuotaTrigger();
  }

  const perUserQuota = () => parseQuota(quotaUserDraft());
  const perSpaceQuota = () => parseQuota(quotaSpaceDraft());
  const relationInvalid = () => {
    const perUser = perUserQuota();
    const perSpace = perSpaceQuota();
    return perUser !== null && perSpace !== null && perUser > perSpace;
  };
  const quotasValid = () => {
    const perUser = perUserQuota();
    const perSpace = perSpaceQuota();
    return perUser !== null && perSpace !== null && perUser <= perSpace;
  };
  const quotaUserDescribedBy = () => {
    const ids = [];
    if (perUserQuota() === null) ids.push(quotaUserErrorId);
    if (relationInvalid()) ids.push(quotaRelationErrorId);
    return ids.length > 0 ? ids.join(" ") : undefined;
  };
  const quotaSpaceDescribedBy = () => {
    const ids = [];
    if (perSpaceQuota() === null) ids.push(quotaSpaceErrorId);
    if (relationInvalid()) ids.push(quotaRelationErrorId);
    return ids.length > 0 ? ids.join(" ") : undefined;
  };

  async function saveQuotas() {
    const perUser = perUserQuota();
    const perSpace = perSpaceQuota();
    const submittedUser = quotaUserDraft();
    const submittedSpace = quotaSpaceDraft();
    if (
      props.busy ||
      savingQuotas() ||
      perUser === null ||
      perSpace === null ||
      perUser > perSpace
    ) {
      return;
    }
    props.onNote(null);
    setSavingQuotas(true);
    let saved = false;
    try {
      saved = await props.onSetDesktopQuotas(perUser, perSpace);
    } finally {
      setSavingQuotas(false);
    }
    if (!quotaForm?.isConnected) return;
    if (saved) {
      props.onNote("settings.computers.quotas.done");
      if (quotaUserDraft() === submittedUser && quotaSpaceDraft() === submittedSpace) {
        closeQuotas(quotaEditorOwnsFocus());
      } else if (document.activeElement === document.body) {
        focusQuotaInput();
      }
    } else if (quotaEditorOwnsFocus()) {
      // A refused save keeps both drafts; focus returns to the field the User
      // can correct rather than a trigger that is not mounted.
      focusQuotaInput();
    }
  }

  function onQuotaInputKey(event: KeyboardEvent) {
    if (event.key === "Enter") {
      event.preventDefault();
      if (quotasValid()) void saveQuotas();
    }
  }

  function onQuotaEditorKey(event: KeyboardEvent) {
    if (!editingQuotas() || event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    if (!savingQuotas()) cancelQuotas();
  }

  function adminComputerState(computer: AdminComputer): string {
    if (computer.restoring === true) return hostedWorkerStateLabel("restoring");
    if (computer.queued === true) return hostedWorkerStateLabel("queued");
    if (computer.starting) return hostedWorkerStateLabel("starting");
    if (computer.asleep) return hostedWorkerStateLabel("asleep");
    return hostedWorkerStateLabel("awake");
  }

  // The rate a Hosted Computer's running time is billed at. The device-count
  // limits above never change this money rate; a paused deployment says so
  // first, and a Free rate says Free rather than `$0.00`.
  function computeValue(): string | null {
    if (props.isLocalDeployment) return null;
    if (!computerComputeSupported(props.capability)) return null;
    if (props.capability.compute_paused === true) {
      return t("settings.computers.quotas.compute.paused");
    }
    const rate = props.capability.compute_rate_micro_usd_per_hour ?? 0;
    if (rate <= 0) return t("settings.computers.quotas.compute.free");
    return props.capability.compute_billed_in_credits
      ? formatCreditsHourlyRate(rate)
      : formatHourlyRate(rate);
  }

  async function stopAdminComputer(computer: string) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onStopAdminComputer(computer)) {
      setArmedAdminStop(null);
      props.onNote("settings.computers.admin.stop.done");
    }
  }

  return (
    <section
      class="settings-section settings-space-computers"
      aria-busy={props.status === "idle" || props.status === "loading" ? "true" : "false"}
    >
      <h2 class="settings-section__title">{t("settings.section.space-computers")}</h2>
      <Show when={props.status === "error"}>
        <Banner
          tone="error"
          retryLabel={t("common.retry")}
          retryDisabled={props.busy}
          onRetry={() => void props.onRefresh()}
        >
          {t("settings.read.error")}
        </Banner>
      </Show>
      <Show when={props.status === "idle" || props.status === "loading"}>
        <p class="rows__empty" role="status">
          {t("common.loading")}
        </p>
      </Show>
      <Show
        when={props.capability.hosted_computers}
        fallback={<p class="panel__note">{t("settings.computers.hosted.unavailable")}</p>}
      >
        <fieldset
          class="settings-space-computers__group settings-space-computers__limits"
          aria-label={t("settings.computers.quotas.title")}
          ref={(element) => {
            quotaForm = element;
          }}
          onKeyDown={onQuotaEditorKey}
        >
          <div class="settings-space-computers__head">
            <div class="settings-space-computers__head-text">
              <h3 class="panel__subtitle">{t("settings.computers.quotas.title")}</h3>
            </div>
            <Show when={!editingQuotas()}>
              <Button
                ref={(element) => {
                  quotaTrigger = element;
                }}
                variant="quiet"
                onClick={beginQuotas}
              >
                {t("settings.computers.quotas.change")}
              </Button>
            </Show>
          </div>
          <Show
            when={editingQuotas()}
            fallback={
              <div class="detail-list">
                <DetailRow
                  label={t("settings.computers.quotas.perUser")}
                  class="detail-row--inline"
                >
                  <span class="settings-space-computers__value">
                    {quotaCount(props.capability.limit)}
                  </span>
                  <Show when={props.capability.max_hosted_computers_per_user}>
                    {(max) => (
                      <span class="detail-row__note">
                        {t("settings.computers.quotas.platformLimit", { count: max() })}
                      </span>
                    )}
                  </Show>
                </DetailRow>
                <DetailRow
                  label={t("settings.computers.quotas.perSpace")}
                  class="detail-row--inline"
                >
                  <span class="settings-space-computers__value">
                    {quotaCount(props.capability.space_limit)}
                  </span>
                  <Show when={props.capability.max_hosted_computers_per_space}>
                    {(max) => (
                      <span class="detail-row__note">
                        {t("settings.computers.quotas.platformLimit", { count: max() })}
                      </span>
                    )}
                  </Show>
                </DetailRow>
              </div>
            }
          >
            <div class="field-row">
              <Field
                label={t("settings.computers.quotas.perUser")}
                forId="desktop-quotas-per-user"
                hint={perUserQuota() === null ? t("settings.computers.quotas.range") : undefined}
                hintWarn={perUserQuota() === null}
                hintId={quotaUserErrorId}
              >
                <Input
                  id="desktop-quotas-per-user"
                  ref={setQuotaInput}
                  type="number"
                  min={1}
                  max={props.capability.max_hosted_computers_per_user ?? MAX_QUOTA}
                  step="1"
                  name="desktop_quotas_per_user"
                  value={quotaUserDraft()}
                  ariaInvalid={perUserQuota() === null || relationInvalid()}
                  ariaDescribedBy={quotaUserDescribedBy()}
                  onInput={(event) => setQuotaUserDraft(event.currentTarget.value)}
                  onKeyDown={onQuotaInputKey}
                />
                <Show when={props.capability.max_hosted_computers_per_user}>
                  {(max) => (
                    <span class="field__hint">
                      {t("settings.computers.quotas.platformLimit", { count: max() })}
                    </span>
                  )}
                </Show>
              </Field>
              <Field
                label={t("settings.computers.quotas.perSpace")}
                forId="desktop-quotas-per-space"
                hint={perSpaceQuota() === null ? t("settings.computers.quotas.range") : undefined}
                hintWarn={perSpaceQuota() === null}
                hintId={quotaSpaceErrorId}
              >
                <Input
                  id="desktop-quotas-per-space"
                  type="number"
                  min={1}
                  max={props.capability.max_hosted_computers_per_space ?? MAX_QUOTA}
                  step="1"
                  name="desktop_quotas_per_space"
                  value={quotaSpaceDraft()}
                  ariaInvalid={perSpaceQuota() === null || relationInvalid()}
                  ariaDescribedBy={quotaSpaceDescribedBy()}
                  onInput={(event) => setQuotaSpaceDraft(event.currentTarget.value)}
                  onKeyDown={onQuotaInputKey}
                />
                <Show when={props.capability.max_hosted_computers_per_space}>
                  {(max) => (
                    <span class="field__hint">
                      {t("settings.computers.quotas.platformLimit", { count: max() })}
                    </span>
                  )}
                </Show>
              </Field>
            </div>
            <Show when={relationInvalid()}>
              <span class="field__hint field__hint--warn" id={quotaRelationErrorId}>
                {t("settings.computers.quotas.relation")}
              </span>
            </Show>
            <div class="panel__foot panel__foot--end">
              <Button
                variant="quiet"
                disabled={props.busy || savingQuotas()}
                onClick={cancelQuotas}
              >
                {t("common.cancel")}
              </Button>
              <Button
                variant="primary"
                disabled={props.busy || savingQuotas() || !quotasValid()}
                onClick={() => void saveQuotas()}
              >
                {props.busy ? t("common.working") : t("common.save")}
              </Button>
            </div>
          </Show>
        </fieldset>

        <Show when={computeValue()}>
          {(value) => (
            <div class="settings-space-computers__group settings-space-computers__compute">
              <h3 class="panel__subtitle">{t("settings.computers.quotas.compute.title")}</h3>
              <div class="detail-list">
                <DetailRow
                  label={t("settings.computers.quotas.compute.rate")}
                  class="detail-row--inline"
                >
                  <span class="settings-space-computers__value">{value()}</span>
                </DetailRow>
              </div>
            </div>
          )}
        </Show>

        <div class="settings-space-computers__group admin-computers">
          <h3 class="panel__subtitle">{t("settings.computers.admin.title")}</h3>
          <p class="panel__note">{t("settings.computers.admin.hint")}</p>
          <Show
            when={props.adminComputers.length > 0}
            fallback={
              <Show when={props.status === "ready"}>
                <p class="panel__note">{t("settings.computers.admin.empty")}</p>
              </Show>
            }
          >
            <div class="rows">
              <For each={props.adminComputers}>
                {(computer) => (
                  <div class="row">
                    <span class="row__text">
                      <span class="row__name">{computer.name}</span>
                      <span class="settings-space-computers__tags">
                        <span class="chip">
                          {computer.space
                            ? t("settings.computers.admin.space")
                            : t("settings.computers.admin.hosted")}
                        </span>
                      </span>
                      <span class="row__meta">
                        {computer.owner_name} · {adminComputerState(computer)}
                      </span>
                      <span class="row__meta">
                        {computer.bots.length === 0
                          ? t("settings.computers.admin.noBots")
                          : computer.bots.map((bot) => bot.name).join(", ")}
                      </span>
                    </span>
                    <div class="row__actions">
                      <Show
                        when={
                          !props.capability.always_on &&
                          (computer.restoring === true || computer.online || computer.starting)
                        }
                      >
                        <InlineConfirm
                          armed={armedAdminStop() === computer.id}
                          label={t("settings.computers.admin.stop")}
                          ariaLabel={rowActionLabel(
                            t("settings.computers.admin.stop"),
                            computer.name,
                          )}
                          confirmLabel={t("settings.computers.admin.stopArmed")}
                          hint={t("settings.computers.admin.stop.hint")}
                          disabled={props.busy}
                          onArm={() => setArmedAdminStop(computer.id)}
                          onCancel={() => setArmedAdminStop(null)}
                          onConfirm={() => stopAdminComputer(computer.id)}
                        />
                      </Show>
                    </div>
                  </div>
                )}
              </For>
            </div>
          </Show>
          <Show when={props.capability.always_on}>
            <p class="panel__note">{t("settings.computers.admin.alwaysOn")}</p>
          </Show>
        </div>
      </Show>
    </section>
  );
}
