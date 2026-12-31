// One display vocabulary for lasting rules, shared by the Approvals pane and a
// Bot's rules tab. The record stores one rule per action; a first-use consent
// writes a family of them at once. This module folds those families for
// display and names each item in the reader's words without repeating the
// record's scope or Computer.
import type { Bot, Computer, Rule, User } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { computerDisplayName } from "@/shared/lib/computers";
import { isComputerTool } from "../computerTool";
import { toolDisplayName } from "../toolNames";

export type DisplayedRuleKind = "single" | "screen_family" | "app_family";

const ACTION_KEYS: Record<string, MessageKey> = {
  read_file: "settings.approvals.tools.action.read",
  write_file: "settings.approvals.tools.action.write",
  list_files: "settings.approvals.tools.action.list",
  shell: "settings.approvals.tools.action.shell",
};

// The deterministic file and command rules name their machine alone; screen
// and app control say what kind of machine they reach.
const PREFIX_RULE_TOOLS = new Set(["shell", "read_file", "write_file", "edit_file", "list_files"]);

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

export type RuleScopeKind = "hosted" | "local" | "ssh" | "gone";

export interface RuleScope {
  kind: RuleScopeKind;
  /** The Computer id the rule targets, when the record names one. */
  id: string | null;
  /** The Computer's display name; null for a Hosted or removed Computer. */
  name: string | null;
  /** The localized subline under the rule's operation. */
  label: string;
}

export interface RulePresentation {
  /** Main line: the operation alone, without its prefix or Computer. */
  title: string;
  /** The command or path prefix the rule carries, when it has one. */
  prefix: string | null;
  /** The Computer the rule applies to, when it has one. */
  scope: RuleScope | null;
  /** Another User's display name when the rule was made by someone else. */
  author: string | null;
  /** Accessible label for this item's removal control. */
  removeLabel: string;
  /** Consequence shown in the inline removal confirmation. */
  removeHint: string;
}

interface FamilyDraft {
  kind: "screen_family" | "app_family";
  rules: Rule[];
  screenTagged: number;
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
  };
  families.set(key, draft);
  return draft;
}

/**
 * Folds the record's individual rules into the items a reader sees.
 *
 * A screen family covers one `(bot, user, effect, computer)` and forms when it
 * holds a `screen: true` rule. An app family covers one
 * `(bot, user, effect, app_computer)` and always forms when that Computer is
 * present. Every other rule stays single. Items keep the order of their first
 * underlying rule.
 */
export function groupRulesForDisplay(
  rules: readonly Rule[],
  bots?: readonly Bot[],
): DisplayedRuleItem[] {
  const families = new Map<string, FamilyDraft>();
  for (const rule of rules) {
    if (rule.app_computer != null) {
      const key = familyKey(["app", rule.bot, rule.user, rule.effect, rule.app_computer]);
      draftFor(families, key, "app_family").rules.push(rule);
      continue;
    }
    const tagged = rule.screen === true;
    if (!tagged) continue;
    // An older rule names no Computer while the same Bot's newer rule names its
    // Home; both cover the same machine and read as one screen family.
    const bot = bots?.find((known) => known.id === rule.bot);
    const key = familyKey([
      "screen",
      rule.bot,
      rule.user,
      rule.effect,
      rule.computer ?? bot?.computer ?? "",
    ]);
    const draft = draftFor(families, key, "screen_family");
    draft.rules.push(rule);
    draft.screenTagged += 1;
  }

  const familyOfRule = new Map<string, DisplayedRuleItem>();
  for (const draft of families.values()) {
    const qualifies = draft.kind === "app_family" || draft.screenTagged >= 1;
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
  const actionKey = ACTION_KEYS[rule.tool];
  if (actionKey) return t(actionKey);
  return toolDisplayName(rule.tool);
}

function itemTitle(item: DisplayedRuleItem): string {
  if (item.kind === "screen_family") return t("bot.rules.family.screen");
  if (item.kind === "app_family") return t("bot.rules.family.app");
  return singleTitle(item.rule);
}

function itemPrefix(item: DisplayedRuleItem): string | null {
  if (item.kind !== "single") return null;
  const rule = item.rule;
  if (rule.server || rule.skill || !PREFIX_RULE_TOOLS.has(rule.tool)) return null;
  const prefix = rule.command_prefix || rule.path_prefix;
  return prefix ? prefix : null;
}

function targetComputerId(
  item: DisplayedRuleItem,
  context: RulePresentationContext,
): string | null {
  const rule = item.rule;
  const bot = context.bots?.find((known) => known.id === rule.bot);
  if (item.kind === "app_family") return rule.app_computer ?? null;
  if (item.kind === "screen_family") return rule.computer ?? bot?.computer ?? null;
  // MCP tools, non-Computer Skill calls, and Space management actions never run
  // on a Computer, so a recorded field beside them says nothing about the target.
  if (!isComputerTool(rule.tool, rule.server)) return null;
  return rule.computer ?? rule.app_computer ?? bot?.computer ?? null;
}

function itemScope(item: DisplayedRuleItem, context: RulePresentationContext): RuleScope | null {
  const computers = context.computers ?? [];
  // An empty list is a read still on its way; it does not prove removal.
  if (computers.length === 0) return null;
  const target = targetComputerId(item, context);
  if (target === null) return null;
  const known = computers.find((computer) => computer.id === target);
  if (known === undefined) {
    return {
      kind: "gone",
      id: target,
      name: null,
      label: t("botGrants.rules.saved.goneComputer"),
    };
  }
  const name = computerDisplayName(known, computers);
  if (known.kind === "hosted") {
    return {
      kind: "hosted",
      id: known.id,
      name,
      label: t("settings.approvals.rules.hosted"),
    };
  }
  const prefixRule = item.kind === "single" && PREFIX_RULE_TOOLS.has(item.rule.tool);
  const kind = known.kind === "ssh" ? "ssh" : "local";
  const label = prefixRule
    ? name
    : t(kind === "ssh" ? "settings.approvals.rules.ssh" : "settings.approvals.rules.local", {
        computer: name,
      });
  return { kind, id: known.id, name, label };
}

function authorOf(rule: Rule, context: RulePresentationContext): string | null {
  if (context.accountId === undefined || context.accountId === null) return null;
  if (rule.user === context.accountId) return null;
  const known = context.users?.find((user) => user.id === rule.user);
  return known?.display_name ?? rule.user;
}

function botNameOf(rule: Rule, context: RulePresentationContext): string {
  return context.bots?.find((known) => known.id === rule.bot)?.name ?? rule.bot;
}

/**
 * Names one displayed item: its pure operation, optional prefix, the Computer
 * scope it reaches, and the removal control's accessible label and hint.
 */
export function presentRuleItem(
  item: DisplayedRuleItem,
  context: RulePresentationContext = {},
): RulePresentation {
  const title = itemTitle(item);
  const prefix = itemPrefix(item);
  const scope = itemScope(item, context);
  const effect = t(`settings.approvals.tools.effect.${item.rule.effect}`);
  const operation = `${effect} · ${title}${prefix ? ` ${prefix}` : ""}${
    scope ? ` · ${scope.label}` : ""
  }`;
  const bot = botNameOf(item.rule, context);
  return {
    title,
    prefix,
    scope,
    author: authorOf(item.rule, context),
    removeLabel: t("settings.approvals.rules.removeLabel", {
      bot,
      operation,
    }),
    removeHint: t(
      item.rule.effect === "ask"
        ? "settings.approvals.rules.removeAskHint"
        : "settings.approvals.rules.removeHint",
      { bot },
    ),
  };
}
