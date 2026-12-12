import { t } from "@/shared/i18n";
import { rollNextD20 } from "@/shared/lib/d20";
import ColourPicker from "../../ColourPicker";
import type { AvatarControlsProps } from "../../engine";
import { botColourLabel } from "../../palette";
import type { DicePicture } from "./DiceAvatar";

export default function DiceControls(props: AvatarControlsProps<DicePicture>) {
  return (
    <div class="bpe__controls">
      <div class="bpe__roll">
        <button
          class="btn btn--quiet bpe__roll-button"
          type="button"
          disabled={props.disabled}
          onClick={() =>
            props.onChange(
              { ...props.picture, value: rollNextD20(props.picture.value) },
              {
                announcement: t("bot.picture.dice.updated", {
                  colour: botColourLabel(props.picture.colour),
                }),
              },
            )
          }
        >
          {t("bots.new.roll")}
        </button>
      </div>
      <ColourPicker
        colour={props.picture.colour}
        legendKey="bots.new.colour"
        disabled={props.disabled}
        onPick={(colour) => props.onChange({ ...props.picture, colour }, { colourChanged: true })}
      />
    </div>
  );
}
