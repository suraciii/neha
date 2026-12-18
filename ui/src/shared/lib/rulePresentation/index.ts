// One display vocabulary for lasting rules, shared by the Approvals pane and a
// Bot's rules tab. The record stores one rule per action; a first-use consent
// writes a family of them at once. This module folds those families for
// display and names each item in the reader's words without repeating the
// record's scope or Computer.
import type { Bot, Computer, Rule, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { computerDisplayName } from "@/shared/lib/computerIdentity";
import { isComputerTool } from "@/shared/lib/computerTool";
import { toolDisplayName } from "@/shared/lib/toolNames";

export type DisplayedRuleKind = "single" | "screen_family" | "app_family";

export interface DisplayedRuleItem {
  kind: DisplayedRuleKind;
  /** The first underlying rule; its effect and scope represent the item. */
  rule: Rule;
  /** Every underlying rule, in the order the record listed them. */
  rules: Rule[];
  /** Every underlying rule id, for one batch removal. */
  ruleIds: string[];
}

export interface RulePresentationContext {
  bots?: readonly Bot[];
  computers?: readonly Computer[];
  users?: readonly User[];
  /** The signed-in account, so only another User's rule names its maker. */
  accountId?: string | null;
}

export interface RulePresentation {
  /** Main line: family or tool, scope, and a Computer note when needed. */
  label: string;
  /** Another User's display name when the rule was made by someone else. */
  author: string | null;
  /** Accessible label for this item's removal control. */
  removeLabel: string;
}

// The screen tools the old built-in screen namespace recorded before a consent
// carried `screen: true`. A legacy record can still name them, so they belong
// to the same screen family as the current tools.
const LEGACY_SCREEN_TOOLS = new Set([
  "left_click",
  "right_click",
  "middle_click",
  "double_click",
  "triple_click",
  "left_click_drag",
  "mouse_move",
  "scroll",
  "type_text",
  "press_key",
  "key_combo",
  "hold_key",
]);

interface FamilyDraft {
  kind: "screen_family" | "app_family";
  rules: Rule[];
  screenTagged: number;
  legacyScreen: number;
}

function hasScope(rule: Rule): boolean {
  return Boolean(rule.server || rule.skill || rule.command_prefix || rule.path_prefix);
}

function isLegacyScreenRule(rule: Rule): boolean {
  return LEGACY_SCREEN_TOOLS.has(rule.tool) && !hasScope(rule);
}

function familyKey(parts: string[]): string {
  return parts.join("\u0000");
}

function draftFor(
  families: Map<string, FamilyDraft>,
  key: string,
  kind: FamilyDraft["kind"],
): FamilyDraft {
  const known = families.get(key);
  if (known) return known;
  const draft: FamilyDraft = {
    kind,
    rules: [],
    screenTagged: 0,
    legacyScreen: 0,
  };
  families.set(key, draft);
  return draft;
}

/**
 * Folds the record's individual rules into the items a reader sees.
 *
 * A screen family covers one `(bot, user, effect, computer)` and forms when it
 * holds any `screen: true` rule or at least two legacy screen-tool rules. An
 * app family covers one `(bot, user, effect, app_computer)` and always forms
 * when that Computer is present. Every other rule stays single. Items keep the
 * order of their first underlying rule.
 */
export function groupRulesForDisplay(rules: readonly Rule[]): DisplayedRuleItem[] {
  const families = new Map<string, FamilyDraft>();
  for (const rule of rules) {
    if (rule.app_computer != null) {
      const key = familyKey(["app", rule.bot, rule.user, rule.effect, rule.app_computer]);
      draftFor(families, key, "app_family").rules.push(rule);
      continue;
    }
    const tagged = rule.screen === true;
    const legacy = !tagged && isLegacyScreenRule(rule);
    if (!tagged && !legacy) continue;
    const key = familyKey(["screen", rule.bot, rule.user, rule.effect, rule.computer ?? ""]);
    const draft = draftFor(families, key, "screen_family");
    draft.rules.push(rule);
    if (tagged) draft.screenTagged += 1;
    else draft.legacyScreen += 1;
  }

  const familyOfRule = new Map<string, DisplayedRuleItem>();
  for (const draft of families.values()) {
    const qualifies =
      draft.kind === "app_family" || draft.screenTagged >= 1 || draft.legacyScreen >= 2;
    const lead = draft.rules[0];
    if (!qualifies || lead === undefined) continue;
    const item: DisplayedRuleItem = {
      kind: draft.kind,
      rule: lead,
      rules: draft.rules,
      ruleIds: draft.rules.map((rule) => rule.rule),
    };
    for (const rule of draft.rules) familyOfRule.set(rule.rule, item);
  }

  const items: DisplayedRuleItem[] = [];
  const emitted = new Set<DisplayedRuleItem>();
  for (const rule of rules) {
    const family = familyOfRule.get(rule.rule);
    if (family !== undefined) {
      if (!emitted.has(family)) {
        emitted.add(family);
        items.push(family);
      }
      continue;
    }
    items.push({ kind: "single", rule, rules: [rule], ruleIds: [rule.rule] });
  }
  return items;
}

function singleTitle(rule: Rule): string {
  if (rule.skill) {
    const skill = rule.skill_name ?? rule.skill;
    return rule.script ? `${skill} · ${rule.script}` : skill;
  }
  if (rule.server) {
    const server = rule.server_name ?? rule.server;
    return `${server} · ${toolDisplayName(rule.tool, true)}`;
  }
  const parts = [toolDisplayName(rule.tool)];
  if (rule.command_prefix) parts.push(rule.command_prefix);
  if (rule.path_prefix) parts.push(rule.path_prefix);
  return parts.join(" · ");
}

function itemTitle(item: DisplayedRuleItem): string {
  if (item.kind === "screen_family") return t("bot.rules.family.screen");
  if (item.kind === "app_family") return t("bot.rules.family.app");
  return singleTitle(item.rule);
}

function computerNote(item: DisplayedRuleItem, context: RulePresentationContext): string | null {
  const rule = item.rule;
  // MCP tools and Space management actions never run on a Computer, so a
  // recorded field beside them says nothing about where the rule applies.
  if (item.kind === "single" && !isComputerTool(rule.tool, rule.server)) return null;
  const computers = context.computers ?? [];
  // An empty list is a read still on its way; it does not prove removal.
  if (computers.length === 0) return null;
  const bot = context.bots?.find((known) => known.id === rule.bot);
  const covered =
    item.kind === "app_family"
      ? rule.app_computer
      : (rule.computer ?? rule.app_computer ?? bot?.computer ?? null);
  if (covered === null || covered === undefined) return null;
  // The Home Computer is the rule's default; only another machine needs a note.
  if (bot !== undefined && covered === bot.computer) return null;
  const known = computers.find((computer) => computer.id === covered);
  return known ? computerDisplayName(known, computers) : t("botGrants.rules.saved.goneComputer");
}

function authorOf(rule: Rule, context: RulePresentationContext): string | null {
  if (context.accountId === undefined || context.accountId === null) return null;
  if (rule.user === context.accountId) return null;
  const known = context.users?.find((user) => user.id === rule.user);
  return known?.display_name ?? rule.user;
}

function singleRemoveLabel(rule: Rule, label: string): string {
  if (rule.skill) {
    const skill = rule.skill_name ?? rule.skill;
    return rule.script === undefined || rule.script === null
      ? t("bot.rules.remove", { tool: skill })
      : t("bot.rules.remove.skill", { skill, script: rule.script });
  }
  if (rule.server) {
    return t("bot.rules.remove.server", {
      server: rule.server_name ?? rule.server,
      tool: toolDisplayName(rule.tool, true),
    });
  }
  return t("bot.rules.remove", { tool: label });
}

/**
 * Names one displayed item. The label carries the tool or family, its scope,
 * and only the Computer note that distinguishes it from the Bot's Home.
 */
export function presentRuleItem(
  item: DisplayedRuleItem,
  context: RulePresentationContext = {},
): RulePresentation {
  const title = itemTitle(item);
  const computer = computerNote(item, context);
  const label = computer === null ? title : `${title} · ${computer}`;
  return {
    label,
    author: authorOf(item.rule, context),
    removeLabel:
      item.kind === "single"
        ? singleRemoveLabel(item.rule, label)
        : t("bot.rules.remove.family", { family: label }),
  };
}
