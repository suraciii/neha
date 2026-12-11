import { For, Show } from "solid-js";
import type { UsagePeriod, UsageSummaryResult } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { dateTimeLabel, tokenCount } from "@/shared/lib/format";
import {
  formatComputeDuration,
  formatCostCoverage,
  formatHourlyRate,
  formatMicroUsd,
  totalTokens,
  USAGE_KINDS,
  type UsageKind,
} from "@/shared/lib/usage";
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

function kindLabel(kind: UsageKind): MessageKey {
  return `settings.usage.kind.${kind}` as MessageKey;
}

function sessionsLabel(count: number): string {
  return t(
    count === 1 ? "settings.usage.compute.sessions.one" : "settings.usage.compute.sessions",
    {
      count,
    },
  );
}

export default function UsageSection(props: {
  shown: boolean;
  period: UsagePeriod;
  /** Which usage family the read aggregates: Models, Computers, or both. */
  kind: UsageKind;
  summary: UsageSummaryResult | null;
  status: SettingsReadStatus;
  /** Whether this Space runs worker-backed Hosted Computers. */
  computeSupported: boolean;
  /** A Local Deployment bills no Hosted Compute, so no rate or cost is shown. */
  isLocalDeployment?: boolean;
  onPeriod: (period: UsagePeriod) => Promise<void>;
  onKind: (kind: UsageKind) => Promise<void>;
  onRefresh: () => Promise<void>;
}) {
  // Hosted Compute stays out of a Space that neither runs Hosted Computers nor
  // holds any Compute history, so its empty blocks never suggest a charge that
  // cannot happen.
  const hasCompute = () => {
    const summary = props.summary;
    if (props.computeSupported) return true;
    if (summary == null) return false;
    return (
      (summary.compute_cost_micro_usd ?? 0) > 0 ||
      (summary.compute_seconds ?? 0) > 0 ||
      (summary.compute_sessions ?? 0) > 0
    );
  };
  const modelCost = () => {
    const summary = props.summary;
    if (summary == null) return 0;
    return (
      summary.model_cost_micro_usd ??
      Math.max(0, summary.total_cost_micro_usd - (summary.compute_cost_micro_usd ?? 0))
    );
  };
  const computeCost = () => props.summary?.compute_cost_micro_usd ?? 0;
  const computeSeconds = () => props.summary?.compute_seconds ?? 0;
  const computeSessions = () => props.summary?.compute_sessions ?? 0;
  // The filter bar stays while a non-All view is chosen, even on a Space with
  // no Compute history: otherwise switching to Models would remove the control
  // that returns to All.
  const showKindFilter = () => props.kind !== "all" || hasCompute();
  const showModel = () => props.kind !== "compute";
  const showCompute = () => hasCompute() && props.kind !== "model";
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

  const dailyTitle = (point: UsageSummaryResult["daily"][number]): string => {
    if (props.kind === "compute") {
      const runtime = formatComputeDuration(point.compute_seconds ?? 0);
      // A Local Deployment bills no Hosted Compute, so its day names the
      // runtime alone; a `Computers $0.00` split would suggest a charge.
      return props.isLocalDeployment
        ? `${point.day}: ${runtime}`
        : t("settings.usage.daily.computeTooltip", {
            day: point.day,
            computers: formatMicroUsd(point.compute_cost_micro_usd ?? 0),
            runtime,
          });
    }
    // Calls whose Model has no price contribute nothing to the total, so the
    // tooltip keeps the coverage mark even beside a Compute split.
    const total = formatCostCoverage(point.cost_micro_usd, point.unpriced_calls, point.calls);
    if (!showCompute() || props.isLocalDeployment) return `${point.day}: ${total}`;
    return t("settings.usage.daily.tooltip", {
      day: point.day,
      total,
      models: formatCostCoverage(
        Math.max(0, point.cost_micro_usd - (point.compute_cost_micro_usd ?? 0)),
        point.unpriced_calls,
        point.calls,
      ),
      computers: formatMicroUsd(point.compute_cost_micro_usd ?? 0),
    });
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

        <Show when={showKindFilter()}>
          <fieldset class="usage-periods" aria-label={t("settings.usage.kindFilter")}>
            <For each={USAGE_KINDS}>
              {(kind) => (
                <FilterChip
                  active={props.kind === kind}
                  disabled={props.status === "loading"}
                  onClick={() => void props.onKind(kind)}
                >
                  {t(kindLabel(kind))}
                </FilterChip>
              )}
            </For>
          </fieldset>
        </Show>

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
                {/* A Local Deployment bills no Hosted Compute, so a Computers
                    read would only show a $0.00 total; its metric below keeps
                    the runtime and session count. */}
                <Show when={!(props.isLocalDeployment && props.kind === "compute")}>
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
                      when={showCompute()}
                      fallback={
                        <Show
                          when={
                            showModel() &&
                            (summary().space_provided_cost_micro_usd > 0 ||
                              summary().personal_cost_micro_usd > 0)
                          }
                        >
                          <span class="usage-kpi__sub">
                            {t("settings.usage.scope.spaceProvided")}{" "}
                            {formatMicroUsd(summary().space_provided_cost_micro_usd)} ·{" "}
                            {t("settings.usage.scope.personal")}{" "}
                            {formatMicroUsd(summary().personal_cost_micro_usd)}
                          </span>
                        </Show>
                      }
                    >
                      <Show when={!props.isLocalDeployment}>
                        <span class="usage-kpi__sub">
                          {t("settings.usage.costSplit", {
                            models: formatCostCoverage(
                              modelCost(),
                              summary().unpriced_calls,
                              summary().call_count,
                            ),
                            computers: formatMicroUsd(computeCost()),
                          })}
                        </span>
                      </Show>
                    </Show>
                  </div>
                </Show>
                <Show when={showModel()}>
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
                </Show>
                <Show when={showCompute()}>
                  <div class="usage-kpi usage-kpi--wide">
                    <span class="usage-kpi__label">{t("settings.usage.kpi.compute")}</span>
                    <span class="usage-kpi__value">{formatComputeDuration(computeSeconds())}</span>
                    <span class="usage-kpi__sub">{sessionsLabel(computeSessions())}</span>
                  </div>
                </Show>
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
                          fallback={t(
                            showModel() && hasCompute()
                              ? "settings.usage.quota.unlimitedMerged"
                              : "settings.usage.quota.unlimited",
                            { spent: formatMicroUsd(quota().spent_micro_usd) },
                          )}
                        >
                          {t(
                            showModel() && hasCompute()
                              ? "settings.usage.quota.progressMerged"
                              : "settings.usage.quota.progress",
                            {
                              spent: formatMicroUsd(quota().spent_micro_usd),
                              limit: formatMicroUsd(quota().limit_micro_usd ?? 0),
                              resets: dateTimeLabel(quota().resets_at),
                            },
                          )}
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
                      <Show when={showModel() && hasCompute() && !props.isLocalDeployment}>
                        <p class="panel__note">
                          {t("settings.spaceUsage.credit.split", {
                            models: formatMicroUsd(credit().model_spent_micro_usd ?? 0),
                            computers: formatMicroUsd(credit().compute_spent_micro_usd ?? 0),
                          })}
                        </p>
                      </Show>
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
                    <Show when={showModel()}>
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
                    </Show>
                    <Show when={showCompute() && !props.isLocalDeployment}>
                      <span class="usage-legend__item">
                        <span class="usage-swatch usage-swatch--compute" />
                        {t("settings.usage.kind.compute")}
                      </span>
                    </Show>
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
                        const depPct = showModel()
                          ? (point.deployment_cost_micro_usd / max) * 100
                          : 0;
                        const spcPct = showModel() ? (point.space_cost_micro_usd / max) * 100 : 0;
                        const perPct = showModel()
                          ? (point.personal_cost_micro_usd / max) * 100
                          : 0;
                        const computePct =
                          showCompute() && !props.isLocalDeployment
                            ? ((point.compute_cost_micro_usd ?? 0) / max) * 100
                            : 0;
                        return (
                          <li class="usage-chart__row">
                            <span class="usage-chart__day mono">{point.day.slice(5)}</span>
                            <div class="usage-chart__track" title={dailyTitle(point)}>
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
                              <Show when={computePct > 0}>
                                <span
                                  class="usage-chart__seg usage-chart__seg--compute"
                                  style={{ width: `${Math.max(1, computePct)}%` }}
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

              <Show when={showCompute() && (summary().by_computer?.length ?? 0) > 0}>
                <div class="usage-block">
                  <h3 class="usage-block__title">{t("settings.usage.byComputer.title")}</h3>
                  <div class="usage-table-wrap">
                    <table class="usage-table">
                      <thead>
                        <tr>
                          <th scope="col">{t("settings.usage.col.computer")}</th>
                          <th scope="col" class="usage-num">
                            {t("settings.usage.col.runtime")}
                          </th>
                          <th scope="col" class="usage-num">
                            {t("settings.usage.col.sessions")}
                          </th>
                          <Show when={!props.isLocalDeployment}>
                            <th scope="col" class="usage-num">
                              {t("settings.usage.col.cost")}
                            </th>
                          </Show>
                        </tr>
                      </thead>
                      <tbody>
                        <For each={summary().by_computer ?? []}>
                          {(row) => (
                            <tr>
                              <td>
                                <Show
                                  when={!row.deleted && row.is_default}
                                  fallback={
                                    <Show
                                      when={row.deleted}
                                      fallback={<span>{row.computer_name}</span>}
                                    >
                                      <span>
                                        {t("settings.usage.deletedComputer", {
                                          name: row.computer_name,
                                        })}
                                      </span>
                                    </Show>
                                  }
                                >
                                  <span>{t("computer.space")}</span>
                                </Show>
                              </td>
                              <td class="usage-num">{formatComputeDuration(row.seconds)}</td>
                              <td class="usage-num">{row.sessions.toLocaleString()}</td>
                              <Show when={!props.isLocalDeployment}>
                                <td class="usage-num">{formatMicroUsd(row.cost_micro_usd)}</td>
                              </Show>
                            </tr>
                          )}
                        </For>
                      </tbody>
                    </table>
                  </div>
                </div>
              </Show>

              <Show
                when={
                  showCompute() &&
                  !props.isLocalDeployment &&
                  (summary().compute_rate_micro_usd_per_hour ?? 0) > 0
                }
              >
                <p class="panel__note">
                  {t("settings.usage.compute.rate", {
                    rate: formatHourlyRate(summary().compute_rate_micro_usd_per_hour ?? 0),
                  })}
                </p>
              </Show>

              <Show
                when={showCompute() && !props.isLocalDeployment && summary().hosted_compute_paused}
              >
                <p class="panel__note usage-quota__warn">{t("settings.usage.compute.paused")}</p>
              </Show>
            </>
          )}
        </Show>
      </section>
    </Show>
  );
}
