#!/usr/bin/env node
// Lightweight 3-viewport real-Chromium geometry gate for dense forms,
// toolbars, and the A5 phone composer (Vault payment card, Computer MCP env
// rows, Plugins directory search, A5 composer rails).
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, statSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { dirname, extname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repository = resolve(here, "..", "..");

const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".woff2": "font/woff2",
};

const VIEWPORTS = [
  { id: "320-dark", width: 320, height: 720, theme: "dark" },
  { id: "390-light", width: 390, height: 844, theme: "light" },
  { id: "1440-light", width: 1440, height: 900, theme: "light" },
];

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

function near(actual, expected, tolerance = 1) {
  return Math.abs(actual - expected) <= tolerance;
}

async function main() {
  const { chromium } = await import("playwright");
  const prebuiltDist = process.env.NEHA_BROWSER_GATE_PREBUILT_DIST
    ? resolve(process.env.NEHA_BROWSER_GATE_PREBUILT_DIST)
    : "";
  const ownsDistDir = !prebuiltDist;
  const distDir = prebuiltDist || mkdtempSync(join(tmpdir(), "neha-ui-geometry-dist-"));
  let server;
  let browser;
  try {
    if (prebuiltDist) {
      if (!existsSync(prebuiltDist)) {
        throw new Error(`prebuilt browser gate dist does not exist: ${prebuiltDist}`);
      }
    } else {
      try {
        execFileSync(
          "pnpm",
          ["--dir", "ui", "exec", "vite", "build", "--config", "vite.browser.config.ts"],
          {
            cwd: repository,
            env: { ...process.env, NEHA_BROWSER_GATE_DIST: distDir },
            stdio: "pipe",
          },
        );
      } catch (buildError) {
        const stderr = buildError?.stderr?.toString?.().trim();
        throw new Error(stderr ? `vite build failed:\n${stderr}` : String(buildError));
      }
    }

    server = createServer((req, res) => {
      const clean = (req.url ?? "/").split("?")[0];
      const filePath = join(distDir, clean === "/" ? "browser/ui-geometry.html" : clean);
      if (!existsSync(filePath) || !statSync(filePath).isFile()) {
        res.statusCode = 404;
        res.end("not found");
        return;
      }
      res.setHeader("Content-Type", MIME[extname(filePath)] ?? "application/octet-stream");
      res.end(readFileSync(filePath));
    });
    await new Promise((resolveReady) => server.listen(0, "127.0.0.1", resolveReady));
    const { port } = server.address();
    const baseUrl = `http://127.0.0.1:${port}/browser/ui-geometry.html`;

    const executablePath = process.env.NEHA_BROWSER_GATE_CHROMIUM || process.env.NEHA_SMOKE_CHROMIUM || undefined;
    browser = await chromium.launch({ headless: true, executablePath });

    for (const vp of VIEWPORTS) {
      const context = await browser.newContext({
        viewport: { width: vp.width, height: vp.height },
        colorScheme: vp.theme,
      });
      const page = await context.newPage();
      const errors = [];
      page.on("pageerror", (err) => errors.push(`pageerror: ${err.stack ?? err.message}`));
      page.on("console", (msg) => {
        if (msg.type() === "error") errors.push(`console.error: ${msg.text()}`);
      });

      await page.goto(`${baseUrl}?theme=${vp.theme}`, { waitUntil: "networkidle" });
      await page.waitForFunction(() => document.documentElement.dataset.geometryReady === "1", undefined, {
        timeout: 8000,
      }).catch((err) => {
        throw new Error(`${vp.id}: ${err.message}; errors=[${errors.join(" | ")}]`);
      });

      // Open Computer MCP edit form so .computer-mcp__env-row mounts.
      await page.locator('[data-surface="computer-mcp"] button[aria-label*="Edit"]').click();
      await page.locator(".computer-mcp__env-row").first().waitFor({ state: "visible" });

      // Open Plugins directory search form.
      await page.locator('[data-surface="plugin-browse"] button').first().click();
      await page.locator(".browse__directory-row").waitFor({ state: "visible" });

      const metrics = await page.evaluate(() => {
        const overflow = document.documentElement.scrollWidth - window.innerWidth;
        const cardInput = document.querySelector(".vault-card-number__input");
        const cardBrand = document.querySelector(".vault-card-number__brand");
        const cardStyle = cardInput ? getComputedStyle(cardInput) : null;
        const cardRect = cardInput?.getBoundingClientRect();
        const cardPadRight = cardStyle ? Number.parseFloat(cardStyle.paddingRight) : 0;

        const envRow = document.querySelector(".computer-mcp__env-row");
        const envKey = envRow?.querySelector("input")?.getBoundingClientRect();
        const envPw = envRow?.querySelector(".password-input")?.getBoundingClientRect();
        const envRemove = envRow?.querySelector(":scope > button")?.getBoundingClientRect();

        const dirRow = document.querySelector(".browse__directory-row");
        const dirInput = dirRow?.querySelector("input")?.getBoundingClientRect();
        const dirBtn = dirRow?.querySelector('button[type="submit"]')?.getBoundingClientRect();

        return {
          overflow,
          cardInnerWidth: cardRect ? cardRect.width - cardPadRight : 0,
          cardPadRight,
          cardBrandText: cardBrand?.textContent?.trim() ?? "",
          envKey,
          envPw,
          envRemove,
          dirInput,
          dirBtn,
        };
      });

      assert(errors.length === 0, `${vp.id}: page errors: ${errors.join("; ")}`);
      assert(metrics.overflow <= 1, `${vp.id}: horizontal overflow ${metrics.overflow}px`);
      assert(metrics.cardBrandText === "Visa", `${vp.id}: expected detected card brand Visa`);
      assert(
        metrics.cardPadRight <= 24 && metrics.cardInnerWidth >= 220,
        `${vp.id}: payment card input cramped (inner=${Math.round(metrics.cardInnerWidth)}px, padRight=${metrics.cardPadRight}px)`,
      );

      if (vp.width >= 1000) {
        assert(
          metrics.envKey && metrics.envPw && metrics.envRemove,
          `${vp.id}: missing Computer MCP env row controls`,
        );
        assert(
          Math.abs(metrics.envKey.top - metrics.envPw.top) <= 6 &&
            Math.abs(metrics.envPw.top - metrics.envRemove.top) <= 6,
          `${vp.id}: Computer MCP env row broke across lines (tops: ${Math.round(metrics.envKey.top)}, ${Math.round(metrics.envPw.top)}, ${Math.round(metrics.envRemove.top)})`,
        );
        assert(
          metrics.dirInput && metrics.dirBtn,
          `${vp.id}: missing directory search controls`,
        );
        assert(
          Math.abs(metrics.dirInput.height - metrics.dirBtn.height) <= 2 &&
            Math.abs(metrics.dirInput.top - metrics.dirBtn.top) <= 4,
          `${vp.id}: directory search input/button misaligned (h: ${Math.round(metrics.dirInput.height)} vs ${Math.round(metrics.dirBtn.height)}, top: ${Math.round(metrics.dirInput.top)} vs ${Math.round(metrics.dirBtn.top)})`,
        );
      }

      if (vp.width <= 560) {
        await page.locator('[data-surface="composer-a5"]').scrollIntoViewIfNeeded();
        const composer = await page.evaluate(() => {
          const surface = document.querySelector('[data-surface="composer-a5"]');
          const pill = surface?.querySelector(".composer__pill");
          const draftLayer = surface?.querySelector(".composer__draft-layer");
          const input = surface?.querySelector("textarea.composer__input");
          const attach = surface?.querySelector("button.composer__attach");
          const stop = surface?.querySelector("button.composer__stop");
          if (!pill || !draftLayer || !input || !attach || !stop) return null;
          const rect = (element) => {
            const box = element.getBoundingClientRect();
            return {
              left: box.left,
              right: box.right,
              top: box.top,
              bottom: box.bottom,
              width: box.width,
              height: box.height,
            };
          };
          const hits = (element) => {
            const box = element.getBoundingClientRect();
            const target = document.elementFromPoint(
              box.left + box.width / 2,
              box.top + box.height / 2,
            );
            return target !== null && (target === element || element.contains(target));
          };
          return {
            pill: rect(pill),
            draftLayer: rect(draftLayer),
            input: rect(input),
            attach: rect(attach),
            stop: rect(stop),
            attachHit: hits(attach),
            stopHit: hits(stop),
          };
        });
        assert(composer, `${vp.id}: missing composer A5 fixture`);
        assert(
          near(composer.draftLayer.left, composer.input.left) &&
            near(composer.draftLayer.right, composer.input.right) &&
            near(composer.draftLayer.top, composer.input.top) &&
            near(composer.draftLayer.bottom, composer.input.bottom),
          `${vp.id}: A5 draft layer and textarea rects differ (draft=${composer.draftLayer.left.toFixed(1)},${composer.draftLayer.top.toFixed(1)} ${composer.draftLayer.width.toFixed(1)}x${composer.draftLayer.height.toFixed(1)}; input=${composer.input.left.toFixed(1)},${composer.input.top.toFixed(1)} ${composer.input.width.toFixed(1)}x${composer.input.height.toFixed(1)})`,
        );
        assert(
          near(composer.pill.height, 52),
          `${vp.id}: A5 pill height ${composer.pill.height.toFixed(1)}px, expected 52px`,
        );
        assert(
          near(composer.attach.width, 44) && near(composer.stop.width, 44),
          `${vp.id}: A5 rails should be 44px (attach=${composer.attach.width.toFixed(1)}, stop=${composer.stop.width.toFixed(1)})`,
        );
        assert(
          composer.input.height >= 44 - 0.5,
          `${vp.id}: A5 textarea height ${composer.input.height.toFixed(1)}px below 44px`,
        );
        assert(
          near(composer.input.left - composer.attach.right, 4),
          `${vp.id}: A5 attach-to-field gap ${(composer.input.left - composer.attach.right).toFixed(1)}px, expected 4px (attach.right=${composer.attach.right.toFixed(1)}, input.left=${composer.input.left.toFixed(1)})`,
        );
        assert(
          near(composer.stop.left - composer.input.right, 4),
          `${vp.id}: A5 field-to-stop gap ${(composer.stop.left - composer.input.right).toFixed(1)}px, expected 4px (input.right=${composer.input.right.toFixed(1)}, stop.left=${composer.stop.left.toFixed(1)})`,
        );
        assert(
          near(composer.input.width, composer.pill.width - 2 * (4 + 44 + 4)),
          `${vp.id}: A5 textarea width ${composer.input.width.toFixed(1)}px, expected ${(composer.pill.width - 2 * (4 + 44 + 4)).toFixed(1)}px for pill width ${composer.pill.width.toFixed(1)}px`,
        );
        assert(
          composer.attach.right <= composer.input.left + 0.5 &&
            composer.input.right <= composer.stop.left + 0.5,
          `${vp.id}: A5 draft overlaps rails (attach.right=${composer.attach.right.toFixed(1)}, input=[${composer.input.left.toFixed(1)}, ${composer.input.right.toFixed(1)}], stop.left=${composer.stop.left.toFixed(1)})`,
        );
        assert(
          composer.attachHit && composer.stopHit,
          `${vp.id}: A5 rail hit test failed (attach=${composer.attachHit}, stop=${composer.stopHit})`,
        );
      }

      process.stdout.write(`ui-geometry: PASS ${vp.id}\n`);
      await context.close();
    }
    process.stdout.write(
      `ui-geometry: ok: ${VIEWPORTS.length}/${VIEWPORTS.length} viewports passed\n`,
    );
  } finally {
    if (browser) await browser.close();
    if (server) await new Promise((resolveClose) => server.close(resolveClose));
    if (ownsDistDir) rmSync(distDir, { recursive: true, force: true });
  }
}

main().catch((error) => {
  process.stderr.write(`ui-geometry: FAIL: ${error instanceof Error ? error.message : String(error)}\n`);
  process.exit(1);
});
