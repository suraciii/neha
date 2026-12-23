import type { ModelPricing, Usage, UsageKindFilter, UsageSummaryResult } from "@/shared/api";
import { type Locale, locale, t } from "@/shared/i18n";
import { distinctName } from "@/shared/lib/computers";
import { safeProviderName } from "@/shared/lib/models";

export const MICRO_USD_PER_USD = 1_000_000;

// Display-only reference rate for Chinese readers. The billing ledger stays in
// micro-USD and the client never fetches a live rate: no currency switch exists.
export const USD_TO_CNY_RATE = 7.2;

// Which usage families a summary aggregates. The wire names them; this list
// fixes their display order.
export type UsageKind = UsageKindFilter;

export const USAGE_KINDS = ["all", "model", "compute"] as const satisfies readonly UsageKind[];

// The contract's order. Every Usage surface reads this list, so a counter cannot
// move between the Run's card and the Bot's totals without changing both.
export const USAGE_COUNTERS = [
  "uncached_input",
  "cache_read",
  "cache_write",
  "output",
  "reasoning",
] as const;

export type UsageCounter = (typeof USAGE_COUNTERS)[number];

// Usage arrives on record events as untyped JSON. A malformed value is no
// usage, rather than a row of invented zeroes.
export function usageFrom(value: unknown): Usage | null {
  if (typeof value !== "object" || value === null) return null;
  const row = value as Record<string, unknown>;
  if (!USAGE_COUNTERS.every((counter) => typeof row[counter] === "number")) return null;
  return {
    uncached_input: row.uncached_input as number,
    cache_read: row.cache_read as number,
    cache_write: row.cache_write as number,
    output: row.output as number,
    reasoning: row.reasoning as number,
    // A record written before web search existed carries no request count.
    web_search_requests:
      typeof row.web_search_requests === "number" && Number.isFinite(row.web_search_requests)
        ? row.web_search_requests
        : 0,
  };
}

// A Run with no reported Usage and a Run whose counters and web search request
// count are all zero both leave the Usage section out of its expanded card.
export function hasUsage(value: Usage | null | undefined): value is Usage {
  return (
    value != null &&
    (USAGE_COUNTERS.some((counter) => value[counter] !== 0) ||
      (value.web_search_requests ?? 0) !== 0)
  );
}

interface MoneyParts {
  /** A CNY reference estimate reads `约 ¥…`; a USD amount never carries `约`. */
  estimate: boolean;
  /** A chargeable amount below the displayed unit reads `<…` instead of zero. */
  bound: boolean;
  symbol: "$" | "¥";
  value: string;
}

function moneyParts(microUsd: number, language: Locale): MoneyParts {
  const safe = Number.isFinite(microUsd) && microUsd > 0 ? Math.round(microUsd) : 0;
  if (language === "zh-CN") {
    if (safe === 0) return { estimate: true, bound: false, symbol: "¥", value: "0.00" };
    const cny = (safe / MICRO_USD_PER_USD) * USD_TO_CNY_RATE;
    // Cent precision matches the dollar total; a positive amount below one fen
    // names its bound instead of rounding down to a free-looking `¥0.00`.
    if (cny < 0.01) return { estimate: false, bound: true, symbol: "¥", value: "0.01" };
    return { estimate: true, bound: false, symbol: "¥", value: cny.toFixed(2) };
  }
  if (safe === 0) return { estimate: false, bound: false, symbol: "$", value: "0.00" };
  if (safe < 100) return { estimate: false, bound: true, symbol: "$", value: "0.0001" };
  const usd = safe / MICRO_USD_PER_USD;
  if (safe < 10_000) return { estimate: false, bound: false, symbol: "$", value: usd.toFixed(4) };
  return { estimate: false, bound: false, symbol: "$", value: usd.toFixed(2) };
}

function moneyText(parts: MoneyParts, sign = ""): string {
  const body = `${parts.bound ? "<" : ""}${parts.symbol}${parts.value}`;
  // The estimate marker leads the whole phrase, including a signed delta:
  // `约 ¥0.00`, `约 +¥1.25`, `约 -¥1.25`, and a bound stays `+<¥0.01`.
  return parts.estimate ? `约 ${sign}${body}` : `${sign}${body}`;
}

/**
 * Formats non-negative micro-USD as `$X.XX` (or `$X.XXXX` for sub-cent amounts);
 * in Chinese, as the reference `约 ¥X.XX` estimate (or `<¥0.01` below one fen).
 */
export function formatMicroUsd(microUsd: number): string {
  return moneyText(moneyParts(microUsd, locale()));
}

/**
 * Formats a recorded cost together with its pricing coverage.
 *
 * Calls whose Model has no price contribute nothing to the total, so a plain
 * `$0.00` would claim the work was free. A fully unpriced group says Unknown;
 * a partly unpriced one carries the plus suffix and the caller shows the
 * unpriced count beside it.
 */
