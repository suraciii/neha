import { For, Show } from "solid-js";
import UsageCounts from "@/entities/usage";
import type { Usage } from "@/shared/api";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Disclosure from "@/shared/ui/Disclosure";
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
 * one Disclosure. Both surfaces share the tokens and controls here, so a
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
  calls?: number;
  compact?: boolean;
  onLocateUnpriced?: "current" | (() => void);
}) {
  // Reasoning is already included in output; web search counts requests, not tokens.
  const tokens = () => {
    const usage = props.usage;
    return usage ? usage.uncached_input + usage.cache_read + usage.cache_write + usage.output : 0;
  };
  function locateUnpriced(event: MouseEvent & { currentTarget: HTMLButtonElement }) {
    const section =
      event.currentTarget.closest(".settings-usage-workbench") ??
      event.currentTarget.closest(".usage-bill")?.parentElement;
    if (typeof props.onLocateUnpriced === "function") props.onLocateUnpriced();
    queueMicrotask(() => {
      const toggle = section?.querySelector<HTMLElement>("[data-unpriced] summary");
      if (toggle?.closest("details:not([open])")) toggle.click();
      toggle?.focus({ preventScroll: true });
      toggle?.scrollIntoView?.({ block: "nearest" });
    });
  }
  return (
    <>
      <div class="usage-bill">
        <p class="usage-bill__total">
          <span class="usage-bill__label">{props.label}</span>
          <strong class="usage-bill__value">{props.amount}</strong>
        </p>
        <Show when={props.calls}>
          {(calls) => (
            <p class="usage-bill__hint">
              {t("settings.usage.callCount", { count: calls().toLocaleString() })}
              <Show when={tokens() > 0}>
                {" · "}
                {t("settings.usage.tokenCount", { count: tokens().toLocaleString() })}
              </Show>
            </p>
          )}
        </Show>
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
        <Show when={props.note}>
          {(note) => (
            <p class="usage-bill__note">
              {note()}
              <Show when={props.onLocateUnpriced}>
                <Button variant="link" size="sm" onClick={locateUnpriced}>
                  {t("settings.usage.viewSource")}
                </Button>
              </Show>
            </p>
          )}
        </Show>
      </div>
      <Show when={!props.compact && (props.facts.length > 0 || props.usage)}>
        <Disclosure
          class="usage-bill__fold"
          summary={<span class="usage-bill__fold-title">{t("settings.usage.detail.title")}</span>}
        >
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
        </Disclosure>
      </Show>
    </>
  );
}
