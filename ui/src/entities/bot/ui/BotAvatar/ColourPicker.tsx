import { For } from "solid-js";

import { type MessageKey, t } from "@/shared/i18n";
import { BOT_PICTURE_COLOURS, type BotColour, botColourLabel } from "./palette";

// Reusable eleven-colour swatch picker for any avatar engine that uses Neha's
// shared coat palette. Picking a colour changes only the colour; the caller
// owns all other engine parameters.
export default function ColourPicker(props: {
  colour: BotColour;
  legendKey?: MessageKey;
  disabled?: boolean;
  onPick: (colour: BotColour) => void;
}) {
  return (
    <fieldset class="bpe__colours">
      <legend class="bpe__legend">{t(props.legendKey ?? "bot.picture.colour")}</legend>
      <For each={BOT_PICTURE_COLOURS}>
        {(colour) => (
          <button
            class={`bpe__colour${colour === props.colour ? " is-selected" : ""}`}
            type="button"
            data-colour-swatch={colour}
            aria-label={botColourLabel(colour)}
            aria-pressed={colour === props.colour ? "true" : "false"}
            disabled={props.disabled}
            style={`--swatch: var(--bav-c-${colour})`}
            onClick={() => props.onPick(colour)}
          />
        )}
      </For>
    </fieldset>
  );
}
