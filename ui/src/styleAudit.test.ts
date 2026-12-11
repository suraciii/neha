// The static audit the design contract promises: the phone's touch and field
// floors, the socket's corner, the one set of contract breakpoints, and the
// typographic and colour limits. It reads the stylesheets themselves, so a
// quiet number that slips below the floor fails without a browser.
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import type { Declaration } from "postcss";
import { describe, expect, it } from "vitest";

import {
  customProps,
  declarations,
  declValue,
  findRules,
  layerOf,
  readAllSheets,
} from "@/test/cssAudit";

const all = readAllSheets();
const rootTokens = customProps(":root");

function phoneDeclarations(file: string, selector: string): Declaration[] {
  return findRules(selector, { path: file, media: "(max-width: 900px)" }).flatMap(declarations);
}

function phoneValue(file: string, selector: string, property: string): string {
  const declaration = phoneDeclarations(file, selector)
    .filter((node) => node.prop === property)
    .at(-1);
  if (!declaration) throw new Error(`no ${property} on ${selector} in ${file} at 900px`);
  return declaration.value;
}

// The floor table is written in px, so a tokenised control size resolves
// through the root token table; --h-ctl-md is the 40px step.
function resolved(value: string | undefined): string | undefined {
  return value?.replace(/var\((--[\w-]+)\)/g, (token, name: string) => rootTokens[name] ?? token);
}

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

  it("keeps every phone control on the 40px floor and the page circle at 44px", () => {
    const targets: Array<[string, string, string, string?]> = [
      ["shared/styles/primitives.css", ".page__back", "44px", "44px"],
      ["shared/styles/primitives.css", ".dialog__close", "44px", "44px"],
      ["shared/styles/primitives.css", ".icon-btn", "40px", "40px"],
      ["shared/styles/primitives.css", ".locale-switch", "40px"],
      ["pages/chat/ui/BotPanel.css", ".bot-model__trigger", "40px"],
      ["pages/chat/ui/BotPanel.css", ".bot-model__row", "40px"],
      ["shared/styles/primitives.css", ".row__remove", "40px", "40px"],
      ["shared/ui/SpaceList/SpaceList.css", ".spacelist__action", "40px", "40px"],
      ["pages/library/ui/LibraryPage.css", ".package-detail__tool-toggle", "40px"],
      ["pages/chat/ui/RunDetailsView.css", ".run-details__toggle", "40px"],
      ["pages/chat/ui/RunDetailsView.css", ".run-details__retry", "40px"],
      ["pages/chat/ui/RunDetailsView.css", ".run-details__page", "40px"],
      ["pages/chat/ui/RunDetailsView.css", ".run-details__image", "40px"],
      ["pages/chat/ui/RunDetailsView.css", ".run-details__subagent", "40px"],
      ["shared/ui/HelpPopover/HelpPopover.css", ".help-popover__trigger", "40px", "40px"],
      // The Hosted Space chip and its inline invitation form keep the same
      // floor on a phone as the rest of the roster.
      ["app/shell/Roster.css", ".spacechip", "44px"],
      ["app/shell/Roster.css", ".spacejoin__input", "44px"],
      ["app/shell/Roster.css", ".spacejoin__actions .btn", "44px"],
    ];
    for (const [file, selector, floor, wide] of targets) {
      const heights = phoneDeclarations(file, selector).filter((node) =>
        /^(?:min-height|height)$/.test(node.prop),
      );
      expect(resolved(heights.at(-1)?.value), `${selector} in ${file}`).toBe(floor);
      if (wide) {
        const widths = phoneDeclarations(file, selector).filter((node) => node.prop === "width");
        expect(resolved(widths.at(-1)?.value), `${selector} width in ${file}`).toBe(wide);
      }
    }
    expect(phoneValue("pages/chat/ui/ChatView.css", ".chat__group-view-button", "min-height")).toBe(
      "40px",
    );
    expect(phoneValue("pages/chat/ui/ChatView.css", ".chat__group-view", "height")).toBe("44px");
  });

  it("keeps the Bot details tabs on one scrollable row", () => {
    expect(phoneValue("pages/chat/ui/BotPanel.css", ".bot-panel__tabs", "flex-wrap")).toBe(
      "nowrap",
    );
    expect(phoneValue("pages/chat/ui/BotPanel.css", ".bot-panel__tabs", "overflow-x")).toBe("auto");
  });

  it("wraps the Usage filters so they never overflow a narrow viewport", () => {
    for (const [file, selector] of [
      ["pages/settings/ui/SettingsDialog.css", ".usage-periods"],
      ["pages/hosting/ui/HostApp.css", ".host__filters"],
    ] as const) {
      const rule = findRules(selector, { path: file })[0];
      if (!rule) throw new Error(`no ${selector} in ${file}`);
      expect(declValue(rule, "flex-wrap"), selector).toBe("wrap");
      expect(declValue(rule, "min-width"), selector).toBe("0");
    }
  });

  it("wraps the Bot Model's thinking segments on a narrow phone", () => {
    const wrap = findRules(".bot-model__segmented", {
      path: "pages/chat/ui/BotPanel.css",
      media: "(max-width: 560px)",
    })[0];
    if (!wrap) throw new Error("no narrow thinking-level rule");
    expect(declValue(wrap, "flex-wrap")).toBe("wrap");
  });

  it("gives the Model enable switch a 40px phone target", () => {
    const target = findRules(".model-row__switch", {
      path: "pages/settings/ui/SettingsDialog.css",
      media: "(max-width: 900px)",
    })[0];
    if (!target) throw new Error("no narrow Model switch rule");
    expect(declValue(target, "min-height")).toBe("40px");
    expect(declValue(target, "min-width")).toBe("40px");
  });

  it("keeps every phone field at 16px text", () => {
    const fields: Array<[string, string]> = [
      ["pages/search/ui/SearchDialog.css", ".search__select"],
      ["app/shell/Roster.css", ".group-members__role-select"],
      ["shared/ui/SpaceList/SpaceList.css", ".spacelist__rename-input"],
      ["pages/boards/ui/BoardsPage.css", ".boards-page__attach .input"],
      ["shared/ui/TaskList/TaskList.css", ".task-list__assignee .input"],
    ];
    for (const [file, selector] of fields) {
      expect(phoneValue(file, selector, "font-size"), `${selector} in ${file}`).toBe("16px");
    }
  });

  it("keeps the sheet corner and the token radius on the screen controls", () => {
    expect(phoneValue("pages/boards/ui/BoardsPage.css", ".board-form", "border-radius")).toBe(
      "20px 20px 0 0",
    );
    for (const selector of [".screen__close", ".screen__retry"]) {
      const rule = findRules(selector, { path: "pages/chat/ui/ScreenPanel.css" })[0];
      if (!rule) throw new Error(`no ${selector}`);
      expect(declValue(rule, "border-radius")).toBe("var(--r-sm)");
    }
  });

  it("keeps Run details on the phone sheet and its reading measure", () => {
    // The sheet is the head over the scrim: the rounded corner belongs to the
    // surface the reader sees, not to the full-viewport scrim behind it.
    expect(
      phoneValue("pages/chat/ui/RunDetailsView.css", ".run-details__head", "border-radius"),
    ).toBe("20px 20px 0 0");
    const column = findRules(".run-details__column", {
      path: "pages/chat/ui/RunDetailsView.css",
    })[0];
    if (!column) throw new Error("no Run details column");
    expect(declValue(column, "width")).toContain("--measure-read");
  });

  it("leaves no uppercase kickers, sub-13px type, or bare colour literals", () => {
    const colourProperty =
      /^(?:color|background(?:-color)?|border(?:-(?:top|right|bottom|left|color))?|outline(?:-color)?|box-shadow)$/;
    for (const { path, root } of all) {
      root.walkDecls((declaration) => {
        if (declaration.prop === "text-transform") {
          expect(declaration.value, path).not.toMatch(/\buppercase\b/);
        }
        if (declaration.prop === "font-size") {
          for (const match of declaration.value.matchAll(/(\d+)px/g)) {
            expect(Number(match[1]), `${path}: ${declaration.toString()}`).toBeGreaterThanOrEqual(
              13,
            );
          }
        }
        if (colourProperty.test(declaration.prop)) {
          expect(declaration.value, `${path}: ${declaration.toString()}`).not.toMatch(
            /^\s*#[0-9a-f]{3,8}/i,
          );
        }
      });
    }
  });

  it("loads the shared foundation before each entry's own sheets", () => {
    // The layer declaration has to be parsed before any page rule, and the
    // small entries must not pull the signed-in shell's composition.
    for (const entry of ["index", "host", "desktop", "spaces"]) {
      const source = readFileSync(resolve(process.cwd(), "src/app", `${entry}.tsx`), "utf8");
      const foundation = source.indexOf('import "@/shared/styles/base.css";');
      expect(foundation, entry).toBeGreaterThanOrEqual(0);
      expect(foundation, entry).toBeLessThan(source.indexOf('from "'));
      if (entry !== "index") expect(source, entry).not.toContain('import "./styles.css";');
    }
  });

  it("keeps the shared entry layout in the foundation every entry loads", () => {
    // The sign-in page and the Desktop launcher draw the same intro and card
    // columns, so their layout lives in the foundation rather than one page.
    expect(findRules(".auth", { path: "shared/styles/primitives.css" }).length).toBeGreaterThan(0);
    expect(
      findRules(".auth__card", { path: "shared/styles/primitives.css" }).length,
    ).toBeGreaterThan(0);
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
