//! The Bot details panel's draft model: what the User is editing, the Model
//! the Bot works with, and the thinking level nearest to what it held.

import type { Bot, Computer, Model, ThinkingLevel } from "@/shared/api";
import { isCurrentComputer } from "@/shared/lib/computers";

// How much thought a Model can give, cheapest first.
const LEVELS: ThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "max"];

// The levels a Model offered before `off` existed. A Space that sends no
// mapping keeps reading them, and only such a Space refuses `off`.
const LEGACY_LEVELS: ThinkingLevel[] = ["minimal", "low", "medium", "high", "max"];

// What the panel holds while the User works on it. A draft only clears when
// another Bot is opened, so a refresh never takes what the User typed.
export interface Draft {
  // The Model the Bot uses; empty means the Space's default.
  model: string;
  thinking: string;
  grant: string;
  // The read-only folder being added, beside the read-write draft above.
  readGrant: string;
  // The Computer a move would send the Bot to.
  target: string;
  // The destructive action the User armed with a first press.
  armedReset: boolean;
  armedMove: boolean;
  // The risk is on screen and waits for the User's answer.
  armedFull: boolean;
  // What the full access switch shows while its write is on its way, or null
  // when it shows what the Space holds.
  fullWanted: boolean | null;
}

// The Model the Space uses by default, when the catalog names one.
function defaultModel(models: Model[]): Model | undefined {
  return models.find((model) => model.is_default);
}

// The identifier shape every speech Provider accepted by the Space uses.
export const SPEECH_VOICE_ID_PATTERN = "[A-Za-z0-9_.-]{1,64}";
const SPEECH_VOICE_ID = new RegExp(`^${SPEECH_VOICE_ID_PATTERN}$`);

// The reading voice a Bot's replies use on this device, as its settings select
// shows it: empty means the Default voice. The Space validates the same shape
// for every synthesis Provider, so a saved Provider-owned id stays visible
// instead of being forced back to an OpenAI catalogue entry.
export function botVoiceValue(voice: string | null): string {
  const value = (voice ?? "").trim();
  return SPEECH_VOICE_ID.test(value) ? value : "";
}

// The thinking levels a Model accepts, cheapest first.
//
// A Model with a mapping accepts exactly the levels it lists, so `off` is
// offered only where the mapping includes it. A Space written before mappings
// sends a level list instead, or an empty one for every level.
export function accepted(model: Model | undefined): ThinkingLevel[] {
  if (!model?.thinks) return [];
  if (model.thinking !== undefined && model.thinking !== null) {
    return model.thinking.levels.map((option) => option.level);
  }
  return model.thinking_levels.length === 0 ? LEGACY_LEVELS : model.thinking_levels;
}

// The level a Model accepts that sits closest to the one the Bot already holds,
// so a Model that thinks less keeps working near where the User left it. A level
// the Model accepts outright stays as it is.
export function nearestLevel(levels: ThinkingLevel[], want: string): ThinkingLevel | undefined {
  const held = levels.find((level) => level === want);
  if (held !== undefined) return held;
  const at = LEVELS.indexOf(want as ThinkingLevel);
  if (at < 0) return levels[0];
  let best: ThinkingLevel | undefined;
  let gap = Number.POSITIVE_INFINITY;
  for (const level of levels) {
    const next = Math.abs(LEVELS.indexOf(level) - at);
    if (next < gap) {
      best = level;
      gap = next;
    }
  }
  return best;
}

// The Model the Bot works with: its own, else the Space's default.
export function inUse(models: Model[], model: string): Model | undefined {
  if (model !== "") return models.find((known) => known.id === model);
  return defaultModel(models);
}

// Whether a Bot's Home Computer lost its pairing. A Local Computer record is
// current while `paired` is absent or true; either the page's Computer or the
// refreshed list saying it is unpaired wins, so a stale online flag never
// reads as a runnable machine.
export function homeComputerUnpaired(
  computer: Computer | null,
  computers: readonly Computer[] = [],
): boolean {
  const listed =
    computer === null ? undefined : computers.find((known) => known.id === computer.id);
  return (
    (computer?.kind === "local" && !isCurrentComputer(computer)) ||
    (listed?.kind === "local" && !isCurrentComputer(listed))
  );
}

export function draftOf(bot: Bot | null): Draft {
  const model = bot?.model ?? "";
  // A Bot that names no level follows the Space's, so the draft holds none too:
  // filling it in here would name a level the Bot never chose.
  const thinking = bot?.thinking ?? "";
  return {
    model,
    thinking,
    grant: "",
    readGrant: "",
    target: "",
    armedReset: false,
    armedMove: false,
    armedFull: false,
    fullWanted: null,
  };
}
