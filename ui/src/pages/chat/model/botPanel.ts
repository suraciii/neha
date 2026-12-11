//! The Bot details panel's draft model: what the User is editing, the Model
//! the Bot works with, and the thinking level nearest to what it held.

import type {
  Bot,
  BotAccess,
  Computer,
  Model,
  ResponseMode,
  Rule,
  ThinkingLevel,
} from "@/shared/api";

// How much thought a Model can give, cheapest first.
const LEVELS: ThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "max"];

// The levels a Model offered before `off` existed. A Space that sends no
// mapping keeps reading them, and only such a Space refuses `off`.
const LEGACY_LEVELS: ThinkingLevel[] = ["minimal", "low", "medium", "high", "max"];

// What the panel holds while the User works on it. A draft only clears when
// another Bot is opened, so a refresh never takes what the User typed.
export interface Draft {
  name: string;
  // The lasting instructions the owner gave the Bot; empty means none.
  instructions: string;
  // The Model the Bot uses; empty means the Space's default.
  model: string;
  thinking: string;
  grant: string;
  // The read-only folder being added, beside the read-write draft above.
  readGrant: string;
  // The Computer a move would send the Bot to.
  target: string;
  effect: Rule["effect"];
  tool: string;
  command: string;
  path: string;
  // The destructive action the User armed with a first press.
  armedReset: boolean;
  armedMove: boolean;
  // The access the owner is editing toward.
  access: BotAccess;
  // How the Bot answers unaddressed Group Messages.
  responseMode: ResponseMode;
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

// Two Computers can share a default name. Only then does the target carry its
// full id, which is unique; a unique name stays as it is.
export function targetLabel(computer: Computer, targets: Computer[]): string {
  const sameName = targets.filter((known) => known.name === computer.name).length;
  return sameName > 1 ? `${computer.name} · ${computer.id}` : computer.name;
}

export function draftOf(bot: Bot | null): Draft {
  const model = bot?.model ?? "";
  // A Bot that names no level follows the Space's, so the draft holds none too:
  // filling it in here would name a level the Bot never chose.
  const thinking = bot?.thinking ?? "";
  return {
    name: bot?.name ?? "",
    instructions: bot?.instructions ?? "",
    model,
    thinking,
    grant: "",
    readGrant: "",
    target: "",
    effect: "ask",
    tool: "",
    command: "",
    path: "",
    access: bot?.access ?? { kind: "owner_only" },
    responseMode: bot?.response_mode ?? "mentions",
    armedReset: false,
    armedMove: false,
    armedFull: false,
    fullWanted: null,
  };
}
