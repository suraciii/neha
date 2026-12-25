import { For, Show } from "solid-js";

import { t } from "@/shared/i18n";
import type { AvatarControlsProps } from "../../engine";
import type { VermilionPicture } from "./VermilionAvatar";
import { VERMILION_CUE_LABEL_KEYS, VERMILION_CUES } from "./vermilionMotion";

export default function VermilionControls(props: AvatarControlsProps<VermilionPicture>) {
  const activeCue = () => props.previewCue?.cue ?? null;

  return (
    <div class="bpe__controls">
      <p class="bpe__vermilion-note">{t("bot.picture.vermilion.note")}</p>
      <Show when={props.onPreviewCue}>
        {(onPreview) => (
          <fieldset class="bpe__cat-states">
            <legend class="bpe__legend">{t("bot.picture.vermilion.motion")}</legend>
            <div class="bpe__cat-state-list">
              <For each={VERMILION_CUES}>
                {(cue) => {
                  const selected = () => activeCue() === cue;
                  return (
                    <button
                      type="button"
                      class={`bpe__gaze-option${selected() ? " is-selected" : ""}`}
                      data-vermilion-preview={cue}
                      aria-pressed={selected() ? "true" : "false"}
                      disabled={props.disabled}
                      onClick={() => onPreview()(cue)}
                    >
                      {t(VERMILION_CUE_LABEL_KEYS[cue])}
                    </button>
                  );
                }}
              </For>
            </div>
          </fieldset>
        )}
      </Show>
    </div>
  );
}
