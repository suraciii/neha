import { readdirSync, readFileSync } from "node:fs";
import { join, relative, resolve } from "node:path";

import { describe, expect, it } from "vitest";
import enApp from "./messages/en/app";
import enConsole from "./messages/en/console";
import enCore from "./messages/en/core";

// Copy belongs to the entry that loads it. This enforcer reads each entry's
// declared catalogs and scans production source for `t(...)` keys, so a Space
// or Console page cannot silently start showing a bare key: the main client
// never loads the console catalog, and the Console never loads the main app
// catalog.
const SRC = resolve(process.cwd(), "src");

const catalogs: Record<string, Record<string, string>> = {
  core: enCore as Record<string, string>,
  app: enApp as Record<string, string>,
  console: enConsole as Record<string, string>,
};

const owners = new Map<string, string[]>();
for (const [domain, catalog] of Object.entries(catalogs)) {
  for (const key of Object.keys(catalog)) {
    const known = owners.get(key);
    if (known) known.push(domain);
    else owners.set(key, [domain]);
  }
}

function ownedOnlyBy(key: string, domain: string): boolean {
  const known = owners.get(key);
  return known !== undefined && known.length === 1 && known[0] === domain;
}

// The main Space app loads the app catalog; the Console never loads it. Shared
// account, authentication, UI, and client-apps components ship in both entries,
// so copy owned only by the Space app is unreachable there and must not be
// referenced from those sources.
function ownedOnlyBySpaceApp(key: string): boolean {
  return ownedOnlyBy(key, "app");
}

function entryCatalogs(file: string): string[] {
  const source = readFileSync(join(SRC, "app", file), "utf8");
  const declared = new Set<string>();
  for (const call of source.matchAll(/useCatalogs\s*\(([^)]*)\)/g)) {
    const args = call[1] ?? "";
    for (const literal of args.matchAll(/"([^"]+)"/g)) {
      const domain = literal[1];
      if (domain !== undefined) declared.add(domain);
    }
  }
  return [...declared].sort();
}

const entries = {
  app: entryCatalogs("index.tsx"),
  console: entryCatalogs("console.tsx"),
  spaces: entryCatalogs("spaces.tsx"),
  desktop: entryCatalogs("desktop.tsx"),
  companionBar: entryCatalogs("companion-bar.tsx"),
} as const;

type EntryName = keyof typeof entries;

// Every production source belongs to the entry that ships and loads it. The
// main entry owns the app, shared layers, entities, widgets, and every page
// except the separate entries: the Console (its own copy and no app catalog),
// the Spaces picker, the desktop launcher, and the core-only Companion Bar.
function entryFor(rel: string): EntryName | null {
  if (rel.startsWith("pages/console/")) return "console";
  if (rel.startsWith("pages/spaces/")) return "spaces";
  if (rel.startsWith("pages/desktop-launcher/")) return "desktop";
  if (rel.startsWith("pages/companion-bar/")) return "companionBar";
  if (
    rel.startsWith("pages/") ||
    rel.startsWith("widgets/") ||
    rel.startsWith("entities/") ||
    rel.startsWith("app/") ||
    rel.startsWith("shared/")
  ) {
    return "app";
  }
  return null;
}

interface KeyReferences {
  literals: Set<string>;
  prefixes: Set<string>;
}

function skipQuoted(source: string, start: number, quote: string): number {
  let index = start + 1;
  while (index < source.length) {
    const char = source[index];
    if (char === "\\") {
      index += 2;
      continue;
    }
    if (char === quote) return index + 1;
    index += 1;
  }
  return source.length;
}

function skipTemplate(source: string, start: number): number {
  let index = start + 1;
  while (index < source.length) {
    const char = source[index];
    if (char === "\\") {
      index += 2;
      continue;
    }
    if (char === "`") return index + 1;
    if (char === "$" && source[index + 1] === "{") {
      index += 2;
      let depth = 1;
      while (index < source.length && depth > 0) {
        const inner = source[index];
        if (inner === "\\") {
          index += 2;
          continue;
        }
        if (inner === '"' || inner === "'") {
          index = skipQuoted(source, index, inner);
          continue;
        }
        if (inner === "`") {
          index = skipTemplate(source, index);
          continue;
        }
        if (inner === "{") depth += 1;
        else if (inner === "}") depth -= 1;
        index += 1;
      }
      continue;
    }
    index += 1;
  }
  return source.length;
}

