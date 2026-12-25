import type { Model } from "@/shared/api";
import { t } from "@/shared/i18n";
import { modelThinks } from "@/shared/lib/models";
import { formatDeploymentModelRate, formatModelRate } from "@/shared/lib/usage";
import Icon, { type IconName } from "@/shared/ui/Icon";
import Tooltip from "@/shared/ui/Tooltip";
import "./ModelCaps.css";

// A Model's context window in the short form a row has room for.
export function shortTokens(tokens: number): string {
  if (tokens >= 1_000_000) return `${Math.round(tokens / 100_000) / 10}M`;
  if (tokens >= 1_000) return `${Math.round(tokens / 1_000)}K`;
  return String(tokens);
}

function CapabilityMark(props: { icon: IconName; label: string; compact?: boolean }) {
  // Compact ModelCaps can live inside a Radio label or an sr-only span; keep
  // it non-focusable there so keyboard navigation never lands on invisible
  // stops or interactive descendants inside a label.
  if (props.compact) {
    return (
      <span class="model-caps__mark" role="img" aria-label={props.label}>
        <Icon name={props.icon} size="sm" />
      </span>
    );
  }
  return (
    <Tooltip content={props.label} describe={false}>
      <span
        class="model-caps__mark"
        role="img"
        aria-label={props.label}
        // biome-ignore lint/a11y/noNoninteractiveTabindex: keyboard users focus capability icons to read their tooltips.
        tabindex={0}
      >
        <Icon name={props.icon} size="sm" />
      </span>
    </Tooltip>
  );
}

// What a Model can do, as the compact line beside its name: its context
// window, the capabilities it actually has, and its rate. A capability the
// Model lacks is left out rather than drawn as a crossed-out mark, so the line
// stays short and never reads as a warning. `compact` keeps only the capability
// marks for a chooser row, leaving context and rate to the Model settings.
export default function ModelCaps(props: { model: Model; class?: string; compact?: boolean }) {
  const rate = () =>
    props.model.scope === "deployment"
      ? formatDeploymentModelRate(props.model.pricing)
      : formatModelRate(props.model.pricing);
  return (
    <span class={["model-caps", props.class ?? ""].filter(Boolean).join(" ")}>
      {props.compact ? null : (
        <Tooltip content={t("bot.model.context", { limit: `${props.model.context_limit}` })}>
          <span
            class="model-caps__text"
            // biome-ignore lint/a11y/noNoninteractiveTabindex: keyboard users focus the context badge to read its full token count tooltip.
            tabindex={0}
          >
            {shortTokens(props.model.context_limit)}
          </span>
        </Tooltip>
      )}
      {props.model.reads_images ? (
        <CapabilityMark icon="image" label={t("bot.model.readsImages")} compact={props.compact} />
      ) : null}
      {props.model.tools ? (
        <CapabilityMark icon="wrench" label={t("bot.model.callsTools")} compact={props.compact} />
      ) : null}
      {modelThinks(props.model) ? (
        <CapabilityMark
          icon="sparkles"
          label={t("bot.model.thinking.supported")}
          compact={props.compact}
        />
      ) : null}
      {!props.compact && rate() ? (
        <span class="model-caps__text model-caps__rate">{rate()}</span>
      ) : null}
    </span>
  );
}
