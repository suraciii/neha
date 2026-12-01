import { createUniqueId, Show } from "solid-js";

import { BOT_ART, botArt } from "./avatarArt";
import LiveAvatar from "./LiveAvatar";

import "./BotAvatar.css";

// The Bot's picture is the exact still the Grok Bot desktop app renders, not a
// redrawn approximation: one of its twenty-six bodies and the same pair of eye
// holes. A chosen body and colour win; otherwise both come from the name, so a
// Bot looks the same every time it appears. The create page's front pose uses
// the live engine; the identity stills stay exact for every other surface. A
// wait, an unread answer, or a block adds the corner dot.

export type BotState = "idle" | "working" | "waiting" | "blocked" | "thinking" | "done" | "unread";

export type BotSize = "sm" | "md" | "lg" | "xl";

export interface BotAvatarProps {
  name: string;
  state?: BotState;
  size?: BotSize;
  /** A picture the User chose; absent derives it from the name. */
  shape?: BotShape;
  colour?: BotColour;
  /** The exact still by default; `front` runs the live engine on the create page. */
  pose?: "still" | "front";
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

// The exact Grok Bot still is injected as markup because it carries its own
// defs, mask, and nested SVG. The only change is a per-instance suffix on the
// document-global ids; the colour comes from the wrapper's --bav-fill.
export default function BotAvatar(props: BotAvatarProps) {
  const state = () => props.state ?? "idle";
  const size = () => props.size ?? "md";
  const shape = () => {
    const chosen = props.shape;
    return chosen !== undefined && Object.hasOwn(BOT_ART, chosen) ? chosen : botShape(props.name);
  };
  const colour = () => {
    const chosen = props.colour;
    return chosen !== undefined && BOT_COLOURS.includes(chosen) ? chosen : botColour(props.name);
  };
  const uid = createUniqueId();

  const classes = () =>
    [
      "bav",
      `bav--${size()}`,
      `bav--${state()}`,
      `bav-shape--${shape()}`,
      `bav-c--${colour()}`,
      props.class,
    ]
      .filter((part) => part)
      .join(" ");

  return (
    <div class={classes()} aria-hidden="true">
      <Show
        when={props.pose === "front"}
        fallback={<div class="bav__art" aria-hidden="true" innerHTML={botArt(shape(), uid)} />}
      >
        <LiveAvatar shape={shape()} state={state()} name={props.name} />
      </Show>
      <Show when={state() === "waiting" || state() === "unread" || state() === "blocked"}>
        <span class="bav__dot" />
      </Show>
    </div>
  );
}
