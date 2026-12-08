import { createEffect, createSignal, Show } from "solid-js";
import type { Usage } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";
import { t } from "@/shared/i18n";
import { tokenCount } from "@/shared/lib/format";
import { formatMicroUsd, hasUsage } from "@/shared/lib/usage";
import UsageCounts from "@/shared/ui/UsageCounts";

interface BotUsageGroupProps {
  group: { key: "total" | "last_7_days" | "last_30_days"; label: MessageKey };
  usage: Usage;
  costMicroUsd?: number;
}

export default function BotUsageGroup(props: BotUsageGroupProps) {
  const [expanded, setExpanded] = createSignal(false);
  const empty = () => !hasUsage(props.usage);
  const detailsId = `bot-usage-${props.group.key}-counts`;

  createEffect(
    () => empty(),
    (isEmpty) => {
      if (isEmpty) setExpanded(false);
    },
  );

  return (
    <section class="bot-usage__group" aria-labelledby={`bot-usage-${props.group.key}`}>
      <h3 class="bot-section__sub" id={`bot-usage-${props.group.key}`}>
        <Show
          when={empty()}
          fallback={
            <span class="bot-usage__head">
              <span>{t(props.group.label)}</span>
              <Show when={(props.costMicroUsd ?? 0) > 0}>
                <span class="bot-usage__cost">
                  {t("bot.activity.usage.cost", {
                    cost: formatMicroUsd(props.costMicroUsd ?? 0),
                  })}
                </span>
              </Show>
            </span>
          }
        >
          <button
            class="bot-usage__summary"
            type="button"
            aria-expanded={expanded() ? "true" : "false"}
            aria-controls={expanded() ? detailsId : undefined}
            onClick={() => setExpanded(!expanded())}
          >
            <span>{t(props.group.label)}</span>
            <span>{tokenCount(0)}</span>
          </button>
        </Show>
      </h3>
      <Show when={!empty() || expanded()}>
        <div id={detailsId}>
          <UsageCounts usage={props.usage} />
        </div>
      </Show>
    </section>
  );
}
