// The static architecture guards the stylesheets promise: one set of contract
// breakpoints, no uppercase kickers, shared foundation load order, Chinese
// typography in the overrides layer, and no orphan stylesheets.
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { describe, expect, it } from "vitest";

import { findRules, layerOf, readAllSheets } from "@/test/cssAudit";

const all = readAllSheets();

describe("the static style audit", () => {
  it("keeps only the contract breakpoints", () => {
    const found = new Set<number>();
    for (const { root } of all) {
      root.walkAtRules("media", (atRule) => {
        for (const match of atRule.params.matchAll(/\(max-width: (\d+)px\)/g)) {
          found.add(Number(match[1]));
        }
      });
    }
    expect([...found].sort((left, right) => left - right)).toEqual([360, 560, 900, 1080, 1280]);
  });

  it("leaves no uppercase kickers", () => {
    for (const { path, root } of all) {
      root.walkDecls("text-transform", (declaration) => {
        expect(declaration.value, path).not.toMatch(/\buppercase\b/);
      });
    }
  });

  it("loads the shared foundation before each entry's own sheets", () => {
    // The layer declaration has to be parsed before any page rule, and the
    // small entries must not pull the signed-in shell's composition.
    for (const entry of ["index", "console", "desktop", "spaces"]) {
      const source = readFileSync(resolve(process.cwd(), "src/app", `${entry}.tsx`), "utf8");
      const foundation = source.indexOf('import "@/shared/styles/base.css";');
      expect(foundation, entry).toBeGreaterThanOrEqual(0);
      expect(foundation, entry).toBeLessThan(source.indexOf('from "'));
      if (entry !== "index") expect(source, entry).not.toContain('import "./styles.css";');
    }
  });

  it("resolves Chinese typography in the layer no page can reopen", () => {
    const rules = findRules(/^html\[lang="zh-CN"\]/, {
      path: "shared/styles/overrides.css",
    });
    expect(rules.length).toBeGreaterThan(0);
    expect(rules.every((rule) => layerOf(rule) === "overrides")).toBe(true);
    // The reset layer is too early: a page's own tracking would reopen the gap.
    expect(findRules(/^html\[lang="zh-CN"\]/, { path: "shared/styles/reset.css" })).toEqual([]);
  });

  it("co-locates the shared primitives in their component sheets", () => {
    const moved: [string, string][] = [
      ["Icon/Icon.css", ".icon"],
      ["Field/Field.css", ".field"],
      ["SearchInput/SearchInput.css", ".search-input"],
      ["Button/Button.css", ".btn"],
      ["Badge/Badge.css", ".badge"],
      ["FilterChip/FilterChip.css", ".chip"],
      ["TabBar/TabBar.css", ".tab-pill"],
      ["Banner/Banner.css", ".banner"],
      ["Brand/Brand.css", ".brand"],
      ["MemberPictures/MemberPictures.css", ".member-pictures"],
      ["DialogShell/DialogShell.css", ".dialog"],
      ["LocaleSwitch/LocaleSwitch.css", ".locale-switch"],
      ["CheckRow/CheckRow.css", ".check-row"],
      ["Checkbox/Checkbox.css", ".check"],
      ["Radio/Radio.css", ".radio"],
      ["Switch/Switch.css", ".switch"],
      ["EmptyState/EmptyState.css", ".empty-state"],
      ["Avatar/Avatar.css", ".avatar"],
      ["DetailRow/DetailRow.css", ".detail-row"],
      ["UsageCounts/UsageCounts.css", ".usage-counts"],
      ["InlineConfirm/InlineConfirm.css", ".inline-confirm"],
      ["Menu/Menu.css", ".action-menu"],
      ["IconButton/IconButton.css", ".icon-btn"],
      ["StatePill/StatePill.css", ".state-pill"],
      ["SegmentedControl/SegmentedControl.css", ".segmented"],
      ["Popover/Popover.css", ".popover"],
      ["PageHeader/PageHeader.css", ".page__head"],
    ];
    for (const [file, selector] of moved) {
      expect(
        findRules(selector, { path: `shared/ui/${file}` }).length,
        `${file} defines ${selector}`,
      ).toBeGreaterThan(0);
      expect(
        findRules(selector, { path: "shared/styles/primitives.css" }),
        `${selector} still lives in primitives.css`,
      ).toEqual([]);
    }
  });

  it("keeps the raw-class primitive sheets imported by the standalone entry shells", () => {
    // The main entry reaches every primitive through its component module; the
    // Console, desktop, and spaces entries are separate bundles whose own
    // markup and shared views write these classes raw. Each page shell imports
    // the sheets its pages use, so losing one import silently drops styling.
    const requirements: { shell: string; sheets: string[] }[] = [
      {
        shell: "pages/console/ui/ConsoleApp.tsx",
        sheets: [
          "shared/ui/Badge/Badge.css",
          "shared/ui/Banner/Banner.css",
          "shared/ui/Checkbox/Checkbox.css",
          "shared/ui/DetailRow/DetailRow.css",
          "shared/ui/Field/Field.css",
        ],
      },
      {
        shell: "pages/desktop-launcher/ui/DesktopLauncher.tsx",
        sheets: [
          "shared/ui/Banner/Banner.css",
          "shared/ui/Field/Field.css",
          "shared/ui/FilterChip/FilterChip.css",
          "shared/ui/Switch/Switch.css",
        ],
      },
      {
        shell: "pages/spaces/ui/SpacesMenu.tsx",
        sheets: ["shared/ui/Field/Field.css", "shared/ui/Switch/Switch.css"],
      },
    ];
    const srcRoot = resolve(process.cwd(), "src");
    const known = new Set(all.map(({ path }) => path));
    for (const { shell, sheets } of requirements) {
      const file = resolve(srcRoot, shell);
      const source = readFileSync(file, "utf8")
        .replace(/\/\*[\s\S]*?\*\//g, "")
        .replace(/(^|[^:\\])\/\/[^\n]*/g, "$1");
      const imported = new Set<string>();
      for (const match of source.matchAll(
        /\bimport\s+(?:[^"'`]+?\s+from\s+)?["']([^"']+\.css)["']/g,
      )) {
        const specifier = match[1];
        if (!specifier) continue;
        const target = specifier.startsWith("@/")
          ? resolve(srcRoot, specifier.slice(2))
          : specifier.startsWith(".")
            ? resolve(dirname(file), specifier)
            : null;
        if (target !== null) imported.add(relative(srcRoot, target).split(sep).join("/"));
      }
      for (const sheet of sheets) {
        expect(known.has(sheet), `${sheet} exists`).toBe(true);
        expect(imported.has(sheet), `${shell} imports ${sheet}`).toBe(true);
      }
    }
  });

  it("imports every stylesheet in src from at least one production module", () => {
    const srcRoot = resolve(process.cwd(), "src");
    const testDir = resolve(srcRoot, "test");
    const importedPaths = new Set<string>();
    const stripComments = (text: string, isCss: boolean) =>
      isCss
        ? text.replace(/\/\*[\s\S]*?\*\//g, "")
        : text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/(^|[^:\\])\/\/[^\n]*/g, "$1");
    const resolveSpecifier = (fromFile: string, specifier: string) => {
      if (specifier.startsWith("@/")) return resolve(srcRoot, specifier.slice(2));
      if (specifier.startsWith(".")) return resolve(dirname(fromFile), specifier);
      return null;
    };

    const walk = (dir: string) => {
      if (dir === testDir) return;
      for (const entry of readdirSync(dir, { withFileTypes: true })) {
        const full = join(dir, entry.name);
        if (entry.isDirectory()) {
          walk(full);
          continue;
        }
        if (/\.(?:test|spec)\.[cm]?[jt]sx?$/.test(entry.name)) continue;
        const isCss = entry.name.endsWith(".css");
        if (!isCss && !/\.[cm]?[jt]sx?$/.test(entry.name)) continue;
        const text = stripComments(readFileSync(full, "utf8"), isCss);
        const patterns = isCss
          ? [/@import\s+(?:url\(\s*)?["']([^"']+\.css)["']/g]
          : [
              /\bimport\s+(?:[^"'`]+?\s+from\s+)?["']([^"']+\.css)["']/g,
              /\bimport\s*\(\s*["']([^"']+\.css)["']\s*\)/g,
            ];
        for (const pattern of patterns) {
          for (const match of text.matchAll(pattern)) {
            const specifier = match[1];
            if (!specifier) continue;
            const target = resolveSpecifier(full, specifier);
            if (target !== null && target !== full) importedPaths.add(target);
          }
        }
      }
    };
    walk(srcRoot);

    const orphans = all
      .filter(({ path }) => !importedPaths.has(resolve(srcRoot, path)))
      .map(({ path }) => path);
    expect(orphans).toEqual([]);
  });
});
