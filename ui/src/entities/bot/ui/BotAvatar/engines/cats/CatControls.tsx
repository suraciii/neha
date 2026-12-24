import { createUniqueId, For, Show } from "solid-js";

import type { CatCoatsId, CatEarsId } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import ColourPicker from "../../ColourPicker";
import type { AvatarControlsProps } from "../../engine";
import { type BotColour, botColourLabel } from "../../palette";
import type { BotState } from "../../types";
import ShapeOptionButton from "../ShapeOptionButton";
import { staticCatPose } from "./beats";
import type { CatCoatsPicture, CatEarsPicture } from "./CatAvatar";
import { CAT_COATS_IDS, CAT_EARS_IDS, type CatSeries, renderCatSvg } from "./paint";

export const CAT_EARS_LABEL_KEYS: Record<CatEarsId, MessageKey> = {
  listen: "bot.picture.catEars.listen",
  side: "bot.picture.catEars.side",
  grin: "bot.picture.catEars.grin",
  wink: "bot.picture.catEars.wink",
  perch: "bot.picture.catEars.perch",
  hello: "bot.picture.catEars.hello",
  nap: "bot.picture.catEars.nap",
  wonder: "bot.picture.catEars.wonder",
};

export const CAT_COATS_LABEL_KEYS: Record<CatCoatsId, MessageKey> = {
  calico: "bot.picture.catCoats.calico",
  tuxedo: "bot.picture.catCoats.tuxedo",
  marmalade: "bot.picture.catCoats.marmalade",
  siamese: "bot.picture.catCoats.siamese",
  silver: "bot.picture.catCoats.silver",
  peach: "bot.picture.catCoats.peach",
  butter: "bot.picture.catCoats.butter",
  snow: "bot.picture.catCoats.snow",
};

const PREVIEW_STATES: readonly { state: BotState; labelKey: MessageKey }[] = [
  { state: "idle", labelKey: "bot.picture.cats.state.idle" },
  { state: "thinking", labelKey: "bot.picture.cats.state.thinking" },
  { state: "working", labelKey: "bot.picture.cats.state.working" },
  { state: "waiting", labelKey: "bot.picture.cats.state.waiting" },
  { state: "blocked", labelKey: "bot.picture.cats.state.blocked" },
  { state: "done", labelKey: "bot.picture.cats.state.done" },
];

// One uniformly different value from the list: the shared "random" step for
// both Cat series, so the editor and its shuffle controls never repeat the
// current coat or pose.
export function nextCatOption<T extends string>(items: readonly T[], current: T): T {
  const currentIdx = items.indexOf(current);
  const count = items.length;
  let pick: number;
  if (typeof crypto !== "undefined" && typeof crypto.getRandomValues === "function") {
    const buf = new Uint32Array(1);
    crypto.getRandomValues(buf);
    pick = (buf[0] ?? 0) % (count - 1);
  } else {
    pick = Math.floor(Math.random() * (count - 1));
  }
  const nextIdx = currentIdx >= 0 && pick >= currentIdx ? pick + 1 : pick;
  return items[nextIdx] ?? items[0] ?? current;
}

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
