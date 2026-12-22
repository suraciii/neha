import { For, Show } from "solid-js";
import type { Usage } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { tokenCount } from "@/shared/lib/format";
import { USAGE_COUNTERS, type UsageCounter } from "@/shared/lib/usage";
import "./UsageCounts.css";

const LABELS: Record<UsageCounter, MessageKey> = {
  uncached_input: "usage.counter.uncachedInput",
  cache_read: "usage.counter.cacheRead",
  cache_write: "usage.counter.cacheWrite",
  output: "usage.counter.output",
  reasoning: "usage.counter.reasoning",
};

// The same five token counts wherever Usage appears: one Run's expanded card or
// one of the Bot's retained-Run groups. A Run's web search request count sits
// below them when it reported one, since it is a count of requests rather than
// tokens. Zeroes stay visible inside a group.
export default function UsageCounts(props: { usage: Usage }) {
  const searches = () => props.usage.web_search_requests ?? 0;
  return (
    <dl class="usage-counts">
      <For each={USAGE_COUNTERS}>
        {(counter) => (
          <div class="usage-counts__row" data-counter={counter}>
            <dt>{t(LABELS[counter])}</dt>
            <dd>{tokenCount(props.usage[counter])}</dd>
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
