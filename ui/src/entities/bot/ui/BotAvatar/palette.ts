import type { MessageKey } from "@/shared/i18n";
import { t } from "@/shared/i18n";
import type { BotColour } from "@/shared/lib/domain";

// The pure catalogue, hash, and picture-colour derivation lives in the shared
// domain so shared UI (Markdown entity links) can derive a Bot's ink colour
// without importing the entities layer. These re-exports keep every existing
// BotAvatar import and test working unchanged.
export {
  BOT_COLOURS,
  BOT_PICTURE_COLOURS,
  type BotColour,
  botColour,
  botInkColour,
  hashName,
  isBotColour,
  pictureColour,
  randomBotColour,
} from "@/shared/lib/domain";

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
