import { For, Show } from "solid-js";
import UsageCounts from "@/entities/usage";
import type { Usage } from "@/shared/api";
import { t } from "@/shared/i18n";
import { formatDeploymentModelRate, formatModelRate, hasUsage } from "@/shared/lib/usage";
import Button from "@/shared/ui/Button";
import Disclosure from "@/shared/ui/Disclosure";
import type { UsageModelPrice, UsageModelPriceTarget } from "./usagePrice";
import "./UsageLedger.css";

export interface UsageLedgerFact {
  label: string;
  value: string;
}

/**
 * One line of a Usage list: who or what the money belongs to, plus the amount.
 * Supporting counts stay behind the shared Disclosure, so the amount is the
 * first thing a reader sees and the detailed numbers are still one action away.
 */
export interface UsageLedgerRow {
  key: string;
  name: string;
  /** A second line only when it carries a fact, such as a deleted history marker. */
  sub?: string;
  amount: string;
  facts?: UsageLedgerFact[];
  model?: UsageModelPriceTarget;
  calls?: number;
  unpriced?: boolean;
  /** The five token counters, shown with the same component as a Run's Usage. */
  usage?: Usage;
  /** A grouped historical total reads quieter than a live row. */
  muted?: boolean;
}

function RowLine(props: { row: UsageLedgerRow }) {
  return (
    <span class="usage-ledger__line">
      <span class="usage-ledger__text">
        <span class="usage-ledger__name">{props.row.name}</span>
        <Show when={props.row.sub}>{(sub) => <span class="usage-ledger__sub">{sub()}</span>}</Show>
      </span>
      <Show when={props.row.calls !== undefined}>
        <span class="usage-ledger__calls">
          {t("settings.usage.callCount", { count: props.row.calls?.toLocaleString() ?? "" })}
        </span>
      </Show>
      <span class="usage-ledger__amount">{props.row.amount}</span>
    </span>
  );
}

export default function UsageLedger(props: {
  rows: UsageLedgerRow[];
  label: string;
  modelPrice?: UsageModelPrice;
}) {
  return (
    <ul class="usage-ledger" aria-label={props.label}>
      <For each={props.rows}>
        {(row) => {
          const countable = () => row.usage !== undefined && hasUsage(row.usage);
          const source = () => row.model && props.modelPrice?.(row.model);
          const hasDetail = () => (row.facts?.length ?? 0) > 0 || countable() || !!source();
          return (
            <li
              data-unpriced={row.unpriced || undefined}
              class={["usage-ledger__item", row.muted ? "usage-ledger__item--muted" : ""]
                .filter(Boolean)
                .join(" ")}
            >
              <Show when={hasDetail()} fallback={<RowLine row={row} />}>
                <Disclosure
                  class="usage-ledger__details"
                  summary={
                    <>
                      <RowLine row={row} />
                      <span class="sr-only">{t("settings.usage.row.showDetails")}</span>
                    </>
                  }
                >
                  <div class="usage-ledger__body">
                    <Show when={(row.facts?.length ?? 0) > 0}>
                      <dl class="usage-ledger__facts">
                        <For each={row.facts}>
                          {(fact) => (
                            <div class="usage-ledger__fact">
                              <dt>{fact.label}</dt>
                              <dd>{fact.value}</dd>
                            </div>
                          )}
                        </For>
                      </dl>
                    </Show>
                    <Show when={row.usage && hasUsage(row.usage) ? row.usage : null}>
                      {(usage) => <UsageCounts usage={usage()} />}
                    </Show>
                    <Show when={source()}>
                      {(price) => (
                        <div class="usage-ledger__rate">
                          <div>
                            {t("settings.usage.rate.title")}
                            <p>
                              {(row.model?.scope === "deployment"
                                ? formatDeploymentModelRate(price().pricing)
                                : formatModelRate(price().pricing)) ??
                                t("settings.usage.rate.unknown")}
                            </p>
                          </div>
                          <Show when={price().onEdit}>
                            <Button size="sm" variant="quiet" onClick={() => price().onEdit?.()}>
                              {t(
                                price().pricing
                                  ? "settings.usage.rate.edit"
                                  : "settings.usage.rate.set",
                              )}
                            </Button>
                          </Show>
                        </div>
                      )}
                    </Show>
                  </div>
                </Disclosure>
              </Show>
            </li>
          );
        }}
      </For>
    </ul>
  );
}
