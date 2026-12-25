// Read-only parity guard between the desktop shell's window/fallback palette
// in `src/windows.js` and the authoritative token table in `ui/src/shared/styles/tokens.css`.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const { test } = require("node:test");

const {
  DARK_WINDOW_GROUND,
  ERROR_PAGE_PALETTE,
  LIGHT_WINDOW_GROUND,
  loadErrorPage,
} = require("../src/windows");

const TOKENS_PATH = path.join(__dirname, "../../../ui/src/shared/styles/tokens.css");

function readTokenBlock(css, selector) {
  const escaped = selector.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const match = css.match(new RegExp(`${escaped}\\s*\\{([\\s\\S]*?)\\n\\s*\\}`));
  assert.ok(match, `missing ${selector} block in tokens.css`);
  const tokens = {};
  for (const [, name, value] of match[1].matchAll(/(--[\w-]+)\s*:\s*([^;]+);/g)) {
    tokens[name] = value.trim();
  }
  return tokens;
}

test("windows.js core palette tokens match ui/src/shared/styles/tokens.css", () => {
  const css = fs.readFileSync(TOKENS_PATH, "utf8");
  const light = readTokenBlock(css, ":root");
  const dark = readTokenBlock(css, ':root[data-theme="dark"]');

  assert.equal(LIGHT_WINDOW_GROUND, light["--ground"]);
  assert.equal(DARK_WINDOW_GROUND, dark["--ground"]);

  for (const [mode, palette, expected] of [
    ["light", ERROR_PAGE_PALETTE.light, light],
    ["dark", ERROR_PAGE_PALETTE.dark, dark],
  ]) {
    assert.equal(palette.ground, expected["--ground"], `${mode} ground`);
    assert.equal(palette.ink, expected["--ink"], `${mode} ink`);
    assert.equal(palette.muted, expected["--ink-3"], `${mode} muted`);
    assert.equal(palette.line, expected["--line"], `${mode} line`);
    assert.equal(palette.focus, expected["--focus"], `${mode} focus`);
  }

  const html = loadErrorPage({ loadFailedTitle: "Offline", loadFailedMessage: "Retry" }, false);
  assert.match(html, new RegExp(`--err-ground:\\s*${light["--ground"]}`));
  assert.match(html, new RegExp(`--err-ink:\\s*${light["--ink"]}`));
  assert.match(html, new RegExp(`--err-line:\\s*${light["--line"]}`));
  assert.match(html, new RegExp(`--err-focus:\\s*${light["--focus"]}`));
  assert.match(html, /@media\s*\(prefers-color-scheme:\s*light\)/);
  assert.match(html, /@media\s*\(prefers-color-scheme:\s*dark\)/);
  assert.match(html, new RegExp(`--err-ground:\\s*${dark["--ground"]}`));
  assert.match(html, new RegExp(`--err-ink:\\s*${dark["--ink"]}`));
  assert.match(html, new RegExp(`--err-line:\\s*${dark["--line"]}`));
  assert.match(html, new RegExp(`--err-focus:\\s*${dark["--focus"]}`));
  assert.match(html, new RegExp(`letter-spacing:\\s*${light["--tracking-heading"]}`));
  assert.match(html, /html\[lang="zh-CN"\]\s+body\s*\{[^}]*line-height:\s*1\.6/);
  assert.match(html, /html\[lang="zh-CN"\]\s+h1\s*\{[^}]*letter-spacing:\s*0/);
});
