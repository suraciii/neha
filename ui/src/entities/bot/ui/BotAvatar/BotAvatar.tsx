import { Dynamic } from "@solidjs/web";
import { createEffect, createMemo, createSignal, Errored, Loading, Show } from "solid-js";

import { useReducedMotion } from "@/shared/lib/interaction";
import { resolvePicture } from "./engines";
import { pictureColour } from "./palette";
import {
  hasIntersectionObserver,
  observeAvatarSize,
  observeAvatarVisibility,
  playsRosterWorkMotion,
  ROSTER_WORK_MIN_SIZE_PX,
} from "./rosterWork";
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
  let rootEl!: HTMLDivElement;
  const [measuredWidth, setMeasuredWidth] = createSignal(0);
  const [visible, setVisible] = createSignal(!hasIntersectionObserver());
  // A running Bot can be marked unread; the roster still passes `unread` as
  // the shell state so the corner dot stays, while the working motion tier
  // reads its semantics from the row's running tone through this request.
  const rosterWorkTier = createMemo(
    () => props.motion === "roster-work" && (state() === "working" || state() === "unread"),
  );
  const admitted = createMemo(() => rosterWorkTier() && measuredWidth() >= ROSTER_WORK_MIN_SIZE_PX);
  const engineMotion = createMemo(() =>
    admitted() && props.pose !== "front" ? "roster-work" : undefined,
  );
  const engineState = createMemo(() => (engineMotion() ? "working" : state()));
  const motionActive = createMemo(
    () =>
      engineMotion() !== undefined && playsRosterWorkMotion(resolved().engine.id, measuredWidth()),
  );

  createEffect(
    () => rosterWorkTier(),
    (tier) => {
      if (!tier || rootEl == null) {
        setMeasuredWidth(0);
        return;
      }
      return observeAvatarSize(rootEl, (width) => setMeasuredWidth(width));
    },
  );

  createEffect(
    () => rosterWorkTier(),
    (tier) => {
      if (!tier || rootEl == null) return;
      setVisible(!hasIntersectionObserver());
      return observeAvatarVisibility(rootEl, setVisible);
    },
  );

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
      ref={rootEl}
      class={classes()}
      data-avatar-engine={resolved().engine.id}
      data-avatar-motion={rosterWorkTier() ? "roster-work" : undefined}
      data-avatar-motion-active={motionActive() ? "true" : undefined}
      data-avatar-surface={surface() === "desktop-orb" ? "desktop-orb" : undefined}
      aria-hidden="true"
    >
      <Errored fallback={() => <span class="bav__art" aria-hidden="true" />}>
        <Loading fallback={<span class="bav__art" aria-hidden="true" />}>
          <Dynamic
            component={resolved().engine.Render}
            picture={resolved().picture}
            name={props.name}
            state={engineState()}
            size={size()}
            live={props.pose === "front"}
            chatCue={props.chatCue ?? null}
            motion={engineMotion()}
            visible={visible()}
            boxWidth={measuredWidth()}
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
