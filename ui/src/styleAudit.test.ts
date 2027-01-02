// The static architecture guards the stylesheets promise: one set of contract
// breakpoints, no uppercase kickers, shared foundation load order, Chinese
// typography in the overrides layer, and no orphan stylesheets.
import { readdirSync, readFileSync } from "node:fs";
import { dirname, join, relative, resolve, sep } from "node:path";
import { describe, expect, it } from "vitest";

import { declValue, findRules, layerOf, readAllSheets } from "@/test/cssAudit";
import { type JsxAttribute, jsxElements, readProduction } from "@/test/tsxAudit";

const all = readAllSheets();

// The viewport contract: every width query is one of these five boundaries.
// `@container` queries are component-local measurements (a dialog's own width
// or a lane's own column), not viewport breakpoints, and stay out of this set.
const CONTRACT_BREAKPOINTS = [360, 560, 900, 1080, 1280];

// Every width boundary a media query names, across fixed min/max-width
// features and CSS Level 4 range syntax in either operand order (including a
// chained range). A width feature the parser does not understand is reported
// instead of skipped, so a new syntax cannot bypass the contract.
function mediaWidthFeatures(params: string): { values: number[]; unparsed: string[] } {
  const values: number[] = [];
  const unparsed: string[] = [];
  for (const match of params.matchAll(/\(([^()]*)\)/g)) {
    const feature = (match[1] ?? "").trim();
    if (!/width/i.test(feature)) continue;
    const patterns = [
      /^(?:min-|max-)width\s*:\s*(\d+(?:\.\d+)?)px$/,
      /^width\s*(?:<=|>=|<|>)\s*(\d+(?:\.\d+)?)px$/,
      /^(\d+(?:\.\d+)?)px\s*(?:<=|>=|<|>)\s*width$/,
      /^(\d+(?:\.\d+)?)px\s*(?:<=|>=|<|>)\s*width\s*(?:<=|>=|<|>)\s*(\d+(?:\.\d+)?)px$/,
    ];
    let parsed = false;
    for (const pattern of patterns) {
      const found = feature.match(pattern);
      if (found === null) continue;
      for (const value of found.slice(1)) {
        if (value !== undefined) values.push(Number(value));
      }
      parsed = true;
      break;
    }
    if (!parsed) unparsed.push(feature);
  }
  return { values, unparsed };
}

