import { For, Show } from "solid-js";
import type { Usage } from "@/shared/api";
import { locale, type MessageKey, t } from "@/shared/i18n";
import { compactTokens, tokenCount } from "@/shared/lib/format";
import { USAGE_COUNTERS, type UsageCounter } from "@/shared/lib/usage";
import "./UsageCounts.css";

const LABELS: Record<UsageCounter, MessageKey> = {
  uncached_input: "usage.counter.uncachedInput",
  cache_read: "usage.counter.cacheRead",
  cache_write: "usage.counter.cacheWrite",
  output: "usage.counter.output",
  reasoning: "usage.counter.reasoning",
};

export type UsagePresentation = "standard" | "activityCompact" | "activityExact";

// The same five token counts wherever Usage appears: one Run's expanded card or
// one of the Bot's retained-Run groups. A Run's web search request count sits
// below them when it reported one, since it is a count of requests rather than
// tokens. Zeroes stay visible inside a group. The Activity tab asks for compact
// or exact values while keeping the full count as each value's accessible name.
export default function UsageCounts(props: {
  usage: Usage;
  presentation?: UsagePresentation;
  id?: string;
}) {
  const searches = () => props.usage.web_search_requests ?? 0;
  const presentation = () => props.presentation ?? "standard";
  const labelOf = (counter: UsageCounter): MessageKey =>
    counter === "reasoning" && presentation() !== "standard"
      ? "bot.activity.usage.reasoningIncluded"
      : LABELS[counter];
  const valueText = (raw: number): string => {
    if (presentation() === "activityCompact") return compactTokens(raw);
    if (presentation() === "activityExact") return raw.toLocaleString(locale());
    return tokenCount(raw);
  };
  const valueLabel = (raw: number): string | undefined =>
    presentation() === "standard" ? undefined : tokenCount(raw);
  return (
    <dl class="usage-counts" id={props.id}>
      <For each={USAGE_COUNTERS}>
        {(counter) => (
          <div class="usage-counts__row" data-counter={counter}>
            <dt>{t(labelOf(counter))}</dt>
            {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: the definition carries the full token count and unit while showing a compact value. */}
            <dd aria-label={valueLabel(props.usage[counter])}>{valueText(props.usage[counter])}</dd>
          </div>
        )}
      </For>
      <Show when={searches() > 0}>
        <div class="usage-counts__row" data-counter="web_search_requests">
          <dt>{t("usage.counter.webSearchRequests")}</dt>
          <dd>{searches().toLocaleString()}</dd>
        </div>
      </Show>
    </dl>
  );
}
