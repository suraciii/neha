import { Show } from "solid-js";

import "./BotAvatar.css";

// The Bot's picture is drawn from its name, so a Bot looks the same every
// time it appears and two Bots are unlikely to look alike by accident. The
// shape, the colour and the eyes each come from a different band of one hash,
// so a Bot's colour never follows from its shape.

export type BotState = "idle" | "working" | "waiting" | "blocked" | "thinking" | "done" | "unread";

export type BotSize = "sm" | "md" | "lg";

export interface BotAvatarProps {
  name: string;
  state?: BotState;
  size?: BotSize;
  class?: string;
}

// The twenty-six shapes, in the order the picture draws them.
export const BOT_SHAPES = [
  "circle",
  "squircle",
  "blob",
  "capsule",
  "arch",
  "dome",
  "egg",
  "teardrop",
  "pebble",
  "tablet",
  "diamond",
  "hexagon",
  "triangle",
  "pentagon",
  "star",
  "shield",
  "leaf",
  "heart",
  "flower",
  "gem",
  "crystal",
  "cloud",
  "clover",
  "bean",
  "cylinder",
  "wedge",
] as const;

// The eleven colours, in the order the picture draws them.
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

// The eyes come in three pairs. Two Bots may share a shape and a colour and
// still read as two people.
export const BOT_EYES = ["ovals", "slits", "bars"] as const;

export type BotEyes = (typeof BOT_EYES)[number];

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

// The hash is spent in three bands: the shape takes the low one, the colour
// the next and the eyes the one after it. The fallbacks never fire, because
// the index always lands on a member of the list.
export function botShape(name: string): BotShape {
  return BOT_SHAPES[hashName(name) % BOT_SHAPES.length] ?? "circle";
}

export function botColour(name: string): BotColour {
  const band = Math.floor(hashName(name) / BOT_SHAPES.length);
  return BOT_COLOURS[band % BOT_COLOURS.length] ?? "gray";
}

export function botEyes(name: string): BotEyes {
  const band = Math.floor(hashName(name) / (BOT_SHAPES.length * BOT_COLOURS.length));
  return BOT_EYES[band % BOT_EYES.length] ?? "ovals";
}

// The Bot's picture. It takes the Bot's name and its state, and it draws the
// shape, the colour, the eyes and the state dot the way the design calls for.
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
      <div class="bav__shape" />
      <span class="bav__eyes" data-eyes={botEyes(props.name)}>
        <i />
        <i />
      </span>
      <Show when={state() === "waiting" || state() === "unread"}>
        <span class="bav__dot" />
      </Show>
    </div>
  );
}
