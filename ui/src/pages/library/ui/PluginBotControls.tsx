import { createEffect, createSignal, For } from "solid-js";
import type { Bot } from "@/shared/api";
import { t } from "@/shared/i18n";
import BotAvatar from "@/shared/ui/BotAvatar";
import { botUsesWholePackage, type PackageContents } from "../model/selectors";

export interface PluginBotControlsProps {
  contents: PackageContents;
  bots: Bot[];
  busy: boolean;
  onSet: (bot: string, enabled: boolean) => Promise<boolean>;
}

// One monochrome switch row per Bot the reader owns. It always controls the
// package as a whole: every MCP server and Skill the package brings.
export default function PluginBotControls(props: PluginBotControlsProps) {
  const [overrides, setOverrides] = createSignal<Record<string, boolean>>({});
  createEffect(
    () => props.bots,
    () => {
      setOverrides({});
    },
  );
  const enabled = (bot: Bot) => overrides()[bot.id] ?? botUsesWholePackage(bot, props.contents);
  async function setBot(bot: Bot, next: boolean) {
    setOverrides((current) => ({ ...current, [bot.id]: next }));
    const saved = await props.onSet(bot.id, next);
    if (!saved) {
      setOverrides((current) => {
        const nextOverrides = { ...current };
        delete nextOverrides[bot.id];
        return nextOverrides;
      });
    }
  }
  return (
    <fieldset class="plugin-bots" aria-label={t("plugins.bots.title")}>
      <For each={props.bots}>
        {(bot) => {
          return (
            <label class="plugin-bot" data-plugin-bot={bot.id}>
              <BotAvatar
                name={bot.name}
                shape={bot.picture?.shape}
                colour={bot.picture?.colour}
                value={bot.picture?.value ?? undefined}
                size="sm"
              />
              <span class="plugin-bot__text">
                <span class="plugin-bot__name">{bot.name}</span>
                <span class="plugin-bot__state">
                  {enabled(bot) ? t("package.enabled") : t("package.disabled")}
                </span>
              </span>
              <span class="switch plugin-bot__switch">
                <input
                  class="switch__input"
                  type="checkbox"
                  role="switch"
                  aria-checked={enabled(bot) ? "true" : "false"}
                  checked={enabled(bot)}
                  disabled={props.busy}
                  aria-label={t("plugins.bots.switch", { name: bot.name })}
                  onChange={(event) =>
                    void setBot(bot, event.currentTarget.checked).catch(() => undefined)
                  }
                />
                <span class="switch__track" aria-hidden="true">
                  <span class="switch__thumb" />
                </span>
              </span>
            </label>
          );
        }}
      </For>
    </fieldset>
  );
}
