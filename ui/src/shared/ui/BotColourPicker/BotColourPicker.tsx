import { For } from "solid-js";
import { t } from "@/shared/i18n";
import { BOT_PICTURE_COLOURS, type BotColour, botColourLabel } from "@/shared/ui/BotAvatar";

// The create page and New Bot choose from the same eleven measured die colours.
// Picking a colour never changes the roll; the caller owns that result.
export default function BotColourPicker(props: {
  colour: BotColour;
  disabled?: boolean;
  onPick: (colour: BotColour) => void;
}) {
  return (
    <fieldset class="create-bot__colours">
      <legend class="create-bot__legend">{t("bots.new.colour")}</legend>
      <For each={BOT_PICTURE_COLOURS}>
        {(colour) => (
          <button
            class={`create-bot__colour${colour === props.colour ? " is-selected" : ""}`}
            type="button"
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