// Returns the first argument of a `t(...)` call, stopping at its top-level
// comma or closing parenthesis so parameter values are never mistaken for
// keys. String literals, ternaries, and template prefixes inside it are all
// returned for resolution.
function firstArgument(source: string, start: number): string | null {
  let index = start;
  let depth = 1;
  while (index < source.length) {
    const char = source[index];
    if (char === undefined) break;
    if (char === "/" && source[index + 1] === "/") {
      const newline = source.indexOf("\n", index);
      if (newline < 0) return null;
      index = newline + 1;
      continue;
    }
    if (char === "/" && source[index + 1] === "*") {
      const end = source.indexOf("*/", index + 2);
      if (end < 0) return null;
      index = end + 2;
      continue;
    }
    if (char === '"' || char === "'") {
      index = skipQuoted(source, index, char);
      continue;
    }
    if (char === "`") {
      index = skipTemplate(source, index);
      continue;
    }
    if (char === "(" || char === "{" || char === "[") {
      depth += 1;
      index += 1;
      continue;
    }
    if (char === ")" || char === "}" || char === "]") {
      if (char === ")" && depth === 1) return source.slice(start, index);
      depth -= 1;
      index += 1;
      continue;
    }
    if (char === "," && depth === 1) return source.slice(start, index);
    index += 1;
  }
  return null;
}

function unescapeString(value: string): string {
  return value.replace(/\\(.)/g, "$1");
}

function collectReferences(argument: string, refs: KeyReferences): void {
  let index = 0;
  while (index < argument.length) {
    const char = argument[index];
    if (char === undefined) break;
    if (char === "/" && argument[index + 1] === "/") {
      const newline = argument.indexOf("\n", index);
      index = newline < 0 ? argument.length : newline + 1;
      continue;
    }
    if (char === "/" && argument[index + 1] === "*") {
      const end = argument.indexOf("*/", index + 2);
      index = end < 0 ? argument.length : end + 2;
      continue;
    }
    if (char === '"' || char === "'") {
      const end = skipQuoted(argument, index, char);
      if (argument[end - 1] === char) {
        refs.literals.add(unescapeString(argument.slice(index + 1, end - 1)));
      }
      index = end;
      continue;
    }
    if (char === "`") {
      const end = skipTemplate(argument, index);
      if (argument[end - 1] === "`") {
        const raw = argument.slice(index + 1, end - 1);
        const interpolation = raw.indexOf("${");
        if (interpolation < 0) refs.literals.add(unescapeString(raw));
        else refs.prefixes.add(unescapeString(raw.slice(0, interpolation)));
      }
      index = end;
      continue;
    }
    index += 1;
  }
}

function scanTCalls(source: string): KeyReferences {
  // Keys passed as identifiers (for example a label read from a typed table)
  // cannot be resolved statically; their table entries are MessageKey literals
  // checked by the type checker. A template key resolves by its prefix here,
  // so a dynamic namespace cannot hide a catalog the entry never loads.
  const refs: KeyReferences = { literals: new Set(), prefixes: new Set() };
  for (const match of source.matchAll(/(?<![\w$.])t\s*\(/g)) {
    const start = match.index ?? 0;
    const argument = firstArgument(source, start + match[0].length);
    if (argument !== null) collectReferences(argument, refs);
  }
  return refs;
}

function productionSources(dir: string, found: string[] = []): string[] {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    const rel = relative(SRC, full).split("\\").join("/");
    if (entry.isDirectory()) {
      if (rel === "generated" || rel === "test" || rel === "shared/i18n") continue;
      productionSources(full, found);
      continue;
    }
    if (!/\.(?:ts|tsx)$/.test(entry.name) || entry.name.endsWith(".d.ts")) continue;
    if (/\.test\.(?:ts|tsx)$/.test(entry.name)) continue;
    found.push(rel);
  }
  return found;
}

const scanned = productionSources(SRC).map((rel) => ({
  rel,
  refs: scanTCalls(readFileSync(join(SRC, rel), "utf8")),
}));

function isConsoleSource(rel: string): boolean {
  return rel.startsWith("pages/console/");
}

// Legacy Space-chat-only primitives still housed under `shared/ui/`. They must
// never be imported from non-app entries (Console, Spaces picker, Desktop
// launcher), and no new `shared/ui/` file may depend on Space-app-only keys.
const SPACE_APP_ONLY_SHARED_UI = new Set([
  "shared/ui/CardPlaceholder/CardPlaceholder.tsx",
  "shared/ui/QueueHint/QueueHint.tsx",
  "shared/ui/WebSources/WebSources.tsx",
]);

function isAppOnlySource(rel: string): boolean {
  if (SPACE_APP_ONLY_SHARED_UI.has(rel)) return false;
  return (
    isConsoleSource(rel) ||
    rel.startsWith("shared/account/") ||
    rel.startsWith("shared/authentication/") ||
    rel.startsWith("shared/ui/") ||
    rel.startsWith("shared/client-apps/")
  );
}

function matchingKeys(prefix: string): string[] {
  return [...owners.keys()].filter((key) => key.startsWith(prefix));
}

