import { For } from "solid-js";

import type { GrokbotGaze, GrokbotShape } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import ColourPicker from "../../ColourPicker";
import type { AvatarControlsProps } from "../../engine";
import { botColourLabel } from "../../palette";
import type { GrokbotPicture } from "./GrokbotAvatar";
import { GROKBOT_GAZES, GROKBOT_SHAPES, grokbotArt, nextGrokbotLook } from "./grokbotArt";

export const GROKBOT_SHAPE_LABEL_KEYS: Record<GrokbotShape, MessageKey> = {
  blob: "bot.picture.grokbot.shape.blob",
  pebble: "bot.picture.grokbot.shape.pebble",
  squircle: "bot.picture.grokbot.shape.squircle",
  tablet: "bot.picture.grokbot.shape.tablet",
  wedge: "bot.picture.grokbot.shape.wedge",
  hex: "bot.picture.grokbot.shape.hex",
  cloud: "bot.picture.grokbot.shape.cloud",
  teardrop: "bot.picture.grokbot.shape.teardrop",
};

export const GROKBOT_GAZE_LABEL_KEYS: Record<GrokbotGaze, MessageKey> = {
  up: "bot.picture.grokbot.gaze.up",
  left: "bot.picture.grokbot.gaze.left",
};

export default function GrokbotControls(props: AvatarControlsProps<GrokbotPicture>) {
  return (
    <div class="bpe__controls">
      <fieldset class="bpe__shapes">
        <legend class="bpe__legend">{t("bot.picture.grokbot.shape")}</legend>
        <div class="bpe__shape-grid">
          <For each={GROKBOT_SHAPES}>
            {(shape) => {
              const selected = () => props.picture.shape === shape;
              const label = () => t(GROKBOT_SHAPE_LABEL_KEYS[shape]);
              return (
                <button
                  class={`bpe__shape${selected() ? " is-selected" : ""}`}
                  type="button"
                  data-grokbot-shape-option={shape}
                  aria-label={label()}
                  title={label()}
                  aria-pressed={selected() ? "true" : "false"}
                  disabled={props.disabled}
                  onClick={() => {
                    if (selected()) return;
                    props.onChange(
                      { ...props.picture, shape },
                      {
                        announcement: t("bot.picture.grokbot.updated", {
                          colour: botColourLabel(props.picture.colour),
                        }),
                      },
                    );
                  }}
                >
                  <span
                    class={`bpe__shape-icon bav-c--${props.picture.colour}`}
                    aria-hidden="true"
                    innerHTML={grokbotArt(shape, props.picture.gaze).markup}
                  />
                </button>
              );
            }}
          </For>
        </div>
      </fieldset>

      <div class="bpe__grokbot-row">
        <fieldset class="bpe__gaze">
          <legend class="bpe__legend">{t("bot.picture.grokbot.gaze")}</legend>
          <div class="bpe__gaze-list">
            <For each={GROKBOT_GAZES}>
              {(gaze) => {
                const selected = () => props.picture.gaze === gaze;
                return (
                  <button
                    class={`bpe__gaze-option${selected() ? " is-selected" : ""}`}
                    type="button"
                    data-grokbot-gaze-option={gaze}
                    aria-pressed={selected() ? "true" : "false"}
                    disabled={props.disabled}
                    onClick={() => {
                      if (selected()) return;
                      props.onChange({ ...props.picture, gaze });
                    }}
                  >
                    {t(GROKBOT_GAZE_LABEL_KEYS[gaze])}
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
            const next = nextGrokbotLook(props.picture);
            props.onChange(
              { ...props.picture, shape: next.shape, gaze: next.gaze },
              {
                announcement: t("bot.picture.grokbot.updated", {
                  colour: botColourLabel(props.picture.colour),
                }),
              },
            );
          }}
        >
          {t("bot.picture.grokbot.shuffle")}
        </Button>
      </div>

      <ColourPicker
        colour={props.picture.colour}
        legendKey="bot.picture.grokbot.colour"
        disabled={props.disabled}
        onPick={(colour) => props.onChange({ ...props.picture, colour }, { colourChanged: true })}
      />
    </div>
  );
}
