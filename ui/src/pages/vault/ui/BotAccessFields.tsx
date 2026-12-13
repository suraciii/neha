// An explicit list can be empty. Switching scope keeps that selection intact.

import { createMemo, For, Show } from "solid-js";
import type { Bot } from "@/shared/api";
import { t } from "@/shared/i18n";
import BotAvatar from "@/shared/ui/BotAvatar";
import Checkbox from "@/shared/ui/Checkbox";
import Icon from "@/shared/ui/Icon";
import SegmentedControl from "@/shared/ui/SegmentedControl";

export default function BotAccessFields(props: {
  bots: Bot[];
  botNames: ReadonlyMap<string, string>;
  original?: readonly string[];
  allBots: boolean;
  chosen: string[];
  disabled?: boolean;
  // Namespaces the control names when two forms share a page.
  prefix: string;
  onAll: (next: boolean) => void;
  onChosen: (id: string, next: boolean) => void;
}) {
  // Keep an unavailable grant in place even after it is unchecked, so it
  // can be restored until Save. Never turn a failed lookup into a revocation.
  const unavailable = createMemo(() =>
    [...new Set([...(props.original ?? []), ...props.chosen])].filter(
      (id) => !props.botNames.has(id),
    ),
  );
  return (
    <fieldset class="vault-bots">
      <legend class="field__label">{t("vault.field.bots")}</legend>
      <SegmentedControl<"chosen" | "all">
        items={[
          { value: "chosen", label: t("vault.field.bots.chosen") },
          { value: "all", label: t("vault.row.bots.all") },
        ]}
        value={props.allBots ? "all" : "chosen"}
        label={t("vault.field.bots")}
        disabled={props.disabled}
        onChange={(scope) => props.onAll(scope === "all")}
      />
      <Show
        when={!props.allBots}
        fallback={
          <p class="field__hint" role="status">
            {t("vault.field.bots.all")}
          </p>
        }
      >
        <Show when={props.chosen.length === 0}>
          <p class="field__hint" role="status">
            {t("vault.field.bots.none")}
          </p>
        </Show>
        <div class="vault-bots__list">
          <For each={unavailable()}>
            {(id, index) => (
              <Checkbox
                class="vault-bots__option"
                checked={props.chosen.includes(id)}
                disabled={props.disabled}
                onChange={(next) => props.onChosen(id, next)}
              >
                <Icon name="eye-off" size="sm" />
                <span>
                  {t("vault.field.bots.unavailable")}
                  {unavailable().length > 1 ? ` ${index() + 1}` : ""}
                </span>
              </Checkbox>
            )}
          </For>
          <For each={props.bots}>
            {(bot) => (
              <Checkbox
                class="vault-bots__option"
                name={`${props.prefix}_bot_${bot.id}`}
                checked={props.chosen.includes(bot.id)}
                disabled={props.disabled}
                onChange={(next) => props.onChosen(bot.id, next)}
              >
                <BotAvatar name={bot.name} picture={bot.picture} size="sm" />
                <span>{props.botNames.get(bot.id)}</span>
              </Checkbox>
            )}
          </For>
        </div>
      </Show>
    </fieldset>
  );
}
