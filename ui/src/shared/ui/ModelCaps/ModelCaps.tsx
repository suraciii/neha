import type { Model } from "@/shared/api";
import { t } from "@/shared/i18n";
import { modelThinks } from "@/shared/lib/modelPresentation";
import { formatModelRate } from "@/shared/lib/usage";
import Icon from "@/shared/ui/Icon";
import Tooltip from "@/shared/ui/Tooltip";
import "./ModelCaps.css";

// A Model's context window in the short form a row has room for.
export function shortTokens(tokens: number): string {
  if (tokens >= 1_000_000) return `${Math.round(tokens / 100_000) / 10}M`;
  if (tokens >= 1_000) return `${Math.round(tokens / 1_000)}K`;
  return String(tokens);
}

// What a Model can do, as the compact line beside its name: its context
// window, the capabilities it actually has, and its rate. A capability the
// Model lacks is left out rather than drawn as a crossed-out mark, so the line
// stays short and never reads as a warning. `compact` keeps only the capability
// marks for a chooser row, leaving context and rate to the Model settings.
export default function ModelCaps(props: { model: Model; class?: string; compact?: boolean }) {
  const rate = () => formatModelRate(props.model.pricing);
  return (
    <span class={["model-caps", props.class ?? ""].filter(Boolean).join(" ")}>
      {props.compact ? null : (
        <Tooltip content={t("bot.model.context", { limit: `${props.model.context_limit}` })}>
          <span class="model-caps__text">{shortTokens(props.model.context_limit)}</span>
        </Tooltip>
      )}
      {props.model.reads_images ? (
        <Tooltip content={t("bot.model.readsImages")}>
          <span class="model-caps__mark" role="img" aria-label={t("bot.model.readsImages")}>
            <Icon name="image" size="sm" />
          </span>
        </Tooltip>
      ) : null}
      {props.model.tools ? (
        <Tooltip content={t("bot.model.callsTools")}>
          <span class="model-caps__mark" role="img" aria-label={t("bot.model.callsTools")}>
            <Icon name="wrench" size="sm" />
          </span>
        </Tooltip>
      ) : null}
      {modelThinks(props.model) ? (
        <Tooltip content={t("bot.model.thinking.supported")}>
          <span class="model-caps__mark" role="img" aria-label={t("bot.model.thinking.supported")}>
            <Icon name="sparkles" size="sm" />
          </span>
        </Tooltip>
      ) : null}
      {!props.compact && rate() ? (
        <span class="model-caps__text model-caps__rate">{rate()}</span>
      ) : null}
    </span>
  );
}
