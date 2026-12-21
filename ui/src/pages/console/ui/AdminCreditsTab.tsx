//! Operator Space Credits & Deployment Usage tab.

import { createEffect, createSignal, For, Show } from "solid-js";
import type { UsagePeriod } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import {
  formatComputeDuration,
  formatMicroUsd,
  formatSignedMicroUsd,
  microUsdToInput,
  parseUsdInputToMicroUsd,
  USAGE_KINDS,
  type UsageKind,
} from "@/shared/lib/usage";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import { Field, Input } from "@/shared/ui/Field";
import FilterChip from "@/shared/ui/FilterChip";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { LoadingState } from "@/shared/ui/Spinner";
import StatePill from "@/shared/ui/StatePill";
import type { AdminBillingController } from "../model/adminBillingActions";
import { invitationTime, statusLabel } from "../model/hostFormat";
import HostedComputeCard from "./HostedComputeCard";

interface AdminCreditsTabProps {
  billing: AdminBillingController;
  busy: boolean;
  domain: string | undefined;
}

const USAGE_PERIODS: UsagePeriod[] = ["today", "days7", "month", "days30", "all"];

function usagePeriodLabel(period: UsagePeriod): MessageKey {
  return `console.admin.usage.period.${period}` as MessageKey;
}

function usageKindLabel(kind: UsageKind): MessageKey {
  return `console.admin.usage.kind.${kind}` as MessageKey;
}

function creditGrantKindLabel(kind: string): string {
  switch (kind) {
    case "grant":
      return t("console.admin.credits.grant");
    case "revoke":
      return t("console.admin.credits.revoke");
    case "initial":
      return t("console.admin.credits.kind.initial");
    default:
      return kind;
  }
}

