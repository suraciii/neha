import { Show } from "solid-js";
import type { Bot } from "@/shared/api";
import { t } from "@/shared/i18n";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import "./CreatedBotCard.css";

// The creation result links to a live Bot, not the name or instructions the
// Model happened to use in its reply. Never replay a failed write on click.
export default function CreatedBotCard(props: {
  bot: Bot;
  instructionsFailed: boolean;
  onOpen: (destination: "chat" | "settings") => void;
}) {
  return (
    <div class="created-bot">
      <button
        class="created-bot__open"
        type="button"
        aria-label={t("chat.createdBot.open", { name: props.bot.name })}
        onClick={() => props.onOpen("chat")}
      >
        <BotAvatar name={props.bot.name} picture={props.bot.picture} size="lg" />
        <strong>{props.bot.name}</strong>
        <span>{t("roster.openChat")}</span>
        <Icon name="arrow-right" size="sm" />
      </button>
      <Show when={props.instructionsFailed}>
        <div class="created-bot__setup">
          <span>{t("chat.createdBot.missingInstructions")}</span>
          <button
            class="btn btn--quiet"
            type="button"
            aria-label={t("chat.createdBot.setInstructionsFor", { name: props.bot.name })}
            onClick={() => props.onOpen("settings")}
          >
            {t("chat.createdBot.setInstructions")}
          </button>
        </div>
      </Show>
    </div>
  );
}
