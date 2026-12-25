import { createUniqueId, For, Show } from "solid-js";

import { type MessageKey, t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import ColourPicker from "../../ColourPicker";
import type { AvatarControlsProps } from "../../engine";
import { type BotColour, botColourLabel } from "../../palette";
import type { BotState } from "../../types";
import ShapeOptionButton from "../ShapeOptionButton";
import { staticCatPose } from "./beats";
import type { CatCoatsPicture, CatEarsPicture } from "./CatAvatar";
import {
  CAT_COATS_IDS,
  CAT_COATS_LABEL_KEYS,
  CAT_EARS_IDS,
  CAT_EARS_LABEL_KEYS,
  nextCatOption,
} from "./meta";
import { type CatSeries, renderCatSvg } from "./paint";

const PREVIEW_STATES: readonly { state: BotState; labelKey: MessageKey }[] = [
  { state: "idle", labelKey: "bot.picture.cats.state.idle" },
  { state: "thinking", labelKey: "bot.picture.cats.state.thinking" },
  { state: "working", labelKey: "bot.picture.cats.state.working" },
  { state: "waiting", labelKey: "bot.picture.cats.state.waiting" },
  { state: "blocked", labelKey: "bot.picture.cats.state.blocked" },
  { state: "done", labelKey: "bot.picture.cats.state.done" },
];

function CatPickerGrid<T extends string>(props: {
  series: CatSeries;
  items: readonly T[];
  selected: T;
  labelKey: (id: T) => MessageKey;
  colour?: BotColour;
  disabled?: boolean;
  previewState?: BotState;
  onPreviewState?: (state: BotState) => void;
  onPick: (id: T) => void;
  onShuffle: () => void;
}) {
  const uidBase = `bpe-cat-${createUniqueId()}`;
  const activePreviewState = () => props.previewState ?? "idle";

  return (
    <>
      <fieldset class="bpe__shapes">
        <legend class="bpe__legend">{t("bot.picture.cats.character")}</legend>
        <div class="bpe__shape-grid">
          <For each={props.items}>
            {(id, index) => {
              const selected = () => props.selected === id;
              const label = () => t(props.labelKey(id));
              const iconMarkup = () =>
                renderCatSvg(props.series, index() + 1, staticCatPose("idle", index() + 1), {
                  uid: `${uidBase}-${index()}`,
                });
              return (
                <ShapeOptionButton
                  data-cat-option={id}
                  label={label()}
                  selected={selected()}
                  disabled={props.disabled}
                  onClick={() => {
                    if (selected()) return;
                    props.onPick(id);
                  }}
                >
                  <span
                    class={`bpe__shape-icon bpe__shape-icon--cat${props.colour ? ` bav-c--${props.colour}` : ""}`}
                    aria-hidden="true"
                    innerHTML={iconMarkup()}
                  />
                </ShapeOptionButton>
              );
            }}
          </For>
        </div>
      </fieldset>

      <div class="bpe__cat-actions">
        <Show when={props.onPreviewState}>
          {(onPreview) => (
            <fieldset class="bpe__cat-states">
              <legend class="bpe__legend">{t("bot.picture.cats.preview")}</legend>
              <div class="bpe__cat-state-list">
                <For each={PREVIEW_STATES}>
                  {(item) => {
                    const selected = () => activePreviewState() === item.state;
                    return (
                      <button
                        class={`bpe__gaze-option${selected() ? " is-selected" : ""}`}
                        type="button"
                        data-cat-state-option={item.state}
                        aria-pressed={selected() ? "true" : "false"}
                        disabled={props.disabled}
                        onClick={() => {
                          if (selected() && item.state === "done") {
                            // Re-clicking the one-shot "Done" celebration replays it cleanly.
                            onPreview()("idle");
                            queueMicrotask(() => onPreview()("done"));
                            return;
                          }
                          onPreview()(item.state);
                        }}
                      >
                        {t(item.labelKey)}
                      </button>
                    );
                  }}
                </For>
              </div>
            </fieldset>
          )}
        </Show>

        <Button
          size="sm"
          class="bpe__shuffle-button"
          disabled={props.disabled}
          onClick={props.onShuffle}
        >
          {t("bot.picture.cats.shuffle")}
        </Button>
      </div>
    </>
  );
}

export function CatEarsControls(props: AvatarControlsProps<CatEarsPicture>) {
  return (
    <div class="bpe__controls">
      <CatPickerGrid
        series="A"
        items={CAT_EARS_IDS}
        selected={props.picture.cat}
        labelKey={(id) => CAT_EARS_LABEL_KEYS[id]}
        colour={props.picture.colour}
        disabled={props.disabled}
        previewState={props.previewState}
        onPreviewState={props.onPreviewState}
        onPick={(cat) => props.onChange({ ...props.picture, cat })}
        onShuffle={() => {
          const cat = nextCatOption(CAT_EARS_IDS, props.picture.cat);
          props.onChange(
            { ...props.picture, cat },
            {
              announcement: t("bot.picture.catEars.summary", {
                colour: botColourLabel(props.picture.colour),
                cat: t(CAT_EARS_LABEL_KEYS[cat]),
              }),
            },
          );
        }}
      />
      <ColourPicker
        colour={props.picture.colour}
        legendKey="bot.picture.cats.colour"
        disabled={props.disabled}
        onPick={(colour) => props.onChange({ ...props.picture, colour }, { colourChanged: true })}
      />
    </div>
  );
}

export function CatCoatsControls(props: AvatarControlsProps<CatCoatsPicture>) {
  return (
    <div class="bpe__controls">
      <CatPickerGrid
        series="B"
        items={CAT_COATS_IDS}
        selected={props.picture.cat}
        labelKey={(id) => CAT_COATS_LABEL_KEYS[id]}
        disabled={props.disabled}
        previewState={props.previewState}
        onPreviewState={props.onPreviewState}
        onPick={(cat) => props.onChange({ ...props.picture, cat })}
        onShuffle={() => {
          const cat = nextCatOption(CAT_COATS_IDS, props.picture.cat);
          props.onChange({ ...props.picture, cat }, { announcement: t(CAT_COATS_LABEL_KEYS[cat]) });
        }}
      />
    </div>
  );
}
