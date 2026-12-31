// Visual gate for the PR 3 Computer Use UI: the production ActivityCard (window
// preview strip, app chip, USER_ACTIVE grace), ControlRequestCard (local help
// and Hosted control) and the shared WindowPreviewLightbox, rendered from the
// focused ui/browser/computer-use fixture.
//
// The real daemon needs a macOS/Windows DSH Computer Use helper for real app
// previews, which Linux CI does not have; this fixture proves the production
// components at five representative viewport/theme/locale combinations
// (1440 light en, 1440 dark zh, 390 light en, 390 dark zh, 320 light en) and
// the lightbox interaction. Evidence goes to --evidence-dir (outside the
// repository).
//
// Usage: node scripts/e2e/computer-use-preview.mjs --evidence-dir /tmp/neha-cu-evidence
import { execFileSync } from "node:child_process";
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, isAbsolute, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const repository = resolve(fileURLToPath(new URL(".", import.meta.url)), "../..");
const args = process.argv.slice(2);
const evidenceArg = args.indexOf("--evidence-dir");
const evidence = resolve(
  evidenceArg >= 0 && args[evidenceArg + 1]
    ? args[evidenceArg + 1]
    : "/tmp/neha-computer-use-evidence",
);
const rel = relative(repository, evidence);
if (rel === "" || (!rel.startsWith("..") && !isAbsolute(rel))) {
  throw new Error("--evidence-dir must be outside the repository");
}
mkdirSync(evidence, { recursive: true });

// A valid 1x1 JPEG is enough for the layout gate; pass real captures through
// NEHA_PREVIEW_IMAGE_W1 / NEHA_PREVIEW_IMAGE_W2 when available.
const TINY_JPEG = Buffer.from(
  "/9j/4AAQSkZJRgABAQEAYABgAAD/2wBDAP//////////////////////////////////////////////////////////////////////////////////////2wBDAf//////////////////////////////////////////////////////////////////////////////////////wAARCAABAAEDASIAAhEBAxEB/8QAFQABAQAAAAAAAAAAAAAAAAAAAAX/xAAUEAEAAAAAAAAAAAAAAAAAAAAA/9oADAMBAAIQAxAAAAF//8QAFBABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQABBQJ//8QAFBEBAAAAAAAAAAAAAAAAAAAAAP/aAAgBAwEBPwF//8QAFBEBAAAAAAAAAAAAAAAAAAAAAP/aAAgBAgEBPwF//8QAFBABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQAGPwJ//8QAFBABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQABPyF//9oADAMBAAIAAwAAABD/xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oACAEDAQE/EH//xAAUEQEAAAAAAAAAAAAAAAAAAAAA/9oACAECAQE/EH//xAAUEAEAAAAAAAAAAAAAAAAAAAAA/9oACAEBAAE/EH//2Q==",
  "base64",
);
const previewBody = (name) =>
  process.env[name] && existsSync(process.env[name]) ? readFileSync(process.env[name]) : TINY_JPEG;

