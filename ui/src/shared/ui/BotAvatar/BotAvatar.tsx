import { Show } from "solid-js";

import "./BotAvatar.css";

// The Bot's picture, drawn the way the product draws it: one solid saturated
// shape carrying the same pair of white eyes, so the Bots read as one family at
// roster size and as one Bot at a glance. The shape is one of the product's
// twenty-six and the colour one of its eleven; both come from the name, so a
// Bot looks the same every time it appears and its colour never follows from
// its shape. The state is carried on the picture, never by a separate badge.

export type BotState = "idle" | "working" | "waiting" | "blocked" | "thinking" | "done" | "unread";

export type BotSize = "sm" | "md" | "lg";

export interface BotAvatarProps {
  name: string;
  state?: BotState;
  size?: BotSize;
  class?: string;
}

// The product's twenty-six shapes, in the order the product lists them. The
// index is part of the derivation, so this order is the contract: a name keeps
// its shape while the catalogue is unchanged.
export const BOT_SHAPES = [
  "arch",
  "bean",
  "blob",
  "capsule",
  "cloud",
  "clover",
  "crystal",
  "cylinder",
  "dome",
  "egg",
  "flower",
  "gem",
  "heart",
  "hex",
  "house",
  "leaf",
  "pebble",
  "pumpkin",
  "shield",
  "sparkle",
  "square",
  "squircle",
  "star",
  "tablet",
  "teardrop",
  "wedge",
] as const;

// The product's eleven colours, in the order the product lists them. The color
// band of the hash follows the shape band, so the two choices stay independent
// of each other and every pair is reachable.
export const BOT_COLOURS = [
  "black",
  "blue",
  "brown",
  "cyan",
  "gray",
  "green",
  "magenta",
  "orange",
  "red",
  "violet",
  "yellow",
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
  return BOT_SHAPES[hashName(name) % BOT_SHAPES.length] ?? "blob";
}

export function botColour(name: string): BotColour {
  const band = Math.floor(hashName(name) / BOT_SHAPES.length);
  return BOT_COLOURS[band % BOT_COLOURS.length] ?? "gray";
}

