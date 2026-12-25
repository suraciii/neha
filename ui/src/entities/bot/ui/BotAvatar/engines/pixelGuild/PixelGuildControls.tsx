import { For } from "solid-js";

import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import type { AvatarControlsProps } from "../../engine";
import ShapeOptionButton from "../ShapeOptionButton";
import {
  nextPixelGuildLook,
  PIXEL_GUILD_COMPANIONS,
  PIXEL_GUILD_VARIANTS,
  pixelGuildLabel,
} from "./meta";
import type { PixelGuildPicture } from "./PixelGuildAvatar";
import { pixelGuildArt } from "./pixelGuildArt";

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
                <ShapeOptionButton
                  data-pixel-companion-option={companion}
                  label={label()}
                  selected={selected()}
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
                </ShapeOptionButton>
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