const dist = mkdtempSync(join(tmpdir(), "neha-computer-use-dist-"));
let server;
let browser;
try {
  execFileSync(
    "pnpm",
    ["--dir", "ui", "exec", "vite", "build", "--config", "vite.browser.config.ts"],
    {
      cwd: repository,
      env: { ...process.env, NEHA_BROWSER_GATE_DIST: dist },
      stdio: "pipe",
    },
  );
  const types = {
    ".html": "text/html",
    ".js": "text/javascript",
    ".css": "text/css",
    ".jpg": "image/jpeg",
  };
  server = createServer((request, response) => {
    const clean = (request.url ?? "/").split("?")[0];
    const filePath = join(dist, clean === "/" ? "browser/computer-use.html" : clean);
    if (!existsSync(filePath) || !statSync(filePath).isFile()) {
      response.statusCode = 404;
      response.end("not found");
      return;
    }
    response.setHeader("content-type", types[extname(filePath)] ?? "application/octet-stream");
    response.end(readFileSync(filePath));
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  const base = `http://127.0.0.1:${server.address().port}`;
  const { chromium } = await import("playwright");
  browser = await chromium.launch({
    headless: true,
    ...(process.env.NEHA_SMOKE_CHROMIUM ? { executablePath: process.env.NEHA_SMOKE_CHROMIUM } : {}),
  });
  const results = {};
  for (const [label, width, height, theme, lang] of [
    ["desktop-1440-light-en", 1440, 900, "light", "en-US"],
    ["desktop-1440-dark-zh", 1440, 900, "dark", "zh-CN"],
    ["phone-390-light-en", 390, 844, "light", "en-US"],
    ["phone-390-dark-zh", 390, 844, "dark", "zh-CN"],
    ["phone-320-light-en", 320, 700, "light", "en-US"],
  ]) {
    const context = await browser.newContext({
      viewport: { width, height },
      colorScheme: theme === "dark" ? "dark" : "light",
      locale: lang,
    });
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", (error) => errors.push(String(error)));
    await page.route("**/api/runs/r1/window-previews/w1*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "image/jpeg",
        body: previewBody("NEHA_PREVIEW_IMAGE_W1"),
      }),
    );
    await page.route("**/api/runs/r1/window-previews/w2*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "image/jpeg",
        body: previewBody("NEHA_PREVIEW_IMAGE_W2"),
      }),
    );
    await page.goto(`${base}/browser/computer-use.html?theme=${theme}&lang=${lang}`, {
      waitUntil: "networkidle",
    });
    await page.waitForTimeout(600);
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth > document.documentElement.clientWidth + 1,
    );
    const previews = await page.locator('[data-case="previews"] img').count();
    const singlePreviewWidth = await page
      .locator('[data-case="single-preview"] .activity__preview')
      .evaluate((el) => Math.round(el.getBoundingClientRect().width));
    const chips = await page.locator('[data-case="chip"] .activity__preview-chip').count();
    const userActive = (await page.locator('[data-case="user-active"]').innerText())
      .replace(/\s+/g, " ")
      .trim();
    const local = (await page.locator('[data-case="control-local"]').innerText())
      .replace(/\s+/g, " ")
      .trim();
    const hosted = (await page.locator('[data-case="control-hosted"]').innerText())
      .replace(/\s+/g, " ")
      .trim();
    const shot = join(evidence, `computer-use-${label}.png`);
    await page.screenshot({ path: shot, fullPage: true });
    results[label] = {
      overflow,
      previews,
      singlePreviewWidth,
      chips,
      errors,
      userActive,
      local,
      hosted,
      shot,
    };
    await context.close();
  }
  // The lightbox opens from the first preview and Escape closes it.
  {
    const context = await browser.newContext({
      viewport: { width: 1440, height: 900 },
      colorScheme: "light",
      locale: "en-US",
    });
    const page = await context.newPage();
    await page.route("**/api/runs/r1/window-previews/w1*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "image/jpeg",
        body: previewBody("NEHA_PREVIEW_IMAGE_W1"),
      }),
    );
    await page.route("**/api/runs/r1/window-previews/w2*", (route) =>
      route.fulfill({
        status: 200,
        contentType: "image/jpeg",
        body: previewBody("NEHA_PREVIEW_IMAGE_W2"),
      }),
    );
    await page.goto(`${base}/browser/computer-use.html?theme=light&lang=en-US`, {
      waitUntil: "networkidle",
    });
    await page.locator('[data-case="previews"] .activity__preview').first().click();
    await page.waitForTimeout(400);
    const opened = await page.locator('[role="dialog"]').count();
    await page.screenshot({ path: join(evidence, "computer-use-lightbox.png") });
    await page.keyboard.press("Escape");
    await page.waitForTimeout(300);
    const closed = await page.locator('[role="dialog"]').count();
    results.lightbox = { opened, closed };
    await context.close();
  }
  const ok =
    results.lightbox.opened === 1 &&
    results.lightbox.closed === 0 &&
    Object.entries(results)
      .filter(([key]) => key !== "lightbox")
      .every(
        ([, value]) =>
          value.overflow === false &&
          value.previews === 2 &&
          value.chips === 1 &&
          value.errors.length === 0 &&
          value.userActive.length > 0 &&
          value.local.length > 0 &&
          value.hosted.length > 0,
      );
  writeFileSync(
    join(evidence, "computer-use-visual.json"),
    `${JSON.stringify(results, null, 2)}\n`,
  );
  process.stdout.write(`${JSON.stringify({ ok, evidence, results }, null, 2)}\n`);
  if (!ok) process.exitCode = 1;
} finally {
  if (browser) await browser.close();
  if (server) server.close();
  rmSync(dist, { recursive: true, force: true });
}
