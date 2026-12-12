import { t } from "@/shared/i18n";
import { rollD20 } from "@/shared/lib/d20";
import ColourPicker from "../../ColourPicker";
import type { AvatarControlsProps } from "../../engine";
import type { DicePicture } from "./DiceAvatar";

export default function DiceControls(props: AvatarControlsProps<DicePicture>) {
  return (
    <div class="bpe__controls">
      <div class="bpe__roll">
        <button
          class="btn btn--quiet bpe__roll-button"
          type="button"
          disabled={props.disabled}
          onClick={() => props.onChange({ ...props.picture, value: rollD20() })}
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