export function formatCostCoverage(microUsd: number, unpricedCalls: number, calls: number): string {
  if (calls > 0 && unpricedCalls > 0 && unpricedCalls >= calls && microUsd === 0) {
    return t("usage.cost.unknown");
  }
  if (unpricedCalls > 0) return `${formatMicroUsd(microUsd)}+`;
  return formatMicroUsd(microUsd);
}

// A missing price belongs to one provider scope, not to every line of the bill.
export function scopeCoverage(
  summary: UsageSummaryResult,
  scope: UsageSummaryResult["by_model"][number]["provider_scope"],
) {
  let calls = 0;
  let unpriced = 0;
  for (const row of summary.by_model) {
    if (row.provider_scope !== scope) continue;
    calls += row.calls;
    unpriced += row.unpriced_calls;
  }
  return { calls, unpriced };
}

/**
 * The Provider identifier a newer Space attaches to each Model row. Older
 * Spaces aggregate by the captured Provider name only and omit it, so every
 * reader treats this as optional rather than inventing a source.
 */
export function modelProviderId(row: UsageSummaryResult["by_model"][number]): string | null {
  const value = row.provider_id;
  return typeof value === "string" && value.trim() !== "" ? value.trim() : null;
}

type UsageIdentity = { id: string | null | undefined; name: string };

// Do not fabricate an identity for a withheld or historical id. If several
// such rows have the same label, number the rows, not the underlying records.
export function usageEntityNames(rows: readonly UsageIdentity[]): string[] {
  const peers = rows.map((row) => ({ ...row, id: row.id ?? "" }));
  const unnamed = new Map<string, typeof peers>();
  for (const row of peers) {
    if (row.id) continue;
    const group = unnamed.get(row.name) ?? [];
    group.push(row);
    unnamed.set(row.name, group);
  }
  return peers.map((row) => {
    if (row.id) return distinctName(row, peers, (item) => item.name);
    const group = unnamed.get(row.name);
    return group && group.length > 1 ? `${row.name} (${group.indexOf(row) + 1})` : row.name;
  });
}

// Scope is already on the row. Only show a source when that scope has more
// than one charge with the same Model name. Never join different Models just
// because their Provider names happen to match.
export function modelSourceLabels(
  rows: readonly UsageSummaryResult["by_model"][number][],
): (string | null)[] {
  const labels = Array<string | null>(rows.length).fill(null);
  const groups = new Map<string, (UsageIdentity & { index: number })[]>();
  for (const [index, row] of rows.entries()) {
    const key = `${row.provider_scope}\u0000${row.model_name}`;
    const group = groups.get(key) ?? [];
    group.push({
      index,
      id: modelProviderId(row),
      name: safeProviderName(row.provider_name) || t("settings.models.provider.unknown"),
    });
    groups.set(key, group);
  }
  for (const group of groups.values()) {
    if (group.length < 2) continue;
    const names = usageEntityNames(group);
    group.forEach(({ index }, i) => {
      labels[index] = names[i] ?? null;
    });
  }
  return labels;
}

/** Formats a Run's recorded cost; a Run has no call count beside it. */
export function formatRunCost(microUsd: number, unpricedCalls: number): string {
  if (unpricedCalls > 0) {
    return microUsd === 0 ? t("usage.cost.unknown") : `${formatMicroUsd(microUsd)}+`;
  }
  return formatMicroUsd(microUsd);
}

/** Formats a signed micro-USD delta (e.g. `+$100.00`, `-$25.00`, or `约 +¥720.00`). */
export function formatSignedMicroUsd(deltaMicroUsd: number): string {
  const parts = moneyParts(Math.abs(deltaMicroUsd), locale());
  return moneyText(parts, deltaMicroUsd < 0 ? "-" : "+");
}

/**
 * Formats an operator-configured USD rate in micro-USD with two to four
 * decimals (e.g. `$0.50`, `$0.005`, or `<$0.0001`). Configured rates stay in
 * USD in both languages because they are set and read in USD; only recorded
 * cost totals switch to the reference CNY estimate.
 */
export function formatUsdRate(microUsd: number): string {
  const safe = Number.isFinite(microUsd) && microUsd > 0 ? Math.round(microUsd) : 0;
  if (safe === 0) return "$0.00";
  const usd = safe / MICRO_USD_PER_USD;
  // Below the precision this format shows, name the bound rather than rounding
  // a chargeable rate down to $0.00.
  if (usd < 0.0001) return "<$0.0001";
  const [whole = "0", fraction = ""] = usd
    .toFixed(4)
    .replace(/0+$/, "")
    .replace(/\.$/, "")
    .split(".");
  return `$${whole}.${fraction.padEnd(2, "0")}`;
}

/**
 * Formats a Hosted Compute hourly rate in micro-USD as `$X.XX/hr` (two to four
 * decimals, e.g. `$0.06/hr` or `$0.005/hr`). Chinese names the same unit in the
 * reader's language. Rates stay in USD; only aggregated cost totals switch to
 * the reference CNY estimate.
 */
