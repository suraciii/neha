import { createEffect, createSignal, Show } from "solid-js";
import UsageCounts from "@/entities/usage";
import type { Usage } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";
import { t } from "@/shared/i18n";
import { tokenCount } from "@/shared/lib/format";
import { formatCredits, formatMicroUsd, formatMixedCost, hasUsage } from "@/shared/lib/usage";
import "./BotUsageGroup.css";

interface BotUsageGroupProps {
  group: { key: "total" | "last_7_days" | "last_30_days"; label: MessageKey };
  usage: Usage;
  costMicroUsd?: number;
  deploymentCostMicroUsd?: number;
}

export default function BotUsageGroup(props: BotUsageGroupProps) {
  const [expanded, setExpanded] = createSignal(false);
  const empty = () => !hasUsage(props.usage);
  const detailsId = `bot-usage-${props.group.key}-counts`;

  const costText = () => {
    const total = props.costMicroUsd ?? 0;
    const deployment = props.deploymentCostMicroUsd ?? 0;
    const byok = Math.max(0, total - deployment);
    if (deployment > 0 && byok > 0) {
      return formatMixedCost(deployment, byok, 0, 1, false);
    }
    if (deployment > 0) {
      return formatCredits(deployment);
    }
    if (byok > 0) {
      return t("bot.activity.usage.cost", { cost: formatMicroUsd(byok) });
    }
    return null;
  };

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
              <Show when={costText()}>
                {(text) => <span class="bot-usage__cost">{text()}</span>}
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
