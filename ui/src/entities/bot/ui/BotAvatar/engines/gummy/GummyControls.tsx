import { For, Show } from "solid-js";

import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import type { AvatarControlsProps } from "../../engine";
import type { GummyPicture } from "./GummyAvatar";
import { GUMMY_ASSETS, GUMMY_MATERIALS, gummyMaterialLabel, nextGummyMaterial } from "./gummyArt";

export default function GummyControls(props: AvatarControlsProps<GummyPicture>) {
  return (
    <div class="bpe__controls">
      <fieldset class="bpe__shapes">
        <legend class="bpe__legend">{t("bot.picture.gummy.material")}</legend>
        <div class="bpe__gummy-grid">
          <For each={GUMMY_MATERIALS}>
            {(material) => {
              const selected = () => props.picture.material === material;
              const label = () => gummyMaterialLabel(material);
              const asset = GUMMY_ASSETS[material];
              return (
                <button
                  class={`bpe__gummy-option${selected() ? " is-selected" : ""}`}
                  type="button"
                  data-gummy-material-option={material}
                  aria-pressed={selected() ? "true" : "false"}
                  disabled={props.disabled}
                  onClick={() => {
                    if (selected()) return;
                    props.onChange({ engine: "gummy", material });
                  }}
                >
                  <img
                    class="bpe__gummy-thumb"
                    src={asset.s96}
                    srcset={`${asset.s96} 1x, ${asset.s192} 2x`}
                    alt=""
                    draggable={false}
                    decoding="async"
                    aria-hidden="true"
                  />
                  <span class="bpe__gummy-label">{label()}</span>
                  <Show when={selected()}>
                    <span class="bpe__gummy-check" aria-hidden="true">
                      <Icon name="check" size="sm" />
                    </span>
                  </Show>
                </button>
              );
            }}
          </For>
        </div>
      </fieldset>

      <div class="bpe__roll">
        <Button
          size="sm"
          class="bpe__shuffle-button"
          disabled={props.disabled}
          onClick={() => {
            const material = nextGummyMaterial(props.picture.material);
            props.onChange(
              { engine: "gummy", material },
              { announcement: gummyMaterialLabel(material) },
            );
          }}
        >
          {t("bot.picture.gummy.shuffle")}
        </Button>
      </div>
    </div>
  );
}