export function formatHourlyRate(microUsdPerHour: number, language: Locale = locale()): string {
  const unit = language === "zh-CN" ? "小时" : "hr";
  return `${formatUsdRate(microUsdPerHour)}/${unit}`;
}

/**
 * Formats billed Hosted Compute time compactly: `12h 35m`, `2h`, `35m`, `0m`,
 * or `<1m`. Both locales use the same compact clock units, as Run durations do.
 */
export function formatComputeDuration(seconds: number): string {
  const safe = Number.isFinite(seconds) && seconds > 0 ? Math.floor(seconds) : 0;
  // No billed time is a real answer, not a bound below a minute: an empty
  // Usage summary reads `0m` while a rounding slice reads `<1m`.
  if (safe === 0) return "0m";
  if (safe < 60) return "<1m";
  const minutes = Math.floor(safe / 60);
  const hours = Math.floor(minutes / 60);
  if (hours === 0) return `${minutes}m`;
  const rest = minutes % 60;
  return rest === 0 ? `${hours}h` : `${hours}h ${rest}m`;
}

/** The seconds a Computer has been awake, or null when it reports no start. */
export function computeAwakeSeconds(computer: unknown, now = Date.now()): number | null {
  if (typeof computer !== "object" || computer === null) return null;
  const value = (computer as Record<string, unknown>).awake_since;
  if (typeof value !== "string") return null;
  const since = Date.parse(value);
  if (Number.isNaN(since)) return null;
  return Math.max(0, Math.floor((now - since) / 1_000));
}

/**
 * The reason the runtime is draining this Computer, if any. The Space sends it
 * only while a stopped Computer winds down; an older Space sends nothing.
 */
export function computeDrainingReason(computer: unknown): string | null {
  if (typeof computer !== "object" || computer === null) return null;
  const value = (computer as Record<string, unknown>).draining_reason;
  return typeof value === "string" && value.trim() !== "" ? value : null;
}

/** Formats micro-USD as a clean decimal input value (e.g. `2.5` or `0.15`). */
export function microUsdToInput(microUsd: number | null | undefined): string {
  if (microUsd == null || !Number.isFinite(microUsd)) return "";
  const usd = microUsd / MICRO_USD_PER_USD;
  return Number(usd.toFixed(6)).toString();
}

/** Parses a non-negative decimal USD string into exact integer micro-USD, or null if invalid. */
export function parseUsdInputToMicroUsd(raw: string): number | null {
  const trimmed = raw.trim().replace(/^\$/, "");
  if (trimmed === "") return null;
  if (!/^\d+(?:\.\d{0,6})?$/.test(trimmed)) return null;
  const [wholeRaw, fracRaw = ""] = trimmed.split(".");
  const whole = Number.parseInt(wholeRaw ?? "0", 10);
  const frac = Number.parseInt(fracRaw.padEnd(6, "0"), 10);
  const total = whole * MICRO_USD_PER_USD + frac;
  return Number.isSafeInteger(total) && total >= 0 ? total : null;
}

/** True when a Model's pricing is explicitly `$0 / $0` free. */
export function pricingIsFree(pricing: ModelPricing | null | undefined): boolean {
  return (
    pricing != null &&
    pricing.input === 0 &&
    pricing.output === 0 &&
    (pricing.cache_read ?? 0) === 0 &&
    (pricing.cache_write ?? 0) === 0 &&
    (pricing.reasoning ?? 0) === 0 &&
    (pricing.audio_input_per_minute ?? 0) === 0 &&
    (pricing.tts_per_million_chars ?? 0) === 0 &&
    (pricing.web_search_per_1k ?? 0) === 0
  );
}

/**
 * Formats a Model's input/output per-1M rate concisely (e.g. `$2.50 / $10.00`).
 * Model pricing metadata is USD per 1M tokens in every locale.
 */
export function formatModelRate(pricing: ModelPricing | null | undefined): string | null {
  if (!pricing) return null;
  if (pricingIsFree(pricing)) return "$0";
  const rate = (micro: number) => {
    const usd = micro / MICRO_USD_PER_USD;
    if (micro === 0) return "$0";
    if (micro % 10_000 === 0) return `$${usd.toFixed(2)}`;
    return `$${Number(usd.toFixed(4))}`;
  };
  const parts: string[] = [];
  if (pricing.input !== 0 || pricing.output !== 0) {
    parts.push(`${rate(pricing.input)} / ${rate(pricing.output)}`);
  }
  const audio = pricing.audio_input_per_minute ?? 0;
  if (audio > 0) parts.push(`${rate(audio)}/min`);
  const tts = pricing.tts_per_million_chars ?? 0;
  if (tts > 0) parts.push(`${rate(tts)}/1M chars`);
  const search = pricing.web_search_per_1k ?? 0;
  if (search > 0) parts.push(`${rate(search)}/1k searches`);
  if (parts.length === 0) return `${rate(pricing.input)} / ${rate(pricing.output)}`;
  return parts.join(" · ");
}
