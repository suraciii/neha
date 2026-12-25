import { For, Show } from "solid-js";

import { type MessageKey, t } from "@/shared/i18n";
import type { AvatarControlsProps } from "../../engine";
import type { VermilionPicture } from "./VermilionAvatar";
import { VERMILION_CUES, type VermilionCue } from "./vermilionMotion";

export const VERMILION_CUE_LABEL_KEYS: Record<VermilionCue, MessageKey> = {
  empty: "bot.picture.vermilion.cue.empty",
  typing: "bot.picture.vermilion.cue.typing",
  work: "bot.picture.vermilion.cue.work",
  ask: "bot.picture.vermilion.cue.ask",
  done: "bot.picture.vermilion.cue.done",
};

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
