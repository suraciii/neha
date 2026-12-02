import type { Usage } from "@/shared/api";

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
