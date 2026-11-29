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
// same geometry holds at every size; the three traced outlines follow the
// reference chart's rounded triangle, lobed cloud, and organic blob.
function shapeArt(shape: BotShape) {
  switch (shape) {
    case "circle":
      return <circle class="bav__shape" cx="16" cy="16" r="16" />;
    case "blob":
      return (
        <path
          class="bav__shape"
          d="M31.75 16.59L31.75 18.67L31.38 20.69L30.64 22.66L29.57 24.43L28.19 26.01L26.64 27.36L24.9 28.48L23.05 29.26L21.09 29.72L18.24 29.71L14.51 29.26L11.79 28.69L10.09 28.03L8.41 27.24L6.74 26.34L5.17 25.23L3.68 23.9L2.38 22.36L1.25 20.6L0.47 18.68L0.02 16.6L0.02 14.51L0.47 12.43L1.25 10.5L2.38 8.75L3.62 7.14L4.99 5.7L6.5 4.47L8.15 3.45L9.86 2.62L11.63 1.95L13.45 1.4L15.32 0.95L17.22 0.84L19.14 1.06L20.99 1.57L22.75 2.37L24.42 3.33L26 4.46L27.46 5.74L28.82 7.18L29.95 8.81L30.85 10.62L31.41 12.53L31.64 14.55Z"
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
          d="M29.72 20.83L31.06 24.11L31.46 26.57L30.93 28.22L29.77 29.38L28 30.05L21.51 30.39L10.31 30.39L3.82 30.05L2.05 29.38L0.94 28.2L0.5 26.51L0.5 24.78L0.94 23.01L2.29 20.33L4.53 16.73L5.87 14.44L6.33 13.44L7.54 11.24L9.51 7.82L11.04 5.33L12.14 3.77L13.49 2.54L15.1 1.64L16.72 1.64L18.33 2.54L19.68 3.77L20.78 5.33L22.91 8.8L26.08 14.17L28.01 17.44L28.7 18.6Z"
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
        <path
          class="bav__shape"
          d="M31.43 17L31.63 18.25L31.63 19.51L31.44 20.76L31.05 21.96L30.47 23.09L29.68 24.06L28.66 24.88L27.58 25.54L26.42 26.07L25.09 26.22L23.57 26.01L21.57 26.58L19.07 27.93L16.86 28.61L14.92 28.61L13.1 28.16L11.41 27.26L9.93 26.91L8.64 27.11L7.37 27.11L6.09 26.91L4.48 26.02L2.55 24.44L1.25 23.1L0.58 22L0.14 20.82L-0.06 19.55L0.39 17.73L1.49 15.36L2.49 13.75L3.39 12.89L4.07 11.41L4.53 9.33L5.44 7.41L6.78 5.64L8.47 4.31L10.51 3.42L12.62 3.19L14.8 3.62L16.34 4.08L17.26 4.56L18.75 4.76L20.82 4.7L22.39 4.8L23.47 5.06L24.89 5.87L26.67 7.22L27.81 8.98L28.32 11.16L28.91 12.72L29.59 13.67L30.28 14.7L30.97 15.81Z"
        />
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
