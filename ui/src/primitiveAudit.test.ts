// The shared Button owns the `btn--*` modifier vocabulary. A literal modifier
// written in production markup must have a matching stylesheet selector; a
// typo such as the retired `btn--secondary` otherwise ships silently. Dynamic
// helpers such as buttonClass() build their modifier from props and are not
// literal tokens, so they stay outside this audit.
import { readdirSync, readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { describe, expect, it } from "vitest";

import { readAllSheets } from "@/test/cssAudit";

const srcRoot = resolve(process.cwd(), "src");
const TEST_FILE = /\.(?:test|spec)\.[cm]?[jt]sx?$/;
// A modifier starts its own class token: `icon-btn--circle` and
// `screen__mode-btn--on` are different primitives and must not match.
const BUTTON_MODIFIER = /(?<![\w-])(btn--[a-z0-9_-]+)/g;

function productionTsx(dir: string): string[] {
  const files: string[] = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      files.push(...productionTsx(full));
      continue;
    }
    if (entry.isFile() && entry.name.endsWith(".tsx") && !TEST_FILE.test(entry.name)) {
      files.push(full);
    }
  }
  return files;
}

function withoutComments(source: string): string {
  return source.replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:\\])\/\/[^\n]*/g, "$1");
}

describe("the button modifier contract", () => {
  it("defines every literal btn--* modifier production TSX uses", () => {
    const defined = new Set<string>();
    for (const sheet of readAllSheets()) {
      sheet.root.walkRules((rule) => {
        for (const match of rule.selector.matchAll(BUTTON_MODIFIER)) {
          const modifier = match[1];
          if (modifier !== undefined) defined.add(modifier);
        }
      });
    }

    const used = new Map<string, string[]>();
    for (const file of productionTsx(srcRoot)) {
      const source = withoutComments(readFileSync(file, "utf8"));
      for (const match of source.matchAll(BUTTON_MODIFIER)) {
        const modifier = match[1];
        if (modifier === undefined) continue;
        const where = used.get(modifier) ?? [];
        where.push(file.slice(srcRoot.length + 1));
        used.set(modifier, where);
      }
    }

    expect(used.size).toBeGreaterThan(0);
    const missing = [...used.entries()]
      .filter(([modifier]) => !defined.has(modifier))
      .map(([modifier, files]) => `${modifier} (${[...new Set(files)].join(", ")})`);
    expect(missing).toEqual([]);
  });
});
