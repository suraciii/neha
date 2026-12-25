import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type { UsagePeriod, UsageSummaryResult } from "@/shared/api";
import { locale, type MessageKey, t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import {
  formatComputeDuration,
  formatCostCoverage,
  formatCredits,
  formatCreditsHourlyRate,
  formatCreditsRemaining,
  formatHourlyRate,
  formatMicroUsd,
  formatMixedCost,
  hasUsage,
  scopeCoverage,
  USAGE_KINDS,
  type UsageKind,
  usageEntityNames,
} from "@/shared/lib/usage";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CreditSupportLink from "@/shared/ui/CreditSupportLink";
import Disclosure from "@/shared/ui/Disclosure";
import EmptyState from "@/shared/ui/EmptyState";
import Icon from "@/shared/ui/Icon";
import Meter from "@/shared/ui/Meter";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import Tooltip from "@/shared/ui/Tooltip";
import type { SettingsReadStatus } from "../../model/store";
import type { SettingsSectionHead } from "../SettingsDialog";
import UsageBill, { type UsageBillFact, type UsageBillSource } from "./UsageBill";
import UsageLedger, { type UsageLedgerRow } from "./UsageLedger";
import UsagePeriodPicker from "./UsagePeriodPicker";
import type { UsageModelPrice } from "./usagePrice";
import { computerUsageRows, modelUsageRows } from "./usageRows";
import "./UsageSection.css";

type ProviderScope = UsageSummaryResult["by_model"][number]["provider_scope"];
type Dimension = "bot" | "model" | "origin" | "computer";

const DIMENSION_ORDER: Dimension[] = ["bot", "model", "origin", "computer"];
const DIMENSION_LABEL: Record<Dimension, MessageKey> = {
  bot: "settings.usage.byBot.title",
  model: "settings.usage.byModel.title",
  origin: "settings.usage.byOrigin.title",
  computer: "settings.usage.byComputer.title",
};

// A whole-history trend starts bounded so one busy year cannot become a mile of
// bars; the reader chooses when earlier records appear.
const DAILY_STEP = 30;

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

export default function UsageSection(props: {
  shown: boolean;
  /** A personal Local Space names its one-person usage simply Usage. */
  soloLocal?: boolean;
  /** Declares the period control in the Settings head instead of the pane. */
  onHead?: (head: SettingsSectionHead | null) => void;
  period: UsagePeriod;
  /** Which usage family the read aggregates: Models, Computers, or both. */
  kind: UsageKind;
  summary: UsageSummaryResult | null;
  status: SettingsReadStatus;
  /** Whether this Space runs worker-backed Hosted Computers. */
  computeSupported: boolean;
  /** Whether the reader administers the Space and may request Operator credit. */
  admin: boolean;
  /** A Local Deployment bills no Hosted Compute, so no rate or cost is shown. */
  isLocalDeployment?: boolean;
  /** Opens the existing Personal Models section when the Member may use it. */
  onOpenPersonalModels?: () => void;
  /** Console `/console/billing` address on a Hosted Deployment, when available. */
  billingUrl?: string | null;
  modelPrice?: UsageModelPrice;
  onPeriod: (period: UsagePeriod) => Promise<void>;
  onKind: (kind: UsageKind) => Promise<void>;
  onRefresh: () => Promise<void>;
}) {
  const [dimension, setDimension] = createSignal<Dimension>("bot");
  const head = createMemo<SettingsSectionHead | null>(() =>
    props.onHead && props.shown
      ? {
          action: (
            <UsagePeriodPicker
              period={props.period}
              disabled={props.status === "loading"}
              onPeriod={props.onPeriod}
            />
          ),
        }
      : null,
  );
  createEffect(
    () => (props.shown ? head() : null),
    (value) => {
      props.onHead?.(value);
    },
  );
  createEffect(
    () => props.onHead,
    (onHead) => (onHead ? () => onHead(null) : undefined),
  );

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
    if (props.kind === "compute") return true;
    if (props.computeSupported) return true;
    const summary = current();
    if (summary == null) return false;
    return (
      (summary.compute_cost_micro_usd ?? 0) > 0 ||
      (summary.compute_seconds ?? 0) > 0 ||
      (summary.compute_sessions ?? 0) > 0
    );
  };
  // The family choice only earns a control when a second family exists, and it
  // stays reachable whenever a non-default family is already chosen.
  const showKindFilter = () => props.kind !== "all" || hasCompute();
  const showModel = () => props.kind !== "compute";
  const showCompute = () => hasCompute() && props.kind !== "model";

  const dimensionValues = (): Dimension[] => {
    if (props.kind === "compute") return ["computer"];
    const summary = current();
    const values: Dimension[] = [];
    if ((summary?.by_bot.length ?? 0) > 0) values.push("bot");
    if (showModel() && (summary?.by_model.length ?? 0) > 0) values.push("model");
    if (showModel() && (summary?.by_origin.length ?? 0) > 0) values.push("origin");
    if (showCompute() && (summary?.by_computer?.length ?? 0) > 0) values.push("computer");
    // An empty read still needs one panel to carry its empty state.
    return values.length > 0 ? values : ["bot"];
  };

  // When a new read has no rows for the chosen dimension, show the first one
  // that does answer; the stored choice catches up and returns if the dimension
  // comes back.
  const activeDimension = (): Dimension => {
    if (props.kind === "compute") return "computer";
    const values = dimensionValues();
    return values.includes(dimension()) ? dimension() : (values[0] ?? "bot");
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
      if (!values.includes(selected)) setDimension(values[0] ?? "bot");
    },
  );

  // A Local Deployment with only Hosted Compute has no model usage to price.
  // Its bill reads the billed runtime, never a free $0.00 or an empty source.
  const localRuntimeOnly = (): boolean => {
    const summary = current();
    return (
      props.isLocalDeployment === true &&
      showCompute() &&
      summary != null &&
      summary.call_count === 0 &&
      (summary.by_model?.length ?? 0) === 0 &&
      (summary.compute_seconds ?? 0) > 0
    );
  };
  const showBill = () =>
    localRuntimeOnly() || showModel() || (showCompute() && !props.isLocalDeployment);

  const usesCredits = () =>
    current()?.compute_billed_in_credits ?? current()?.deployment_credit != null;

  const deploymentOnlyModels = () => {
    const summary = current();
    if (summary == null || summary.by_model.length === 0) return false;
    return (
      summary.space_owned_cost_micro_usd === 0 &&
      summary.personal_cost_micro_usd === 0 &&
      summary.by_model.every((row) => row.provider_scope === "deployment")
    );
  };

  const sourceAmount = (scope: ProviderScope, cost: number): string => {
    if (scope === "deployment") return formatCredits(cost);
    const summary = current();
    if (summary == null) return formatMicroUsd(cost);
    const stats = scopeCoverage(summary, scope);
    return formatCostCoverage(cost, stats.unpriced, stats.calls);
  };

  const totalAmount = (): string => {
    const summary = current();
    if (summary == null) return "";
    if (!showModel()) {
      return usesCredits()
        ? formatCredits(summary.compute_cost_micro_usd)
        : formatMicroUsd(summary.total_cost_micro_usd);
    }
    const hostedCredits =
      summary.deployment_cost_micro_usd +
      (usesCredits() && showCompute() ? summary.compute_cost_micro_usd : 0);
    const byokUsd =
      summary.space_owned_cost_micro_usd +
      summary.personal_cost_micro_usd +
      (!usesCredits() && showCompute() ? summary.compute_cost_micro_usd : 0);
    if (hostedCredits > 0 || usesCredits() || deploymentOnlyModels()) {
      const space = scopeCoverage(summary, "space");
      const personal = scopeCoverage(summary, "personal");
      return formatMixedCost(
        hostedCredits,
        byokUsd,
        space.unpriced + personal.unpriced,
        space.calls + personal.calls,
        (usesCredits() || deploymentOnlyModels()) &&
          summary.space_owned_cost_micro_usd === 0 &&
          summary.personal_cost_micro_usd === 0 &&
          space.calls + personal.calls === 0,
      );
    }
    return formatCostCoverage(
      summary.total_cost_micro_usd,
      summary.unpriced_calls,
      summary.call_count,
    );
  };

  // Only sources that answered in this period appear, so an unused provider
  // family never reads as a charge. A source that served only unpriced calls
  // still appears, because hiding it would make the total look accounted for
  // somewhere else.
  const sourceItems = (): UsageBillSource[] => {
    const summary = current();
    if (summary == null) return [];
    const items: UsageBillSource[] = [];
    if (showModel()) {
      const deployment = scopeCoverage(summary, "deployment");
      if (summary.deployment_cost_micro_usd > 0 || deployment.calls > 0) {
        items.push({
          key: "deployment",
          label: t("settings.usage.source.deploymentModels"),
          amount: sourceAmount("deployment", summary.deployment_cost_micro_usd),
        });
      }
      const space = scopeCoverage(summary, "space");
      if (summary.space_owned_cost_micro_usd > 0 || space.calls > 0) {
        items.push({
          key: "space",
          label: t("settings.usage.source.spaceModels"),
          amount: sourceAmount("space", summary.space_owned_cost_micro_usd),
        });
      }
      const personal = scopeCoverage(summary, "personal");
      if (summary.personal_cost_micro_usd > 0 || personal.calls > 0) {
        items.push({
          key: "personal",
          label: t("settings.usage.source.personalModels"),
          amount: sourceAmount("personal", summary.personal_cost_micro_usd),
          ...(props.onOpenPersonalModels
            ? {
                onClick: () => props.onOpenPersonalModels?.(),
                linkLabel: t("settings.usage.source.manageModels"),
              }
            : {}),
        });
      }
    }
    if (showCompute() && !props.isLocalDeployment) {
      if ((summary.compute_cost_micro_usd ?? 0) > 0 || (summary.compute_seconds ?? 0) > 0) {
        items.push({
          key: "compute",
          label: t("settings.usage.source.compute"),
          amount: usesCredits()
            ? formatCredits(summary.compute_cost_micro_usd)
            : formatMicroUsd(summary.compute_cost_micro_usd),
        });
      }
    }
    return items;
  };

  const runtimeAmount = (): string => {
    const summary = current();
    return summary ? formatComputeDuration(summary.compute_seconds) : "";
  };
  const billLabel = () =>
    localRuntimeOnly() ? t("settings.usage.kpi.compute") : t("settings.usage.summary.total");
  const billAmount = () => (localRuntimeOnly() ? runtimeAmount() : totalAmount());
  const billSources = (): UsageBillSource[] => {
    if (!localRuntimeOnly()) return sourceItems();
    return [
      {
        key: "compute",
        label: t("settings.usage.source.compute"),
        amount: runtimeAmount(),
      },
    ];
  };
  const billNote = (): string | undefined => {
    const summary = current();
    if (summary == null || !showModel() || summary.unpriced_calls === 0) return undefined;
    return t("settings.usage.unpricedNote", { count: String(summary.unpriced_calls) });
  };

  // Only the detailed breakdown lives behind the disclosure.
  const summaryFacts = (): UsageBillFact[] => {
    const summary = current();
    if (summary == null) return [];
    const facts: UsageBillFact[] = [
      { label: t("settings.usage.col.runs"), value: summary.run_count.toLocaleString() },
    ];
    if (showModel() && summary.cache_savings_micro_usd > 0) {
      const depSavings = summary.deployment_cache_savings_micro_usd ?? 0;
      const byokSavings = Math.max(0, summary.cache_savings_micro_usd - depSavings);
      facts.push({
        label: t("settings.usage.kpi.cacheSavings"),
        value:
          depSavings > 0
            ? formatMixedCost(depSavings, byokSavings, 0, 0, true)
            : formatMicroUsd(summary.cache_savings_micro_usd),
      });
    }
    if (showCompute()) {
      facts.push({
        label: t("settings.usage.kpi.compute"),
        value: `${formatComputeDuration(summary.compute_seconds)} · ${sessionsLabel(
          summary.compute_sessions,
        )}`,
      });
      if (!props.isLocalDeployment && summary.compute_rate_micro_usd_per_hour > 0) {
        facts.push({
          label: t("settings.usage.kpi.rate"),
          value: usesCredits()
            ? formatCreditsHourlyRate(summary.compute_rate_micro_usd_per_hour)
            : formatHourlyRate(summary.compute_rate_micro_usd_per_hour),
        });
      }
    }
    return facts;
  };

  // Two Bots may carry the same name; the shared naming keeps their rows apart
  // only when the names actually collide, so ordinary rows stay quiet.
  const botRows = createMemo((): UsageLedgerRow[] => {
    const rows = current()?.by_bot ?? [];
    const names = usageEntityNames(
      rows.map((row) => ({ id: row.bot_id ?? null, name: row.bot_name })),
    );
    return rows.map((row, index) => ({
      key: `bot:${row.bot_id ?? row.bot_name}:${index}`,
      name: row.deleted
        ? t("settings.usage.deletedBot", { name: names[index] ?? row.bot_name })
        : (names[index] ?? row.bot_name),
      amount: (() => {
        const dep = row.deployment_cost_micro_usd ?? 0;
        const byok = Math.max(0, row.cost_micro_usd - dep);
        if (dep > 0) {
          return formatMixedCost(
            dep,
            byok,
            row.unpriced_calls,
            byok === 0 && row.unpriced_calls > 0 ? row.unpriced_calls : row.calls,
            usesCredits() && byok === 0 && row.unpriced_calls === 0,
          );
        }
        if (deploymentOnlyModels() && row.cost_micro_usd === 0 && row.unpriced_calls === 0) {
          return formatCredits(0);
        }
        return formatCostCoverage(row.cost_micro_usd, row.unpriced_calls, row.calls);
      })(),
      facts: [
        { label: t("settings.usage.col.runs"), value: row.runs.toLocaleString() },
        { label: t("settings.usage.col.calls"), value: row.calls.toLocaleString() },
        ...(row.unpriced_calls > 0
          ? [
              {
                label: t("settings.usage.detail.unpriced"),
                value: row.unpriced_calls.toLocaleString(),
              },
            ]
          : []),
      ],
      usage: row.usage,
    }));
  });

  // Model rows keep one mapping shared with Space Usage.
  const modelRows = createMemo((): UsageLedgerRow[] => modelUsageRows(current()?.by_model ?? []));

  const originRows = createMemo((): UsageLedgerRow[] =>
    (current()?.by_origin ?? []).map((row, index) => ({
      key: `origin:${row.kind}:${index}`,
      name: t(originLabel(row.kind)),
      amount: (() => {
        const dep = row.deployment_cost_micro_usd ?? 0;
        const byok = Math.max(0, row.cost_micro_usd - dep);
        if (dep > 0) {
          return formatMixedCost(
            dep,
            byok,
            row.unpriced_calls,
            byok === 0 && row.unpriced_calls > 0 ? row.unpriced_calls : row.calls,
            usesCredits() && byok === 0 && row.unpriced_calls === 0,
          );
        }
        if (deploymentOnlyModels() && row.cost_micro_usd === 0 && row.unpriced_calls === 0) {
          return formatCredits(0);
        }
        return formatCostCoverage(row.cost_micro_usd, row.unpriced_calls, row.calls);
      })(),
      facts: [
        { label: t("settings.usage.col.calls"), value: row.calls.toLocaleString() },
        ...(row.unpriced_calls > 0
          ? [
              {
                label: t("settings.usage.detail.unpriced"),
                value: row.unpriced_calls.toLocaleString(),
              },
            ]
          : []),
      ],
      usage: row.usage,
    })),
  );

  // Computer rows keep one mapping shared with Space Usage.
  const computerRows = createMemo((): UsageLedgerRow[] =>
    computerUsageRows(current()?.by_computer ?? [], {
      local: props.isLocalDeployment === true,
      credits: usesCredits(),
    }),
  );

  const activeRows = (): UsageLedgerRow[] => {
    if (activeDimension() === "bot") return botRows();
    if (activeDimension() === "model") return modelRows();
    if (activeDimension() === "origin") return originRows();
    return computerRows();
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
  const runtimeOnly = () =>
    props.isLocalDeployment === true && (localRuntimeOnly() || !showModel());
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
    if (!showModel()) {
      return usesCredits()
        ? formatCredits(point.compute_cost_micro_usd ?? 0)
        : formatMicroUsd(point.compute_cost_micro_usd ?? 0);
    }
    const credits =
      point.deployment_cost_micro_usd +
      (usesCredits() && showCompute() ? (point.compute_cost_micro_usd ?? 0) : 0);
    const byok =
      point.space_cost_micro_usd +
      point.personal_cost_micro_usd +
      (!usesCredits() && showCompute() ? (point.compute_cost_micro_usd ?? 0) : 0);
    if (credits > 0 || usesCredits()) {
      return formatMixedCost(
        credits,
        byok,
        point.unpriced_calls,
        point.calls,
        usesCredits() && byok === 0,
      );
    }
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
          amount: formatCredits(point.deployment_cost_micro_usd),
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
        amount: usesCredits()
          ? formatCredits(point.compute_cost_micro_usd ?? 0)
          : formatMicroUsd(point.compute_cost_micro_usd ?? 0),
      });
    }
    // Pricing can be missing for any Model kind, so the day names only the
    // count that has no amount; it never guesses which source they came from.
    if (showModel() && point.unpriced_calls > 0) {
      rows.push({
        key: "unpriced",
        label: t("settings.usage.detail.unpriced"),
        amount: point.unpriced_calls.toLocaleString(),
      });
    }
    return rows;
  };

  const multiSourceDay = (point: UsageSummaryResult["daily"][number]): boolean =>
    daySources(point).length > 1 || (showModel() && point.unpriced_calls > 0);

  // The bar's tooltip is a pointer extra only: a day with several paid sources
  // expands to name each amount.
  const dailyTooltip = (point: UsageSummaryResult["daily"][number]): string => {
    if (runtimeOnly()) {
      return `${point.day}: ${formatComputeDuration(point.compute_seconds ?? 0)}`;
    }
    if (!showModel()) {
      return t("settings.usage.daily.computeTooltip", {
        day: point.day,
        computers: usesCredits()
          ? formatCredits(point.compute_cost_micro_usd ?? 0)
          : formatMicroUsd(point.compute_cost_micro_usd ?? 0),
        runtime: formatComputeDuration(point.compute_seconds ?? 0),
      });
    }
    const total = dayAmount(point);
    if (!showCompute() || props.isLocalDeployment) return `${point.day}: ${total}`;
    return t("settings.usage.daily.tooltip", {
      day: point.day,
      total,
      models:
        point.deployment_cost_micro_usd > 0
          ? formatMixedCost(
              point.deployment_cost_micro_usd,
              point.space_cost_micro_usd + point.personal_cost_micro_usd,
              point.unpriced_calls,
              point.calls,
              usesCredits(),
            )
          : formatCostCoverage(
              Math.max(0, point.cost_micro_usd - (point.compute_cost_micro_usd ?? 0)),
              point.unpriced_calls,
              point.calls,
            ),
      computers: usesCredits()
        ? formatCredits(point.compute_cost_micro_usd ?? 0)
        : formatMicroUsd(point.compute_cost_micro_usd ?? 0),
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
      amount: dayAmount(peak),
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
    activeRows().length === 0;

  const summaryTokenUsage = (): UsageSummaryResult["usage"] | null => {
    const usage = current()?.usage;
    return usage && hasUsage(usage) ? usage : null;
  };

  // The family scope filters the whole read, so it sits above the breakdown
  // dimension instead of becoming a second tab bar. While no answer matches the
  // chosen period it still renders, so a Compute-only state always has a way
  // back even when its read failed.
  const KindControl = () => (
    <Show when={showKindFilter()}>
      <SegmentedControl<UsageKind>
        class="usage-scope"
        label={t("settings.usage.kindFilter")}
        value={props.kind}
        disabled={props.status === "loading"}
        items={USAGE_KINDS.map((kind) => ({
          value: kind,
          label: t(kindLabel(kind)),
          disabled: kind === "compute" && !hasCompute(),
        }))}
        onChange={(kind) => void props.onKind(kind)}
      />
    </Show>
  );

  return (
    <Show when={props.shown}>
      <section
        class="settings-section personal-usage"
        aria-busy={props.status === "loading" ? "true" : undefined}
      >
        <h2 class="settings-section__title">
          {props.soloLocal ? t("settings.solo.usage") : t("settings.usage.title")}
        </h2>
        <Show when={!props.onHead}>
          <UsagePeriodPicker
            period={props.period}
            disabled={props.status === "loading"}
            onPeriod={props.onPeriod}
          />
        </Show>
        <p class="panel__note">{t("settings.usage.estimateNote")}</p>

        <Show when={props.status === "error"}>
          <Banner
            tone="error"
            retryLabel={t("common.retry")}
            onRetry={() => void props.onRefresh()}
          >
            {t("settings.read.error")}
          </Banner>
        </Show>

        <Show when={props.status === "loading" && current() == null}>
          <p class="rows__empty" role="status">
            {t("common.loading")}
          </p>
        </Show>

        <Show when={current() == null}>
          <KindControl />
        </Show>

        <Show when={current()}>
          {(summary) => (
            <>
              <Show when={empty(summary())}>
                <EmptyState
                  title={t("settings.usage.daily.empty")}
                  size="sm"
                  align="start"
                  action={
                    showModel() && props.onOpenPersonalModels ? (
                      <Button variant="link" onClick={() => props.onOpenPersonalModels?.()}>
                        {t("settings.usage.source.manageModels")}
                        <Icon name="chevron-right" size="sm" />
                      </Button>
                    ) : undefined
                  }
                />
              </Show>

              <Show when={!empty(summary()) && showBill()}>
                <UsageBill
                  label={billLabel()}
                  amount={billAmount()}
                  calls={showModel() ? summary().call_count : undefined}
                  onLocateUnpriced={
                    summary().by_model.some((row) => row.unpriced_calls > 0)
                      ? () => setDimension("model")
                      : undefined
                  }
                  sources={billSources()}
                  note={billNote()}
                  facts={summaryFacts()}
                  usage={summaryTokenUsage()}
                />
              </Show>

              <KindControl />

              <Show when={!empty(summary()) && activeRows().length > 0}>
                <div class="usage-breakdown">
                  <Show
                    when={dimensionValues().length > 1}
                    fallback={
                      <h3 class="usage-breakdown__title">
                        {t(DIMENSION_LABEL[activeDimension()])}
                      </h3>
                    }
                  >
                    <SegmentedControl<Dimension>
                      class="usage-breakdown__switch"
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
                  <UsageLedger
                    rows={activeRows()}
                    label={t(DIMENSION_LABEL[activeDimension()])}
                    modelPrice={props.modelPrice}
                  />
                </div>
              </Show>

              <Show
                when={showCompute() && !props.isLocalDeployment && summary().hosted_compute_paused}
              >
                <p class="usage-note usage-note--danger">{t("settings.usage.compute.paused")}</p>
              </Show>

              <Show when={summary().my_quota}>
                {(quota) => {
                  // Only single-Space Hosted deployments bill Hosted Compute
                  // against the Space monthly Member limit; multi-Space Hosted
                  // deployments bill Hosted Compute against Account credit, and
                  // Local deployments do not bill Compute.
                  const merged = () =>
                    showModel() &&
                    hasCompute() &&
                    !props.isLocalDeployment &&
                    summary().deployment_credit == null &&
                    props.billingUrl == null;
                  return (
                    <div class="usage-quota">
                      <div class="usage-quota__head">
                        <span class="usage-quota__label">
                          {t("settings.usage.quota.limitLabel")}
                        </span>
                        <span class="usage-quota__meta">
                          <Show
                            when={quota().limit_micro_usd != null}
                            fallback={t(
                              merged()
                                ? "settings.usage.quota.unlimitedMerged"
                                : "settings.usage.quota.unlimited",
                              { spent: formatMicroUsd(quota().spent_micro_usd) },
                            )}
                          >
                            {t(
                              merged()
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
                        <Meter
                          class="usage-quota__meter"
                          label={t("settings.usage.quota.limitLabel")}
                          value={quota().spent_micro_usd}
                          max={quota().limit_micro_usd ?? 0}
                          zeroMax="full"
                          tone={quota().exhausted ? "danger" : "accent"}
                          valueText={t(
                            merged()
                              ? "settings.usage.quota.progressMerged"
                              : "settings.usage.quota.progress",
                            {
                              spent: formatMicroUsd(quota().spent_micro_usd),
                              limit: formatMicroUsd(quota().limit_micro_usd ?? 0),
                              resets: dateTimeLabel(quota().resets_at),
                            },
                          )}
                        />
                      </Show>
                      <Show when={quota().exhausted}>
                        <p class="usage-note usage-note--danger">
                          {t("settings.usage.quota.exhausted")}
                        </p>
                      </Show>
                    </div>
                  );
                }}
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
                          remaining: formatCreditsRemaining(credit().remaining_micro_usd),
                        })}{" "}
                        ·{" "}
                        {t("settings.spaceUsage.credit.detail", {
                          spent: formatCredits(credit().spent_micro_usd),
                          granted: formatCredits(credit().granted_micro_usd),
                        })}
                      </span>
                    </div>
                    <Meter
                      class="usage-credit__meter"
                      label={t("settings.spaceUsage.credit.title")}
                      value={credit().spent_micro_usd}
                      max={credit().granted_micro_usd}
                      zeroMax="full"
                      tone={
                        credit().exhausted ? "danger" : credit().low_credit ? "warning" : "accent"
                      }
                      valueText={t("settings.spaceUsage.credit.detail", {
                        spent: formatCredits(credit().spent_micro_usd),
                        granted: formatCredits(credit().granted_micro_usd),
                      })}
                    />
                    <Show when={showModel() && showCompute() && !props.isLocalDeployment}>
                      <p class="usage-note">
                        {t("settings.spaceUsage.credit.split", {
                          models: formatCredits(credit().model_spent_micro_usd ?? 0),
                          computers: formatCredits(credit().compute_spent_micro_usd ?? 0),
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
                    <Show
                      when={
                        props.billingUrl ||
                        ((credit().exhausted || credit().low_credit) &&
                          credit().billing_support_url)
                      }
                    >
                      <div class="usage-credit__links">
                        <Show when={props.billingUrl}>
                          {(href) => (
                            <Button variant="link" size="sm" href={href()}>
                              {t("settings.spaceUsage.credit.manage")}
                            </Button>
                          )}
                        </Show>
                        <Show
                          when={
                            (credit().exhausted || credit().low_credit) &&
                            credit().billing_support_url
                          }
                        >
                          <CreditSupportLink
                            href={credit().billing_support_url ?? null}
                            label={t(
                              credit().suspended || credit().global_paused
                                ? "credit.contactOperator"
                                : "credit.requestMore",
                            )}
                          />
                        </Show>
                      </div>
                    </Show>
                  </div>
                )}
              </Show>

              <Show
                when={singleDay()}
                fallback={
                  <Show when={visibleDays().length > 1}>
                    <Disclosure
                      class="usage-daily"
                      summary={
                        <span class="usage-daily__head">
                          <span class="usage-daily__title">
                            {t(
                              runtimeOnly()
                                ? "settings.usage.daily.runtimeTitle"
                                : "settings.usage.daily.title",
                            )}
                          </span>
                          <Show when={peakLabel()}>
                            {(peak) => <span class="usage-daily__meta">{peak()}</span>}
                          </Show>
                        </span>
                      }
                    >
                      <div class="usage-daily__body">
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
                                    <Tooltip
                                      content={dailyTooltip(point)}
                                      class="usage-daily__track"
                                    >
                                      <Show
                                        when={showModel() && point.deployment_cost_micro_usd > 0}
                                      >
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
                                            width: `${segmentPct(
                                              point.compute_cost_micro_usd ?? 0,
                                            )}%`,
                                          }}
                                        />
                                      </Show>
                                    </Tooltip>
                                  </Show>
                                  <span class="usage-daily__val">{dayAmount(point)}</span>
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
                                    <Disclosure
                                      class="usage-daily__item"
                                      summary={
                                        <>
                                          <span
                                            class={`usage-daily__row${runtimeOnly() ? " usage-daily__row--runtime" : ""}`}
                                          >
                                            {content}
                                          </span>
                                          <span class="sr-only">
                                            {t("settings.usage.daily.showBreakdown")}
                                          </span>
                                        </>
                                      }
                                    >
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
                                    </Disclosure>
                                  </li>
                                </Show>
                              );
                            }}
                          </For>
                        </ul>
                        <Show when={dailyOverflow()}>
                          <div class="usage-daily__footer">
                            <p class="usage-daily__window">
                              {t("settings.usage.daily.window", {
                                shown: String(visibleDays().length),
                                total: String(daily().length),
                              })}
                            </p>
                            <Button
                              variant="quiet"
                              onClick={() => {
                                setVisibleCount((count) =>
                                  Math.min(daily().length, count + DAILY_STEP),
                                );
                              }}
                            >
                              {t(
                                earlierCount() === 1
                                  ? "settings.usage.daily.showEarlier.one"
                                  : "settings.usage.daily.showEarlier",
                                { count: earlierCount() },
                              )}
                            </Button>
                          </div>
                        </Show>
                      </div>
                    </Disclosure>
                  </Show>
                }
              >
                {(point) => (
                  <Show
                    when={multiSourceDay(point())}
                    fallback={
                      <div class="usage-daily usage-daily--single">
                        <div class="usage-daily__single">
                          <span class="usage-daily__single-day">
                            {dayText(point().day, showYear())}
                          </span>
                          <span class="usage-daily__single-value">{dayAmount(point())}</span>
                        </div>
                      </div>
                    }
                  >
                    <div class="usage-daily usage-daily--single">
                      <Disclosure
                        class="usage-daily__item"
                        summary={
                          <>
                            <span class="usage-daily__single">
                              <span class="usage-daily__single-day">
                                {dayText(point().day, showYear())}
                              </span>
                              <span class="usage-daily__single-value">{dayAmount(point())}</span>
                            </span>
                            <span class="sr-only">{t("settings.usage.daily.showBreakdown")}</span>
                          </>
                        }
                      >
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
                      </Disclosure>
                    </div>
                  </Show>
                )}
              </Show>
            </>
          )}
        </Show>
      </section>
    </Show>
  );
}
