import type { ModelPricing, Usage } from "@/shared/api";
import { t } from "@/shared/i18n";

export const MICRO_USD_PER_USD = 1_000_000;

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
  };
}

// A Run with no reported Usage and a Run whose five counters are all zero both
// leave the Usage section out of its expanded card.
export function hasUsage(value: Usage | null | undefined): value is Usage {
  return value != null && USAGE_COUNTERS.some((counter) => value[counter] !== 0);
}

/** Formats non-negative micro-USD as `$X.XX` (or `$X.XXXX` for sub-cent amounts). */
export function formatMicroUsd(microUsd: number): string {
  const safe = Number.isFinite(microUsd) && microUsd > 0 ? Math.round(microUsd) : 0;
  const usd = safe / MICRO_USD_PER_USD;
  if (safe === 0) return "$0.00";
  if (safe < 10_000) return `$${usd.toFixed(4)}`;
  return `$${usd.toFixed(2)}`;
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

/** Formats a Run's recorded cost; a Run has no call count beside it. */
export function formatRunCost(microUsd: number, unpricedCalls: number): string {
  if (unpricedCalls > 0) {
    return microUsd === 0 ? t("usage.cost.unknown") : `${formatMicroUsd(microUsd)}+`;
  }
  return formatMicroUsd(microUsd);
}

/** Formats a signed micro-USD delta (e.g. `+$100.00` or `-$25.00`). */
export function formatSignedMicroUsd(deltaMicroUsd: number): string {
  if (deltaMicroUsd < 0) return `-${formatMicroUsd(Math.abs(deltaMicroUsd))}`;
  return `+${formatMicroUsd(deltaMicroUsd)}`;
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
    (pricing.reasoning ?? 0) === 0
  );
}

/** Formats a Model's input/output per-1M rate concisely (e.g. `$2.50 / $10.00`). */
export function formatModelRate(pricing: ModelPricing | null | undefined): string | null {
  if (!pricing) return null;
  if (pricingIsFree(pricing)) return "$0";
  const rate = (micro: number) => {
    const usd = micro / MICRO_USD_PER_USD;
    if (micro === 0) return "$0";
    if (micro % 10_000 === 0) return `$${usd.toFixed(2)}`;
    return `$${Number(usd.toFixed(4))}`;
  };
  return `${rate(pricing.input)} / ${rate(pricing.output)}`;
}

/** Total budgeted tokens across the normalized five counters. */
export function totalTokens(usage: Usage): number {
  return usage.uncached_input + usage.cache_read + usage.cache_write + usage.output;
}
