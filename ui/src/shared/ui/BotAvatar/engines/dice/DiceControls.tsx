import { t } from "@/shared/i18n";
import { rollNextD20 } from "@/shared/lib/bots";
import Button from "@/shared/ui/Button";
import ColourPicker from "../../ColourPicker";
import type { AvatarControlsProps } from "../../engine";
import { botColourLabel } from "../../palette";
import type { DicePicture } from "./DiceAvatar";

export default function DiceControls(props: AvatarControlsProps<DicePicture>) {
  return (
    <div class="bpe__controls">
      <div class="bpe__roll">
        <Button
          class="bpe__roll-button"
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
        </Button>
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
