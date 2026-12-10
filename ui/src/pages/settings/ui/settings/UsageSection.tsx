import { For, Show } from "solid-js";
import type { UsagePeriod, UsageSummaryResult } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { dateTimeLabel, tokenCount } from "@/shared/lib/format";
import { formatCostCoverage, formatMicroUsd, totalTokens } from "@/shared/lib/usage";
import FilterChip from "@/shared/ui/FilterChip";
import type { SettingsReadStatus } from "../../model/store";

const PERIODS: UsagePeriod[] = ["today", "days7", "month", "days30", "all"];

function periodLabel(period: UsagePeriod): MessageKey {
  return `settings.usage.period.${period}` as MessageKey;
}

function scopeLabel(scope: "deployment" | "space" | "personal"): MessageKey {
  return `settings.usage.scope.${scope}` as MessageKey;
}

function originLabel(kind: string): MessageKey {
  return `settings.usage.origin.${kind}` as MessageKey;
}

export default function UsageSection(props: {
  shown: boolean;
  period: UsagePeriod;
  summary: UsageSummaryResult | null;
  status: SettingsReadStatus;
  onPeriod: (period: UsagePeriod) => Promise<void>;
  onRefresh: () => Promise<void>;
}) {
  const maxDailyCost = () => {
    const days = props.summary?.daily ?? [];
    return Math.max(1, ...days.map((d) => d.cost_micro_usd));
  };

  const quotaPct = () => {
    const q = props.summary?.my_quota;
    if (!q || q.limit_micro_usd == null) return 0;
    if (q.limit_micro_usd === 0) return 100;
    return Math.min(100, Math.round((q.spent_micro_usd / q.limit_micro_usd) * 100));
  };

  return (
    <Show when={props.shown}>
      <section class="settings-section usage-section">
        <h2 class="settings-section__title">{t("settings.usage.title")}</h2>
        <p class="settings-section__meta">{t("settings.usage.hint")}</p>

        <fieldset class="usage-periods" aria-label={t("settings.usage.title")}>
          <For each={PERIODS}>
            {(period) => (
              <FilterChip
                active={props.period === period}
                disabled={props.status === "loading"}
                onClick={() => void props.onPeriod(period)}
              >
                {t(periodLabel(period))}
              </FilterChip>
            )}
          </For>
        </fieldset>

        <Show when={props.status === "error"}>
          <div class="panel__foot panel__foot--end">
            <p class="panel__note">{t("settings.read.error")}</p>
            <button class="btn btn--quiet" type="button" onClick={() => void props.onRefresh()}>
              {t("common.retry")}
            </button>
          </div>
        </Show>

        <Show when={props.status === "loading" && !props.summary}>
          <p class="rows__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>

        <Show when={props.summary}>
          {(summary) => (
            <>
              <div class="usage-kpis">
                <div class="usage-kpi">
                  <span class="usage-kpi__label">{t("settings.usage.kpi.cost")}</span>
                  <span class="usage-kpi__value">
                    {formatCostCoverage(
                      summary().total_cost_micro_usd,
                      summary().unpriced_calls,
                      summary().call_count,
                    )}
                  </span>
                  <Show
                    when={
                      summary().space_provided_cost_micro_usd > 0 ||
                      summary().personal_cost_micro_usd > 0
                    }
                  >
                    <span class="usage-kpi__sub">
                      {t("settings.usage.scope.spaceProvided")}{" "}
                      {formatMicroUsd(summary().space_provided_cost_micro_usd)} ·{" "}
                      {t("settings.usage.scope.personal")}{" "}
                      {formatMicroUsd(summary().personal_cost_micro_usd)}
                    </span>
                  </Show>
                </div>
                <div class="usage-kpi">
                  <span class="usage-kpi__label">{t("settings.usage.kpi.cacheSavings")}</span>
                  <span class="usage-kpi__value">
                    {formatMicroUsd(summary().cache_savings_micro_usd)}
                  </span>
                </div>
                <div class="usage-kpi">
                  <span class="usage-kpi__label">{t("settings.usage.kpi.tokens")}</span>
                  <span class="usage-kpi__value">{tokenCount(totalTokens(summary().usage))}</span>
                </div>
                <div class="usage-kpi">
                  <span class="usage-kpi__label">{t("settings.usage.kpi.runs")}</span>
                  <span class="usage-kpi__value">{summary().run_count.toLocaleString()}</span>
                </div>
              </div>

              <Show when={summary().my_quota}>
                {(quota) => (
                  <div class="usage-quota">
                    <div class="usage-quota__head">
                      <span class="usage-quota__title">
                        {t("settings.usage.quota.title", { month: quota().month_key })}
                      </span>
                      <span class="usage-quota__meta">
                        <Show
                          when={quota().limit_micro_usd != null}
                          fallback={t("settings.usage.quota.unlimited", {
                            spent: formatMicroUsd(quota().spent_micro_usd),
                          })}
                        >
                          {t("settings.usage.quota.progress", {
                            spent: formatMicroUsd(quota().spent_micro_usd),
                            limit: formatMicroUsd(quota().limit_micro_usd ?? 0),
                            resets: dateTimeLabel(quota().resets_at),
                          })}
                        </Show>
                      </span>
                    </div>
                    <Show when={quota().limit_micro_usd != null}>
                      <div class="usage-meter" aria-hidden="true">
                        <div
                          class={`usage-meter__fill${quota().exhausted ? " usage-meter__fill--danger" : ""}`}
                          style={{ width: `${quotaPct()}%` }}
                        />
                      </div>
                    </Show>
                    <Show when={quota().exhausted}>
                      <p class="panel__note usage-quota__warn">
                        {t("settings.usage.quota.exhausted")}
                      </p>
                    </Show>
                  </div>
                )}
              </Show>

              <Show when={summary().deployment_credit}>
                {(credit) => {
                  const pct = () =>
                    credit().granted_micro_usd > 0
                      ? Math.min(
                          100,
                          Math.round((credit().spent_micro_usd / credit().granted_micro_usd) * 100),
                        )
                      : 100;
                  return (
                    <div class="usage-quota">
                      <div class="usage-quota__head">
                        <span class="usage-quota__title">
                          {t("settings.spaceUsage.credit.title")}
                        </span>
                        <span class="usage-quota__meta">
                          {t("settings.spaceUsage.credit.remaining", {
                            remaining: formatMicroUsd(credit().remaining_micro_usd),
                          })}{" "}
                          ·{" "}
                          {t("settings.spaceUsage.credit.detail", {
                            spent: formatMicroUsd(credit().spent_micro_usd),
                            granted: formatMicroUsd(credit().granted_micro_usd),
                          })}
                        </span>
                      </div>
                      <div class="usage-meter" aria-hidden="true">
                        <div
                          class={`usage-meter__fill${credit().exhausted ? " usage-meter__fill--danger" : ""}`}
                          style={{ width: `${pct()}%` }}
                        />
                      </div>
                      <Show when={credit().global_paused}>
                        <p class="panel__note usage-quota__warn">
                          {t("settings.models.deployment.paused")}
                        </p>
                      </Show>
                      <Show when={!credit().global_paused && credit().suspended}>
                        <p class="panel__note usage-quota__warn">
                          {t("settings.models.deployment.suspended")}
                        </p>
                      </Show>
                    </div>
                  );
                }}
              </Show>

              <Show when={summary().unpriced_calls > 0}>
                <p class="panel__note">
                  {t("settings.usage.unpricedNote", { count: String(summary().unpriced_calls) })}
                </p>
              </Show>

              <div class="usage-block">
                <div class="usage-block__head">
                  <h3 class="usage-block__title">{t("settings.usage.daily.title")}</h3>
                  <div class="usage-legend">
                    <span class="usage-legend__item">
                      <span class="usage-swatch usage-swatch--deployment" />
                      {t("settings.usage.scope.deployment")}
                    </span>
                    <span class="usage-legend__item">
                      <span class="usage-swatch usage-swatch--space" />
                      {t("settings.usage.scope.space")}
                    </span>
                    <span class="usage-legend__item">
                      <span class="usage-swatch usage-swatch--personal" />
                      {t("settings.usage.scope.personal")}
                    </span>
                  </div>
                </div>
                <Show
                  when={summary().daily.length > 0}
                  fallback={<p class="rows__empty">{t("settings.usage.daily.empty")}</p>}
                >
                  <ul class="usage-chart" aria-label={t("settings.usage.daily.title")}>
                    <For each={summary().daily}>
                      {(point) => {
                        const max = maxDailyCost();
                        const depPct = (point.deployment_cost_micro_usd / max) * 100;
                        const spcPct = (point.space_cost_micro_usd / max) * 100;
                        const perPct = (point.personal_cost_micro_usd / max) * 100;
                        return (
                          <li class="usage-chart__row">
                            <span class="usage-chart__day mono">{point.day.slice(5)}</span>
                            <div
                              class="usage-chart__track"
                              title={`${point.day}: ${formatCostCoverage(
                                point.cost_micro_usd,
                                point.unpriced_calls,
                                point.calls,
                              )}`}
                            >
                              <Show when={depPct > 0}>
                                <span
                                  class="usage-chart__seg usage-chart__seg--deployment"
                                  style={{ width: `${Math.max(1, depPct)}%` }}
                                />
                              </Show>
                              <Show when={spcPct > 0}>
                                <span
                                  class="usage-chart__seg usage-chart__seg--space"
                                  style={{ width: `${Math.max(1, spcPct)}%` }}
                                />
                              </Show>
                              <Show when={perPct > 0}>
                                <span
                                  class="usage-chart__seg usage-chart__seg--personal"
                                  style={{ width: `${Math.max(1, perPct)}%` }}
                                />
                              </Show>
                            </div>
                            <span class="usage-chart__val">
                              {formatCostCoverage(
                                point.cost_micro_usd,
                                point.unpriced_calls,
                                point.calls,
                              )}
                            </span>
                          </li>
                        );
                      }}
                    </For>
                  </ul>
                </Show>
              </div>

              <Show when={summary().by_model.length > 0}>
                <div class="usage-block">
                  <h3 class="usage-block__title">{t("settings.usage.byModel.title")}</h3>
                  <div class="usage-table-wrap">
                    <table class="usage-table">
                      <thead>
                        <tr>
                          <th scope="col">{t("settings.usage.col.model")}</th>
                          <th scope="col">{t("settings.usage.col.scope")}</th>
                          <th scope="col" class="usage-num">
                            {t("settings.usage.col.calls")}
                          </th>
                          <th scope="col" class="usage-num">
                            {t("settings.usage.col.tokens")}
                          </th>
                          <th scope="col" class="usage-num">
                            {t("settings.usage.col.cost")}
                          </th>
                        </tr>
                      </thead>
                      <tbody>
                        <For each={summary().by_model}>
                          {(row) => (
                            <tr>
                              <td class="mono">{row.model_name}</td>
                              <td>
                                <span class="badge">{t(scopeLabel(row.provider_scope))}</span>
                              </td>
                              <td class="usage-num">{row.calls.toLocaleString()}</td>
                              <td class="usage-num">{tokenCount(totalTokens(row.usage))}</td>
                              <td class="usage-num">
                                {formatCostCoverage(
                                  row.cost_micro_usd,
                                  row.unpriced_calls,
                                  row.calls,
                                )}
                                <Show when={row.unpriced_calls > 0}>
                                  <span class="caption">
                                    {t("usage.cost.unpriced", { count: row.unpriced_calls })}
                                  </span>
                                </Show>
                              </td>
                            </tr>
                          )}
                        </For>
                      </tbody>
                    </table>
                  </div>
                </div>
              </Show>

              <Show when={summary().by_bot.length > 0}>
                <div class="usage-block">
                  <h3 class="usage-block__title">{t("settings.usage.byBot.title")}</h3>
                  <div class="usage-table-wrap">
                    <table class="usage-table">
                      <thead>
                        <tr>
                          <th scope="col">{t("settings.usage.col.bot")}</th>
                          <th scope="col" class="usage-num">
                            {t("settings.usage.col.runs")}
                          </th>
                          <th scope="col" class="usage-num">
                            {t("settings.usage.col.tokens")}
                          </th>
                          <th scope="col" class="usage-num">
                            {t("settings.usage.col.cost")}
                          </th>
                        </tr>
                      </thead>
                      <tbody>
                        <For each={summary().by_bot}>
                          {(row) => (
                            <tr>
                              <td>
                                {row.deleted
                                  ? t("settings.usage.deletedBot", { name: row.bot_name })
                                  : row.bot_name}
                              </td>
                              <td class="usage-num">{row.runs.toLocaleString()}</td>
                              <td class="usage-num">{tokenCount(totalTokens(row.usage))}</td>
                              <td class="usage-num">
                                {formatCostCoverage(
                                  row.cost_micro_usd,
                                  row.unpriced_calls,
                                  row.calls,
                                )}
                                <Show when={row.unpriced_calls > 0}>
                                  <span class="caption">
                                    {t("usage.cost.unpriced", { count: row.unpriced_calls })}
                                  </span>
                                </Show>
                              </td>
                            </tr>
                          )}
                        </For>
                      </tbody>
                    </table>
                  </div>
                </div>
              </Show>

              <Show when={summary().by_origin.length > 0}>
                <div class="usage-block">
                  <h3 class="usage-block__title">{t("settings.usage.byOrigin.title")}</h3>
                  <div class="usage-table-wrap">
                    <table class="usage-table">
                      <thead>
                        <tr>
                          <th scope="col">{t("settings.usage.col.scope")}</th>
                          <th scope="col" class="usage-num">
                            {t("settings.usage.col.calls")}
                          </th>
                          <th scope="col" class="usage-num">
                            {t("settings.usage.col.tokens")}
                          </th>
                          <th scope="col" class="usage-num">
                            {t("settings.usage.col.cost")}
                          </th>
                        </tr>
                      </thead>
                      <tbody>
                        <For each={summary().by_origin}>
                          {(row) => (
                            <tr>
                              <td>{t(originLabel(row.kind))}</td>
                              <td class="usage-num">{row.calls.toLocaleString()}</td>
                              <td class="usage-num">{tokenCount(totalTokens(row.usage))}</td>
                              <td class="usage-num">
                                {formatCostCoverage(
                                  row.cost_micro_usd,
                                  row.unpriced_calls,
                                  row.calls,
                                )}
                                <Show when={row.unpriced_calls > 0}>
                                  <span class="caption">
                                    {t("usage.cost.unpriced", { count: row.unpriced_calls })}
                                  </span>
                                </Show>
                              </td>
                            </tr>
                          )}
                        </For>
                      </tbody>
                    </table>
                  </div>
                </div>
              </Show>
            </>
          )}
        </Show>
      </section>
    </Show>
  );
}
