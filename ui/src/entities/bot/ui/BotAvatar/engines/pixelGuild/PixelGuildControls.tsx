import { For } from "solid-js";

import type { PixelGuildCompanion, PixelGuildVariant } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import type { AvatarControlsProps } from "../../engine";
import type { PixelGuildPicture } from "./PixelGuildAvatar";
import {
  nextPixelGuildLook,
  PIXEL_GUILD_COMPANIONS,
  PIXEL_GUILD_VARIANTS,
  pixelGuildArt,
} from "./pixelGuildArt";

export const PIXEL_GUILD_LABEL_KEYS: Record<
  PixelGuildCompanion,
  Record<PixelGuildVariant, MessageKey>
> = {
  die: { a: "bot.picture.pixelGuild.die.a", b: "bot.picture.pixelGuild.die.b" },
  cat: { a: "bot.picture.pixelGuild.cat.a", b: "bot.picture.pixelGuild.cat.b" },
  kingfisher: {
    a: "bot.picture.pixelGuild.kingfisher.a",
    b: "bot.picture.pixelGuild.kingfisher.b",
  },
  mage: { a: "bot.picture.pixelGuild.mage.a", b: "bot.picture.pixelGuild.mage.b" },
  botanist: { a: "bot.picture.pixelGuild.botanist.a", b: "bot.picture.pixelGuild.botanist.b" },
  tinker: { a: "bot.picture.pixelGuild.tinker.a", b: "bot.picture.pixelGuild.tinker.b" },
  ghost: { a: "bot.picture.pixelGuild.ghost.a", b: "bot.picture.pixelGuild.ghost.b" },
  rabbit: { a: "bot.picture.pixelGuild.rabbit.a", b: "bot.picture.pixelGuild.rabbit.b" },
  crafter: { a: "bot.picture.pixelGuild.crafter.a", b: "bot.picture.pixelGuild.crafter.b" },
  bear: { a: "bot.picture.pixelGuild.bear.a", b: "bot.picture.pixelGuild.bear.b" },
  owl: { a: "bot.picture.pixelGuild.owl.a", b: "bot.picture.pixelGuild.owl.b" },
  dragon: { a: "bot.picture.pixelGuild.dragon.a", b: "bot.picture.pixelGuild.dragon.b" },
  penguin: { a: "bot.picture.pixelGuild.penguin.a", b: "bot.picture.pixelGuild.penguin.b" },
  jelly: { a: "bot.picture.pixelGuild.jelly.a", b: "bot.picture.pixelGuild.jelly.b" },
  fox: { a: "bot.picture.pixelGuild.fox.a", b: "bot.picture.pixelGuild.fox.b" },
  shroom: { a: "bot.picture.pixelGuild.shroom.a", b: "bot.picture.pixelGuild.shroom.b" },
};

export function pixelGuildLabel(
  companion: PixelGuildCompanion,
  variant: PixelGuildVariant,
): string {
  return t(PIXEL_GUILD_LABEL_KEYS[companion][variant]);
}

export default function PixelGuildControls(props: AvatarControlsProps<PixelGuildPicture>) {
  return (
    <div class="bpe__controls">
      <fieldset class="bpe__shapes">
        <legend class="bpe__legend">{t("bot.picture.pixelGuild.companion")}</legend>
        <div class="bpe__shape-grid">
          <For each={PIXEL_GUILD_COMPANIONS}>
            {(companion) => {
              const selected = () => props.picture.companion === companion;
              const label = () => pixelGuildLabel(companion, props.picture.variant);
              return (
                <button
                  class={`bpe__shape${selected() ? " is-selected" : ""}`}
                  type="button"
                  data-pixel-companion-option={companion}
                  aria-label={label()}
                  title={label()}
                  aria-pressed={selected() ? "true" : "false"}
                  disabled={props.disabled}
                  onClick={() => {
                    if (selected()) return;
                    props.onChange({ ...props.picture, companion });
                  }}
                >
                  <span
                    class="bpe__shape-icon bpe__shape-icon--pixel"
                    aria-hidden="true"
                    innerHTML={pixelGuildArt(companion, props.picture.variant).markup}
                  />
                </button>
              );
            }}
          </For>
        </div>
      </fieldset>

      <div class="bpe__grokbot-row">
        <fieldset class="bpe__gaze">
          <legend class="bpe__legend">{t("bot.picture.pixelGuild.variant")}</legend>
          <div class="bpe__gaze-list">
            <For each={PIXEL_GUILD_VARIANTS}>
              {(variant) => {
                const selected = () => props.picture.variant === variant;
                return (
                  <button
                    class={`bpe__gaze-option${selected() ? " is-selected" : ""}`}
                    type="button"
                    data-pixel-variant-option={variant}
                    aria-pressed={selected() ? "true" : "false"}
                    disabled={props.disabled}
                    onClick={() => {
                      if (selected()) return;
                      props.onChange({ ...props.picture, variant });
                    }}
                  >
                    {pixelGuildLabel(props.picture.companion, variant)}
                  </button>
                );
              }}
            </For>
          </div>
        </fieldset>

        <Button
          size="sm"
          class="bpe__shuffle-button"
          disabled={props.disabled}
          onClick={() => {
            const next = nextPixelGuildLook(props.picture);
            props.onChange(
              { engine: "pixel_guild", companion: next.companion, variant: next.variant },
              { announcement: pixelGuildLabel(next.companion, next.variant) },
            );
          }}
        >
          {t("bot.picture.pixelGuild.shuffle")}
        </Button>
      </div>
    </div>
  );
}
