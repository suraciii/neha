// Whether a saved deterministic rule still points at a Computer the Bot can
// act on. Approvals lists rules across every Bot the reader owns, and the Bot
// panel lists one Bot's rules; both read the same answer.
import type { Bot, Computer, Rule } from "@/shared/api";
import { isCurrentComputer } from "@/shared/lib/computers";
import { isComputerTool } from "@/shared/lib/tools";

export type RuleTargetIssue = "gone" | "unpaired" | "revoked" | "ssh-unbound";

export function ruleTargetIssue(
  bot: Bot | undefined,
  computer: string | null | undefined,
  computers: readonly Computer[],
): RuleTargetIssue | null {
  if (computers.length === 0) return null;
  if (computer === undefined || computer === null) {
    if (!bot) return null;
    const home = computers.find((known) => known.id === bot.computer);
    if (home === undefined) return null;
    if (!isCurrentComputer(home)) return "unpaired";
    if (home.kind === "ssh") return "ssh-unbound";
    return null;
  }
  const target = computers.find((known) => known.id === computer);
  if (target === undefined) return "gone";
  if (!isCurrentComputer(target)) return "unpaired";
  if (bot && target.id !== bot.computer && !(bot.granted_computers ?? []).includes(target.id)) {
    return "revoked";
  }
  return null;
}

export function ruleIssueOf(
  bot: Bot | undefined,
  rule: Rule,
  computers: readonly Computer[],
): RuleTargetIssue | null {
  // Only a Computer action's rule matches through a Computer. A server's
  // tool, a Skill call, and a management action are answered by the Space,
  // so a Computer recorded beside them says nothing about whether the rule
  // still applies.
  if (!isComputerTool(rule.tool, rule.server)) return null;
  return ruleTargetIssue(bot, rule.computer ?? rule.app_computer, computers);
}
