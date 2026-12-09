import type { Model } from "@/shared/api";
import { t } from "@/shared/i18n";
import { modelThinks } from "@/shared/lib/modelPresentation";
import { formatModelRate } from "@/shared/lib/usage";
import Icon from "@/shared/ui/Icon";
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
// stays short and never reads as a warning.
export default function ModelCaps(props: { model: Model; class?: string }) {
  const rate = () => formatModelRate(props.model.pricing);
  return (
    <span class={["model-caps", props.class ?? ""].filter(Boolean).join(" ")}>
      <span
        class="model-caps__text"
        title={t("bot.model.context", { limit: `${props.model.context_limit}` })}
      >
        {shortTokens(props.model.context_limit)}
      </span>
      {props.model.reads_images ? (
        <span
          class="model-caps__mark"
          role="img"
          aria-label={t("bot.model.readsImages")}
          title={t("bot.model.readsImages")}
        >
          <Icon name="image" size="sm" />
        </span>
      ) : null}
      {props.model.tools ? (
        <span
          class="model-caps__mark"
          role="img"
          aria-label={t("bot.model.callsTools")}
          title={t("bot.model.callsTools")}
        >
          <Icon name="wrench" size="sm" />
        </span>
      ) : null}
      {modelThinks(props.model) ? (
        <span
          class="model-caps__mark"
          role="img"
          aria-label={t("bot.model.thinking.supported")}
          title={t("bot.model.thinking.supported")}
        >
          <Icon name="sparkles" size="sm" />
        </span>
      ) : null}
      {rate() ? <span class="model-caps__text model-caps__rate">{rate()}</span> : null}
    </span>
  );
}
