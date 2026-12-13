import { createEffect, createSignal, createUniqueId, For } from "solid-js";
import type { Bot } from "@/shared/api";
import { t } from "@/shared/i18n";
import { botDisplayName } from "@/shared/lib/computerIdentity";
import BotAvatar from "@/shared/ui/BotAvatar";
import Switch from "@/shared/ui/Switch";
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
          const switchId = createUniqueId();
          const name = () => botDisplayName(bot, props.bots, []);
          return (
            <label class="plugin-bot" for={switchId} data-plugin-bot={bot.id}>
              <BotAvatar name={bot.name} picture={bot.picture} size="sm" />
              <span class="plugin-bot__text">
                <span class="plugin-bot__name">{name()}</span>
                <span class="plugin-bot__state">
                  {enabled(bot) ? t("package.enabled") : t("package.disabled")}
                </span>
              </span>
              <Switch
                embedded
                id={switchId}
                class="plugin-bot__switch"
                checked={enabled(bot)}
                disabled={props.busy}
                ariaLabel={t("plugins.bots.switch", { name: name() })}
                onChange={(next) => void setBot(bot, next).catch(() => undefined)}
              />
            </label>
          );
        }}
      </For>
    </fieldset>
  );
}
