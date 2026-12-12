import type {
  Bot,
  IndexEntryView,
  InstalledPackage,
  McpServer,
  PackageBrowseView,
} from "@/shared/api";

// The identifiers a package brings. Preview and installed views state the same
// contents; a preview simply has no record identifiers yet.
export interface PackageContents {
  servers: readonly { server: string | null }[];
  skills: readonly { skill: string | null }[];
}

export function packageServerIds(contents: PackageContents): string[] {
  return contents.servers.flatMap((server) => (server.server === null ? [] : [server.server]));
}

export function packageSkillIds(contents: PackageContents): string[] {
  return contents.skills.flatMap((skill) => (skill.skill === null ? [] : [skill.skill]));
}

export function packageComponents(contents: PackageContents): {
  servers: string[];
  skills: string[];
} {
  return { servers: packageServerIds(contents), skills: packageSkillIds(contents) };
}

// A Bot uses a package when at least one of its components is enabled. This is
// the count a removal consequence names, across every Bot in the Space.
export function botsUsingPackage(contents: PackageContents, bots: readonly Bot[]): Bot[] {
  const servers = new Set(packageServerIds(contents));
  const skills = new Set(packageSkillIds(contents));
  return bots.filter(
    (bot) =>
      (bot.mcps ?? []).some((server) => servers.has(server)) ||
      (bot.skills ?? []).some((skill) => skills.has(skill)),
  );
}

// A package-level switch is on only when every component is enabled for that
// Bot. An empty package has nothing to switch.
export function botUsesWholePackage(bot: Bot, contents: PackageContents): boolean {
  const { servers, skills } = packageComponents(contents);
  if (servers.length === 0 && skills.length === 0) return false;
  return (
    servers.every((server) => bot.mcps?.includes(server) === true) &&
    skills.every((skill) => bot.skills?.includes(skill) === true)
  );
}

export function ownedBots(bots: readonly Bot[], accountId: string): Bot[] {
  return bots.filter((bot) => bot.owner === accountId);
}

export type ServerConnection = "connected" | "auth_required" | "unreachable" | "failed" | "idle";

export function serverConnection(server: McpServer): ServerConnection {
  if (server.connected) return "connected";
  const reason = server.reason;
  // The Space may explain a failure in a sentence; only its stable names map
  // onto a connection mark, and a sentence stays the unconnected mark.
  return reason === "auth_required" || reason === "unreachable" || reason === "failed"
    ? reason
    : "idle";
}

export type PackageConnection = "connected" | "auth_required" | "failed" | "idle" | "none";

export function packageConnection(servers: readonly McpServer[]): PackageConnection {
  if (servers.length === 0) return "none";
  const states = servers.map(serverConnection);
  if (states.includes("auth_required")) return "auth_required";
  if (states.includes("failed") || states.includes("unreachable")) return "failed";
  if (states.every((state) => state === "connected")) return "connected";
  return "idle";
}

export function browseBase(entry: IndexEntryView, browse: PackageBrowseView | null): string | null {
  return browse?.indexes[entry.index]?.url ?? null;
}

// The identity an installed record writes for the source of this entry. The
// built-in index keeps its own name; every configured index is `index:<base>`.
export function entrySourceIdentity(
  entry: IndexEntryView,
  browse: PackageBrowseView | null,
): string | null {
  const base = browseBase(entry, browse);
  if (base === null) return null;
  return base === "builtin://official" ? base : `index:${base}`;
}

// The directory entry an installed package can update from. A same-name entry
// with an update wins; otherwise the installed entry is the one a refresh can
// turn into an update later. A record written before source identities has no
// identity to compare and keeps the name match it was written with.
export function updateEntry(
  pkg: InstalledPackage,
  browse: PackageBrowseView | null,
): IndexEntryView | null {
  const recorded =
    pkg.source_identity ?? (pkg.source === "builtin://official" ? "builtin://official" : null);
  const entries =
    browse?.packages.filter((entry) => {
      if (entry.name !== pkg.name) return false;
      const identity = entrySourceIdentity(entry, browse);
      if (recorded !== null) return identity === recorded;
      // A record written before source identities cannot prove which index
      // it came from. Only an official record may claim the official entry;
      // any other record matches a non-built-in entry or nothing at all.
      return pkg.source === "builtin://official"
        ? identity === "builtin://official"
        : identity !== "builtin://official";
    }) ?? [];
  return entries.find((entry) => entry.update_available) ?? entries[0] ?? null;
}
