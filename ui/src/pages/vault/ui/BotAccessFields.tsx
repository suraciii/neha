// An explicit list can be empty. Switching scope keeps that selection intact.

import { For, Show } from "solid-js";
import type { Bot } from "@/shared/api";
import { t } from "@/shared/i18n";

export default function BotAccessFields(props: {
  bots: Bot[];
  allBots: boolean;
  chosen: string[];
  disabled?: boolean;
  // Namespaces the control names when two forms share a page.
  prefix: string;
  onAll: (next: boolean) => void;
  onChosen: (id: string, next: boolean) => void;
}) {
  return (
    <fieldset class="vault-bots">
      <legend class="field__label">{t("vault.field.bots")}</legend>
      <label class="check">
        <input
          type="checkbox"
          name={`${props.prefix}_all_bots`}
          checked={props.allBots}
          disabled={props.disabled}
          onChange={(event) => props.onAll(event.currentTarget.checked)}
        />
        <span>{t("vault.field.bots.all")}</span>
      </label>
      <Show when={!props.allBots}>
        <p class="field__hint" role="status">
          {props.bots.some((bot) => props.chosen.includes(bot.id))
            ? t("vault.field.bots.chosen")
            : t("vault.field.bots.none")}
        </p>
        <div class="vault-bots__list">
          <For each={props.bots}>
            {(bot) => (
              <label class="check">
                <input
                  type="checkbox"
                  name={`${props.prefix}_bot_${bot.id}`}
                  checked={props.chosen.includes(bot.id)}
                  disabled={props.disabled}
                  onChange={(event) => props.onChosen(bot.id, event.currentTarget.checked)}
                />
                <span>{bot.name}</span>
              </label>
            )}
          </For>
        </div>
      </Show>
    </fieldset>
  );
}
