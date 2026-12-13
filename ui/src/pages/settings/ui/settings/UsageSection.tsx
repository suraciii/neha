import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type { UsagePeriod, UsageSummaryResult } from "@/shared/api";
import { locale, type MessageKey, t } from "@/shared/i18n";
import { dateTimeLabel, tokenCount } from "@/shared/lib/format";
import {
  formatComputeDuration,
  formatCostCoverage,
  formatHourlyRate,
  formatMicroUsd,
  scopeCoverage,
  totalTokens,
  USAGE_KINDS,
  type UsageKind,
} from "@/shared/lib/usage";
import Icon from "@/shared/ui/Icon";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import type { SettingsReadStatus } from "../../model/store";
import UsagePeriodPicker from "./UsagePeriodPicker";
import "./UsageSection.css";

type ProviderScope = UsageSummaryResult["by_model"][number]["provider_scope"];
type Dimension = "model" | "bot" | "origin" | "computer";

const DIMENSION_ORDER: Dimension[] = ["model", "bot", "origin", "computer"];
const DIMENSION_LABEL: Record<Dimension, MessageKey> = {
  model: "settings.usage.byModel.title",
  bot: "settings.usage.byBot.title",
  origin: "settings.usage.byOrigin.title",
  computer: "settings.usage.byComputer.title",
};

// A whole-history trend starts bounded so one busy year cannot become a mile of
// bars; the reader chooses when earlier records appear.
const DAILY_STEP = 30;

function scopeLabel(scope: ProviderScope): MessageKey {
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
    { count },
  );
}

function callsLabel(count: number): string {
  return t(count === 1 ? "settings.usage.meta.calls.one" : "settings.usage.meta.calls", { count });
}

function runsLabel(count: number): string {
  return t(count === 1 ? "settings.usage.meta.runs.one" : "settings.usage.meta.runs", { count });
}

// A UTC day key has no time, so read it at local noon: parsing `YYYY-MM-DD`
// as UTC midnight would name the previous day west of Greenwich.
function dayText(day: string, withYear: boolean): string {
  const date = new Date(`${day}T12:00:00`);
  if (Number.isNaN(date.getTime())) return day;
  return new Intl.DateTimeFormat(
    locale(),
    withYear
      ? { year: "numeric", month: "short", day: "numeric" }
      : { month: "short", day: "numeric" },
  ).format(date);
}

interface SourceRow {
  key: ProviderScope | "compute";
  label: string;
  amount: string;
}