// The outlines, drawn in a 32-unit box so the same geometry holds at every
// size. Every shape is one path, and each one keeps the eyes' whole region
// inside its fill, so no silhouette clips the family face. The data comes from
// a design pass that measured the eye outlines against all twenty-six
// silhouettes; the contact-sheet evidence draws all 26 x 11 at 32px in both
// themes and re-checks the eye margins in the browser.
const SHAPE_ART: Record<BotShape, string> = {
  arch: "M2 31L4 14L4.23 11.66L4.91 9.41L6.02 7.33L7.51 5.51L9.33 4.02L11.41 2.91L13.66 2.23L16 2L18.34 2.23L20.59 2.91L22.67 4.02L24.49 5.51L25.98 7.33L27.09 9.41L27.77 11.66L28 14L30 31Z",
  bean: "M16 2C18.4 2.08 21.9 2.1 24 3C26.1 3.9 28.95 6.35 30 8C31.05 9.65 31.6 12.8 31 14C30.4 15.2 26.15 15.1 26 16C25.85 16.9 29.4 18.5 30 20C30.6 21.5 30.9 24.5 30 26C29.1 27.5 26.1 29.25 24 30C21.9 30.75 18.55 31.15 16 31C13.45 30.85 9.1 30.2 7 29C4.9 27.8 2.9 25.1 2 23C1.1 20.9 1 17.4 1 15C1 12.6 0.95 8.88 2 7C3.05 5.12 5.9 3.25 8 2.5C10.1 1.75 13.6 1.93 16 2Z",
  blob: "M31.75 16.59L31.75 18.67L31.38 20.69L30.64 22.66L29.57 24.43L28.19 26.01L26.64 27.36L24.9 28.48L23.05 29.26L21.09 29.72L18.24 29.71L14.51 29.26L11.79 28.69L10.09 28.03L8.41 27.24L6.74 26.34L5.17 25.23L3.68 23.9L2.38 22.36L1.25 20.6L0.47 18.68L0.02 16.6L0.02 14.51L0.47 12.43L1.25 10.5L2.38 8.75L3.62 7.14L4.99 5.7L6.5 4.47L8.15 3.45L9.86 2.62L11.63 1.95L13.45 1.4L15.32 0.95L17.22 0.84L19.14 1.06L20.99 1.57L22.75 2.37L24.42 3.33L26 4.46L27.46 5.74L28.82 7.18L29.95 8.81L30.85 10.62L31.41 12.53L31.64 14.55Z",
  capsule: "M1 16C1 10 4 7 10 7L22 7C28 7 31 10 31 16C31 22 28 25 22 25L10 25C4 25 1 22 1 16Z",
  cloud:
    "M31.43 17L31.63 18.25L31.63 19.51L31.44 20.76L31.05 21.96L30.47 23.09L29.68 24.06L28.66 24.88L27.58 25.54L26.42 26.07L25.09 26.22L23.57 26.01L21.57 26.58L19.07 27.93L16.86 28.61L14.92 28.61L13.1 28.16L11.41 27.26L9.93 26.91L8.64 27.11L7.37 27.11L6.09 26.91L4.48 26.02L2.55 24.44L1.25 23.1L0.58 22L0.14 20.82L-0.06 19.55L0.39 17.73L1.49 15.36L2.49 13.75L3.39 12.89L4.07 11.41L4.53 9.33L5.44 7.41L6.78 5.64L8.47 4.31L10.51 3.42L12.62 3.19L14.8 3.62L16.34 4.08L17.26 4.56L18.75 4.76L20.82 4.7L22.39 4.8L23.47 5.06L24.89 5.87L26.67 7.22L27.81 8.98L28.32 11.16L28.91 12.72L29.59 13.67L30.28 14.7L30.97 15.81Z",
  clover:
    "M19 9.6C19 14.79 14.79 19 9.6 19C4.41 19 0.2 14.79 0.2 9.6C0.2 4.41 4.41 0.2 9.6 0.2C14.79 0.2 19 4.41 19 9.6ZM31.8 9.6C31.8 14.79 27.59 19 22.4 19C17.21 19 13 14.79 13 9.6C13 4.41 17.21 0.2 22.4 0.2C27.59 0.2 31.8 4.41 31.8 9.6ZM19 22.4C19 27.59 14.79 31.8 9.6 31.8C4.41 31.8 0.2 27.59 0.2 22.4C0.2 17.21 4.41 13 9.6 13C14.79 13 19 17.21 19 22.4ZM31.8 22.4C31.8 27.59 27.59 31.8 22.4 31.8C17.21 31.8 13 27.59 13 22.4C13 17.21 17.21 13 22.4 13C27.59 13 31.8 17.21 31.8 22.4Z",
  crystal:
    "M15.2 1.42C15.73 1.14 16.27 1.14 16.8 1.42L26.7 6.58C27.23 6.86 27.61 7.28 27.84 7.83L30.46 14.17C30.69 14.72 30.61 15.24 30.24 15.71L25.06 22.29C24.69 22.76 24.28 23.21 23.84 23.62L16.66 30.38C16.22 30.79 15.78 30.79 15.34 30.38L8.16 23.62C7.72 23.21 7.31 22.76 6.94 22.29L1.76 15.71C1.39 15.24 1.31 14.72 1.54 14.17L4.16 7.83C4.39 7.28 4.77 6.86 5.3 6.58Z",
  cylinder:
    "M16 1L18.44 1.08L20.78 1.3L22.94 1.67L24.84 2.17L26.39 2.78L27.55 3.47L28.26 4.22L28.5 5L28.5 5L28.5 27L28.26 27.78L27.55 28.53L26.39 29.22L24.84 29.83L22.94 30.33L20.78 30.7L18.44 30.92L16 31L16 31L13.56 30.92L11.22 30.7L9.06 30.33L7.16 29.83L5.61 29.22L4.45 28.53L3.74 27.78L3.5 27L3.5 27L3.5 5L3.74 4.22L4.45 3.47L5.61 2.78L7.16 2.17L9.06 1.67L11.22 1.3L13.56 1.08L16 1Z",
  dome: "M1 31L1 22L1.29 19.46L2.14 17.03L3.53 14.78L5.39 12.81L7.67 11.19L10.26 9.99L13.07 9.25L16 9L18.93 9.25L21.74 9.99L24.33 11.19L26.61 12.81L28.47 14.78L29.86 17.03L30.71 19.46L31 22L31 31Z",
  egg: "M16 1C17.47 1 20.17 0.67 21.5 1.2C22.83 1.73 25.2 3.69 26 5C26.8 6.31 27.23 9.13 27.5 11C27.77 12.87 28.33 16.87 28 19C27.67 21.13 26 25.47 25 27C24 28.53 21.7 29.97 20.5 30.5C19.3 31.03 17.2 31 16 31C14.8 31 12.7 31.03 11.5 30.5C10.3 29.97 8 28.53 7 27C6 25.47 4.33 21.13 4 19C3.67 16.87 4.23 12.87 4.5 11C4.77 9.13 5.2 6.31 6 5C6.8 3.69 9.17 1.73 10.5 1.2C11.83 0.67 14.53 1 16 1Z",
  flower:
    "M22.6 16C22.6 19.65 19.65 22.6 16 22.6C12.35 22.6 9.4 19.65 9.4 16C9.4 12.35 12.35 9.4 16 9.4C19.65 9.4 22.6 12.35 22.6 16ZM31.8 16C31.8 19.53 28.93 22.4 25.4 22.4C21.87 22.4 19 19.53 19 16C19 12.47 21.87 9.6 25.4 9.6C28.93 9.6 31.8 12.47 31.8 16ZM27.1 24.14C27.1 27.68 24.23 30.54 20.7 30.54C17.17 30.54 14.3 27.68 14.3 24.14C14.3 20.61 17.17 17.74 20.7 17.74C24.23 17.74 27.1 20.61 27.1 24.14ZM17.7 24.14C17.7 27.68 14.83 30.54 11.3 30.54C7.77 30.54 4.9 27.68 4.9 24.14C4.9 20.61 7.77 17.74 11.3 17.74C14.83 17.74 17.7 20.61 17.7 24.14ZM13 16C13 19.53 10.13 22.4 6.6 22.4C3.07 22.4 0.2 19.53 0.2 16C0.2 12.47 3.07 9.6 6.6 9.6C10.13 9.6 13 12.47 13 16ZM17.7 7.86C17.7 11.39 14.83 14.26 11.3 14.26C7.77 14.26 4.9 11.39 4.9 7.86C4.9 4.32 7.77 1.46 11.3 1.46C14.83 1.46 17.7 4.32 17.7 7.86ZM27.1 7.86C27.1 11.39 24.23 14.26 20.7 14.26C17.17 14.26 14.3 11.39 14.3 7.86C14.3 4.32 17.17 1.46 20.7 1.46C24.23 1.46 27.1 4.32 27.1 7.86Z",
  gem: "M8.47 2.46C8.82 2.15 9.23 2 9.7 2L22.3 2C22.77 2 23.18 2.15 23.53 2.46L30.47 8.54C30.82 8.85 30.93 9.22 30.8 9.67L28.2 18.33C28.07 18.78 27.84 19.16 27.51 19.49L16.49 30.51C16.16 30.84 15.84 30.84 15.51 30.51L4.49 19.49C4.16 19.16 3.93 18.78 3.8 18.33L1.2 9.67C1.07 9.22 1.18 8.85 1.53 8.54Z",
  heart:
    "M16 30.5C9.5 25.5 1 19.5 1 12C1 6 6 1.5 11.5 1.5C14.2 1.5 16 4 16 6.8C16 4 17.8 1.5 20.5 1.5C26 1.5 31 6 31 12C31 19.5 22.5 25.5 16 30.5Z",
  hex: "M15.13 1.99C15.71 1.66 16.29 1.66 16.87 1.99L27.63 8.01C28.21 8.34 28.5 8.83 28.5 9.5L28.5 22.5C28.5 23.17 28.21 23.66 27.63 23.99L16.87 30.01C16.29 30.34 15.71 30.34 15.13 30.01L4.37 23.99C3.79 23.66 3.5 23.17 3.5 22.5L3.5 9.5C3.5 8.83 3.79 8.34 4.37 8.01Z",
  house:
    "M3.1 31C2.37 31 2 30.63 2 29.9L2 14.1C2 13.37 2.28 12.77 2.85 12.3L15.15 2.2C15.72 1.73 16.28 1.73 16.85 2.2L29.15 12.3C29.72 12.77 30 13.37 30 14.1L30 29.9C30 30.63 29.63 31 28.9 31Z",
  leaf: "M16 1C18.34 1.28 21.66 4.44 23.5 6C25.34 7.56 28.29 10.02 29 12C29.71 13.98 29.07 17.88 28.5 20C27.93 22.12 26.2 25.44 25 27C23.8 28.56 21.27 30.43 20 31C18.73 31.57 17.27 31.43 16 31C14.72 30.57 12.42 28.99 11 28C9.58 27.01 7.13 25.42 6 24C4.87 22.58 3.5 19.98 3 18C2.5 16.02 1.93 11.98 2.5 10C3.07 8.02 5.09 5.28 7 4C8.91 2.73 13.66 0.72 16 1Z",
  pebble:
    "M10 6C12.05 5.5 16.59 4.72 19 5C21.41 5.28 25.44 6.58 27 8C28.56 9.42 29.72 13.02 30 15C30.28 16.98 29.85 20.23 29 22C28.15 23.77 25.84 26.51 24 27.5C22.16 28.49 18.27 29.07 16 29C13.73 28.93 9.98 28.13 8 27C6.02 25.87 2.92 22.91 2 21C1.08 19.09 1.15 15.27 1.5 13.5C1.85 11.73 3.3 9.56 4.5 8.5C5.7 7.44 7.95 6.5 10 6Z",
  pumpkin:
    "M24.6 18C24.6 24.85 20.75 30.4 16 30.4C11.25 30.4 7.4 24.85 7.4 18C7.4 11.15 11.25 5.6 16 5.6C20.75 5.6 24.6 11.15 24.6 18ZM15.4 18C15.4 24.08 12.09 29 8 29C3.91 29 0.6 24.08 0.6 18C0.6 11.92 3.91 7 8 7C12.09 7 15.4 11.92 15.4 18ZM31.4 18C31.4 24.08 28.09 29 24 29C19.91 29 16.6 24.08 16.6 18C16.6 11.92 19.91 7 24 7C28.09 7 31.4 11.92 31.4 18ZM14.6 3C14.6 3.67 14.93 4 15.6 4L16.4 4C17.07 4 17.4 3.67 17.4 3L17.4 1.8C17.4 1.13 17.07 0.8 16.4 0.8L15.6 0.8C14.93 0.8 14.6 1.13 14.6 1.8Z",
  shield: "M16 1.5L29 6.5L29 16C29 24 23 29.5 16 30.8C9 29.5 3 24 3 16L3 6.5Z",
  sparkle:
    "M15.58 1.03C15.86 0.74 16.14 0.74 16.42 1.03L24.08 8.77C24.36 9.06 24.64 9.34 24.93 9.62L30.97 15.58C31.26 15.86 31.26 16.14 30.97 16.42L24.93 22.38C24.64 22.66 24.36 22.94 24.08 23.23L16.42 30.97C16.14 31.26 15.86 31.26 15.58 30.97L7.92 23.23C7.64 22.94 7.36 22.66 7.07 22.38L1.03 16.42C0.74 16.14 0.74 15.86 1.03 15.58L7.07 9.62C7.36 9.34 7.64 9.06 7.92 8.77Z",
  square:
    "M1.5 6C1.5 3 3 1.5 6 1.5L26 1.5C29 1.5 30.5 3 30.5 6L30.5 26C30.5 29 29 30.5 26 30.5L6 30.5C3 30.5 1.5 29 1.5 26Z",
  squircle:
    "M10 0.6L22 0.6C31.6 0.6 31.6 0.6 31.6 10L31.6 22C31.6 31.6 31.6 31.6 22 31.6L10 31.6C0.6 31.6 0.6 31.6 0.6 22L0.6 10C0.6 0.6 0.6 0.6 10 0.6Z",
  star: "M1.01 16.52C0.6 16.17 0.6 15.83 1.01 15.48L6.98 10.41C7.39 10.06 7.69 9.64 7.89 9.15L10.88 1.9C11.08 1.41 11.41 1.3 11.86 1.58L18.53 5.69C18.98 5.97 19.48 6.13 20.01 6.17L27.82 6.77C28.35 6.81 28.56 7.09 28.43 7.61L26.59 15.22C26.46 15.74 26.46 16.26 26.59 16.78L28.43 24.39C28.56 24.91 28.35 25.19 27.82 25.23L20.01 25.83C19.48 25.87 18.98 26.03 18.53 26.31L11.86 30.42C11.41 30.7 11.08 30.59 10.88 30.1L7.89 22.85C7.69 22.36 7.39 21.94 6.98 21.59Z",
  tablet:
    "M1 10C1 6.67 2.67 5 6 5L26 5C29.33 5 31 6.67 31 10L31 22C31 25.33 29.33 27 26 27L6 27C2.67 27 1 25.33 1 22Z",
  teardrop:
    "M16 0.6C13 6.2 2 13.5 2 20.5C2 27.4 8.4 31.6 16 31.6C23.6 31.6 30 27.4 30 20.5C30 13.5 19 6.2 16 0.6Z",
  wedge:
    "M1.5 4.6C1.5 3.53 1.99 3.22 2.96 3.65L29.04 15.35C30.01 15.78 30.01 16.22 29.04 16.65L2.96 28.35C1.99 28.78 1.5 28.47 1.5 27.4Z",
};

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
        <path class="bav__shape" d={SHAPE_ART[botShape(props.name)]} />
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