export default function AdminCreditsTab(props: AdminCreditsTabProps) {
  const [initialInput, setInitialInput] = createSignal("");
  const [initialError, setInitialError] = createSignal<string | null>(null);
  const [amounts, setAmounts] = createSignal<Record<string, string>>({});
  const [notes, setNotes] = createSignal<Record<string, string>>({});
  const [rowError, setRowError] = createSignal<Record<string, string | null>>({});

  createEffect(
    () => props.billing.creditsOverview()?.config.default_initial_credit_micro_usd,
    (value) => {
      if (value !== undefined) setInitialInput(microUsdToInput(value));
    },
  );

  async function saveInitial(event: SubmitEvent) {
    event.preventDefault();
    setInitialError(null);
    const parsed = parseUsdInputToMicroUsd(initialInput());
    if (parsed === null) {
      setInitialError(t("settings.spaceUsage.invalidUsd"));
      return;
    }
    await props.billing.saveInitialCredit(parsed);
  }

  async function submitAdjustment(spaceId: string, kind: "grant" | "revoke") {
    setRowError((current) => ({ ...current, [spaceId]: null }));
    const parsed = parseUsdInputToMicroUsd(amounts()[spaceId] ?? "");
    if (parsed === null || parsed === 0) {
      setRowError((current) => ({
        ...current,
        [spaceId]: t("settings.spaceUsage.invalidUsd"),
      }));
      return;
    }
    const ok = await props.billing.adjustCredit(spaceId, kind, parsed, notes()[spaceId] ?? "");
    if (ok) {
      setAmounts((current) => ({ ...current, [spaceId]: "" }));
      setNotes((current) => ({ ...current, [spaceId]: "" }));
    }
  }

  const overview = () => props.billing.creditsOverview();
  const computeSupported = () => overview()?.compute_supported === true;
  const computeRate = () => overview()?.config.hosted_compute_rate_micro_usd_per_hour ?? 0;
  const computePaused = () => overview()?.config.hosted_compute_paused === true;
  const computeSplitShown = () =>
    computeSupported() ||
    (overview()?.total_compute_spent_micro_usd ?? 0) > 0 ||
    (overview()?.total_compute_seconds ?? 0) > 0;
  const usage = () => props.billing.adminUsage();
  const usageShowsModels = () => props.billing.usageKind() !== "compute";
  const usageShowsComputers = () => props.billing.usageKind() !== "model";
  const usageSpaceNames = () =>
    Object.fromEntries((usage()?.by_space ?? []).map((row) => [row.space_id, row.space_name]));

  return (
    <div
      id="host-admin-panel-credits"
      role="tabpanel"
      aria-labelledby="host-admin-tab-credits"
      // biome-ignore lint/a11y/noNoninteractiveTabindex: WAI-ARIA tabpanel starts one tab stop in so keyboard users can reach its content from the tab.
      tabindex={0}
    >
      <section class="host__section" aria-labelledby="host-admin-credits-title">
        <h2 id="host-admin-credits-title">{t("console.admin.credits.title")}</h2>
        <p class="host__muted">{t("console.admin.credits.hint")}</p>

        <Show when={props.billing.loadingCredits() && overview() === null}>
          <LoadingState label={t("common.loading")} />
        </Show>

        <Show when={overview()}>
          {(data) => (
            <>
              <div class="host__kpis">
                <div class="host__kpi">
                  <span class="host__kpi-label">{t("console.admin.credits.totalSpent")}</span>
                  <strong class="host__kpi-value">
                    {formatMicroUsd(data().total_spent_micro_usd)}
                  </strong>
                  <Show when={computeSplitShown()}>
                    <span class="host__kpi-sub">
                      {t("console.admin.credits.split", {
                        models: formatMicroUsd(
                          Math.max(
                            0,
                            data().total_spent_micro_usd -
                              (data().total_compute_spent_micro_usd ?? 0),
                          ),
                        ),
                        computers: formatMicroUsd(data().total_compute_spent_micro_usd ?? 0),
                        runtime: formatComputeDuration(data().total_compute_seconds ?? 0),
                      })}
                    </span>
                  </Show>
                </div>
                <div class="host__kpi">
                  <span class="host__kpi-label">{t("console.admin.credits.activeExposure")}</span>
                  <strong class="host__kpi-value">
                    {formatMicroUsd(data().active_remaining_exposure_micro_usd)}
                  </strong>
                </div>
                <div class="host__kpi">
                  <span class="host__kpi-label">{t("console.admin.credits.deletedFrozen")}</span>
                  <strong class="host__kpi-value">
                    {formatMicroUsd(data().deleted_frozen_remaining_micro_usd)}
                  </strong>
                </div>
              </div>

              <div class="host__policy-grid">
                <form
                  class="host__card host__initial-credit"
                  onSubmit={(event) => void saveInitial(event)}
                >
                  <div class="host__initial-credit-row">
                    <Field label={t("console.admin.credits.initialCredit")}>
                      <Input
                        class="host__num"
                        type="text"
                        name="default_initial_credit_usd"
                        inputmode="decimal"
                        value={initialInput()}
                        disabled={props.busy}
                        onInput={(event) => setInitialInput(event.currentTarget.value)}
                      />
                    </Field>
                    <Button variant="primary" type="submit" disabled={props.busy}>
                      {t("console.admin.credits.saveInitial")}
                    </Button>
                  </div>
                  <p class="host__muted">{t("console.admin.credits.initialCreditHint")}</p>
                  <Show when={initialError()}>
                    {(message) => <Banner tone="error">{message()}</Banner>}
                  </Show>
                </form>

                <Show when={data().compute_supported}>
                  <HostedComputeCard
                    rateMicroUsdPerHour={computeRate()}
                    paused={computePaused()}
                    busy={props.busy}
                    armedPause={props.billing.armedComputePause()}
                    onSaveRate={props.billing.saveHostedComputeRate}
                    onTogglePause={props.billing.toggleHostedComputePaused}
                    onCancelPause={() => props.billing.setArmedComputePause(false)}
                  />
                </Show>
              </div>

              <section class="host__section" aria-labelledby="host-admin-usage-title">
                <h2 id="host-admin-usage-title">{t("console.admin.usage.title")}</h2>
                <p class="host__muted">{t("console.admin.usage.hint")}</p>
                <p class="host__muted">{t("console.admin.usage.estimateNote")}</p>

                <fieldset class="host__filters" aria-label={t("console.admin.usage.periodLabel")}>
                  <For each={USAGE_PERIODS}>
                    {(period) => (
                      <FilterChip
                        active={props.billing.usagePeriod() === period}
                        disabled={props.billing.loadingUsage()}
                        onClick={() => void props.billing.loadAdminUsage(period)}
                      >
                        {t(usagePeriodLabel(period))}
                      </FilterChip>
                    )}
                  </For>
                </fieldset>
                <SegmentedControl<UsageKind>
                  label={t("console.admin.usage.kindFilter")}
                  value={props.billing.usageKind()}
                  disabled={props.billing.loadingUsage()}
                  items={USAGE_KINDS.map((kind) => ({
                    value: kind,
                    label: t(usageKindLabel(kind)),
                  }))}
                  onChange={(kind) => void props.billing.loadAdminUsage(undefined, kind)}
                />

                <Show when={props.billing.loadingUsage() && usage() === null}>
                  <LoadingState label={t("common.loading")} />
                </Show>

                <Show when={usage()}>
                  {(data) => (
                    <>
                      <div class="host__kpis">
                        <Show when={usageShowsModels()}>
                          <div class="host__kpi">
                            <span class="host__kpi-label">{t("console.admin.usage.models")}</span>
                            <strong class="host__kpi-value">
                              {formatMicroUsd(data().model_cost_micro_usd ?? 0)}
                            </strong>
                          </div>
                        </Show>
                        <Show when={usageShowsComputers()}>
                          <div class="host__kpi">
                            <span class="host__kpi-label">
                              {t("console.admin.usage.computers")}
                            </span>
                            <strong class="host__kpi-value">
                              {formatMicroUsd(data().compute_cost_micro_usd ?? 0)}
                            </strong>
                            <span class="host__kpi-sub">
                              {t("console.admin.usage.computersSub", {
                                runtime: formatComputeDuration(data().compute_seconds ?? 0),
                                sessions: data().compute_sessions ?? 0,
                              })}
                            </span>
                          </div>
                        </Show>
                        <div class="host__kpi">
                          <span class="host__kpi-label">{t("console.admin.usage.total")}</span>
                          <strong class="host__kpi-value">
                            {formatMicroUsd(data().total_cost_micro_usd)}
                          </strong>
                        </div>
                      </div>

                      <Show when={data().daily.length > 0}>
                        <div class="host__table-wrap">
                          <table class="host__table">
                            <caption class="host__muted">
                              {t("console.admin.usage.daily.title")}
                            </caption>
                            <thead>
                              <tr>
                                <th scope="col">{t("console.admin.usage.col.day")}</th>
                                <Show when={usageShowsModels()}>
                                  <th scope="col">{t("console.admin.usage.col.models")}</th>
                                </Show>
                                <Show when={usageShowsComputers()}>
                                  <th scope="col">{t("console.admin.usage.col.computers")}</th>
                                  <th scope="col">{t("console.admin.usage.col.runtime")}</th>
                                </Show>
                                <Show when={usageShowsModels()}>
                                  <th scope="col">{t("console.admin.usage.col.calls")}</th>
                                </Show>
                                <th scope="col">{t("console.admin.usage.col.cost")}</th>
                              </tr>
                            </thead>
                            <tbody>
                              <For each={data().daily}>
                                {(point) => (
                                  <tr>
                                    <td
                                      class="host__num"
                                      data-label={t("console.admin.usage.col.day")}
                                    >
                                      {point.day}
                                    </td>
                                    <Show when={usageShowsModels()}>
                                      <td
                                        class="host__num"
                                        data-label={t("console.admin.usage.col.models")}
                                      >
                                        {formatMicroUsd(
                                          Math.max(
                                            0,
                                            point.cost_micro_usd -
                                              (point.compute_cost_micro_usd ?? 0),
                                          ),
                                        )}
                                      </td>
                                    </Show>
                                    <Show when={usageShowsComputers()}>
                                      <td
                                        class="host__num"
                                        data-label={t("console.admin.usage.col.computers")}
                                      >
                                        {formatMicroUsd(point.compute_cost_micro_usd ?? 0)}
                                      </td>
                                      <td
                                        class="host__num"
                                        data-label={t("console.admin.usage.col.runtime")}
                                      >
                                        {formatComputeDuration(point.compute_seconds ?? 0)}
                                      </td>
                                    </Show>
                                    <Show when={usageShowsModels()}>
                                      <td
                                        class="host__num"
                                        data-label={t("console.admin.usage.col.calls")}
                                      >
                                        {point.calls.toLocaleString()}
                                      </td>
                                    </Show>
                                    <td
                                      class="host__num"
                                      data-label={t("console.admin.usage.col.cost")}
                                    >
                                      {formatMicroUsd(point.cost_micro_usd)}
                                    </td>
                                  </tr>
                                )}
                              </For>
                            </tbody>
                          </table>
                        </div>
                      </Show>

                      <Show
                        when={data().by_space.length > 0}
                        fallback={
                          <EmptyState
                            align="start"
                            size="sm"
                            title={t("console.admin.usage.empty")}
                          />
                        }
                      >
                        <div class="host__table-wrap">
                          <table class="host__table">
                            <caption class="host__muted">
                              {t("console.admin.usage.bySpace.title")}
                            </caption>
                            <thead>
                              <tr>
                                <th scope="col">{t("console.admin.usage.col.space")}</th>
                                <Show when={usageShowsModels()}>
                                  <th scope="col">{t("console.admin.usage.col.models")}</th>
                                </Show>
                                <Show when={usageShowsComputers()}>
                                  <th scope="col">{t("console.admin.usage.col.computers")}</th>
                                  <th scope="col">{t("console.admin.usage.col.runtime")}</th>
                                </Show>
                                <th scope="col">{t("console.admin.usage.col.cost")}</th>
                                <th scope="col">{t("console.admin.usage.col.remaining")}</th>
                              </tr>
                            </thead>
                            <tbody>
                              <For each={data().by_space}>
                                {(row) => (
                                  <tr>
                                    <td data-label={t("console.admin.usage.col.space")}>
                                      <div class="host__billing-model">
                                        <strong>{row.space_name}</strong>
                                        <span class="host__address">
                                          {row.space_address}
                                          {props.domain ? `.${props.domain}` : ""}
                                        </span>
                                      </div>
                                    </td>
                                    <Show when={usageShowsModels()}>
                                      <td
                                        class="host__num"
                                        data-label={t("console.admin.usage.col.models")}
                                      >
                                        {formatMicroUsd(
                                          Math.max(
                                            0,
                                            row.cost_micro_usd - (row.compute_cost_micro_usd ?? 0),
                                          ),
                                        )}
                                      </td>
                                    </Show>
                                    <Show when={usageShowsComputers()}>
                                      <td
                                        class="host__num"
                                        data-label={t("console.admin.usage.col.computers")}
                                      >
                                        {formatMicroUsd(row.compute_cost_micro_usd ?? 0)}
                                      </td>
                                      <td
                                        class="host__num"
                                        data-label={t("console.admin.usage.col.runtime")}
                                      >
                                        {formatComputeDuration(row.compute_seconds ?? 0)}
                                      </td>
                                    </Show>
                                    <td
                                      class="host__num"
                                      data-label={t("console.admin.usage.col.cost")}
                                    >
                                      {formatMicroUsd(row.cost_micro_usd)}
                                    </td>
                                    <td
                                      class="host__num"
                                      data-label={t("console.admin.usage.col.remaining")}
                                    >
                                      {formatMicroUsd(row.remaining_micro_usd)}
                                    </td>
                                  </tr>
                                )}
                              </For>
                            </tbody>
                          </table>
                        </div>
                      </Show>

                      <Show when={usageShowsComputers() && data().by_computer.length > 0}>
                        <div class="host__table-wrap">
                          <table class="host__table">
                            <caption class="host__muted">
                              {t("console.admin.usage.byComputer.title")}
                            </caption>
                            <thead>
                              <tr>
                                <th scope="col">{t("console.admin.usage.col.space")}</th>
                                <th scope="col">{t("console.admin.usage.col.computer")}</th>
                                <th scope="col">{t("console.admin.usage.col.runtime")}</th>
                                <th scope="col">{t("console.admin.usage.col.sessions")}</th>
                                <th scope="col">{t("console.admin.usage.col.cost")}</th>
                              </tr>
                            </thead>
                            <tbody>
                              <For each={data().by_computer}>
                                {(row) => (
                                  <tr>
                                    <td data-label={t("console.admin.usage.col.space")}>
                                      {usageSpaceNames()[row.space_id] ?? row.space_id}
                                    </td>
                                    <td
                                      class="mono"
                                      data-label={t("console.admin.usage.col.computer")}
                                    >
                                      {row.computer_id}
                                    </td>
                                    <td
                                      class="host__num"
                                      data-label={t("console.admin.usage.col.runtime")}
                                    >
                                      {formatComputeDuration(row.seconds)}
                                    </td>
                                    <td
                                      class="host__num"
                                      data-label={t("console.admin.usage.col.sessions")}
                                    >
                                      {row.sessions.toLocaleString()}
                                    </td>
                                    <td
                                      class="host__num"
                                      data-label={t("console.admin.usage.col.cost")}
                                    >
                                      {formatMicroUsd(row.cost_micro_usd)}
                                    </td>
                                  </tr>
                                )}
                              </For>
                            </tbody>
                          </table>
                        </div>
                      </Show>
                    </>
                  )}
                </Show>
              </section>

              <Show
                when={data().spaces.length > 0}
                fallback={
                  <EmptyState align="start" size="sm" title={t("console.admin.credits.empty")} />
                }
              >
                <div class="host__table-wrap">
                  <table class="host__table">
                    <thead>
                      <tr>
                        <th scope="col">{t("console.admin.credits.col.space")}</th>
                        <th scope="col">{t("console.admin.credits.col.granted")}</th>
                        <th scope="col">{t("console.admin.credits.col.spent")}</th>
                        <th scope="col">{t("console.admin.credits.col.remaining")}</th>
                        <th scope="col">{t("console.admin.credits.col.status")}</th>
                        <th scope="col">{t("console.admin.credits.col.actions")}</th>
                      </tr>
                    </thead>
                    <tbody>
                      <For each={data().spaces}>
                        {(row) => {
                          const isDeleted = () => row.space_status === "deleted";
                          const isExpanded = () =>
                            props.billing.expandedCreditSpace() === row.space_id;
                          const detail = () => props.billing.creditDetails()[row.space_id];
                          return (
                            <>
                              <tr>
                                <td data-label={t("console.admin.credits.col.space")}>
                                  <div class="host__billing-model">
                                    <strong>{row.space_name}</strong>
                                    <span class="host__address">
                                      {row.space_address}
                                      {props.domain ? `.${props.domain}` : ""}
                                    </span>
                                    <span class="host__email host__muted">{row.owner_email}</span>
                                  </div>
                                </td>
                                <td
                                  data-label={t("console.admin.credits.col.granted")}
                                  class="host__num"
                                >
                                  {formatMicroUsd(row.granted_micro_usd)}
                                </td>
                                <td data-label={t("console.admin.credits.col.spent")}>
                                  <div class="host__billing-split">
                                    <span class="host__num">
                                      {formatMicroUsd(row.spent_micro_usd)}
                                    </span>
                                    <Show
                                      when={
                                        (row.compute_spent_micro_usd ?? 0) > 0 ||
                                        (row.compute_seconds ?? 0) > 0
                                      }
                                    >
                                      <span class="host__muted host__split">
                                        {t("console.admin.credits.models", {
                                          amount: formatMicroUsd(
                                            Math.max(
                                              0,
                                              row.spent_micro_usd -
                                                (row.compute_spent_micro_usd ?? 0),
                                            ),
                                          ),
                                        })}
                                      </span>
                                      <span class="host__muted host__split">
                                        {t("console.admin.credits.computers", {
                                          amount: formatMicroUsd(row.compute_spent_micro_usd ?? 0),
                                          runtime: formatComputeDuration(row.compute_seconds ?? 0),
                                        })}
                                      </span>
                                    </Show>
                                  </div>
                                </td>
                                <td
                                  data-label={t("console.admin.credits.col.remaining")}
                                  class="host__num"
                                >
                                  {formatMicroUsd(row.remaining_micro_usd)}
                                </td>
                                <td data-label={t("console.admin.credits.col.status")}>
                                  <StatePill
                                    class="host__status"
                                    state={row.suspended || isDeleted() ? "failed" : "connected"}
                                    label={
                                      row.suspended
                                        ? t("console.admin.credits.suspended")
                                        : statusLabel(row.space_status)
                                    }
                                  />
                                </td>
                                <td data-label={t("console.admin.credits.col.actions")}>
                                  <div class="host__credit-actions">
                                    <Show when={!isDeleted()}>
                                      <div class="host__credit-inputs">
                                        <Input
                                          class="host__credit-amount"
                                          type="text"
                                          inputmode="decimal"
                                          ariaLabel={`${t("console.admin.credits.grant")} ${row.space_name}`}
                                          placeholder={t("console.admin.credits.amountPlaceholder")}
                                          value={amounts()[row.space_id] ?? ""}
                                          disabled={props.busy}
                                          onInput={(event) =>
                                            setAmounts((current) => ({
                                              ...current,
                                              [row.space_id]: event.currentTarget.value,
                                            }))
                                          }
                                        />
                                        <Input
                                          class="host__credit-note"
                                          type="text"
                                          ariaLabel={t("console.admin.credits.notePlaceholder")}
                                          placeholder={t("console.admin.credits.notePlaceholder")}
                                          value={notes()[row.space_id] ?? ""}
                                          disabled={props.busy}
                                          onInput={(event) =>
                                            setNotes((current) => ({
                                              ...current,
                                              [row.space_id]: event.currentTarget.value,
                                            }))
                                          }
                                        />
                                      </div>
                                      <Show when={rowError()[row.space_id]}>
                                        {(message) => (
                                          <p class="field__error" role="alert">
                                            {message()}
                                          </p>
                                        )}
                                      </Show>
                                    </Show>
                                    <div class="host__billing-row-actions">
                                      <Show when={!isDeleted()}>
                                        <Button
                                          variant="primary"
                                          disabled={props.busy}
                                          onClick={() =>
                                            void submitAdjustment(row.space_id, "grant")
                                          }
                                        >
                                          {t("console.admin.credits.grant")}
                                        </Button>
                                        <Button
                                          variant="quiet"
                                          disabled={props.busy || row.remaining_micro_usd === 0}
                                          onClick={() =>
                                            void submitAdjustment(row.space_id, "revoke")
                                          }
                                        >
                                          {t("console.admin.credits.revoke")}
                                        </Button>
                                        <InlineConfirm
                                          armed={
                                            props.billing.armedSuspendCredit() === row.space_id
                                          }
                                          label={t(
                                            row.suspended
                                              ? "console.admin.credits.resume"
                                              : "console.admin.credits.suspend",
                                          )}
                                          confirmLabel={t(
                                            row.suspended
                                              ? "console.admin.credits.resume_armed"
                                              : "console.admin.credits.suspend_armed",
                                          )}
                                          hint={t(
                                            row.suspended
                                              ? "console.admin.credits.resume_hint"
                                              : "console.admin.credits.suspend_hint",
                                            { name: row.space_name },
                                          )}
                                          tone={row.suspended ? "neutral" : "danger"}
                                          disabled={props.busy}
                                          onArm={() => void props.billing.toggleSuspendCredit(row)}
                                          onCancel={() => props.billing.setArmedSuspendCredit(null)}
                                          onConfirm={() => props.billing.toggleSuspendCredit(row)}
                                        />
                                      </Show>
                                      <Button
                                        variant="quiet"
                                        ariaExpanded={isExpanded()}
                                        onClick={() =>
                                          void props.billing.toggleLedger(row.space_id)
                                        }
                                      >
                                        {t("console.admin.credits.ledger")}
                                      </Button>
                                    </div>
                                  </div>
                                </td>
                              </tr>
                              <Show when={isExpanded()}>
                                <tr class="host__ledger-row">
                                  <td colspan={6}>
                                    <Show
                                      when={detail()}
                                      fallback={<LoadingState label={t("common.loading")} />}
                                    >
                                      {(loaded) => (
                                        <Show
                                          when={loaded().grants.length > 0}
                                          fallback={
                                            <EmptyState
                                              align="start"
                                              size="sm"
                                              title={t("console.admin.credits.ledgerEmpty")}
                                            />
                                          }
                                        >
                                          <ul class="host__ledger-list">
                                            <For each={loaded().grants}>
                                              {(grant) => (
                                                <li class="host__ledger-item">
                                                  <span class="host__num">
                                                    {formatSignedMicroUsd(grant.amount_micro_usd)}
                                                  </span>
                                                  <Badge class="host__badge">
                                                    {creditGrantKindLabel(grant.kind)}
                                                  </Badge>
                                                  <span class="host__muted">
                                                    {grant.note ?? "—"}
                                                  </span>
                                                  <span class="host__muted">
                                                    {invitationTime(grant.created_at)}
                                                  </span>
                                                </li>
                                              )}
                                            </For>
                                          </ul>
                                        </Show>
                                      )}
                                    </Show>
                                  </td>
                                </tr>
                              </Show>
                            </>
                          );
                        }}
                      </For>
                    </tbody>
                  </table>
                </div>
              </Show>
            </>
          )}
        </Show>
      </section>
    </div>
  );
}