describe("the static style audit", () => {
  it("keeps only the contract breakpoints", () => {
    const found = new Set<number>();
    const unparsed: string[] = [];
    for (const { path, root } of all) {
      root.walkAtRules("media", (atRule) => {
        const scan = mediaWidthFeatures(atRule.params);
        for (const value of scan.values) found.add(value);
        for (const feature of scan.unparsed)
          unparsed.push(`${path}: @media ${atRule.params} (${feature})`);
      });
    }
    expect(unparsed).toEqual([]);
    expect([...found].sort((left, right) => left - right)).toEqual(CONTRACT_BREAKPOINTS);
  });

  it("reads min-width, max-width, and CSS range syntax in either operand order", () => {
    const scan = mediaWidthFeatures(
      "(max-width: 900px) and (min-width: 560px) and (width >= 1080px) and (360px < width) and (width <= 1280px) and (min-width: 1340px)",
    );
    expect(scan.unparsed).toEqual([]);
    expect([...new Set(scan.values)].sort((left, right) => left - right)).toEqual([
      360, 560, 900, 1080, 1280, 1340,
    ]);
    expect(mediaWidthFeatures("(width > 40em)").unparsed).toEqual(["width > 40em"]);
    expect(new Set(mediaWidthFeatures("(max-width: 900px)").values)).toEqual(new Set([900]));
  });

  it("keeps component container queries on their local thresholds", () => {
    // Container queries measure a component's own inline size, not the
    // viewport, so they deliberately sit outside the viewport contract. They
    // are still scanned for syntax and pinned to each local threshold. Only
    // the picture grid wraps at eight 44px targets, not a viewport boundary;
    // the Group header gives up padding and controls at 690 and 580.
    const found = new Set<number>();
    const pictureGrid = new Set<number>();
    const groupThreadRow = new Set<number>();
    const groupThreadStalled = new Set<number>();
    const quotaBanner = new Set<number>();
    const threadOrigin = new Set<number>();
    const workProgress = new Set<number>();
    const unparsed: string[] = [];
    for (const { path, root } of all) {
      root.walkAtRules("container", (atRule) => {
        const scan = mediaWidthFeatures(atRule.params);
        const thresholds = path.endsWith("/BotAvatar/NewBotPictureDialog.css")
          ? pictureGrid
          : path.endsWith("pages/chat/ui/chat/ChatHeader.css") ||
              path.endsWith("pages/chat/ui/chat/MessageTimeline.css")
            ? groupThreadRow
            : path.endsWith("pages/chat/ui/GroupThreads.css")
              ? groupThreadStalled
              : path.endsWith("pages/chat/ui/ChatView.css")
                ? quotaBanner
                : path.endsWith("pages/chat/ui/ThreadView.css")
                  ? threadOrigin
                  : path.endsWith("shared/ui/WorkProgress/WorkProgress.css")
                    ? workProgress
                    : found;
        for (const value of scan.values) thresholds.add(value);
        for (const feature of scan.unparsed) {
          unparsed.push(`${path}: @container ${atRule.params} (${feature})`);
        }
      });
    }
    expect(unparsed).toEqual([]);
    expect([...pictureGrid]).toEqual([8 * 44]);
    expect([...groupThreadRow].sort((left, right) => left - right)).toEqual([
      350, 430, 580, 640, 690,
    ]);
    expect([...groupThreadStalled]).toEqual([]);
    expect([...quotaBanner]).toEqual([350]);
    // The Thread origin bar drops its thumbnail from 48 to 44 at 359px.
    expect([...threadOrigin]).toEqual([359]);
    // The work-progress dock narrows its brief at three dock widths and the
    // inline Task card hides its current step inside the shared 440px card.
    expect([...workProgress].sort((left, right) => left - right)).toEqual([332, 384, 440, 500]);
    expect([...found].sort((left, right) => left - right)).toEqual([400, 440, 880]);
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
    for (const entry of [
      "index",
      "console",
      "desktop",
      "spaces",
      "companion-orb",
      "companion-bar",
      "companion-picker",
    ]) {
      const source = readFileSync(resolve(process.cwd(), "src/app", `${entry}.tsx`), "utf8");
      const foundation = source.indexOf('import "@/shared/styles/base.css";');
      expect(foundation, entry).toBeGreaterThanOrEqual(0);
      expect(foundation, entry).toBeLessThan(source.indexOf('from "'));
      if (entry !== "index") expect(source, entry).not.toContain('import "./styles.css";');
    }
  });

  it("keeps a Computer page's fold rows left-aligned with the value at the far end", () => {
    // Both folds on a Computer's page wear the same row: the icon and its label
    // stay together at the start, and the confirmed value takes the space that
    // is left. A shared `space-between` row would push them to opposite ends.
    const sheet = "pages/settings/ui/settings/ComputersSection.css";
    const declarationsOf = (selector: string, prop: string) =>
      findRules(selector, { path: sheet }, all).flatMap((rule) =>
        (rule.nodes ?? [])
          .filter((node) => node.type === "decl" && node.prop === prop)
          .map((node) => (node.type === "decl" ? node.value.trim() : "")),
      );
    expect(declarationsOf(".computer-fold > .disclosure__trigger", "justify-content")).toContain(
      "flex-start",
    );
    expect(declarationsOf(".computer-fold__value", "margin-inline-start")).toContain("auto");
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
    // Reuse the already parsed sheets: calling findRules() without a sheet
    // set re-reads and re-parses the whole tree for each check below.
    const sheets = all;
    const moved: [string, string][] = [
      ["shared/ui/Icon/Icon.css", ".icon"],
      ["shared/ui/Field/Field.css", ".field"],
      ["shared/ui/SearchInput/SearchInput.css", ".search-input"],
      ["shared/ui/Button/Button.css", ".btn"],
      ["shared/ui/Badge/Badge.css", ".badge"],
      ["shared/ui/FilterChip/FilterChip.css", ".chip"],
      ["shared/ui/TabBar/TabBar.css", ".tab-pill"],
      ["shared/ui/Banner/Banner.css", ".banner"],
      ["shared/ui/Brand/Brand.css", ".brand"],
      ["entities/bot/ui/MemberPictures/MemberPictures.css", ".member-pictures"],
      ["shared/ui/DialogShell/DialogShell.css", ".dialog"],
      ["shared/ui/LocaleSwitch/LocaleSwitch.css", ".locale-switch"],
      ["shared/ui/SwitchRow/SwitchRow.css", ".detail-row.switch-row"],
      ["shared/ui/CopyableValue/CopyableValue.css", ".copyable-value"],
      ["shared/ui/Checkbox/Checkbox.css", ".check"],
      ["shared/ui/Radio/Radio.css", ".radio"],
      ["shared/ui/Switch/Switch.css", ".switch"],
      ["shared/ui/EmptyState/EmptyState.css", ".empty-state"],
      ["shared/ui/Avatar/Avatar.css", ".avatar"],
      ["shared/ui/DetailRow/DetailRow.css", ".detail-row"],
      ["entities/usage/ui/UsageCounts/UsageCounts.css", ".usage-counts"],
      ["shared/ui/InlineConfirm/InlineConfirm.css", ".inline-confirm"],
      ["shared/ui/Menu/Menu.css", ".action-menu"],
      ["shared/ui/IconButton/IconButton.css", ".icon-btn"],
      ["shared/ui/StatePill/StatePill.css", ".badge.state-pill--connected"],
      ["shared/ui/SegmentedControl/SegmentedControl.css", ".segmented"],
      ["shared/ui/Popover/Popover.css", ".popover"],
      ["shared/ui/PageHeader/PageHeader.css", ".page__head"],
    ];
    for (const [file, selector] of moved) {
      expect(
        findRules(selector, { path: file }, sheets).length,
        `${file} defines ${selector}`,
      ).toBeGreaterThan(0);
      expect(
        findRules(selector, { path: "shared/styles/primitives.css" }, sheets),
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
        sheets: ["shared/ui/Banner/Banner.css", "shared/ui/Field/Field.css"],
      },
      {
        shell: "pages/spaces/ui/SpacesMenu.tsx",
        sheets: ["shared/ui/Field/Field.css"],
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

  it("forbids native HTML title attributes on interactive controls and ratchets text overflows", () => {
    // Only <iframe> legitimately uses the native HTML title attribute for
    // frame naming. Every interactive control (native element, focusable
    // container, click/key handler target, or interactive ARIA widget) must
    // use the shared Tooltip primitive (never native title=); remaining
    // truncated-text overflow titles are ratcheted at zero slack.
    const INTERACTIVE_TAGS = new Set([
      "button",
      "a",
      "input",
      "select",
      "textarea",
      "label",
      "summary",
    ]);
    const INTERACTIVE_ATTRS = new Set([
      "tabindex",
      "tabIndex",
      "onClick",
      "onKeyDown",
      "onPointerDown",
    ]);
    const INTERACTIVE_ROLES = new Set([
      "button",
      "link",
      "menuitem",
      "menuitemcheckbox",
      "menuitemradio",
      "option",
      "tab",
      "checkbox",
      "radio",
      "switch",
      "slider",
      "separator",
      "combobox",
      "listbox",
      "textbox",
      "searchbox",
      "spinbutton",
      "treeitem",
    ]);
    const MAX_NON_INTERACTIVE_TITLES = 0;
    const interactiveTitles: string[] = [];
    const textOverflowTitles: string[] = [];
    for (const file of readProduction(".tsx")) {
      for (const element of jsxElements(file)) {
        const isNative = /^[a-z]/.test(element.tag) && element.tag !== "iframe";
        if (!isNative) continue;
        const attrs = element.attributes.filter(
          (attr): attr is JsxAttribute => !("spread" in attr),
        );
        if (!attrs.some((attr) => attr.name === "title")) continue;
        const roleAttr = attrs.find((attr) => attr.name === "role");
        const roleValue =
          roleAttr && roleAttr.value.kind === "string" ? roleAttr.value.value : undefined;
        const isInteractive =
          INTERACTIVE_TAGS.has(element.tag) ||
          attrs.some((attr) => INTERACTIVE_ATTRS.has(attr.name)) ||
          (roleValue !== undefined && INTERACTIVE_ROLES.has(roleValue));
        const entry = `${file.path} :: <${element.tag}>`;
        if (isInteractive) interactiveTitles.push(entry);
        else textOverflowTitles.push(entry);
      }
    }
    expect(interactiveTitles, "interactive controls using native title=").toEqual([]);
    expect(
      textOverflowTitles.length,
      `non-interactive native title= count (${textOverflowTitles.length})`,
    ).toBeLessThanOrEqual(MAX_NON_INTERACTIVE_TITLES);
  });

  it("ratchets raw font-size and nonzero px spacing declarations outside tokens.css", () => {
    // New stylesheets must draw type sizes from --text-* and spacing from
    // --sp-* / --gap-* / --inset-* instead of adding raw px literals.
    const MAX_RAW_FONT_SIZES = 13;
    const MAX_RAW_SPACING_PX = 660;
    const SPACING_PROP =
      /^(?:gap|row-gap|column-gap|padding|margin)(?:-(?:top|right|bottom|left|inline|block|inline-start|inline-end|block-start|block-end))?$/;
    const RAW_NONZERO_PX = /(?:^|[\s(,+-])(?:0?\.[1-9]\d*|[1-9]\d*(?:\.\d+)?)px\b/;
    let rawFontSizes = 0;
    let rawSpacingPx = 0;
    for (const { path, root } of all) {
      if (path === "shared/styles/tokens.css") continue;
      root.walkDecls((declaration) => {
        const value = declaration.value.trim();
        if (
          declaration.prop === "font-size" &&
          !/^var\(--text-/.test(value) &&
          !/^(?:inherit|initial|unset)$/.test(value)
        ) {
          rawFontSizes++;
        }
        if (SPACING_PROP.test(declaration.prop) && RAW_NONZERO_PX.test(value)) {
          rawSpacingPx++;
        }
      });
    }
    expect(rawFontSizes, `raw font-size count (${rawFontSizes})`).toBeLessThanOrEqual(
      MAX_RAW_FONT_SIZES,
    );
    expect(rawSpacingPx, `raw px spacing count (${rawSpacingPx})`).toBeLessThanOrEqual(
      MAX_RAW_SPACING_PX,
    );
  });
});

describe("weak-network chat styles", () => {
  const values = (selector: string, path: string, prop: string, media?: RegExp): string[] =>
    findRules(selector, { path, ...(media ? { media } : {}) }, all).flatMap((rule) =>
      (rule.nodes ?? [])
        .filter((node) => node.type === "decl" && node.prop === prop)
        .map((node) => (node.type === "decl" ? node.value.trim() : "")),
    );

  it("lays out the phone quota banner as a compact grid with a corner dismiss and reserved hit tails", () => {
    const path = "pages/chat/ui/ChatView.css";
    const phone = /max-width:\s*900px/;
    expect(values(".chat__quota-banner", path, "display", phone)).toContain("grid");
    expect(values(".chat__quota-banner", path, "grid-template-columns", phone)).toContain(
      "16px minmax(0, 1fr) var(--hit)",
    );
    expect(values(".chat__quota-banner", path, "grid-template-columns", phone)).toContain(
      "minmax(0, 1fr) var(--hit)",
    );
    expect(values(".chat__quota-banner", path, "padding", phone)).toContain(
      "var(--inset) 0 0 var(--sp-3)",
    );
    expect(values(".chat__quota-banner", path, "margin", phone)).toContain(
      "var(--sp-3) auto var(--tail)",
    );
    expect(values(".chat__quota-banner", path, "border", phone)).toContain("0");
    expect(values(".chat__quota-banner", path, "overflow", phone)).toContain("visible");
    expect(values(".chat__quota-banner", path, "box-shadow", phone)).toContain(
      "inset 0 0 0 1px var(--control-line)",
    );
    expect(values(".chat__quota-banner.banner--warning", path, "box-shadow", phone)).toContain(
      "inset 0 0 0 1px var(--warning-bar)",
    );
    expect(values(".chat__quota-banner .banner__dismiss", path, "position", phone)).toContain(
      "absolute",
    );
    expect(values(".chat__quota-banner .banner__dismiss", path, "width", phone)).toContain(
      "var(--h-ctl-lg)",
    );
    expect(values(".chat__quota-banner .banner__dismiss", path, "height", phone)).toContain(
      "var(--h-ctl-lg)",
    );
    expect(values(".chat__quota-banner .banner__action", path, "grid-area", phone)).toContain(
      "2 / 2 / 3 / 4",
    );
    expect(values(".chat__quota-banner .banner__action", path, "gap", phone)).toContain(
      "0 var(--sp-4)",
    );
    expect(values(".chat__quota-banner .banner__action", path, "margin", phone)).toContain(
      "0 var(--sp-2) calc(-1 * var(--tail)) 0",
    );
    expect(
      values(".chat__quota-banner .banner__action :is(button, a)", path, "min-height", phone),
    ).toContain("var(--h-ctl-lg)");
    expect(
      values(".chat__quota-banner .banner__action :is(button, a)", path, "padding", phone),
    ).toContain("0 0 var(--tail)");
    expect(values(".chat__quota-banner .chat__quota-phrase", path, "white-space", phone)).toContain(
      "nowrap",
    );
    expect(values(".chat__quota-banner > .icon", path, "display", phone)).toContain("none");
    expect(values(".chat__quota-banner .banner__action", path, "grid-area", phone)).toContain(
      "2 / 1 / 3 / 3",
    );
    expect(values(".chat__quota-banner", path, "margin-bottom", /forced-colors/)).toContain("0");
  });

  it("styles the chat refresh-failed banner as a borderless warning with an info mark and spinner retry", () => {
    const path = "pages/chat/ui/ChatView.css";
    expect(values(".chat__refresh-failed", path, "background")).toContain("var(--warning-soft)");
    expect(values(".chat__refresh-failed", path, "color")).toContain("var(--ink-2)");
    expect(values(".chat__refresh-failed", path, "border")).toContain("0");
    expect(values(".chat__refresh-failed", path, "min-height")).toContain("var(--h-ctl-lg)");
    expect(values(".chat__refresh-failed", path, "padding")).toContain(
      "0 var(--sp-2) 0 var(--sp-3)",
    );
    expect(values(".chat__refresh-failed > .icon", path, "color")).toContain("var(--warning)");
    expect(values(".chat__refresh-failed .banner__retry", path, "color")).toContain("var(--ink)");
    expect(values(".chat__refresh-failed .banner__retry", path, "min-height")).toContain(
      "var(--h-ctl-lg)",
    );
    expect(
      values(".chat__refresh-failed .banner__retry-spinner .spinner__track", path, "stroke"),
    ).toContain("var(--ink-4)");
    expect(
      values(".chat__refresh-failed .banner__retry-spinner .spinner__arc", path, "stroke"),
    ).toContain("var(--ink)");
    // Shared Banner warning keeps its default appearance for other callers.
    expect(values(".banner--warning", "shared/ui/Banner/Banner.css", "border-color")).toContain(
      "var(--warning-line)",
    );
    expect(values(".banner--warning", "shared/ui/Banner/Banner.css", "color")).toContain(
      "var(--warning)",
    );
  });

  it("reserves the floating connection notice band above the chat stream", () => {
    const path = "pages/chat/ui/ChatView.css";
    const normalized = (media?: RegExp) =>
      values(".app:has(.reconnect-notice) .chat__stream", path, "padding-top", media).map((value) =>
        value.replace(/\s+/g, " ").replace(/\(\s+/g, "(").replace(/\s+\)/g, ")"),
      );
    expect(normalized()).toContain(
      "calc(var(--sp-3) + var(--reconnect-pill-height) + var(--sp-4))",
    );
    expect(normalized(/max-width:\s*560px/)).toContain(
      "calc(var(--h-head-page) + var(--sp-3) + var(--reconnect-pill-height) + var(--sp-4) - var(--h-ctl-lg) - 2 * var(--sp-2))",
    );
  });
});

describe("group message reading redesign styles", () => {
  const path = "pages/chat/ui/chat/MessageTimeline.css";
  const values = (selector: string | RegExp, prop: string, media?: RegExp): string[] =>
    findRules(selector, { path, ...(media ? { media } : {}) }, all).flatMap((rule) =>
      (rule.nodes ?? [])
        .filter((node) => node.type === "decl" && node.prop === prop)
        .map((node) => (node.type === "decl" ? node.value.trim() : "")),
    );

  it("keeps the group reading column, bubble, and author-line geometry", () => {
    expect(values(/^\.chat\.chat--group$/, "--chat-read", /max-width:\s*900px/)).toEqual(["600px"]);
    expect(values(/^\.chat\.chat--group$/, "--chat-read")).toContain("720px");
    expect(values(".chat.chat--group", "--chat-gutter")).not.toContain("14px");
    expect(values(".chat--group .chat__stream--group", "padding-inline-end")).toEqual([
      "calc(var(--chat-gutter) - 2 * var(--chat-stream-shift, 0px))",
    ]);
    expect(values(/^\.chat__stream--group \.chat__bubble$/, "max-width")).toContain(
      "min(100%, 560px)",
    );
    expect(
      values(/^\.chat__stream--group \.chat__bubble$/, "max-width", /max-width:\s*900px/),
    ).toEqual(["min(100%, 560px)"]);
    expect(values(/^\.chat__stream--group \.chat__bubble$/, "padding-block")).toContain(
      "var(--sp-2)",
    );
    expect(values(/^\.chat__stream--group \.chat__author-line$/, "min-height")).toContain(
      "var(--h-pill-bar)",
    );
    expect(
      values(/^\.chat__stream--group \.chat__author-line$/, "min-height", /max-width:\s*900px/),
    ).toEqual(["0"]);
  });

  it("keeps continuation corners on the avatar side of the seam", () => {
    expect(values(/^\.chat__stream--group \.chat-row\.chat-row$/, "margin-top")).toContain(
      "var(--gap-section)",
    );
    expect(values(/^\.chat__stream--group \.chat-row\.chat-row--continued$/, "margin-top")).toEqual(
      ["var(--gap-detail)"],
    );
    for (const [kind, edge] of [
      ["bot", "left"],
      ["user", "right"],
    ]) {
      const previous = `.chat__stream--group .chat-row--${kind}:has(+ .chat-row--continued) .chat__bubble`;
      const current = `.chat__stream--group .chat-row--continued.chat-row--${kind} .chat__bubble`;
      expect(values(previous, `border-bottom-${edge}-radius`)).toEqual(["var(--r-sm)"]);
      expect(values(current, `border-top-${edge}-radius`)).toEqual(["var(--r-sm)"]);
    }
    expect(
      values(".chat__stream--group .chat-row--continued .chat__bubble", "border-top-left-radius"),
    ).toEqual([]);
  });

  it("mirrors the reader's byline and excludes touch times from every reveal state", () => {
    const own = ".chat__stream--group .chat__turn--user";
    expect(values(`${own} .chat__author-time`, "order")).toEqual(["-1"]);
    expect(values(`${own} .chat__turn-actions`, "order")).toEqual(["-2"]);
    expect(values(`${own} .chat__turn-actions`, "margin-inline-start")).toEqual(["0"]);
    expect(values(`${own} .chat__turn-actions`, "margin-inline-end")).toEqual([
      "var(--gap-cluster)",
    ]);
    expect(values(/^\.chat__stream--group \.chat__author-time$/, "opacity")).toEqual(["0"]);
    expect(values(/^\.chat__stream--group \.chat__turn-actions$/, "opacity")).toEqual(["0"]);
    const revealed = findRules(/\.chat__author-time\b/, { path }, all).filter(
      (rule) => declValue(rule, "opacity") === "1",
    );
    expect(revealed.map((rule) => rule.selector)).toEqual([
      '.chat__stream--group .chat__turn:not(.chat__turn--touch):is(:hover, :focus-within, [data-hold="true"]) :is(.chat__author-time, .chat__turn-actions)',
    ]);
    expect(revealed.map((rule) => declValue(rule, "pointer-events"))).toEqual(["auto"]);
    const touchTime = ".chat__stream--group .chat__turn--touch .chat__author-time";
    expect(values(touchTime, "clip-path")).toEqual(["inset(50%)"]);
    expect(values(touchTime, "overflow")).toEqual(["hidden"]);
  });

  it("shares one divider gap and a single pair of rules when a new day starts unread", () => {
    const combined = ".chat__stream--group > .chat__day--with-unread";
    expect(values(combined, "margin")).toEqual(["var(--gap-section) 0 var(--gap-detail)"]);
    expect(values(`${combined} + .chat__unread-divider`, "margin-top")).toEqual(["0"]);
    expect(values(".chat__stream--group .chat-row.chat-row--after-divider", "margin-top")).toEqual([
      "0",
    ]);
    for (const side of ["before", "after"]) {
      const day = ".chat__stream--group .chat__day";
      expect(values(`${day}:not(.chat__day--with-unread)::${side}`, "height")).toEqual(["1px"]);
      expect(values(`${day}::${side}`, "content")).toEqual([]);
    }
    expect(values(/^\.chat__stream--group \.msg-links$/, "margin-top")).toContain("0");
    expect(values(/^\.chat__stream--group > \.chat__unread-divider$/, "margin")).toEqual([
      "var(--gap-section) auto var(--gap-item)",
    ]);
  });

  it("keeps the group complex-content gap at 8 and the short file list at 400", () => {
    const files = ".chat__stream--group .chat__bubble > .message-files";
    expect(values(".chat__bubble > .message-files", "margin-top")).toEqual(["10px"]);
    expect(values(files, "margin-top")).toEqual(["var(--gap-cluster)"]);
    expect(
      values(
        `${files} > .message-images[data-layout="two"][data-foldable="false"] > .message-images__fold`,
        "width",
      ),
    ).toEqual(["100%"]);
    expect(values(".chat__body", "gap")).toEqual(["var(--gap-cluster)"]);
    expect(values(".chat__stream--group .chat__body", "gap")).not.toContain("var(--gap-detail)");
    expect(values(".chat__turn", "gap")).toEqual(["var(--gap-detail)"]);
    expect(values(".chat__stream--group .view-card[data-detail-list]", "width")).toEqual([
      "min(100%, 400px)",
    ]);
    expect(values(".chat__stream--group .view-card", "width")).toEqual([]);
  });

  it("colors only the active copy icon and keeps recovery controls reachable on touch", () => {
    for (const [state, color] of [
      ["copied", "success"],
      ["failed", "danger"],
    ]) {
      for (const button of [
        ".chat__turn-actions :is(.chat__copy, .chat__turn-copy, .chat__message-menu)",
        ".chat__continued-menu",
      ]) {
        expect(
          values(`.chat__stream--group ${button}[data-state="${state}"] .icon`, "color"),
        ).toEqual([`var(--${color})`]);
      }
    }
    for (const selector of [
      ".chat__stream--group .chat__copy-failure .btn",
      ".chat--group .chat__copy-failure-banner .btn",
      ".chat--group .chat__copy-failure-dismiss",
    ]) {
      expect(values(selector, "--h-ctl-lg", /pointer:\s*coarse/)).toEqual(["44px"]);
      expect(values(selector, "min-height", /pointer:\s*coarse/)).toEqual(["var(--h-ctl-lg)"]);
      expect(values(selector, "min-width", /pointer:\s*coarse/)).toEqual(["var(--h-ctl-lg)"]);
    }
  });

  it("keeps the group touch trigger, continuation key, and wide-touch topic hit area", () => {
    expect(values(/^\.chat__stream--group \.chat__message-trigger$/, "--h-ctl-lg")).toEqual([
      "44px",
    ]);
    expect(values(/^\.chat__stream--group \.chat__message-trigger$/, "width")).toEqual([
      "var(--h-ctl-lg)",
    ]);
    expect(values(/^\.chat__stream--group \.chat__message-trigger$/, "height")).toEqual([
      "var(--h-ctl-lg)",
    ]);
    expect(values(/^\.chat__stream--group \.chat__continued-menu$/, "width")).toEqual([
      "var(--h-pill-bar)",
    ]);
    expect(values(/^\.chat__stream--group \.chat__continued-menu$/, "opacity")).toEqual(["0"]);
    expect(
      values(
        /^\.chat__stream--group \.msg-links--root > \.group-thread-root::after$/,
        "inset",
        /hover:\s*none/,
      ),
    ).toEqual(["0 0 -8px"]);
    expect(
      values(/^\.chat__stream--group \.msg-links--root > \.group-thread-root$/, "block-size"),
    ).toContain("var(--h-ctl-md)");
    expect(
      values(/^\.chat__stream--group \.group-thread-root$/, "min-height", /max-width:\s*900px/),
    ).toEqual(["var(--h-ctl-lg)"]);
  });
});