interface StripItem {
  key: string;
  label: string;
  value: string;
  sub: string | null;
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
  /** Opens the existing Personal Models section when the Member may use it. */
  onOpenPersonalModels?: () => void;
  onPeriod: (period: UsagePeriod) => Promise<void>;
  onKind: (kind: UsageKind) => Promise<void>;
  onRefresh: () => Promise<void>;
}) {
  const [dimension, setDimension] = createSignal<Dimension>("model");

  // A read answers one query. Showing a summary from another scope or period
  // would label old numbers with the new choice, so only the matching answer
  // reaches the page; a mismatch reads as waiting, never as data.
  const current = (): UsageSummaryResult | null => {
    const summary = props.summary;
    if (summary == null) return null;
    if (summary.scope !== "me" || summary.period !== props.period) return null;
    return summary;
  };

  // Hosted Compute stays out of a Space that neither runs Hosted Computers nor
  // holds any Compute history, so an empty block never suggests a charge that
  // cannot happen.
  const hasCompute = (): boolean => {
    const summary = current();
    if (props.computeSupported) return true;
    if (summary == null) return false;
    return (
      (summary.compute_cost_micro_usd ?? 0) > 0 ||
      (summary.compute_seconds ?? 0) > 0 ||
      (summary.compute_sessions ?? 0) > 0
    );
  };
  const showKindFilter = () => props.kind !== "all" || hasCompute();
  const showModel = () => props.kind !== "compute";
  const showCompute = () => hasCompute() && props.kind !== "model";

  const dimensionValues = (): Dimension[] => {
    if (props.kind === "compute") return ["computer"];
    const summary = current();
    const values: Dimension[] = [];
    if ((summary?.by_model.length ?? 0) > 0) values.push("model");
    if ((summary?.by_bot.length ?? 0) > 0) values.push("bot");
    if ((summary?.by_origin.length ?? 0) > 0) values.push("origin");
    if (showCompute() && (summary?.by_computer?.length ?? 0) > 0) values.push("computer");
    // An empty read still needs one panel to carry its empty state.
    return values.length > 0 ? values : ["model"];
  };

  // When a new read has no rows for the chosen dimension, show the first one
  // that does answer; the stored choice catches up and returns if the dimension
  // comes back.
  const activeDimension = (): Dimension => {
    if (props.kind === "compute") return "computer";
    const values = dimensionValues();
    return values.includes(dimension()) ? dimension() : (values[0] ?? "model");
  };

  createEffect(
    () => ({
      kind: props.kind,
      summary: current(),
      values: dimensionValues(),
      selected: dimension(),
    }),
    ({ kind, summary, values, selected }) => {
      if (kind === "compute") {
        if (selected !== "computer") setDimension("computer");
        return;
      }
      // During a period change the model clears the old answer; keeping the
      // reader's dimension until the new list arrives avoids a jump for a
      // control they did not touch.
      if (summary == null) return;
      if (!values.includes(selected)) setDimension(values[0] ?? "model");
    },
  );

  const showBill = () => showModel() || (showCompute() && !props.isLocalDeployment);

  const sourceAmount = (scope: ProviderScope, cost: number): string => {
    const summary = current();
    if (summary == null) return formatMicroUsd(cost);
    const stats = scopeCoverage(summary, scope);
    return formatCostCoverage(cost, stats.unpriced, stats.calls);
  };

  const totalAmount = (): string => {
    const summary = current();
    if (summary == null) return "";
    return showModel()
      ? formatCostCoverage(summary.total_cost_micro_usd, summary.unpriced_calls, summary.call_count)
      : formatMicroUsd(summary.total_cost_micro_usd);
  };

  const sourceRows = (): SourceRow[] => {
    const summary = current();
    if (summary == null) return [];
    const rows: SourceRow[] = [];
    if (showModel()) {
      const deploymentStats = scopeCoverage(summary, "deployment");
      // A source that served only unpriced calls has no amount yet, but hiding
      // it would make the total look accounted for elsewhere.
      if (summary.deployment_cost_micro_usd > 0 || deploymentStats.calls > 0) {
        rows.push({
          key: "deployment",
          label: t("settings.usage.source.deploymentModels"),
          amount: sourceAmount("deployment", summary.deployment_cost_micro_usd),
        });
      }
      rows.push({
        key: "space",
        label: t("settings.usage.source.spaceModels"),
        amount: sourceAmount("space", summary.space_owned_cost_micro_usd),
      });
      rows.push({
        key: "personal",
        label: t("settings.usage.source.personalModels"),
        amount: sourceAmount("personal", summary.personal_cost_micro_usd),
      });
    }
    if (showCompute() && !props.isLocalDeployment) {
      rows.push({
        key: "compute",
        label: t("settings.usage.source.compute"),
        amount: formatMicroUsd(summary.compute_cost_micro_usd),
      });
    }
    return rows;
  };

  const stripItems = (): StripItem[] => {
    const summary = current();
    if (summary == null) return [];
    const items: StripItem[] = [];
    if (showModel()) {
      items.push({
        key: "runs",
        label: t("settings.usage.summary.runs"),
        value: summary.run_count.toLocaleString(),
        sub: null,
      });
      items.push({
        key: "calls",
        label: t("settings.usage.summary.calls"),
        value: summary.call_count.toLocaleString(),
        sub: null,
      });
      items.push({
        key: "tokens",
        label: t("settings.usage.kpi.tokens"),
        value: totalTokens(summary.usage).toLocaleString(),
        sub: null,
      });
    }
    if (showCompute()) {
      items.push({
        key: "compute",
        label: t(
          props.isLocalDeployment ? "settings.usage.kind.compute" : "settings.usage.kpi.compute",
        ),
        value: formatComputeDuration(summary.compute_seconds),
        sub: sessionsLabel(summary.compute_sessions),
      });
    }
    return items;
  };

  const quotaPct = (): number => {
    const quota = current()?.my_quota;
    if (!quota || quota.limit_micro_usd == null) return 0;
    if (quota.limit_micro_usd === 0) return 100;
    return Math.min(100, Math.round((quota.spent_micro_usd / quota.limit_micro_usd) * 100));
  };

  const creditPct = (): number => {
    const credit = current()?.deployment_credit;
    if (!credit) return 0;
    // A zero grant is exhausted, not an empty bar: the whole meter is spent.
    if (credit.granted_micro_usd <= 0) return 100;
    return Math.min(100, Math.round((credit.spent_micro_usd / credit.granted_micro_usd) * 100));
  };

  const activeRows = (): number => {
    const summary = current();
    if (summary == null) return 0;
    if (activeDimension() === "model") return summary.by_model.length;
    if (activeDimension() === "bot") return summary.by_bot.length;
    if (activeDimension() === "origin") return summary.by_origin.length;
    return summary.by_computer?.length ?? 0;
  };

  // Two providers may serve the same model name; the row keeps them distinct by
  // naming the Provider, and a phone repeats it only when the names collide.
  const duplicateModelNames = createMemo((): Set<string> => {
    const counts = new Map<string, number>();
    for (const row of current()?.by_model ?? []) {
      counts.set(row.model_name, (counts.get(row.model_name) ?? 0) + 1);
    }
    return new Set(
      Array.from(counts.entries())
        .filter(([, count]) => count > 1)
        .map(([name]) => name),
    );
  });

  const modelMeta = (row: UsageSummaryResult["by_model"][number]): string => {
    const scope = t(scopeLabel(row.provider_scope));
    const meta = [scope];
    if (
      row.provider_name &&
      row.provider_name !== scope &&
      duplicateModelNames().has(row.model_name)
    ) {
      meta.push(row.provider_name);
    }
    meta.push(callsLabel(row.calls), tokenCount(totalTokens(row.usage)));
    if (row.unpriced_calls > 0) {
      meta.push(t("usage.cost.unpriced", { count: row.unpriced_calls }));
    }
    return meta.join(" · ");
  };

  const daily = () => current()?.daily ?? [];
  const [visibleCount, setVisibleCount] = createSignal(DAILY_STEP);
  // The chosen window is per read: a new period or family starts bounded again.
  createEffect(
    () => ({ period: props.period, kind: props.kind }),
    () => {
      setVisibleCount(DAILY_STEP);
    },
  );
  const visibleDays = () => {
    const days = daily();
    const count = Math.min(visibleCount(), days.length);
    return count >= days.length ? days : days.slice(-count);
  };
  const dailyOverflow = () => visibleDays().length < daily().length;
  // One button reveals one more bounded page, so its label names that page's
  // size rather than promising the whole remainder at once.
  const earlierCount = () => Math.min(DAILY_STEP, daily().length - visibleDays().length);
  const yearCount = createMemo(
    () => new Set(visibleDays().map((point) => point.day.slice(0, 4))).size,
  );
  // A year is shown whenever the range can name a day outside the current
  // reading year, so a bar is never the only clue which December it is.
  const showYear = () => props.period === "all" || yearCount() > 1;
  const runtimeOnly = () => props.isLocalDeployment === true && !showModel();
  const singleDay = () => (visibleDays().length === 1 ? (visibleDays()[0] ?? null) : null);

  const maxDailyCost = createMemo((): number => {
    const values = visibleDays().map((point) =>
      showModel() ? point.cost_micro_usd : (point.compute_cost_micro_usd ?? 0),
    );
    return Math.max(1, ...values);
  });

  const segmentPct = (value: number): number => {
    if (value <= 0) return 0;
    return Math.max(1, (value / maxDailyCost()) * 100);
  };

  const dailyHas = (source: ProviderScope | "compute"): boolean =>
    visibleDays().some((point) => {
      if (source === "deployment") return point.deployment_cost_micro_usd > 0;
      if (source === "space") return point.space_cost_micro_usd > 0;
      if (source === "personal") return point.personal_cost_micro_usd > 0;
      return (point.compute_cost_micro_usd ?? 0) > 0;
    });

  const legendItems = () => {
    if (runtimeOnly() || visibleDays().length <= 1) return [];
    const items: { key: string; label: string; swatch: string }[] = [];
    if (showModel()) {
      if (dailyHas("deployment")) {
        items.push({
          key: "deployment",
          label: t("settings.usage.scope.deployment"),
          swatch: "deployment",
        });
      }
      if (dailyHas("space")) {
        items.push({ key: "space", label: t("settings.usage.scope.space"), swatch: "space" });
      }
      if (dailyHas("personal")) {
        items.push({
          key: "personal",
          label: t("settings.usage.scope.personal"),
          swatch: "personal",
        });
      }
    }
    if (showCompute() && !props.isLocalDeployment && dailyHas("compute")) {
      items.push({
        key: "compute",
        label: t("settings.usage.kind.compute"),
        swatch: "compute",
      });
    }
    return items;
  };

  const dayAmount = (point: UsageSummaryResult["daily"][number]): string => {
    if (runtimeOnly()) return formatComputeDuration(point.compute_seconds ?? 0);
    if (!showModel()) return formatMicroUsd(point.compute_cost_micro_usd ?? 0);
    return formatCostCoverage(point.cost_micro_usd, point.unpriced_calls, point.calls);
  };

  const daySources = (
    point: UsageSummaryResult["daily"][number],
  ): { key: string; label: string; amount: string }[] => {
    const rows: { key: string; label: string; amount: string }[] = [];
    if (showModel()) {
      if (point.deployment_cost_micro_usd > 0) {
        rows.push({
          key: "deployment",
          label: t("settings.usage.scope.deployment"),
          amount: formatMicroUsd(point.deployment_cost_micro_usd),
        });
      }
      if (point.space_cost_micro_usd > 0) {
        rows.push({
          key: "space",
          label: t("settings.usage.scope.space"),
          amount: formatMicroUsd(point.space_cost_micro_usd),
        });
      }
      if (point.personal_cost_micro_usd > 0) {
        rows.push({
          key: "personal",
          label: t("settings.usage.scope.personal"),
          amount: formatMicroUsd(point.personal_cost_micro_usd),
        });
      }
    }
    if (showCompute() && !props.isLocalDeployment && (point.compute_cost_micro_usd ?? 0) > 0) {
      rows.push({
        key: "compute",
        label: t("settings.usage.source.compute"),
        amount: formatMicroUsd(point.compute_cost_micro_usd ?? 0),
      });
    }
    return rows;
  };

  const multiSourceDay = (point: UsageSummaryResult["daily"][number]): boolean =>
    daySources(point).length > 1;

  // The bar's title is a pointer extra only: a day with several paid sources
  // expands to name each amount.
  const dailyTooltip = (point: UsageSummaryResult["daily"][number]): string => {
    if (runtimeOnly()) {
      return `${point.day}: ${formatComputeDuration(point.compute_seconds ?? 0)}`;
    }
    if (!showModel()) {
      return t("settings.usage.daily.computeTooltip", {
        day: point.day,
        computers: formatMicroUsd(point.compute_cost_micro_usd ?? 0),
        runtime: formatComputeDuration(point.compute_seconds ?? 0),
      });
    }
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

  const peakLabel = (): string | null => {
    if (runtimeOnly() || visibleDays().length < 2) return null;
    let peak: UsageSummaryResult["daily"][number] | null = null;
    for (const point of visibleDays()) {
      if (peak == null || point.cost_micro_usd > peak.cost_micro_usd) peak = point;
    }
    if (peak == null || peak.cost_micro_usd <= 0) return null;
    return t("settings.usage.daily.peak", {
      amount: formatCostCoverage(peak.cost_micro_usd, peak.unpriced_calls, peak.calls),
    });
  };

  const chartDay = (day: string): string => (showYear() ? day : day.slice(5));
  // A free or unpriced call still counts as activity; the dollar total alone
  // cannot distinguish those from a period with no records.
  const empty = (summary: UsageSummaryResult) =>
    summary.call_count === 0 &&
    summary.run_count === 0 &&
    !summary.compute_seconds &&
    !summary.compute_sessions &&
    !summary.total_cost_micro_usd &&
    summary.daily.length === 0 &&
    activeRows() === 0;

  return (
    <Show when={props.shown}>
      <section
        class="settings-section personal-usage"
        aria-busy={props.status === "loading" ? "true" : undefined}
      >
        <h2 class="settings-section__title">{t("settings.usage.title")}</h2>
        <UsagePeriodPicker
          period={props.period}
          disabled={props.status === "loading"}
          onPeriod={props.onPeriod}
        />

        <Show when={showKindFilter()}>
          <SegmentedControl<UsageKind>
            class="usage-kinds"
            label={t("settings.usage.kindFilter")}
            value={props.kind}
            disabled={props.status === "loading"}
            items={USAGE_KINDS.map((kind) => ({
              value: kind,
              label: t(kindLabel(kind)),
            }))}
            onChange={(kind) => void props.onKind(kind)}
          />
        </Show>

        <Show when={props.status === "error"}>
          <div class="usage-status" role="alert">
            <Icon name="alert" size="sm" />
            <span>{t("settings.read.error")}</span>
            <button class="btn btn--quiet" type="button" onClick={() => void props.onRefresh()}>
              {t("common.retry")}
            </button>
          </div>
        </Show>

        <Show when={props.status === "loading" && current() == null}>
          <p class="rows__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>

        <Show when={current()}>
          {(summary) => (
            <>
              <Show when={empty(summary())}>
                <p class="rows__empty">{t("settings.usage.daily.empty")}</p>
                <Show when={showModel() && props.onOpenPersonalModels}>
                  <button
                    class="usage-source__link"
                    type="button"
                    onClick={() => props.onOpenPersonalModels?.()}
                  >
                    {t("settings.usage.source.manageModels")}
                    <Icon name="chevron-right" size="sm" />
                  </button>
                </Show>
              </Show>
              <Show when={!empty(summary()) && showBill()}>
                <div class="usage-bill">
                  <div class="usage-bill__total">
                    <span class="usage-bill__label">{t("settings.usage.summary.total")}</span>
                    <span class="usage-bill__value">{totalAmount()}</span>
                    <Show when={showModel() && summary().cache_savings_micro_usd > 0}>
                      <span class="usage-bill__savings">
                        {t("settings.usage.kpi.cacheSavings")}{" "}
                        {formatMicroUsd(summary().cache_savings_micro_usd)}
                      </span>
                    </Show>
                  </div>
                  <dl class="usage-sources">
                    <For each={sourceRows()}>
                      {(row) => (
                        <div class="usage-source">
                          <dt class="usage-source__label">
                            <Show
                              when={row.key === "personal" && props.onOpenPersonalModels}
                              fallback={<span>{row.label}</span>}
                            >
                              <button
                                class="usage-source__link"
                                type="button"
                                aria-label={t("settings.usage.source.manageModels")}
                                onClick={() => props.onOpenPersonalModels?.()}
                              >
                                {row.label}
                                <Icon name="chevron-right" size="sm" />
                              </button>
                            </Show>
                          </dt>
                          <dd class="usage-source__amount">{row.amount}</dd>
                        </div>
                      )}
                    </For>
                  </dl>
                </div>
              </Show>

              <Show when={showModel() && summary().unpriced_calls > 0}>
                <p class="usage-note">
                  {t("settings.usage.unpricedNote", { count: String(summary().unpriced_calls) })}
                </p>
              </Show>

              <Show when={summary().my_quota}>
                {(quota) => (
                  <div class="usage-quota">
                    <div class="usage-quota__head">
                      <span class="usage-quota__label">{t("settings.usage.quota.limitLabel")}</span>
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
                      <div class="usage-quota__meter" aria-hidden="true">
                        <div
                          class={`usage-quota__fill${quota().exhausted ? " usage-quota__fill--danger" : ""}`}
                          style={{ width: `${quotaPct()}%` }}
                        />
                      </div>
                    </Show>
                    <Show when={quota().exhausted}>
                      <p class="usage-note usage-note--danger">
                        {t("settings.usage.quota.exhausted")}
                      </p>
                    </Show>
                  </div>
                )}
              </Show>

              <Show when={summary().deployment_credit}>
                {(credit) => (
                  <div class="usage-credit">
                    <div class="usage-credit__head">
                      <span class="usage-credit__label">
                        {t("settings.spaceUsage.credit.title")}
                      </span>
                      <span class="usage-credit__meta">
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
                    <div class="usage-credit__meter" aria-hidden="true">
                      <div
                        class={`usage-credit__fill${credit().exhausted ? " usage-credit__fill--danger" : ""}`}
                        style={{ width: `${creditPct()}%` }}
                      />
                    </div>
                    <Show when={showModel() && showCompute() && !props.isLocalDeployment}>
                      <p class="usage-note">
                        {t("settings.spaceUsage.credit.split", {
                          models: formatMicroUsd(credit().model_spent_micro_usd ?? 0),
                          computers: formatMicroUsd(credit().compute_spent_micro_usd ?? 0),
                        })}
                      </p>
                    </Show>
                    <Show when={credit().global_paused}>
                      <p class="usage-note usage-note--danger">
                        {t("settings.models.deployment.paused")}
                      </p>
                    </Show>
                    <Show when={!credit().global_paused && credit().suspended}>
                      <p class="usage-note usage-note--danger">
                        {t("settings.models.deployment.suspended")}
                      </p>
                    </Show>
                    <Show
                      when={credit().exhausted && !credit().global_paused && !credit().suspended}
                    >
                      <p class="usage-note usage-note--danger">
                        {t("settings.usage.credit.exhausted")}
                      </p>
                    </Show>
                  </div>
                )}
              </Show>

              <Show when={!empty(summary()) && stripItems().length > 0}>
                <dl
                  class={`usage-strip${
                    stripItems().length === 4
                      ? " usage-strip--four"
                      : stripItems().length === 1
                        ? " usage-strip--one"
                        : ""
                  }`}
                >
                  <For each={stripItems()}>
                    {(item) => (
                      <div class="usage-strip__item">
                        <dt class="usage-strip__label">{item.label}</dt>
                        <dd class="usage-strip__value">{item.value}</dd>
                        <Show when={item.sub}>
                          <span class="usage-strip__sub">{item.sub}</span>
                        </Show>
                      </div>
                    )}
                  </For>
                </dl>
              </Show>

              <Show
                when={showCompute() && !props.isLocalDeployment && summary().hosted_compute_paused}
              >
                <p class="usage-note usage-note--danger">{t("settings.usage.compute.paused")}</p>
              </Show>

              <Show
                when={
                  showCompute() &&
                  !props.isLocalDeployment &&
                  summary().compute_rate_micro_usd_per_hour > 0
                }
              >
                <p class="usage-note">
                  {t("settings.usage.compute.rate", {
                    rate: formatHourlyRate(summary().compute_rate_micro_usd_per_hour),
                  })}
                </p>
              </Show>

              <Show when={activeRows() > 0}>
                <div class="usage-detail">
                  <div class="usage-detail__head">
                    <h3 class="usage-detail__title">{t("settings.usage.detail.title")}</h3>
                    <Show when={dimensionValues().length > 1}>
                      <SegmentedControl<Dimension>
                        class="usage-detail__switch"
                        label={t("settings.usage.detail.dimension")}
                        value={activeDimension()}
                        disabled={props.status === "loading"}
                        items={DIMENSION_ORDER.filter((value) =>
                          dimensionValues().includes(value),
                        ).map((value) => ({
                          value,
                          label: t(DIMENSION_LABEL[value]),
                        }))}
                        onChange={(value) => setDimension(value)}
                      />
                    </Show>
                  </div>
                  <Show when={activeDimension() === "model"}>
                    <table class="usage-ledger usage-ledger--model">
                      <caption class="sr-only">{t("settings.usage.byModel.title")}</caption>
                      <thead>
                        <tr>
                          <th scope="col">{t("settings.usage.col.model")}</th>
                          <th scope="col">{t("settings.usage.col.provider")}</th>
                          <th scope="col" class="usage-ledger__num">
                            {t("settings.usage.col.calls")}
                          </th>
                          <th scope="col" class="usage-ledger__num">
                            {t("settings.usage.col.tokens")}
                          </th>
                          <th scope="col" class="usage-ledger__num">
                            {t("settings.usage.col.estimatedCost")}
                          </th>
                        </tr>
                      </thead>
                      <tbody>
                        <For each={summary().by_model}>
                          {(row) => (
                            <tr>
                              <td class="mono usage-ledger__name">{row.model_name}</td>
                              <td class="usage-ledger__provider">
                                <span>{t(scopeLabel(row.provider_scope))}</span>
                                <Show
                                  when={
                                    duplicateModelNames().has(row.model_name) &&
                                    row.provider_name &&
                                    row.provider_name !== t(scopeLabel(row.provider_scope))
                                  }
                                >
                                  <span class="usage-ledger__provider-name">
                                    {row.provider_name}
                                  </span>
                                </Show>
                              </td>
                              <td class="usage-ledger__num">{row.calls.toLocaleString()}</td>
                              <td class="usage-ledger__num">
                                {totalTokens(row.usage).toLocaleString()}
                              </td>
                              <td class="usage-ledger__num usage-ledger__cost">
                                {formatCostCoverage(
                                  row.cost_micro_usd,
                                  row.unpriced_calls,
                                  row.calls,
                                )}
                                <Show when={row.unpriced_calls > 0}>
                                  <span class="usage-ledger__unpriced">
                                    {t("usage.cost.unpriced", { count: row.unpriced_calls })}
                                  </span>
                                </Show>
                              </td>
                              <td class="usage-ledger__meta">{modelMeta(row)}</td>
                            </tr>
                          )}
                        </For>
                      </tbody>
                    </table>
                  </Show>

                  <Show when={activeDimension() === "bot"}>
                    <table class="usage-ledger usage-ledger--bot">
                      <caption class="sr-only">{t("settings.usage.byBot.title")}</caption>
                      <thead>
                        <tr>
                          <th scope="col">{t("settings.usage.col.bot")}</th>
                          <th scope="col" class="usage-ledger__num">
                            {t("settings.usage.col.runs")}
                          </th>
                          <th scope="col" class="usage-ledger__num">
                            {t("settings.usage.col.calls")}
                          </th>
                          <th scope="col" class="usage-ledger__num">
                            {t("settings.usage.col.tokens")}
                          </th>
                          <th scope="col" class="usage-ledger__num">
                            {t("settings.usage.col.estimatedCost")}
                          </th>
                        </tr>
                      </thead>
                      <tbody>
                        <For each={summary().by_bot}>
                          {(row) => (
                            <tr>
                              <td class="usage-ledger__name">
                                {row.deleted
                                  ? t("settings.usage.deletedBot", { name: row.bot_name })
                                  : row.bot_name}
                              </td>
                              <td class="usage-ledger__num">{row.runs.toLocaleString()}</td>
                              <td class="usage-ledger__num">{row.calls.toLocaleString()}</td>
                              <td class="usage-ledger__num">
                                {totalTokens(row.usage).toLocaleString()}
                              </td>
                              <td class="usage-ledger__num usage-ledger__cost">
                                {formatCostCoverage(
                                  row.cost_micro_usd,
                                  row.unpriced_calls,
                                  row.calls,
                                )}
                                <Show when={row.unpriced_calls > 0}>
                                  <span class="usage-ledger__unpriced">
                                    {t("usage.cost.unpriced", { count: row.unpriced_calls })}
                                  </span>
                                </Show>
                              </td>
                              <td class="usage-ledger__meta">
                                {[
                                  runsLabel(row.runs),
                                  callsLabel(row.calls),
                                  tokenCount(totalTokens(row.usage)),
                                  ...(row.unpriced_calls > 0
                                    ? [t("usage.cost.unpriced", { count: row.unpriced_calls })]
                                    : []),
                                ].join(" · ")}
                              </td>
                            </tr>
                          )}
                        </For>
                      </tbody>
                    </table>
                  </Show>

                  <Show when={activeDimension() === "origin"}>
                    <table class="usage-ledger usage-ledger--origin">
                      <caption class="sr-only">{t("settings.usage.byOrigin.title")}</caption>
                      <thead>
                        <tr>
                          <th scope="col">{t("settings.usage.col.scope")}</th>
                          <th scope="col" class="usage-ledger__num">
                            {t("settings.usage.col.calls")}
                          </th>
                          <th scope="col" class="usage-ledger__num">
                            {t("settings.usage.col.tokens")}
                          </th>
                          <th scope="col" class="usage-ledger__num">
                            {t("settings.usage.col.estimatedCost")}
                          </th>
                        </tr>
                      </thead>
                      <tbody>
                        <For each={summary().by_origin}>
                          {(row) => (
                            <tr>
                              <td class="usage-ledger__name">{t(originLabel(row.kind))}</td>
                              <td class="usage-ledger__num">{row.calls.toLocaleString()}</td>
                              <td class="usage-ledger__num">
                                {totalTokens(row.usage).toLocaleString()}
                              </td>
                              <td class="usage-ledger__num usage-ledger__cost">
                                {formatCostCoverage(
                                  row.cost_micro_usd,
                                  row.unpriced_calls,
                                  row.calls,
                                )}
                                <Show when={row.unpriced_calls > 0}>
                                  <span class="usage-ledger__unpriced">
                                    {t("usage.cost.unpriced", { count: row.unpriced_calls })}
                                  </span>
                                </Show>
                              </td>
                              <td class="usage-ledger__meta">
                                {[
                                  callsLabel(row.calls),
                                  tokenCount(totalTokens(row.usage)),
                                  ...(row.unpriced_calls > 0
                                    ? [t("usage.cost.unpriced", { count: row.unpriced_calls })]
                                    : []),
                                ].join(" · ")}
                              </td>
                            </tr>
                          )}
                        </For>
                      </tbody>
                    </table>
                  </Show>

                  <Show when={activeDimension() === "computer"}>
                    <table
                      class={`usage-ledger usage-ledger--computer${
                        props.isLocalDeployment ? " usage-ledger--computer-local" : ""
                      }`}
                    >
                      <caption class="sr-only">{t("settings.usage.byComputer.title")}</caption>
                      <thead>
                        <tr>
                          <th scope="col">{t("settings.usage.col.computer")}</th>
                          <th scope="col" class="usage-ledger__num">
                            {t("settings.usage.col.runtime")}
                          </th>
                          <th scope="col" class="usage-ledger__num">
                            {t("settings.usage.col.sessions")}
                          </th>
                          <Show when={!props.isLocalDeployment}>
                            <th scope="col" class="usage-ledger__num">
                              {t("settings.usage.col.estimatedCost")}
                            </th>
                          </Show>
                        </tr>
                      </thead>
                      <tbody>
                        <For each={summary().by_computer ?? []}>
                          {(row) => (
                            <tr>
                              <td class="usage-ledger__name">
                                {row.deleted
                                  ? t("settings.usage.deletedComputer", {
                                      name: row.computer_name,
                                    })
                                  : row.is_default
                                    ? t("computer.space")
                                    : row.computer_name}
                              </td>
                              <td class="usage-ledger__num">
                                {formatComputeDuration(row.seconds)}
                              </td>
                              <td class="usage-ledger__num">{row.sessions.toLocaleString()}</td>
                              <Show when={!props.isLocalDeployment}>
                                <td class="usage-ledger__num usage-ledger__cost">
                                  {formatMicroUsd(row.cost_micro_usd)}
                                </td>
                              </Show>
                              <td class="usage-ledger__meta">
                                {[
                                  formatComputeDuration(row.seconds),
                                  sessionsLabel(row.sessions),
                                ].join(" · ")}
                              </td>
                            </tr>
                          )}
                        </For>
                      </tbody>
                    </table>
                  </Show>
                </div>
              </Show>

              <Show when={visibleDays().length > 0}>
                <div class="usage-daily">
                  <div class="usage-daily__head">
                    <h3 class="usage-daily__title">
                      {t(
                        runtimeOnly()
                          ? "settings.usage.daily.runtimeTitle"
                          : "settings.usage.daily.title",
                      )}
                    </h3>
                    <Show when={peakLabel()}>
                      {(peak) => <span class="usage-daily__meta">{peak()}</span>}
                    </Show>
                  </div>

                  <Show when={singleDay()}>
                    {(point) => (
                      <Show
                        when={multiSourceDay(point())}
                        fallback={
                          <div class="usage-daily__single">
                            <span class="usage-daily__single-day">
                              {dayText(point().day, showYear())}
                            </span>
                            <span class="usage-daily__single-value">{dayAmount(point())}</span>
                          </div>
                        }
                      >
                        <details class="usage-daily__item">
                          <summary class="usage-daily__single">
                            <span class="usage-daily__single-day">
                              {dayText(point().day, showYear())}
                            </span>
                            <span class="usage-daily__single-value">
                              {dayAmount(point())}
                              <Icon name="chevron-down" size="sm" class="usage-daily__disclosure" />
                            </span>
                            <span class="sr-only">{t("settings.usage.daily.showBreakdown")}</span>
                          </summary>
                          <dl class="usage-daily__split">
                            <For each={daySources(point())}>
                              {(source) => (
                                <div class="usage-daily__split-row">
                                  <dt>{source.label}</dt>
                                  <dd>{source.amount}</dd>
                                </div>
                              )}
                            </For>
                          </dl>
                        </details>
                      </Show>
                    )}
                  </Show>

                  <Show when={visibleDays().length > 1}>
                    <Show when={legendItems().length > 0}>
                      <div class="usage-daily__legend">
                        <For each={legendItems()}>
                          {(item) => (
                            <span class="usage-daily__legend-item">
                              <span
                                class={`usage-daily__swatch usage-daily__swatch--${item.swatch}`}
                              />
                              {item.label}
                            </span>
                          )}
                        </For>
                      </div>
                    </Show>
                    <ul
                      class={`usage-daily__rows${showYear() ? " usage-daily__rows--year" : ""}`}
                      aria-label={t("settings.usage.daily.title")}
                    >
                      <For each={visibleDays()}>
                        {(point) => {
                          const content = (
                            <>
                              <span class="usage-daily__day">{chartDay(point.day)}</span>
                              <Show when={!runtimeOnly()}>
                                <span class="usage-daily__track" title={dailyTooltip(point)}>
                                  <Show when={showModel() && point.deployment_cost_micro_usd > 0}>
                                    <span
                                      class="usage-daily__seg usage-daily__seg--deployment"
                                      style={{
                                        width: `${segmentPct(point.deployment_cost_micro_usd)}%`,
                                      }}
                                    />
                                  </Show>
                                  <Show when={showModel() && point.space_cost_micro_usd > 0}>
                                    <span
                                      class="usage-daily__seg usage-daily__seg--space"
                                      style={{
                                        width: `${segmentPct(point.space_cost_micro_usd)}%`,
                                      }}
                                    />
                                  </Show>
                                  <Show when={showModel() && point.personal_cost_micro_usd > 0}>
                                    <span
                                      class="usage-daily__seg usage-daily__seg--personal"
                                      style={{
                                        width: `${segmentPct(point.personal_cost_micro_usd)}%`,
                                      }}
                                    />
                                  </Show>
                                  <Show
                                    when={
                                      showCompute() &&
                                      !props.isLocalDeployment &&
                                      (point.compute_cost_micro_usd ?? 0) > 0
                                    }
                                  >
                                    <span
                                      class="usage-daily__seg usage-daily__seg--compute"
                                      style={{
                                        width: `${segmentPct(point.compute_cost_micro_usd ?? 0)}%`,
                                      }}
                                    />
                                  </Show>
                                </span>
                              </Show>
                              <span class="usage-daily__val">
                                {dayAmount(point)}
                                <Show when={multiSourceDay(point)}>
                                  <Icon
                                    name="chevron-down"
                                    size="sm"
                                    class="usage-daily__disclosure"
                                  />
                                </Show>
                              </span>
                            </>
                          );
                          return (
                            <Show
                              when={multiSourceDay(point)}
                              fallback={
                                <li
                                  class={`usage-daily__row${runtimeOnly() ? " usage-daily__row--runtime" : ""}`}
                                >
                                  {content}
                                </li>
                              }
                            >
                              <li>
                                <details class="usage-daily__item">
                                  <summary
                                    class={`usage-daily__row${runtimeOnly() ? " usage-daily__row--runtime" : ""}`}
                                  >
                                    {content}
                                    <span class="sr-only">
                                      {t("settings.usage.daily.showBreakdown")}
                                    </span>
                                  </summary>
                                  <dl class="usage-daily__split">
                                    <For each={daySources(point)}>
                                      {(source) => (
                                        <div class="usage-daily__split-row">
                                          <dt>{source.label}</dt>
                                          <dd>{source.amount}</dd>
                                        </div>
                                      )}
                                    </For>
                                  </dl>
                                </details>
                              </li>
                            </Show>
                          );
                        }}
                      </For>
                    </ul>
                  </Show>

                  <Show when={dailyOverflow()}>
                    <div class="usage-daily__footer">
                      <p class="usage-daily__window">
                        {t("settings.usage.daily.window", {
                          shown: String(visibleDays().length),
                          total: String(daily().length),
                        })}
                      </p>
                      <button
                        class="btn btn--quiet"
                        type="button"
                        onClick={() => {
                          setVisibleCount((count) => Math.min(daily().length, count + DAILY_STEP));
                        }}
                      >
                        {t(
                          earlierCount() === 1
                            ? "settings.usage.daily.showEarlier.one"
                            : "settings.usage.daily.showEarlier",
                          { count: earlierCount() },
                        )}
                      </button>
                    </div>
                  </Show>
                </div>
              </Show>
            </>
          )}
        </Show>
      </section>
    </Show>
  );
}
