import type { BotPicture } from "@/shared/api";
import type { AvatarRenderProps } from "../../engine";
import { GUMMY_ASSETS } from "./gummyArt";

export type GummyPicture = Extract<BotPicture, { engine: "gummy" }>;

export default function GummyAvatar(props: AvatarRenderProps<GummyPicture>) {
  const asset = () => GUMMY_ASSETS[props.picture.material];
  const xl = () => props.size === "xl";

  return (
    <div
      class="bav__art bav__art--gummy"
      data-gummy-material={props.picture.material}
      aria-hidden="true"
    >
      <img
        class="bav__gummy"
        src={xl() ? asset().s192 : asset().s96}
        srcset={xl() ? undefined : `${asset().s96} 1x, ${asset().s192} 2x`}
        alt=""
        draggable={false}
        decoding="async"
      />
    </div>
  );
}
