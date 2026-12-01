// The exact still avatars from the Grok Bot 1.4.0 desktop renderer, extracted
// from the packaged app (not redrawn). Each SVG carries the real body and eye
// holes; BotAvatar injects it with a per-instance id so several pictures can
// coexist. `?raw` keeps the assets as files rather than giant strings here.
//
// Do not normalise these files on re-extraction. `blob` is the reference's
// single even-odd path (no mask; its two eye holes are subpaths), and
// `pumpkin` carries a two-tone fixed-grey stem that the desktop paints over
// every body colour. Six bodies overhang the 64-unit crop by at most 0.23
// units; the desktop's outer crop has the same overhang.

import arch from "./art/arch.svg?raw";
import bean from "./art/bean.svg?raw";
import blob from "./art/blob.svg?raw";
import capsule from "./art/capsule.svg?raw";
import cloud from "./art/cloud.svg?raw";
import clover from "./art/clover.svg?raw";
import crystal from "./art/crystal.svg?raw";
import cylinder from "./art/cylinder.svg?raw";
import dome from "./art/dome.svg?raw";
import egg from "./art/egg.svg?raw";
import flower from "./art/flower.svg?raw";
import gem from "./art/gem.svg?raw";
import heart from "./art/heart.svg?raw";
import hex from "./art/hex.svg?raw";
import house from "./art/house.svg?raw";
import leaf from "./art/leaf.svg?raw";
import pebble from "./art/pebble.svg?raw";
import pumpkin from "./art/pumpkin.svg?raw";
import shield from "./art/shield.svg?raw";
import sparkle from "./art/sparkle.svg?raw";
import square from "./art/square.svg?raw";
import squircle from "./art/squircle.svg?raw";
import star from "./art/star.svg?raw";
import tablet from "./art/tablet.svg?raw";
import teardrop from "./art/teardrop.svg?raw";
import wedge from "./art/wedge.svg?raw";

export const BOT_ART = {
  arch,
  bean,
  blob,
  capsule,
  cloud,
  clover,
  crystal,
  cylinder,
  dome,
  egg,
  flower,
  gem,
  heart,
  hex,
  house,
  leaf,
  pebble,
  pumpkin,
  shield,
  sparkle,
  square,
  squircle,
  star,
  tablet,
  teardrop,
  wedge,
} as const;

export type BotArtShape = keyof typeof BOT_ART;

// Mask/body ids are document-global; suffix them per instance so a roster of
// fifty pictures does not make every mask point at the first avatar.
export function botArt(shape: BotArtShape, uid: string): string {
  return BOT_ART[shape]
    .replaceAll("grok-bot-still-holes", `${uid}-holes`)
    .replaceAll("grok-bot-still-body", `${uid}-body`)
    .replaceAll("grok-bot-still", `${uid}-still`);
}
