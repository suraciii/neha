import { For, Show } from "solid-js";
import type { Usage } from "@/shared/api";
import { t } from "@/shared/i18n";
import { hasUsage } from "@/shared/lib/usage";
import Disclosure from "@/shared/ui/Disclosure";
import UsageCounts from "@/shared/ui/UsageCounts";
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
      <span class="usage-ledger__amount">{props.row.amount}</span>
    </span>
  );
}

export default function UsageLedger(props: { rows: UsageLedgerRow[]; label: string }) {
  return (
    <ul class="usage-ledger" aria-label={props.label}>
      <For each={props.rows}>
        {(row) => {
          const countable = () => row.usage !== undefined && hasUsage(row.usage);
          const hasDetail = () => (row.facts?.length ?? 0) > 0 || countable();
          return (
            <li
              class={["usage-ledger__item", row.muted ? "usage-ledger__item--muted" : ""]
                .filter(Boolean)
                .join(" ")}
            >
              <Show
                when={hasDetail()}
                fallback={
                  <div class="usage-ledger__line">
                    <span class="usage-ledger__text">
                      <span class="usage-ledger__name">{row.name}</span>
                      <Show when={row.sub}>
                        {(sub) => <span class="usage-ledger__sub">{sub()}</span>}
                      </Show>
                    </span>
                    <span class="usage-ledger__amount">{row.amount}</span>
                  </div>
                }
              >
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
