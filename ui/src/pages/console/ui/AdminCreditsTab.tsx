//! Operator Account Credits & Deployment Usage tab.

import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type { UsagePeriod } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import {
  formatComputeDuration,
  formatCredits,
  formatCreditsRemaining,
  formatSignedCredits,
  milliCreditsToInput,
  parseCreditsInputToMilli,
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
import { TabPanel } from "@/shared/ui/TabBar";
import type { AdminBillingController } from "../model/adminBillingActions";
import { invitationTime, statusLabel } from "../model/hostFormat";
import type { AdminAccountCreditRow } from "../model/hostTypes";
import HostedComputeCard from "./HostedComputeCard";

interface AdminCreditsTabProps {
  billing: AdminBillingController;
  busy: boolean;
  domain: string | undefined;
}

type CreditsView = "credits" | "usage";
type AccountFilter = "all" | "funded" | "exhausted" | "suspended";

const USAGE_PERIODS: UsagePeriod[] = ["today", "days7", "month", "days30", "all"];
const ACCOUNT_FILTERS: AccountFilter[] = ["all", "funded", "exhausted", "suspended"];
const SEARCH_THRESHOLD = 8;

function usagePeriodLabel(period: UsagePeriod): MessageKey {
  return `console.admin.usage.period.${period}` as MessageKey;
}

function usageKindLabel(kind: UsageKind): MessageKey {
  return `console.admin.usage.kind.${kind}` as MessageKey;
}

function accountFilterLabel(filter: AccountFilter): MessageKey {
  return `console.admin.credits.filter.${filter}` as MessageKey;
}

function accountIdentifier(row: {
  display_name: string;
  email?: string | null;
  username?: string | null;
}): string {
  return row.email ?? (row.username ? `@${row.username}` : row.display_name);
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
  const [view, setView] = createSignal<CreditsView>("credits");
  const [search, setSearch] = createSignal("");
  const [statusFilter, setStatusFilter] = createSignal<AccountFilter>("all");
  const [initialInput, setInitialInput] = createSignal("");
  const [initialError, setInitialError] = createSignal<string | null>(null);
  const [adjustingAccount, setAdjustingAccount] = createSignal<string | null>(null);
  const [adjustKind, setAdjustKind] = createSignal<"grant" | "revoke">("grant");
  const [adjustAmount, setAdjustAmount] = createSignal("");
  const [adjustNote, setAdjustNote] = createSignal("");
  const [adjustError, setAdjustError] = createSignal<string | null>(null);

  createEffect(
    () => props.billing.creditsOverview()?.config.default_initial_credit_micro_usd,
    (value) => {
      if (value !== undefined) setInitialInput(milliCreditsToInput(value));
    },
  );

  async function saveInitial(event: SubmitEvent) {
    event.preventDefault();
    setInitialError(null);
    const parsed = parseCreditsInputToMilli(initialInput());
    if (parsed === null) {
      setInitialError(t("console.admin.credits.invalidAmount"));
      return;
    }
    await props.billing.saveInitialCredit(parsed);
  }

  function openAdjust(accountId: string) {
    if (adjustingAccount() === accountId) {
      setAdjustingAccount(null);
      return;
    }
    setAdjustingAccount(accountId);
    setAdjustKind("grant");
    setAdjustAmount("");
    setAdjustNote("");
    setAdjustError(null);
  }

  async function submitAdjustment(event: SubmitEvent, row: AdminAccountCreditRow) {
    event.preventDefault();
    setAdjustError(null);
    const parsed = parseCreditsInputToMilli(adjustAmount());
    if (parsed === null || parsed === 0) {
      setAdjustError(t("console.admin.credits.invalidAmount"));
      return;
    }
    const ok = await props.billing.adjustCredit(row.account_id, adjustKind(), parsed, adjustNote());
    if (ok) {
      setAdjustAmount("");
      setAdjustNote("");
      setAdjustingAccount(null);
    }
  }

  const overview = () => props.billing.creditsOverview();
  const accounts = () => overview()?.accounts ?? [];
  const showToolbar = () =>
    accounts().length >= SEARCH_THRESHOLD || search().trim() !== "" || statusFilter() !== "all";

  const filteredAccounts = createMemo(() => {
    const query = search().trim().toLowerCase();
    const filter = statusFilter();
    return accounts().filter((row) => {
      if (filter === "suspended" && !row.suspended) return false;
      if (filter === "funded" && (row.suspended || row.remaining_micro_usd === 0)) return false;
      if (filter === "exhausted" && (row.suspended || row.remaining_micro_usd > 0)) return false;
      if (query === "") return true;
      return (
        row.display_name.toLowerCase().includes(query) ||
        (row.email?.toLowerCase().includes(query) ?? false) ||
        (row.username?.toLowerCase().includes(query) ?? false) ||
        row.account_id.toLowerCase().includes(query)
      );
    });
  });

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
    <TabPanel id="host-admin-panel-credits" labelledBy="host-admin-tab-credits">
      <section class="host__section" aria-labelledby="host-admin-credits-title">
        <div class="host__section-head">
          <div>
            <h2 id="host-admin-credits-title">{t("console.admin.credits.title")}</h2>
            <p class="host__muted">{t("console.admin.credits.hint")}</p>
          </div>
          <SegmentedControl<CreditsView>
            label={t("console.admin.credits.view.label")}
            value={view()}
            items={[
              { value: "credits", label: t("console.admin.credits.view.credits") },
              { value: "usage", label: t("console.admin.credits.view.usage") },
            ]}
            onChange={(next) => {
              setView(next);
              if (next === "usage" && usage() === null) {
                void props.billing.loadAdminUsage();
              }
            }}
          />
        </div>

        <Show when={view() === "credits"}>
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
                      {formatCredits(data().total_spent_micro_usd)}
                    </strong>
                    <Show when={computeSplitShown()}>
                      <span class="host__kpi-sub">
                        {t("console.admin.credits.split", {
                          models: formatCredits(
                            Math.max(
                              0,
                              data().total_spent_micro_usd -
                                (data().total_compute_spent_micro_usd ?? 0),
                            ),
                          ),
                          computers: formatCredits(data().total_compute_spent_micro_usd ?? 0),
                          runtime: formatComputeDuration(data().total_compute_seconds ?? 0),
                        })}
                      </span>
                    </Show>
                  </div>
                  <div class="host__kpi">
                    <span class="host__kpi-label">{t("console.admin.credits.activeExposure")}</span>
                    <strong class="host__kpi-value">
                      {formatCreditsRemaining(data().active_remaining_exposure_micro_usd)}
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
                      unit="credits"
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

                <Show when={showToolbar()}>
                  <div class="host__credits-toolbar">
                    <Input
                      class="host__credits-search"
                      type="search"
                      ariaLabel={t("console.admin.credits.searchPlaceholder")}
                      placeholder={t("console.admin.credits.searchPlaceholder")}
                      value={search()}
                      onInput={(event) => setSearch(event.currentTarget.value)}
                    />
                    <fieldset
                      class="host__filters"
                      aria-label={t("console.admin.credits.filter.label")}
                    >
                      <For each={ACCOUNT_FILTERS}>
                        {(filter) => (
                          <FilterChip
                            active={statusFilter() === filter}
                            onClick={() => setStatusFilter(filter)}
                          >
                            {t(accountFilterLabel(filter))}
                          </FilterChip>
                        )}
                      </For>
                    </fieldset>
                  </div>
                </Show>

                <Show
                  when={data().accounts.length > 0}
                  fallback={
                    <EmptyState align="start" size="sm" title={t("console.admin.credits.empty")} />
                  }
                >
                  <Show
                    when={filteredAccounts().length > 0}
                    fallback={
                      <EmptyState
                        align="start"
                        size="sm"
                        title={t("console.admin.credits.noMatches")}
                      />
                    }
                  >
                    <div class="host__table-wrap">
                      <table class="host__table host__table--credits">
                        <thead>
                          <tr>
                            <th scope="col">{t("console.admin.credits.col.account")}</th>
                            <th scope="col">{t("console.admin.credits.col.granted")}</th>
                            <th scope="col">{t("console.admin.credits.col.spent")}</th>
                            <th scope="col">{t("console.admin.credits.col.remaining")}</th>
                            <th scope="col">{t("console.admin.credits.col.status")}</th>
                            <th scope="col">{t("console.admin.credits.col.actions")}</th>
                          </tr>
                        </thead>
                        <tbody>
                          <For each={filteredAccounts()}>
                            {(row) => {
                              const isExpanded = () =>
                                props.billing.expandedCreditAccount() === row.account_id;
                              const isAdjusting = () => adjustingAccount() === row.account_id;
                              const detail = () => props.billing.creditDetails()[row.account_id];
                              const identifier = () => accountIdentifier(row);
                              return (
                                <>
                                  <tr>
                                    <td data-label={t("console.admin.credits.col.account")}>
                                      <div class="host__billing-model">
                                        <strong>{row.display_name}</strong>
                                        <span class="host__email host__muted">{identifier()}</span>
                                        <Show when={row.space_count > 0}>
                                          <span class="host__muted host__split">
                                            {t(
                                              row.space_count === 1
                                                ? "console.admin.credits.spaceCount.one"
                                                : "console.admin.credits.spaceCount",
                                              { count: row.space_count },
                                            )}
                                          </span>
                                        </Show>
                                      </div>
                                    </td>
                                    <td
                                      data-label={t("console.admin.credits.col.granted")}
                                      class="host__num"
                                    >
                                      {formatCredits(row.granted_micro_usd)}
                                    </td>
                                    <td data-label={t("console.admin.credits.col.spent")}>
                                      <div class="host__billing-split">
                                        <span class="host__num">
                                          {formatCredits(row.spent_micro_usd)}
                                        </span>
                                        <Show
                                          when={
                                            (row.compute_spent_micro_usd ?? 0) > 0 ||
                                            (row.compute_seconds ?? 0) > 0
                                          }
                                        >
                                          <span class="host__muted host__split">
                                            {t("console.admin.credits.models", {
                                              amount: formatCredits(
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
                                              amount: formatCredits(
                                                row.compute_spent_micro_usd ?? 0,
                                              ),
                                              runtime: formatComputeDuration(
                                                row.compute_seconds ?? 0,
                                              ),
                                            })}
                                          </span>
                                        </Show>
                                      </div>
                                    </td>
                                    <td
                                      data-label={t("console.admin.credits.col.remaining")}
                                      class="host__num"
                                    >
                                      {formatCreditsRemaining(row.remaining_micro_usd)}
                                    </td>
                                    <td data-label={t("console.admin.credits.col.status")}>
                                      <StatePill
                                        class="host__status"
                                        state={
                                          row.suspended || row.account_status !== "active"
                                            ? "failed"
                                            : "connected"
                                        }
                                        label={
                                          row.suspended
                                            ? t("console.admin.credits.suspended")
                                            : statusLabel(row.account_status)
                                        }
                                      />
                                    </td>
                                    <td data-label={t("console.admin.credits.col.actions")}>
                                      <div class="host__billing-row-actions">
                                        <Button
                                          variant={isAdjusting() ? "primary" : "quiet"}
                                          disabled={props.busy}
                                          ariaExpanded={isAdjusting()}
                                          onClick={() => openAdjust(row.account_id)}
                                        >
                                          {t("console.admin.credits.adjust")}
                                        </Button>
                                        <InlineConfirm
                                          armed={
                                            props.billing.armedSuspendCredit() === row.account_id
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
                                            { name: row.display_name },
                                          )}
                                          tone={row.suspended ? "neutral" : "danger"}
                                          disabled={props.busy}
                                          onArm={() => void props.billing.toggleSuspendCredit(row)}
                                          onCancel={() => props.billing.setArmedSuspendCredit(null)}
                                          onConfirm={() => props.billing.toggleSuspendCredit(row)}
                                        />
                                        <Button
                                          variant="quiet"
                                          ariaExpanded={isExpanded()}
                                          onClick={() =>
                                            void props.billing.toggleLedger(row.account_id)
                                          }
                                        >
                                          {t("console.admin.credits.ledger")}
                                        </Button>
                                      </div>
                                    </td>
                                  </tr>
                                  <Show when={isAdjusting()}>
                                    <tr class="host__ledger-row">
                                      <td colspan={6}>
                                        <form
                                          class="host__adjust-panel"
                                          onSubmit={(event) => void submitAdjustment(event, row)}
                                        >
                                          <SegmentedControl<"grant" | "revoke">
                                            label={t("console.admin.credits.adjustTitle", {
                                              name: row.display_name,
                                            })}
                                            value={adjustKind()}
                                            disabled={props.busy}
                                            items={[
                                              {
                                                value: "grant",
                                                label: t("console.admin.credits.grant"),
                                              },
                                              {
                                                value: "revoke",
                                                label: t("console.admin.credits.revoke"),
                                                disabled: row.remaining_micro_usd === 0,
                                              },
                                            ]}
                                            onChange={setAdjustKind}
                                          />
                                          <Input
                                            class="host__credit-amount"
                                            type="text"
                                            inputmode="decimal"
                                            ariaLabel={`${t(
                                              adjustKind() === "grant"
                                                ? "console.admin.credits.grant"
                                                : "console.admin.credits.revoke",
                                            )} ${row.display_name}`}
                                            placeholder={t(
                                              "console.admin.credits.amountPlaceholder",
                                            )}
                                            value={adjustAmount()}
                                            disabled={props.busy}
                                            onInput={(event) =>
                                              setAdjustAmount(event.currentTarget.value)
                                            }
                                          />
                                          <Input
                                            class="host__credit-note"
                                            type="text"
                                            ariaLabel={t("console.admin.credits.notePlaceholder")}
                                            placeholder={t("console.admin.credits.notePlaceholder")}
                                            value={adjustNote()}
                                            disabled={props.busy}
                                            onInput={(event) =>
                                              setAdjustNote(event.currentTarget.value)
                                            }
                                          />
                                          <Button
                                            variant="quiet"
                                            type="button"
                                            disabled={props.busy}
                                            onClick={() => setAdjustingAccount(null)}
                                          >
                                            {t("common.cancel")}
                                          </Button>
                                          <Button
                                            variant="primary"
                                            type="submit"
                                            disabled={props.busy}
                                          >
                                            {t(
                                              adjustKind() === "grant"
                                                ? "console.admin.credits.grant"
                                                : "console.admin.credits.revoke",
                                            )}
                                          </Button>
                                          <Show when={adjustError()}>
                                            {(message) => (
                                              <p class="field__error" role="alert">
                                                {message()}
                                              </p>
                                            )}
                                          </Show>
                                        </form>
                                      </td>
                                    </tr>
                                  </Show>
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
                                                        {formatSignedCredits(
                                                          grant.amount_micro_usd,
                                                        )}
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
                </Show>
              </>
            )}
          </Show>
        </Show>

        <Show when={view() === "usage"}>
          <section class="host__section" aria-labelledby="host-admin-usage-title">
            <h3 id="host-admin-usage-title">{t("console.admin.usage.title")}</h3>
            <p class="host__muted">{t("console.admin.usage.hint")}</p>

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
                          {formatCredits(data().model_cost_micro_usd ?? 0)}
                        </strong>
                      </div>
                    </Show>
                    <Show when={usageShowsComputers()}>
                      <div class="host__kpi">
                        <span class="host__kpi-label">{t("console.admin.usage.computers")}</span>
                        <strong class="host__kpi-value">
                          {formatCredits(data().compute_cost_micro_usd ?? 0)}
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
                        {formatCredits(data().total_cost_micro_usd)}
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
                                <td class="host__num" data-label={t("console.admin.usage.col.day")}>
                                  {point.day}
                                </td>
                                <Show when={usageShowsModels()}>
                                  <td
                                    class="host__num"
                                    data-label={t("console.admin.usage.col.models")}
                                  >
                                    {formatCredits(
                                      Math.max(
                                        0,
                                        point.cost_micro_usd - (point.compute_cost_micro_usd ?? 0),
                                      ),
                                    )}
                                  </td>
                                </Show>
                                <Show when={usageShowsComputers()}>
                                  <td
                                    class="host__num"
                                    data-label={t("console.admin.usage.col.computers")}
                                  >
                                    {formatCredits(point.compute_cost_micro_usd ?? 0)}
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
                                  {formatCredits(point.cost_micro_usd)}
                                </td>
                              </tr>
                            )}
                          </For>
                        </tbody>
                      </table>
                    </div>
                  </Show>

                  <Show when={(data().by_account ?? []).length > 0}>
                    <div class="host__table-wrap">
                      <table class="host__table">
                        <caption class="host__muted">
                          {t("console.admin.usage.byAccount.title")}
                        </caption>
                        <thead>
                          <tr>
                            <th scope="col">{t("console.admin.usage.col.account")}</th>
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
                          <For each={data().by_account ?? []}>
                            {(row) => (
                              <tr>
                                <td data-label={t("console.admin.usage.col.account")}>
                                  <div class="host__billing-model">
                                    <strong>{row.display_name}</strong>
                                    <span class="host__email host__muted">
                                      {accountIdentifier(row)}
                                    </span>
                                  </div>
                                </td>
                                <Show when={usageShowsModels()}>
                                  <td
                                    class="host__num"
                                    data-label={t("console.admin.usage.col.models")}
                                  >
                                    {formatCredits(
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
                                    {formatCredits(row.compute_cost_micro_usd ?? 0)}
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
                                  {formatCredits(row.cost_micro_usd)}
                                </td>
                                <td
                                  class="host__num"
                                  data-label={t("console.admin.usage.col.remaining")}
                                >
                                  {formatCreditsRemaining(row.remaining_micro_usd)}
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
                      <EmptyState align="start" size="sm" title={t("console.admin.usage.empty")} />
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
                          </tr>
                        </thead>
                        <tbody>
                          <For each={data().by_space}>
                            {(row) => (
                              <tr>
                                <td data-label={t("console.admin.usage.col.space")}>
                                  <div class="host__billing-model">
                                    <strong>{row.space_name}</strong>
                                    <Show when={row.space_host || row.space_address}>
                                      <span class="host__address">
                                        {row.space_host ??
                                          `${row.space_address}${props.domain ? `.${props.domain}` : ""}`}
                                      </span>
                                    </Show>
                                  </div>
                                </td>
                                <Show when={usageShowsModels()}>
                                  <td
                                    class="host__num"
                                    data-label={t("console.admin.usage.col.models")}
                                  >
                                    {formatCredits(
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
                                    {formatCredits(row.compute_cost_micro_usd ?? 0)}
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
                                  {formatCredits(row.cost_micro_usd)}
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
                                <td class="mono" data-label={t("console.admin.usage.col.computer")}>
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
                                  {formatCredits(row.cost_micro_usd)}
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
        </Show>
      </section>
    </TabPanel>
  );
}
