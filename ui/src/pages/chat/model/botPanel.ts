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
import { isCurrentComputer } from "@/shared/lib/computers";

// How much thought a Model can give, cheapest first.
const LEVELS: ThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "max"];

// The levels a Model offered before `off` existed. A Space that sends no
// mapping keeps reading them, and only such a Space refuses `off`.
const LEGACY_LEVELS: ThinkingLevel[] = ["minimal", "low", "medium", "high", "max"];

// What the panel holds while the User works on it. A draft only clears when
// another Bot is opened, so a refresh never takes what the User typed.
export interface Draft {
  name: string;
  // A one-line description of what the Bot is for; empty means none.
  description: string;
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
  // The Computer the drafted approval rule covers, by id. A draft always names
  // one concrete Computer, its Home included, so a grant removed or a Home
  // moved never sends the rule to another machine.
  ruleComputer: string;
  // The Bot's Home when `ruleComputer` was bound. A later Home move asks the
  // owner to confirm the target again, even when the old Computer still works.
  ruleHome: string;
  // The bound Computer lost its known authorization. The flag stays set after
  // the grant returns, so restoring access never adds the rule unconfirmed.
  ruleComputerStale: boolean;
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

// What a draft target's current read says about it.
// - `loading`: the owner's Computer list has not answered yet, so nothing is
//   known to be gone.
// - `ready`: the rule may be added to that Computer now.
// - `stale`: the Computer was removed, lost its pairing, is no longer granted,
//   or a Hosted Home does not run Computer actions.
export type RuleTargetState = "loading" | "ready" | "stale";

// The Computers a new rule may name: a Home that is not Hosted, and every
// Computer Grant that still names a paired Computer. A Hosted Home runs
// Computer tools only on its granted Computers, so it is not offered.
export function ruleTargets(bot: Bot, computers: readonly Computer[]): Computer[] {
  const known = new Map(computers.map((computer) => [computer.id, computer]));
  const targets: Computer[] = [];
  const home = known.get(bot.computer);
  if (home !== undefined && home.kind !== "hosted" && isCurrentComputer(home)) {
    targets.push(home);
  }
  for (const id of bot.granted_computers ?? []) {
    const granted = known.get(id);
    if (granted === undefined || granted.id === home?.id) continue;
    if (granted.kind === "hosted" || !isCurrentComputer(granted)) continue;
    targets.push(granted);
  }
  return targets;
}

// The Computer a fresh draft binds: the Home for a Local or SSH Home (even
// while it is unpaired, so the form can say why), else the first grant.
export function ruleDefaultTarget(bot: Bot, computers: readonly Computer[]): string {
  const home = computers.find((computer) => computer.id === bot.computer);
  if (home !== undefined && home.kind !== "hosted") return home.id;
  return ruleTargets(bot, computers)[0]?.id ?? "";
}

// What the current read says about one draft target.
export function ruleTargetState(
  bot: Bot,
  target: string,
  computers: readonly Computer[],
): RuleTargetState {
  if (target === "" || computers.length === 0) return "loading";
  const known = computers.find((computer) => computer.id === target);
  // The owner's read names every Computer it may use, so a missing row is a
  // Computer that no longer exists rather than one still loading.
  if (known === undefined || !isCurrentComputer(known)) return "stale";
  if (known.kind === "hosted" && known.id === bot.computer) return "stale";
  if (known.id !== bot.computer && !(bot.granted_computers ?? []).includes(known.id)) {
    return "stale";
  }
  return "ready";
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

// Why a recorded rule's Computer is no longer usable, when this read knows.
// `null` while the Computer list is still empty: an unanswered read is not
// evidence that an authorization was revoked.
export type RuleTargetIssue = "gone" | "unpaired" | "revoked" | "ssh-unbound";

export function ruleTargetIssue(
  bot: Bot,
  computer: string | null | undefined,
  computers: readonly Computer[],
): RuleTargetIssue | null {
  if (computers.length === 0) return null;
  if (computer === undefined || computer === null) {
    const home = computers.find((known) => known.id === bot.computer);
    if (home === undefined) return null;
    if (!isCurrentComputer(home)) return "unpaired";
    // A rule recorded before a rule could name a Computer covers a Local or
    // Hosted Home only; an SSH Home never ran it.
    if (home.kind === "ssh") return "ssh-unbound";
    return null;
  }
  const target = computers.find((known) => known.id === computer);
  if (target === undefined) return "gone";
  if (!isCurrentComputer(target)) return "unpaired";
  if (target.id !== bot.computer && !(bot.granted_computers ?? []).includes(target.id)) {
    return "revoked";
  }
  return null;
}

export function draftOf(bot: Bot | null): Draft {
  const model = bot?.model ?? "";
  // A Bot that names no level follows the Space's, so the draft holds none too:
  // filling it in here would name a level the Bot never chose.
  const thinking = bot?.thinking ?? "";
  return {
    name: bot?.name ?? "",
    description: bot?.description ?? "",
    instructions: bot?.instructions ?? "",
    model,
    thinking,
    grant: "",
    readGrant: "",
    target: "",
    ruleComputer: "",
    ruleHome: "",
    ruleComputerStale: false,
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
