import { For, Show } from "solid-js";
import type { Usage } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import UsageCounts from "@/shared/ui/UsageCounts";
import "./UsageBill.css";

export interface UsageBillSource {
  key: string;
  label: string;
  amount: string;
  /** A source label that opens more detail, such as Personal Models. */
  onClick?: () => void;
  /** The button's accessible name when its visible text is only the source. */
  linkLabel?: string;
}

export interface UsageBillFact {
  label: string;
  value: string;
}

/**
 * The bill's one presentation across Personal and Space Usage: the amount
 * first, then its non-overlapping sources, then the supporting totals behind
 * one disclosure. Both surfaces share the tokens and controls here, so a
 * reader does not have to learn the same figure twice.
 */
export default function UsageBill(props: {
  label: string;
  amount: string;
  hint?: string;
  sources: UsageBillSource[];
  note?: string;
  facts: UsageBillFact[];
  usage?: Usage | null;
}) {
  return (
    <>
      <div class="usage-bill">
        <p class="usage-bill__total">
          <span class="usage-bill__label">{props.label}</span>
          <strong class="usage-bill__value">{props.amount}</strong>
        </p>
        <Show when={props.hint}>{(hint) => <p class="usage-bill__hint">{hint()}</p>}</Show>
        <Show when={props.sources.length > 0}>
          <p class="usage-bill__sources">
            <For each={props.sources}>
              {(source) => (
                <span class="usage-bill__source">
                  <Show
                    when={source.onClick}
                    fallback={<span class="usage-bill__source-label">{source.label}</span>}
                  >
                    <button
                      class="usage-bill__link"
                      type="button"
                      aria-label={source.linkLabel ?? source.label}
                      onClick={() => source.onClick?.()}
                    >
                      {source.label}
                    </button>
                  </Show>{" "}
                  <span class="usage-bill__amount">{source.amount}</span>
                </span>
              )}
            </For>
          </p>
        </Show>
        <Show when={props.note}>{(note) => <p class="usage-bill__note">{note()}</p>}</Show>
      </div>
      <Show when={props.facts.length > 0 || props.usage}>
        <details class="usage-bill__fold">
          <summary class="usage-bill__fold-summary">
            <span class="usage-bill__fold-title">{t("settings.usage.detail.title")}</span>
            <Icon name="chevron-down" size="sm" class="usage-bill__fold-icon" />
          </summary>
          <div class="usage-bill__fold-body">
            <Show when={props.facts.length > 0}>
              <dl class="usage-bill__facts">
                <For each={props.facts}>
                  {(fact) => (
                    <div class="usage-bill__fact">
                      <dt>{fact.label}</dt>
                      <dd>{fact.value}</dd>
                    </div>
                  )}
                </For>
              </dl>
            </Show>
            <Show when={props.usage}>{(usage) => <UsageCounts usage={usage()} />}</Show>
          </div>
        </details>
      </Show>
    </>
  );
}
