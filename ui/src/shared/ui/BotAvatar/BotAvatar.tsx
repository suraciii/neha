import { Show } from "solid-js";

import { type MessageKey, t } from "@/shared/i18n";

import DiceAvatar from "./DiceAvatar";

import "./BotAvatar.css";

// Every Bot is a d20 in Neha's own dice system. The persisted colour chooses
// the die, and a persisted d20 result chooses the numeral; otherwise both come
// from the name, so a Bot looks the same every time it appears. The create
// page's front pose uses the live engine; the identity stills stay still for
// every other surface. A wait, an unread answer, or a block adds the corner dot.
// The persisted shape stays in the data for old pictures, but the dice engine
// does not use it for the silhouette.

export type BotState = "idle" | "working" | "waiting" | "blocked" | "thinking" | "done" | "unread";

export type BotSize = "sm" | "md" | "lg" | "xl";

export interface BotAvatarProps {
  name: string;
  state?: BotState;
  size?: BotSize;
  /** A picture the User chose; absent derives it from the name. */
  shape?: BotShape;
  colour?: BotColour;
  /** The d20 result, 1–20; absent derives one from the name. */
  value?: number;
  /** The exact still by default; `front` runs the live engine on the create page. */
  pose?: "still" | "front";
  /** The localized current result, when the surrounding surface needs it. */
  resultLabel?: string;
  class?: string;
}

// The persisted catalogue's twenty-six values, in the order the product lists
// them. The index is part of the derivation, so this order is the contract: a
// name keeps its legacy shape while the catalogue is unchanged. The dice engine
// does not draw the shape, and the create page no longer offers it.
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

// The create page's colour order, shared with the Info tab's picture editor.
// The catalogue above keeps the derivation order.
export const BOT_PICTURE_COLOURS = [
  "black",
  "brown",
  "red",
  "orange",
  "yellow",
  "green",
  "cyan",
  "blue",
  "violet",
  "magenta",
  "gray",
] as const satisfies readonly BotColour[];

const COLOUR_KEYS: Record<BotColour, MessageKey> = {
  black: "bots.colour.black",
  blue: "bots.colour.blue",
  brown: "bots.colour.brown",
  cyan: "bots.colour.cyan",
  gray: "bots.colour.gray",
  green: "bots.colour.green",
  magenta: "bots.colour.magenta",
  orange: "bots.colour.orange",
  red: "bots.colour.red",
  violet: "bots.colour.violet",
  yellow: "bots.colour.yellow",
};

export function botColourLabel(colour: BotColour): string {
  return t(COLOUR_KEYS[colour]);
}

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

// The same hash, spent in a third band, gives an old or untouched picture its
// d20 result. A chosen value always wins over this fallback.
export function botValue(name: string): number {
  return ((hashName(name) >>> 8) % 20) + 1;
}

export default function BotAvatar(props: BotAvatarProps) {
  const state = () => props.state ?? "idle";
  const size = () => props.size ?? "md";
  const shape = () => {
    const chosen = props.shape;
    return chosen !== undefined && BOT_SHAPES.includes(chosen) ? chosen : botShape(props.name);
  };

  const die = () => {
    const chosen = props.value;
    return chosen != null && Number.isInteger(chosen) && chosen >= 1 && chosen <= 20
      ? chosen
      : botValue(props.name);
  };
  const colour = () => {
    const chosen = props.colour;
    return chosen !== undefined && BOT_COLOURS.includes(chosen) ? chosen : botColour(props.name);
  };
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
    <>
      <div class={classes()} aria-hidden="true">
        <DiceAvatar value={die()} state={state()} name={props.name} live={props.pose === "front"} />
        <Show when={state() === "waiting" || state() === "unread" || state() === "blocked"}>
          <span class="bav__dot" />
        </Show>
      </div>
      <Show when={props.resultLabel}>
        <span class="bav__result" role="status" aria-live="polite">
          {props.resultLabel}
        </span>
      </Show>
    </>
  );
}
