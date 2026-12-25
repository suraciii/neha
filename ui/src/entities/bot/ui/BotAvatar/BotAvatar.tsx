import { Dynamic } from "@solidjs/web";
import { createMemo, Errored, Loading, Show } from "solid-js";

import { useReducedMotion } from "@/shared/lib/interaction";
import { resolvePicture } from "./engines";
import { pictureColour } from "./palette";
import type { BotAvatarProps } from "./types";

import "./BotAvatar.css";

// BotAvatar is the universal shell for every Bot avatar engine.
// It owns slot sizing, the corner status dot, reduced-motion listening,
// and safe fallback when a Bot has no persisted picture or names an engine
// this client does not know. Individual engines live under `./engines/`.
export default function BotAvatar(props: BotAvatarProps) {
  const state = () => props.state ?? "idle";
  const size = () => props.size ?? "md";
  const surface = () => props.surface ?? "app";
  const reducedMotion = useReducedMotion();
  const resolved = createMemo(() => resolvePicture(props.picture, props.name, props.engines));
  const colour = () => pictureColour(resolved().picture);

  const classes = () =>
    [
      "bav",
      `bav--${size()}`,
      `bav--${state()}`,
      surface() === "desktop-orb" ? "bav--desktop-orb" : "",
      colour() ? `bav-c--${colour()}` : "",
      props.class,
    ]
      .filter((part) => part)
      .join(" ");

  const showDot = () =>
    size() !== "xl" &&
    props.showDot !== false &&
    (state() === "waiting" || state() === "unread" || state() === "blocked");

  return (
    <div
      class={classes()}
      data-avatar-engine={resolved().engine.id}
      data-avatar-surface={surface() === "desktop-orb" ? "desktop-orb" : undefined}
      aria-hidden="true"
    >
      <Errored fallback={() => <span class="bav__art" aria-hidden="true" />}>
        <Loading fallback={<span class="bav__art" aria-hidden="true" />}>
          <Dynamic
            component={resolved().engine.Render}
            picture={resolved().picture}
            name={props.name}
            state={state()}
            size={size()}
            live={props.pose === "front"}
            chatCue={props.chatCue ?? null}
            reducedMotion={reducedMotion()}
          />
        </Loading>
      </Errored>
      <Show when={showDot()}>
        <span class="bav__dot" />
      </Show>
    </div>
  );
}
