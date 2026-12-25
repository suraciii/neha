// Read-only parity checks between the Android shell stylesheet/markup and the
// browser client's canonical design tokens in ui/src/shared/styles/tokens.css.
import assert from "node:assert/strict";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const ANDROID = dirname(dirname(fileURLToPath(import.meta.url)));
const ROOT = dirname(dirname(ANDROID));

const webTokensCss = readFileSync(
  join(ROOT, "ui", "src", "shared", "styles", "tokens.css"),
  "utf8",
);
const androidStyles = readFileSync(join(ANDROID, "www", "styles.css"), "utf8");
const chooserHtml = readFileSync(join(ANDROID, "www", "index.html"), "utf8");
const errorHtml = readFileSync(join(ANDROID, "www", "error.html"), "utf8");

function extractVars(block) {
  const vars = {};
  for (const [, name, value] of block.matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) {
    vars[name] = value.replace(/\s+/g, " ").trim();
  }
  return vars;
}

function matchBlock(css, pattern) {
  const match = css.match(pattern);
  assert.ok(match, `expected CSS block matching ${pattern}`);
  return match[1];
}

const webLight = extractVars(matchBlock(webTokensCss, /:root\s*\{([\s\S]*?)\n\s*\}/));
const webDark = extractVars(
  matchBlock(webTokensCss, /:root\[data-theme="dark"\]\s*\{([\s\S]*?)\n\s*\}/),
);
const androidLight = extractVars(matchBlock(androidStyles, /:root\s*\{([\s\S]*?)\n\}/));
const androidDark = extractVars(
  matchBlock(
    androidStyles,
    /@media\s*\(prefers-color-scheme:\s*dark\)\s*\{\s*:root\s*\{([\s\S]*?)\n\s*\}\s*\n\}/,
  ),
);

const SHARED_LIGHT_TOKENS = [
  "--ground",
  "--raised",
  "--ink",
  "--ink-4",
  "--line",
  "--line-strong",
  "--control-line",
  "--sunken",
  "--accent-soft",
  "--focus",
  "--focus-ring",
  "--warning",
  "--warning-soft",
  "--warning-line",
  "--danger",
  "--danger-soft",
  "--danger-line",
  "--scrim",
  "--elev-dialog",
  "--lh-cjk",
  "--r-sm",
  "--r-md",
  "--r-sheet",
  "--r-pill",
  "--font-mono",
];

const SHARED_DARK_TOKENS = [
  "--ground",
  "--raised",
  "--ink",
  "--ink-4",
  "--line",
  "--line-strong",
  "--control-line",
  "--sunken",
  "--accent-soft",
  "--focus",
  "--warning",
  "--warning-soft",
  "--warning-line",
  "--danger",
  "--danger-soft",
  "--danger-line",
  "--scrim",
  "--elev-dialog",
];

test("Android light and dark palette, focus, danger, surface, and radius tokens match tokens.css", () => {
  for (const token of SHARED_LIGHT_TOKENS) {
    assert.ok(webLight[token], `tokens.css light defines ${token}`);
    assert.equal(androidLight[token], webLight[token], `light ${token} drifted from tokens.css`);
  }
  assert.ok(webLight["--ink-3"], "tokens.css light defines --ink-3");
  assert.equal(androidLight["--muted"], webLight["--ink-3"], "light --muted matches --ink-3");

  for (const token of SHARED_DARK_TOKENS) {
    assert.ok(webDark[token], `tokens.css dark defines ${token}`);
    assert.equal(androidDark[token], webDark[token], `dark ${token} drifted from tokens.css`);
  }
  assert.ok(webDark["--ink-3"], "tokens.css dark defines --ink-3");
  assert.equal(androidDark["--muted"], webDark["--ink-3"], "dark --muted matches --ink-3");
});

test("Android styles.css has no hardcoded colors outside :root token blocks", () => {
  const withoutTokenBlocks = androidStyles
    .replace(/\/\*[\s\S]*?\*\//g, "")
    .replace(/@media\s*\(prefers-color-scheme:\s*dark\)\s*\{\s*:root\s*\{[\s\S]*?\}\s*\}/g, "")
    .replace(/:root\s*\{[\s\S]*?\}/g, "");
  const rawColorDeclarations = [
    ...withoutTokenBlocks.matchAll(
      /[a-z-]+\s*:\s*[^;{}]*(?:#[0-9a-fA-F]{3,8}\b|\b(?:rgba?|hsla?)\s*\()/gi,
    ),
  ].map((match) => match[0]);
  assert.deepEqual(rawColorDeclarations, []);
});

test("Android destructive confirmation places Cancel before Remove and pages declare color-scheme", () => {
  const panelRemove = matchBlock(chooserHtml, /id="panel-remove"[\s\S]*?>([\s\S]*?)<\/div>/);
  const cancelIndex = panelRemove.indexOf('id="remove-cancel"');
  const confirmIndex = panelRemove.indexOf('id="remove-confirm"');
  assert.ok(cancelIndex >= 0, "#panel-remove contains #remove-cancel");
  assert.ok(confirmIndex >= 0, "#panel-remove contains #remove-confirm");
  assert.ok(cancelIndex < confirmIndex, "#remove-cancel appears before #remove-confirm");

  for (const [name, html] of [
    ["index.html", chooserHtml],
    ["error.html", errorHtml],
  ]) {
    assert.match(
      html,
      /<meta\s+name="color-scheme"\s+content="light dark"\s*\/?>/,
      `${name} declares color-scheme`,
    );
    assert.match(html, /interactive-widget=resizes-content/, `${name} resizes content on keyboard`);
  }
});

test("Android bundles GeistMono-latin.woff2, wires --font-mono, and declares forced-colors outlines", () => {
  assert.equal(
    existsSync(join(ANDROID, "www", "fonts", "GeistMono-latin.woff2")),
    true,
    "GeistMono-latin.woff2 is bundled",
  );
  assert.match(
    androidStyles,
    /@font-face\s*\{[^}]*font-family:\s*"Geist Mono"[^}]*url\("fonts\/GeistMono-latin\.woff2"\)/s,
  );
  assert.match(androidLight["--font-mono"], /"Geist Mono"/);

  const forcedColors = matchBlock(
    androidStyles,
    /@media\s*\(forced-colors:\s*active\)\s*\{([\s\S]*?)\n\}/,
  );
  assert.match(forcedColors, /\.sheet\s*\{[^}]*outline:/s);
  assert.match(forcedColors, /\.field:focus-within\s*\{[^}]*outline:/s);
  assert.match(forcedColors, /button:focus-visible[\s\S]*outline:/);
});
