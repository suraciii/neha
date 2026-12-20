import type { Bot, McpServer } from "@/shared/api";
import {
  botUsesWholePackage,
  type PackageContents,
  packageComponents,
  packageServerIds,
} from "./selectors";

// A package's connection is ready when every MCP server it brought is
// connected; a pure Skill package needs no connection at all.
export function packageReady(servers: readonly McpServer[], contents: PackageContents): boolean {
  const ids = new Set(packageServerIds(contents));
  if (ids.size === 0) return true;
  const known = new Map(servers.map((server) => [server.server, server]));
  return [...ids].every((id) => known.get(id)?.connected === true);
}

export function packageHasEnableable(contents: PackageContents): boolean {
  const { servers, skills } = packageComponents(contents);
  return servers.length > 0 || skills.length > 0;
}

export function enabledBotsForPackage(owned: readonly Bot[], contents: PackageContents): Bot[] {
  return owned.filter((bot) => botUsesWholePackage(bot, contents));
}

export type BotAccessKind = "none" | "choose" | "all" | "names" | "count";

export interface BotAccessSummary {
  kind: BotAccessKind;
  /** The owned Bots that can use the whole package, in roster order. */
  enabled: Bot[];
  /** At most three stacked pictures for the summary row. */
  avatars: Bot[];
  count: number;
}

// The summary one row can state without a full list: who is assigned, a
// short name for one or two, a count beyond that, and "all" only when every
// owned Bot already has it.
export function botAccessSummary(
  owned: readonly Bot[],
  contents: PackageContents,
): BotAccessSummary {
  const enabled = enabledBotsForPackage(owned, contents);
  const avatars = enabled.slice(0, 3);
  const count = enabled.length;
  let kind: BotAccessKind;
  if (owned.length === 0) kind = "none";
  else if (count === 0) kind = "choose";
  else if (count === owned.length && owned.length > 1) kind = "all";
  else if (count <= 2) kind = "names";
  else kind = "count";
  return { kind, enabled, avatars, count };
}
