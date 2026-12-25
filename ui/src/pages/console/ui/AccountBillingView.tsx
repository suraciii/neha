//! Self-service Account Deployment Billing view (`/console/billing`).
//!
//! Shows the signed-in Account's Deployment credit balance, Hosted Compute
//! rate, cross-Space hosted usage breakdown, and immutable grant ledger.

import { For, Show } from "solid-js";
import type { UsagePeriod } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import {
  formatComputeDuration,
  formatHourlyRate,
  formatMicroUsd,
  formatSignedMicroUsd,
} from "@/shared/lib/usage";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import CreditSupportLink from "@/shared/ui/CreditSupportLink";
import EmptyState from "@/shared/ui/EmptyState";
import FilterChip from "@/shared/ui/FilterChip";
import Meter from "@/shared/ui/Meter";
import { LoadingState } from "@/shared/ui/Spinner";
import { invitationTime } from "../model/hostFormat";
import type { AccountBillingOverview } from "../model/hostTypes";

interface AccountBillingViewProps {
  overview: AccountBillingOverview | null;
  loading: boolean;
  period: UsagePeriod;
  domain: string | undefined;
  onPeriod: (period: UsagePeriod) => void;
}

const BILLING_PERIODS: UsagePeriod[] = ["today", "days7", "month", "days30", "all"];

function periodLabel(period: UsagePeriod): MessageKey {
  return `console.admin.usage.period.${period}` as MessageKey;
}

