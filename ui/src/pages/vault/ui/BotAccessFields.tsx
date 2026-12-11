// Who may use a new or edited Vault entry. The choice is one switch plus the
// Bots it narrows to: every Bot, or a list the User unchecks from. An empty
// list is a real choice now, so the field says what it means instead of
// refusing it.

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
    <div class="field vault-bots">
      <span class="field__label">{t("vault.field.bots")}</span>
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
        <Show when={props.bots.length === 0 || props.chosen.length === 0}>
          <p class="field__hint">{t("vault.field.bots.none")}</p>
        </Show>
      </Show>
    </div>
  );
}
