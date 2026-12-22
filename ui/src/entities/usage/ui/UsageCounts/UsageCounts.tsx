import { For } from "solid-js";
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
// one of the Bot's retained-Run groups. Zeroes stay visible inside a group.
export default function UsageCounts(props: { usage: Usage }) {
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
    </dl>
  );
}