function grantKindLabel(kind: string): string {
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

export default function AccountBillingView(props: AccountBillingViewProps) {
  const overview = () => props.overview;
  const credit = () => overview()?.credit ?? null;
  const showCompute = () => {
    const data = overview();
    if (!data) return false;
    return (
      data.compute_supported ||
      data.compute_rate_micro_usd_per_hour > 0 ||
      data.compute_paused ||
      data.usage.compute_cost_micro_usd > 0 ||
      data.usage.compute_seconds > 0
    );
  };

  return (
    <div class="host__stack">
      <section class="host__section" aria-labelledby="console-billing-title">
        <h1 id="console-billing-title">{t("console.billing.title")}</h1>
        <p class="host__muted">{t("console.billing.hint")}</p>

        <Show when={props.loading && overview() === null}>
          <LoadingState label={t("common.loading")} />
        </Show>

        <Show when={credit()}>
          {(balance) => {
            const unfundedZero = () =>
              balance().granted_micro_usd === 0 && balance().spent_micro_usd === 0;
            return (
              <div class="host__card host__billing-balance">
                <div class="host__kpis">
                  <div class="host__kpi">
                    <span class="host__kpi-label">{t("console.billing.balance.remaining")}</span>
                    <strong class="host__kpi-value">
                      {formatMicroUsd(balance().remaining_micro_usd)}
                    </strong>
                  </div>
                  <div class="host__kpi">
                    <span class="host__kpi-label">{t("console.billing.balance.spent")}</span>
                    <strong class="host__kpi-value">
                      {formatMicroUsd(balance().spent_micro_usd)}
                    </strong>
                    <Show when={showCompute()}>
                      <span class="host__kpi-sub">
                        {t("console.billing.balance.split", {
                          models: formatMicroUsd(balance().model_spent_micro_usd ?? 0),
                          computers: formatMicroUsd(balance().compute_spent_micro_usd ?? 0),
                        })}
                      </span>
                    </Show>
                  </div>
                  <div class="host__kpi">
                    <span class="host__kpi-label">{t("console.billing.balance.granted")}</span>
                    <strong class="host__kpi-value">
                      {formatMicroUsd(balance().granted_micro_usd)}
                    </strong>
                  </div>
                </div>

                <Meter
                  label={t("console.billing.balance.title")}
                  value={balance().spent_micro_usd}
                  max={balance().granted_micro_usd}
                  zeroMax={unfundedZero() ? "empty" : "full"}
                  tone={
                    unfundedZero()
                      ? "accent"
                      : balance().exhausted
                        ? "danger"
                        : balance().low_credit
                          ? "warning"
                          : "accent"
                  }
                  valueText={t("console.billing.balance.detail", {
                    spent: formatMicroUsd(balance().spent_micro_usd),
                    granted: formatMicroUsd(balance().granted_micro_usd),
                  })}
                />

                <Show when={overview()?.compute_supported}>
                  <p class="host__muted">
                    {overview()?.compute_paused
                      ? t("console.billing.compute.paused")
                      : (overview()?.compute_rate_micro_usd_per_hour ?? 0) > 0
                        ? t("console.billing.compute.rate", {
                            rate: formatHourlyRate(
                              overview()?.compute_rate_micro_usd_per_hour ?? 0,
                            ),
                          })
                        : t("console.billing.compute.free")}
                  </p>
                </Show>

                <Show when={balance().global_paused}>
                  <Banner tone="warning">{t("console.billing.balance.paused")}</Banner>
                </Show>
                <Show when={!balance().global_paused && balance().suspended}>
                  <Banner tone="error">{t("console.billing.balance.suspended")}</Banner>
                </Show>
                <Show when={unfundedZero() && !balance().global_paused && !balance().suspended}>
                  <Banner tone="info">{t("console.billing.balance.notActive")}</Banner>
                </Show>
                <Show
                  when={
                    !unfundedZero() &&
                    balance().exhausted &&
                    !balance().global_paused &&
                    !balance().suspended
                  }
                >
                  <Banner tone="error">{t("console.billing.balance.exhausted")}</Banner>
                </Show>
                <Show
                  when={
                    !unfundedZero() &&
                    balance().low_credit &&
                    !balance().exhausted &&
                    !balance().global_paused &&
                    !balance().suspended
                  }
                >
                  <Banner tone="warning">{t("console.billing.balance.low")}</Banner>
                </Show>

                <Show when={balance().billing_support_url}>
                  {(url) => (
                    <div>
                      <CreditSupportLink
                        href={url()}
                        label={t(
                          balance().suspended || balance().global_paused
                            ? "console.billing.support.contactOperator"
                            : "console.billing.support.requestMore",
                        )}
                      />
                    </div>
                  )}
                </Show>
              </div>
            );
          }}
        </Show>
      </section>

      <Show when={overview()}>
        {(data) => (
          <>
            <section class="host__section" aria-labelledby="console-billing-usage-title">
              <h2 id="console-billing-usage-title">{t("console.billing.usage.title")}</h2>
              <p class="host__muted">{t("console.admin.usage.estimateNote")}</p>

              <fieldset class="host__filters" aria-label={t("console.admin.usage.periodLabel")}>
                <For each={BILLING_PERIODS}>
                  {(period) => (
                    <FilterChip
                      active={props.period === period}
                      disabled={props.loading}
                      onClick={() => props.onPeriod(period)}
                    >
                      {t(periodLabel(period))}
                    </FilterChip>
                  )}
                </For>
              </fieldset>

              <div class="host__kpis">
                <div class="host__kpi">
                  <span class="host__kpi-label">{t("console.admin.usage.models")}</span>
                  <strong class="host__kpi-value">
                    {formatMicroUsd(data().usage.model_cost_micro_usd)}
                  </strong>
                </div>
                <Show when={showCompute()}>
                  <div class="host__kpi">
                    <span class="host__kpi-label">{t("console.admin.usage.computers")}</span>
                    <strong class="host__kpi-value">
                      {formatMicroUsd(data().usage.compute_cost_micro_usd)}
                    </strong>
                    <span class="host__kpi-sub">
                      {t("console.admin.usage.computersSub", {
                        runtime: formatComputeDuration(data().usage.compute_seconds),
                        sessions: data().usage.compute_sessions,
                      })}
                    </span>
                  </div>
                </Show>
                <div class="host__kpi">
                  <span class="host__kpi-label">{t("console.admin.usage.total")}</span>
                  <strong class="host__kpi-value">
                    {formatMicroUsd(data().usage.total_cost_micro_usd)}
                  </strong>
                </div>
              </div>

              <Show
                when={data().usage.by_space.length > 0}
                fallback={
                  <EmptyState align="start" size="sm" title={t("console.billing.usage.empty")} />
                }
              >
                <div class="host__table-wrap">
                  <table class="host__table">
                    <caption class="host__muted">{t("console.billing.usage.bySpace")}</caption>
                    <thead>
                      <tr>
                        <th scope="col">{t("console.admin.usage.col.space")}</th>
                        <th scope="col">{t("console.admin.usage.col.models")}</th>
                        <Show when={showCompute()}>
                          <th scope="col">{t("console.admin.usage.col.computers")}</th>
                          <th scope="col">{t("console.admin.usage.col.runtime")}</th>
                        </Show>
                        <th scope="col">{t("console.admin.usage.col.cost")}</th>
                      </tr>
                    </thead>
                    <tbody>
                      <For each={data().usage.by_space}>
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
                            <td class="host__num" data-label={t("console.admin.usage.col.models")}>
                              {formatMicroUsd(
                                Math.max(0, row.cost_micro_usd - row.compute_cost_micro_usd),
                              )}
                            </td>
                            <Show when={showCompute()}>
                              <td
                                class="host__num"
                                data-label={t("console.admin.usage.col.computers")}
                              >
                                {formatMicroUsd(row.compute_cost_micro_usd)}
                              </td>
                              <td
                                class="host__num"
                                data-label={t("console.admin.usage.col.runtime")}
                              >
                                {formatComputeDuration(row.compute_seconds)}
                              </td>
                            </Show>
                            <td class="host__num" data-label={t("console.admin.usage.col.cost")}>
                              {formatMicroUsd(row.cost_micro_usd)}
                            </td>
                          </tr>
                        )}
                      </For>
                    </tbody>
                  </table>
                </div>
              </Show>
            </section>

            <section class="host__section" aria-labelledby="console-billing-ledger-title">
              <h2 id="console-billing-ledger-title">{t("console.billing.ledger.title")}</h2>
              <Show
                when={data().grants.length > 0}
                fallback={
                  <EmptyState align="start" size="sm" title={t("console.billing.ledger.empty")} />
                }
              >
                <div class="host__card">
                  <ul class="host__ledger-list">
                    <For each={data().grants}>
                      {(grant) => (
                        <li class="host__ledger-item">
                          <Badge>{grantKindLabel(grant.kind)}</Badge>
                          <span class="host__num">
                            {formatSignedMicroUsd(grant.amount_micro_usd)}
                          </span>
                          <Show when={grant.note}>
                            {(note) => <span class="host__muted">{note()}</span>}
                          </Show>
                          <span class="host__muted">{invitationTime(grant.created_at)}</span>
                        </li>
                      )}
                    </For>
                  </ul>
                </div>
              </Show>
            </section>
          </>
        )}
      </Show>
    </div>
  );
}
