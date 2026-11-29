import { Show } from "solid-js";

import "./BotAvatar.css";

// The Bot's picture, drawn the way the visual reference draws it: one solid
// saturated shape carrying the same pair of white eyes, so the Bots read as one
// family at roster size and as one Bot at a glance. The shape and the colour
// come from the name, so a Bot looks the same every time it appears and its
// colour never follows from its shape. The state is carried on the picture,
// never by a separate badge.

export type BotState = "idle" | "working" | "waiting" | "blocked" | "thinking" | "done" | "unread";

export type BotSize = "sm" | "md" | "lg";

export interface BotAvatarProps {
  name: string;
  state?: BotState;
  size?: BotSize;
  class?: string;
}

// The eight shapes, in the order the picture draws them.
export const BOT_SHAPES = [
  "circle",
  "blob",
  "squircle",
  "pill",
  "triangle",
  "hexagon",
  "cloud",
  "drop",
] as const;

// The eleven colours, in the order the picture draws them.
export const BOT_COLOURS = [
  "amber",
  "black",
  "blue",
  "brown",
  "gray",
  "green",
  "magenta",
  "orange",
  "red",
  "teal",
  "violet",
] as const;

export type BotShape = (typeof BOT_SHAPES)[number];
export type BotColour = (typeof BOT_COLOURS)[number];

// FNV-1a over the name, then the SplitMix32 finalizer. The finalizer pulls
// the high bits down, so two names that differ in one letter do not land on
// neighbouring shapes.
function hashName(name: string): number {
  let hash = 0x811c9dc5;
  for (let index = 0; index < name.length; index += 1) {
    hash ^= name.charCodeAt(index);
    hash = Math.imul(hash, 0x01000193);
  }
  hash = Math.imul(hash ^ (hash >>> 16), 0x21f0aaad);
  hash = Math.imul(hash ^ (hash >>> 15), 0x735a2d97);
  hash ^= hash >>> 15;
  return hash >>> 0;
}

// The hash is spent in two bands: the shape takes the low one and the colour
// the next. The fallbacks never fire, because the index always lands on a
// member of the list.
export function botShape(name: string): BotShape {
  return BOT_SHAPES[hashName(name) % BOT_SHAPES.length] ?? "circle";
}

export function botColour(name: string): BotColour {
  const band = Math.floor(hashName(name) / BOT_SHAPES.length);
  return BOT_COLOURS[band % BOT_COLOURS.length] ?? "gray";
}

// The shape the picture draws. The shapes are drawn in a 32-unit box, so the
// same geometry holds at every size; the cloud is a union of circles, which is
// why it is the one group rather than one element.
function shapeArt(shape: BotShape) {
  switch (shape) {
    case "circle":
      return <circle class="bav__shape" cx="16" cy="16" r="16" />;
    case "blob":
      return (
        <path
          class="bav__shape"
          d="M17.2 1.3C26 1.3 31.3 7.8 31.3 16.1C31.3 24.4 25.2 30.9 15.9 30.7C7.2 30.5 1.2 24.4 1.4 16.3C1.6 8.2 8.6 1.3 17.2 1.3Z"
        />
      );
    case "squircle":
      return <rect class="bav__shape" x="0.6" y="0.6" width="30.8" height="30.8" rx="9.4" />;
    case "pill":
      return <rect class="bav__shape" x="0.2" y="5.6" width="31.6" height="20.8" rx="10.4" />;
    case "triangle":
      return (
        <path
          class="bav__shape"
          d="M17.36 3.16L30.04 27.04Q31.4 29.6 28.5 29.6L3.5 29.6Q0.6 29.6 1.96 27.04L14.64 3.16Q16 0.6 17.36 3.16Z"
        />
      );
    case "hexagon":
      return (
        <path
          class="bav__shape"
          d="M18.75 1.94L26.42 6.51Q29.16 8.15 29.16 11.35L29.16 20.65Q29.16 23.85 26.42 25.49L18.75 30.06Q16 31.7 13.25 30.06L5.58 25.49Q2.84 23.85 2.84 20.65L2.84 11.35Q2.84 8.15 5.58 6.51L13.25 1.94Q16 0.3 18.75 1.94Z"
        />
      );
    case "cloud":
      return (
        <g class="bav__shape">
          <circle cx="11.6" cy="10.4" r="7" />
          <circle cx="20.6" cy="9.8" r="7.6" />
          <circle cx="8.4" cy="17.2" r="6" />
          <circle cx="24.2" cy="16.6" r="6.4" />
          <circle cx="12.4" cy="22.2" r="5.6" />
          <circle cx="19.8" cy="22.6" r="5.4" />
          <circle cx="16" cy="16.4" r="6.6" />
        </g>
      );
    case "drop":
      return (
        <path
          class="bav__shape"
          d="M16 0.6C13.3 6.4 3.4 14.2 3.4 21C3.4 27.5 8.9 31.9 16 31.9C23.1 31.9 28.6 27.5 28.6 21C28.6 14.2 18.7 6.4 16 0.6Z"
        />
      );
  }
}

// The Bot's picture. It takes the Bot's name and its state, and it draws the
// shape, the colour, the eyes and the state mark the design calls for. The
// eyes are the same pair for every Bot: their angle and the way they sit on
// the left of the shape are the family signature.
export default function BotAvatar(props: BotAvatarProps) {
  const state = () => props.state ?? "idle";
  const size = () => props.size ?? "md";

  const classes = () =>
    [
      "bav",
      `bav--${size()}`,
      `bav--${state()}`,
      `bav-shape--${botShape(props.name)}`,
      `bav-c--${botColour(props.name)}`,
      props.class,
    ]
      .filter((part) => part)
      .join(" ");

  return (
    <div class={classes()} aria-hidden="true">
      <svg class="bav__art" viewBox="0 0 32 32" aria-hidden="true">
        {shapeArt(botShape(props.name))}
        <g class="bav__eyes">
          <path
            class="bav__eye bav__eye--left"
            d="M7.01 13.83L6.11 15.06L5.46 16.11L5.06 16.95L4.92 17.6L5.04 18.05L5.21 18.39L5.43 18.61L5.71 18.73L6.05 18.73L6.47 18.5L6.98 18.05L7.57 17.37L8.25 16.47L8.81 15.71L9.26 15.09L9.6 14.61L9.83 14.28L9.97 13.91L10.02 13.52L9.99 13.09L9.88 12.64L9.71 12.3L9.49 12.08L9.21 11.97L8.87 11.97L8.39 12.28L7.77 12.9Z"
          />
          <path
            class="bav__eye bav__eye--right"
            d="M13.15 13.99L13.04 14.45L13.06 15.12L13.23 16.02L13.54 17.15L13.99 18.5L14.47 19.54L14.98 20.28L15.52 20.7L16.08 20.81L16.53 20.78L16.87 20.61L17.09 20.3L17.21 19.85L17.15 19.15L16.92 18.19L16.53 16.98L15.97 15.52L15.43 14.42L14.92 13.68L14.45 13.32L13.99 13.32L13.63 13.43L13.35 13.66Z"
          />
        </g>
      </svg>
      <Show when={state() === "waiting" || state() === "unread"}>
        <span class="bav__dot" />
      </Show>
    </div>
  );
}
