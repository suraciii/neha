import { createEffect, createSignal, Show } from "solid-js";
import UsageCounts from "@/entities/usage";
import type { Usage } from "@/shared/api";
import { locale, type MessageKey, t } from "@/shared/i18n";
import { compactTokens, tokenCount } from "@/shared/lib/format";
import { formatCredits, formatMicroUsd, formatMixedCost, hasUsage } from "@/shared/lib/usage";
import Disclosure from "@/shared/ui/Disclosure";
import Icon from "@/shared/ui/Icon";
import "./BotUsageGroup.css";

export type BotUsageGroupKey = "total" | "last_7_days" | "last_30_days";

export interface BotUsageGroupState {
  expanded: boolean;
  exact: boolean;
}

interface BotUsageGroupProps {
  group: { key: BotUsageGroupKey; label: MessageKey };
  usage: Usage;
  costMicroUsd?: number;
  deploymentCostMicroUsd?: number;
  state?: BotUsageGroupState;
  onChange?: (next: BotUsageGroupState) => void;
}

export default function BotUsageGroup(props: BotUsageGroupProps) {
  const [inner, setInner] = createSignal<BotUsageGroupState>({ expanded: false, exact: false });
  const state = () => props.state ?? inner();
  const expanded = () => state().expanded;
  const empty = () => !hasUsage(props.usage);
  // Sum the raw integers first; only the displayed total is compacted.
  const total = () =>
    props.usage.uncached_input +
    props.usage.cache_read +
    props.usage.cache_write +
    props.usage.output;
  const exact = () => state().expanded && state().exact && total() >= 1_000;
  const detailsId = `bot-usage-${props.group.key}`;
  const valuesId = `${detailsId}-values`;

  const costText = () => {
    if (empty()) return null;
    const cost = props.costMicroUsd ?? 0;
    const deployment = props.deploymentCostMicroUsd ?? 0;
    const byok = Math.max(0, cost - deployment);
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

  const summaryLabel = () =>
    [t(props.group.label), tokenCount(total()), costText()]
      .filter((part): part is string => part !== null && part !== "")
      .join(" · ");

  const exactAction = () =>
    t(exact() ? "bot.activity.usage.hideExact" : "bot.activity.usage.showExact");
  const exactLabel = () =>
    [t(props.group.label), exactAction(), exact() ? tokenCount(total()) : ""]
      .filter((part) => part !== "")
      .join(" · ");

  function update(next: BotUsageGroupState): void {
    if (props.state === undefined) setInner(next);
    props.onChange?.(next);
  }

  function toggleOpen(next: boolean): void {
    const current = state();
    update(
      next
        ? { expanded: true, exact: current.expanded ? current.exact : false }
        : { expanded: false, exact: false },
    );
  }

  function toggleExact(): void {
    const current = state();
    if (!current.expanded) return;
    update({ expanded: true, exact: !current.exact });
  }

  let groupEl: HTMLElement | undefined;
  let wasExpanded = false;
  createEffect(
    () => expanded(),
    (open) => {
      if (open && !wasExpanded && groupEl && typeof groupEl.scrollIntoView === "function") {
        const target = groupEl;
        queueMicrotask(() => target.scrollIntoView({ block: "nearest", inline: "nearest" }));
      }
      wasExpanded = open;
    },
  );

  return (
    <section
      class="bot-usage__group"
      aria-label={t(props.group.label)}
      ref={(element) => {
        groupEl = element;
      }}
    >
      <Disclosure
        id={detailsId}
        class="bot-usage__disclosure"
        open={expanded()}
        onToggle={toggleOpen}
        summaryClass="bot-usage__summary"
        summaryLabel={summaryLabel()}
        summary={
          <>
            <span class="bot-usage__period">
              <span class="bot-usage__name">{t(props.group.label)}</span>
              <Show when={costText()}>
                {(text) => <span class="bot-usage__cost">{text()}</span>}
              </Show>
            </span>
            <span class="bot-usage__total">{compactTokens(total())}</span>
          </>
        }
      >
        <Show when={expanded()}>
          <UsageCounts
            id={valuesId}
            usage={props.usage}
            presentation={exact() ? "activityExact" : "activityCompact"}
          />
          <Show when={total() >= 1_000}>
            <button
              type="button"
              class="bot-usage__exact"
              aria-expanded={exact() ? "true" : "false"}
              aria-controls={valuesId}
              aria-label={exactLabel()}
              onClick={toggleExact}
            >
              <span class="bot-usage__exact-action">
                {exactAction()}
                <Icon name={exact() ? "chevron-up" : "chevron-down"} size="sm" />
              </span>
              <Show when={exact()}>
                <span class="bot-usage__exact-total">
                  {t("runDetails.usageTotal", { tokens: total().toLocaleString(locale()) })}
                </span>
              </Show>
            </button>
          </Show>
        </Show>
      </Disclosure>
    </section>
  );
}