describe("catalog ownership", () => {
  it("reads the catalogs each entry declares", () => {
    expect(entries.app).toEqual(["app", "core"]);
    expect(entries.app).not.toContain("console");
    expect(entries.console).toEqual(expect.arrayContaining(["core", "console"]));
    expect(entries.console).not.toContain("app");
    expect(entries.spaces).toContain("core");
    expect(entries.spaces).not.toContain("app");
    expect(entries.spaces).not.toContain("console");
    expect(entries.desktop).toContain("core");
    expect(entries.desktop).not.toContain("app");
    expect(entries.desktop).not.toContain("console");
    expect(entries.companionBar).toEqual(["core"]);
  });

  it("assigns every production source to one entry", () => {
    const unowned = scanned.filter(({ rel }) => entryFor(rel) === null).map(({ rel }) => rel);
    expect(unowned).toEqual([]);
  });

  it("loads every key each entry's own sources reference", () => {
    const missing: string[] = [];
    for (const entry of Object.keys(entries) as EntryName[]) {
      const declared = new Set(entries[entry]);
      for (const { rel, refs } of scanned) {
        if (entryFor(rel) !== entry) continue;
        for (const key of refs.literals) {
          const known = owners.get(key);
          // The scan also sees non-key literals inside a conditional argument
          // (for example a compared field name); only catalog keys are checked.
          if (known === undefined) continue;
          if (!known.some((domain) => declared.has(domain))) {
            missing.push(
              `${entry}: ${rel} references "${key}" from ${known.join("/")} but loads ${[
                ...declared,
              ]
                .sort()
                .join(", ")}`,
            );
          }
        }
        for (const prefix of refs.prefixes) {
          for (const key of matchingKeys(prefix)) {
            const known = owners.get(key) ?? [];
            if (!known.some((domain) => declared.has(domain))) {
              missing.push(
                `${entry}: ${rel} references "${key}" (prefix "${prefix}") but loads ${[...declared]
                  .sort()
                  .join(", ")}`,
              );
            }
          }
        }
      }
    }
    expect(missing).toEqual([]);
  });

  it("keeps every key in exactly one catalog", () => {
    const duplicates = [...owners]
      .filter(([, domains]) => domains.length > 1)
      .map(([key, domains]) => `${key}: ${domains.join(", ")}`);
    expect(duplicates).toEqual([]);
  });

  it("scans literal, ternary, and dynamic-template keys in production source", () => {
    const literals = new Set(scanned.flatMap(({ refs }) => [...refs.literals]));
    const prefixes = new Set(scanned.flatMap(({ refs }) => [...refs.prefixes]));
    expect(literals.has("common.save")).toBe(true);
    // A key reached through a ternary inside the call.
    expect(literals.has("settings.people.invite.mode.email")).toBe(true);
    // A key built from a template prefix.
    expect(prefixes.has("settings.section.")).toBe(true);
  });

  it("does not reference console-only keys outside pages/console", () => {
    const leaks: string[] = [];
    for (const { rel, refs } of scanned) {
      if (isConsoleSource(rel)) continue;
      for (const key of refs.literals) {
        if (ownedOnlyBy(key, "console")) leaks.push(`${rel}: t("${key}")`);
      }
      for (const prefix of refs.prefixes) {
        for (const key of matchingKeys(prefix)) {
          if (ownedOnlyBy(key, "console")) leaks.push(`${rel}: t(\`${prefix}…\`) -> ${key}`);
        }
      }
    }
    expect(leaks).toEqual([]);
  });

  it("does not reference Space-app-only keys from the Console or shared UI/account/auth/client-apps sources", () => {
    const leaks: string[] = [];
    for (const { rel, refs } of scanned) {
      if (!isAppOnlySource(rel)) continue;
      for (const key of refs.literals) {
        if (ownedOnlyBySpaceApp(key)) leaks.push(`${rel}: t("${key}")`);
      }
      for (const prefix of refs.prefixes) {
        for (const key of matchingKeys(prefix)) {
          if (ownedOnlyBySpaceApp(key)) leaks.push(`${rel}: t(\`${prefix}…\`) -> ${key}`);
        }
      }
    }
    expect(leaks).toEqual([]);
  });

  it("keeps Space-app-only shared UI primitives out of non-app entries", () => {
    const forbidden = ["CardPlaceholder", "QueueHint", "WebSources"];
    const nonAppSources = [
      ...scanned.filter(({ rel }) => {
        const entry = entryFor(rel);
        return (
          entry === "console" ||
          entry === "spaces" ||
          entry === "desktop" ||
          entry === "companionBar"
        );
      }),
      { rel: "app/console.tsx" },
      { rel: "app/spaces.tsx" },
      { rel: "app/desktop.tsx" },
      { rel: "app/companion-bar.tsx" },
    ];
    const leaks: string[] = [];
    for (const { rel } of nonAppSources) {
      const source = readFileSync(join(SRC, rel), "utf8");
      for (const name of forbidden) {
        if (source.includes(`@/shared/ui/${name}`)) {
          leaks.push(`${rel} imports @/shared/ui/${name}`);
        }
      }
    }
    expect(leaks).toEqual([]);
  });
});
