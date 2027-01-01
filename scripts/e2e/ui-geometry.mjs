#!/usr/bin/env node
// Lightweight 3-viewport real-Chromium geometry gate for dense forms,
// toolbars, the A5 phone composer (Vault payment card, Computer MCP env
// rows, Plugins directory search, A5 composer rails), and the paper/ink
// Thread bubble focus and Bot hover/active styles.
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

const SF8_VIEWPORTS = [
  { id: "sf8-390-light", width: 390, height: 844, theme: "light" },
  { id: "sf8-390-dark", width: 390, height: 844, theme: "dark" },
  { id: "sf8-1440-light", width: 1440, height: 900, theme: "light" },
  { id: "sf8-1440-dark", width: 1440, height: 900, theme: "dark" },
];

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

function near(actual, expected, tolerance = 1) {
  return Math.abs(actual - expected) <= tolerance;
}

async function tabTo(page, target) {
  for (let step = 0; step < 24; step += 1) {
    await page.keyboard.press("Tab");
    const active = await page.evaluate(
      () => document.activeElement?.getAttribute("data-sf8") ?? null,
    );
    if (active === target) return true;
  }
  return false;
}

async function verifyThreadStyles(browser, baseUrl) {
  const threadStylesUrl = new URL("/browser/thread-styles.html", baseUrl).href;
  for (const vp of SF8_VIEWPORTS) {
    const context = await browser.newContext({
      viewport: { width: vp.width, height: vp.height },
      colorScheme: vp.theme,
      reducedMotion: "reduce",
    });
    const page = await context.newPage();
    const errors = [];
    page.on("pageerror", (err) => errors.push(`pageerror: ${err.stack ?? err.message}`));
    page.on("console", (msg) => {
      if (msg.type() === "error") errors.push(`console.error: ${msg.text()}`);
    });
    await page.goto(`${threadStylesUrl}?theme=${vp.theme}`, { waitUntil: "networkidle" });
    await page
      .waitForFunction(() => document.documentElement.dataset.stylesReady === "1", undefined, {
        timeout: 8000,
      })
      .catch((err) => {
        throw new Error(`${vp.id}: ${err.message}; errors=[${errors.join(" | ")}]`);
      });
    assert(
      (await page.evaluate(() => document.documentElement.dataset.theme)) === vp.theme,
      `${vp.id}: theme did not apply`,
    );

    const readShadow = async (bubble, card, expectedRing) =>
      page.evaluate(
        ({ bubbleSelector, cardSelector, ring }) => {
          const bubble = document.querySelector(bubbleSelector);
          const card = document.querySelector(cardSelector);
          if (!bubble || !card) return null;
          const probe = document.createElement("div");
          probe.style.boxShadow = ring;
          bubble.appendChild(probe);
          const expected = getComputedStyle(probe).boxShadow;
          probe.remove();
          const backingProbe = document.createElement("div");
          backingProbe.style.color = "var(--focus-inverted-backing)";
          bubble.appendChild(backingProbe);
          const backing = getComputedStyle(backingProbe).color;
          backingProbe.remove();
          const bgProbe = document.createElement("div");
          bgProbe.style.color = "var(--bg)";
          bubble.appendChild(bgProbe);
          const bg = getComputedStyle(bgProbe).color;
          bgProbe.remove();
          const focusProbe = document.createElement("div");
          focusProbe.style.color = "var(--focus)";
          bubble.appendChild(focusProbe);
          const focus = getComputedStyle(focusProbe).color;
          focusProbe.remove();
          return {
            actual: getComputedStyle(card).boxShadow,
            expected,
            backing,
            bg,
            focus,
            focusVisible: card.matches(":focus-visible"),
            ring: getComputedStyle(bubble).getPropertyValue("--focus-ring").trim(),
          };
        },
        {
          bubbleSelector: bubble,
          cardSelector: card,
          ring: expectedRing,
        },
      );

    // Dark ink bubble: FileCard focus keeps the three-layer ring with the
    // dark ground backing, not the bare 2px token ring.
    assert(await tabTo(page, "ink-file-card"), `${vp.id}: could not Tab to ink file card`);
    await page.waitForTimeout(50);
    const inkFocus = await readShadow(
      '[data-sf8="ink-bubble"]',
      '[data-sf8="ink-file-card"]',
      "0 0 0 1px var(--focus-inverted-backing), 0 0 0 3px var(--focus), 0 0 0 4px var(--focus-inverted-backing)",
    );
    assert(inkFocus, `${vp.id}: missing ink focus fixture`);
    assert(inkFocus.focusVisible, `${vp.id}: ink file card did not match :focus-visible`);
    assert(
      inkFocus.actual === inkFocus.expected,
      `${vp.id}: ink file card focus ring lost the inverted backing (actual=${inkFocus.actual}; expected=${inkFocus.expected})`,
    );
    if (vp.theme === "dark") {
      assert(
        inkFocus.backing === inkFocus.bg && inkFocus.backing !== inkFocus.focus,
        `${vp.id}: dark inverted backing should resolve to --bg (backing=${inkFocus.backing}, bg=${inkFocus.bg})`,
      );
      assert(
        inkFocus.actual.includes(inkFocus.backing) && inkFocus.actual.includes(inkFocus.focus),
        `${vp.id}: dark ink focus ring lacks backing or focus colour (${inkFocus.actual})`,
      );
    }

    const readBotState = async (selector) =>
      page.evaluate((botSelector) => {
        const bot = document.querySelector(botSelector);
        if (!bot) return null;
        const style = getComputedStyle(bot);
        const mark = bot.querySelector(".md-ref__icon, .md-ref__hash");
        const bubble = bot.closest(".chat__bubble--user");
        const expectedBackground = (percent) => {
          const probe = document.createElement("div");
          probe.style.color = style.color;
          probe.style.backgroundColor = `color-mix(in srgb, currentColor ${percent}%, transparent)`;
          document.body.appendChild(probe);
          const value = getComputedStyle(probe).backgroundColor;
          probe.remove();
          return value;
        };
        const inkProbe = document.createElement("div");
        inkProbe.style.color = "var(--ink)";
        bubble.appendChild(inkProbe);
        const ink = getComputedStyle(inkProbe).color;
        inkProbe.remove();
        return {
          textDecorationLine: style.textDecorationLine,
          backgroundColor: style.backgroundColor,
          color: style.color,
          markColor: mark ? getComputedStyle(mark).color : null,
          expectedHover: expectedBackground(9),
          expectedActive: expectedBackground(14),
          ink,
        };
      }, selector);

    // Paper group stream Bot reference: hover, focus-visible, and active keep
    // the Bot paper treatment (no underline, currentColor 9%/14% wash) and
    // restore the icon/hash to --ink.
    await page.locator('[data-sf8="group-bot"]').hover();
    await page.waitForTimeout(50);
    const groupHover = await readBotState('[data-sf8="group-bot"]');
    assert(groupHover, `${vp.id}: missing group Bot fixture`);
    assert(
      groupHover.textDecorationLine === "none",
      `${vp.id}: group Bot hover underline leaked (${groupHover.textDecorationLine})`,
    );
    assert(
      groupHover.backgroundColor === groupHover.expectedHover,
      `${vp.id}: group Bot hover background ${groupHover.backgroundColor}, expected currentColor 9% ${groupHover.expectedHover}`,
    );
    assert(
      groupHover.markColor === groupHover.ink,
      `${vp.id}: group Bot hover mark ${groupHover.markColor}, expected --ink ${groupHover.ink}`,
    );
    const groupBox = await page.locator('[data-sf8="group-bot"]').boundingBox();
    assert(groupBox, `${vp.id}: missing group Bot box`);
    await page.mouse.move(groupBox.x + groupBox.width / 2, groupBox.y + groupBox.height / 2);
    await page.mouse.down();
    await page.waitForTimeout(50);
    const groupActive = await readBotState('[data-sf8="group-bot"]');
    await page.mouse.up();
    assert(groupActive, `${vp.id}: missing active group Bot fixture`);
    assert(
      groupActive.textDecorationLine === "none",
      `${vp.id}: group Bot active underline leaked (${groupActive.textDecorationLine})`,
    );
    assert(
      groupActive.backgroundColor === groupActive.expectedActive,
      `${vp.id}: group Bot active background ${groupActive.backgroundColor}, expected currentColor 14% ${groupActive.expectedActive}`,
    );
    assert(
      groupActive.markColor === groupActive.ink,
      `${vp.id}: group Bot active mark ${groupActive.markColor}, expected --ink ${groupActive.ink}`,
    );

    // Paper focus ring reset: group stream always, phone Thread only below the
    // 900px breakpoint.
    await tabTo(page, "group-file-card");
    await page.waitForTimeout(50);
    const groupFocus = await readShadow(
      '[data-sf8="group-bubble"]',
      '[data-sf8="group-file-card"]',
      "0 0 0 2px var(--focus)",
    );
    assert(groupFocus, `${vp.id}: missing group focus fixture`);
    assert(groupFocus.focusVisible, `${vp.id}: group file card did not match :focus-visible`);
    assert(
      groupFocus.actual === groupFocus.expected,
      `${vp.id}: group paper focus ring leaked ink backing (actual=${groupFocus.actual}; expected=${groupFocus.expected})`,
    );
    assert(
      groupFocus.ring.includes("2px") && !groupFocus.ring.includes("4px"),
      `${vp.id}: group paper --focus-ring was not reset (${groupFocus.ring})`,
    );

    if (vp.width <= 900) {
      // Focus-visible on the paper Bot itself uses the same 9% currentColor
      // wash and no underline.
      assert(await tabTo(page, "thread-bot"), `${vp.id}: could not Tab to thread Bot`);
      await page.waitForTimeout(50);
      const threadFocusBot = await readBotState('[data-sf8="thread-bot"]');
      assert(threadFocusBot, `${vp.id}: missing thread Bot fixture`);
      assert(
        threadFocusBot.textDecorationLine === "none",
        `${vp.id}: thread Bot focus-visible underline leaked (${threadFocusBot.textDecorationLine})`,
      );
      assert(
        threadFocusBot.backgroundColor === threadFocusBot.expectedHover,
        `${vp.id}: thread Bot focus-visible background ${threadFocusBot.backgroundColor}, expected ${threadFocusBot.expectedHover}`,
      );
      assert(
        threadFocusBot.markColor === threadFocusBot.ink,
        `${vp.id}: thread Bot focus-visible mark ${threadFocusBot.markColor}, expected --ink ${threadFocusBot.ink}`,
      );

      await page.locator('[data-sf8="thread-bot"]').hover();
      await page.waitForTimeout(50);
      const threadHover = await readBotState('[data-sf8="thread-bot"]');
      assert(threadHover, `${vp.id}: missing thread Bot hover fixture`);
      assert(
        threadHover.textDecorationLine === "none",
        `${vp.id}: thread Bot hover underline leaked (${threadHover.textDecorationLine})`,
      );
      assert(
        threadHover.backgroundColor === threadHover.expectedHover,
        `${vp.id}: thread Bot hover background ${threadHover.backgroundColor}, expected ${threadHover.expectedHover}`,
      );
      assert(
        threadHover.markColor === threadHover.ink,
        `${vp.id}: thread Bot hover mark ${threadHover.markColor}, expected --ink ${threadHover.ink}`,
      );
      const threadBox = await page.locator('[data-sf8="thread-bot"]').boundingBox();
      assert(threadBox, `${vp.id}: missing thread Bot box`);
      await page.mouse.move(threadBox.x + threadBox.width / 2, threadBox.y + threadBox.height / 2);
      await page.mouse.down();
      await page.waitForTimeout(50);
      const threadActive = await readBotState('[data-sf8="thread-bot"]');
      await page.mouse.up();
      assert(threadActive, `${vp.id}: missing active thread Bot fixture`);
      assert(
        threadActive.textDecorationLine === "none",
        `${vp.id}: thread Bot active underline leaked (${threadActive.textDecorationLine})`,
      );
      assert(
        threadActive.backgroundColor === threadActive.expectedActive,
        `${vp.id}: thread Bot active background ${threadActive.backgroundColor}, expected ${threadActive.expectedActive}`,
      );
      assert(
        threadActive.markColor === threadActive.ink,
        `${vp.id}: thread Bot active mark ${threadActive.markColor}, expected --ink ${threadActive.ink}`,
      );

      await tabTo(page, "thread-file-card");
      await page.waitForTimeout(50);
      const threadFocus = await readShadow(
        '[data-sf8="thread-bubble"]',
        '[data-sf8="thread-file-card"]',
        "0 0 0 2px var(--focus)",
      );
      assert(threadFocus, `${vp.id}: missing thread focus fixture`);
      assert(
        threadFocus.focusVisible,
        `${vp.id}: thread file card did not match :focus-visible`,
      );
      assert(
        threadFocus.actual === threadFocus.expected,
        `${vp.id}: thread paper focus ring leaked ink backing (actual=${threadFocus.actual}; expected=${threadFocus.expected})`,
      );
      assert(
        threadFocus.ring.includes("2px") && !threadFocus.ring.includes("4px"),
        `${vp.id}: thread paper --focus-ring was not reset (${threadFocus.ring})`,
      );
    }

    assert(errors.length === 0, `${vp.id}: page errors: ${errors.join("; ")}`);
    process.stdout.write(`ui-geometry: PASS ${vp.id}\n`);
    await context.close();
  }
  process.stdout.write(
    `ui-geometry: sf8 styles ok: ${SF8_VIEWPORTS.length}/${SF8_VIEWPORTS.length} viewports passed\n`,
  );
}


const FOCUS_MOBILE_VIEWPORTS = [
  { id: "focus-390-light", width: 390, height: 844, theme: "light" },
  { id: "focus-320-dark", width: 320, height: 720, theme: "dark" },
];

const FOCUS_DESKTOP_VIEWPORTS = [
  { id: "focus-1440-light", width: 1440, height: 900, theme: "light" },
  { id: "focus-1440-dark", width: 1440, height: 900, theme: "dark" },
];

async function focusTokens(page) {
  return page.evaluate(() => {
    const probe = document.createElement("div");
    document.body.append(probe);
    const readShadow = (value) => {
      probe.style.cssText = "";
      probe.style.boxShadow = value;
      return getComputedStyle(probe).boxShadow;
    };
    const readColor = (value) => {
      probe.style.cssText = "";
      probe.style.color = value;
      return getComputedStyle(probe).color;
    };
    const tokens = {
      ring: readShadow("var(--focus-ring)"),
      composerFocus: readShadow("var(--elev-composer-focus)"),
      composerRest: readShadow("var(--elev-composer)"),
      ink: readColor("var(--ink)"),
      ink3: readColor("var(--ink-3)"),
      focusColor: readColor("var(--focus)"),
    };
    probe.remove();
    return tokens;
  });
}

async function focusActive(page) {
  return page.evaluate(() => {
    const active = document.activeElement;
    const style = active ? getComputedStyle(active) : null;
    return {
      focus: active?.getAttribute?.("data-focus") ?? null,
      id: active?.id ?? null,
      tag: active?.tagName ?? null,
      className: typeof active?.className === "string" ? active.className : null,
      focusVisible: active?.matches?.(":focus-visible") ?? false,
      modality: document.documentElement.dataset.inputModality ?? null,
      boxShadow: style?.boxShadow ?? null,
      outlineStyle: style?.outlineStyle ?? null,
      outlineWidth: style?.outlineWidth ?? null,
      outlineColor: style?.outlineColor ?? null,
      borderTopColor: style?.borderTopColor ?? null,
      menuFirst: Boolean(document.querySelector('[data-focus="menu-first"]')),
    };
  });
}

async function focusStyle(page, selector) {
  return page.evaluate((target) => {
    const element = document.querySelector(target);
    if (!element) return null;
    const style = getComputedStyle(element);
    return {
      boxShadow: style.boxShadow,
      outlineStyle: style.outlineStyle,
      outlineWidth: style.outlineWidth,
      outlineColor: style.outlineColor,
      borderTopColor: style.borderTopColor,
    };
  }, selector);
}

function hasBlueFocus(style, tokens) {
  if (!style) return false;
  const shadowBlue = style.boxShadow?.includes(tokens.focusColor) ?? false;
  const outlineBlue =
    style.outlineStyle !== "none" &&
    style.outlineWidth !== "0px" &&
    (style.outlineColor?.includes(tokens.focusColor) ?? false);
  return shadowBlue || outlineBlue;
}

function assertFocus(condition, message) {
  if (!condition) throw new Error(message);
}

async function settleFocus(page) {
  await page.evaluate(async () => {
    const animations = document.getAnimations().filter((animation) => {
      const timing = animation.effect?.getTiming();
      return timing?.iterations !== Infinity;
    });
    await Promise.all(animations.map((animation) => animation.finished.catch(() => {})));
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  });
  await page.waitForTimeout(30);
}

async function focusCenter(page, selector) {
  const locator = page.locator(selector);
  await locator.scrollIntoViewIfNeeded();
  const box = await locator.boundingBox();
  assertFocus(box, `missing focus fixture ${selector}`);
  return { x: box.x + box.width / 2, y: box.y + box.height / 2 };
}

async function focusTouchTap(cdp, page, selector) {
  const { x, y } = await focusCenter(page, selector);
  await cdp.send("Input.dispatchTouchEvent", {
    type: "touchStart",
    touchPoints: [{ x, y, id: 1, radiusX: 1, radiusY: 1, force: 1 }],
  });
  await cdp.send("Input.dispatchTouchEvent", { type: "touchEnd", touchPoints: [] });
  await page.waitForTimeout(40);
  await settleFocus(page);
}

async function focusMouseClick(cdp, page, selector) {
  const { x, y } = await focusCenter(page, selector);
  await cdp.send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y });
  await cdp.send("Input.dispatchMouseEvent", {
    type: "mousePressed",
    x,
    y,
    button: "left",
    clickCount: 1,
  });
  await cdp.send("Input.dispatchMouseEvent", {
    type: "mouseReleased",
    x,
    y,
    button: "left",
    clickCount: 1,
  });
  await page.waitForTimeout(40);
  await settleFocus(page);
}

async function focusKey(cdp, page, key, code, vk, modifiers = 0, text) {
  const base = { key, code, windowsVirtualKeyCode: vk, nativeVirtualKeyCode: vk, modifiers };
  await cdp.send("Input.dispatchKeyEvent", {
    type: text ? "keyDown" : "rawKeyDown",
    ...base,
    ...(text ? { text, unmodifiedText: text } : {}),
  });
  await cdp.send("Input.dispatchKeyEvent", { type: "keyUp", ...base });
  await page.waitForTimeout(40);
  await settleFocus(page);
}

async function focusTabTo(cdp, page, selector, { shift = false, max = 10 } = {}) {
  for (let step = 0; step < max; step += 1) {
    await focusKey(cdp, page, "Tab", "Tab", 9, shift ? 8 : 0);
    const hit = await page.evaluate((target) => document.activeElement?.matches(target), selector);
    if (hit) {
      await settleFocus(page);
      return;
    }
  }
  const active = await focusActive(page);
  throw new Error(`could not Tab to ${selector} (active=${JSON.stringify(active)})`);
}

async function openFocusSample(page, baseUrl, theme) {
  await page.goto(`${baseUrl}?theme=${theme}`, { waitUntil: "networkidle" });
  await page.waitForFunction(() => document.documentElement.dataset.geometryReady === "1", undefined, {
    timeout: 8000,
  });
  await settleFocus(page);
}

async function verifyFocusMobile(browser, baseUrl, vp) {
  const context = await browser.newContext({
    viewport: { width: vp.width, height: vp.height },
    colorScheme: vp.theme,
    hasTouch: true,
    isMobile: true,
  });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(`pageerror: ${error.stack ?? error.message}`));
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(`console.error: ${message.text()}`);
  });
  const cdp = await context.newCDPSession(page);
  try {
    // Touch tap -> pointer modality, elevation only; typing and IME keep it.
    await openFocusSample(page, baseUrl, vp.theme);
    const tokens = await focusTokens(page);
    await focusTouchTap(cdp, page, '[data-focus="composer-input"]');
    let active = await focusActive(page);
    let pill = await focusStyle(page, '[data-surface="focus-composer"] .composer__pill');
    assertFocus(active.focus === "composer-input", `${vp.id}: tap did not focus the composer input (${JSON.stringify(active)})`);
    assertFocus(active.focusVisible, `${vp.id}: touched textarea should still match :focus-visible (${JSON.stringify(active)})`);
    assertFocus(active.modality === "pointer", `${vp.id}: touch tap must set pointer modality (${JSON.stringify(active)})`);
    assertFocus(pill?.boxShadow === tokens.composerFocus, `${vp.id}: touched pill should show the pointer elevation (got ${pill?.boxShadow}; expected ${tokens.composerFocus})`);
    assertFocus(!hasBlueFocus(pill, tokens), `${vp.id}: touched pill painted a blue ring (${pill?.boxShadow})`);

    await cdp.send("Input.dispatchKeyEvent", {
      type: "keyDown",
      key: "a",
      code: "KeyA",
      text: "a",
      unmodifiedText: "a",
      windowsVirtualKeyCode: 65,
      nativeVirtualKeyCode: 65,
    });
    await cdp.send("Input.dispatchKeyEvent", { type: "keyUp", key: "a", code: "KeyA", windowsVirtualKeyCode: 65 });
    await settleFocus(page);
    active = await focusActive(page);
    pill = await focusStyle(page, '[data-surface="focus-composer"] .composer__pill');
    assertFocus(active.modality === "pointer", `${vp.id}: typing in a pointer-focused textarea must stay pointer (${JSON.stringify(active)})`);
    assertFocus(pill?.boxShadow === tokens.composerFocus && !hasBlueFocus(pill, tokens), `${vp.id}: typing painted the pill blue (${pill?.boxShadow})`);

    await cdp.send("Input.imeSetComposition", { text: "周", selectionStart: 1, selectionEnd: 1 });
    await cdp.send("Input.insertText", { text: "周a" });
    await settleFocus(page);
    active = await focusActive(page);
    pill = await focusStyle(page, '[data-surface="focus-composer"] .composer__pill');
    const draft = await page.inputValue('[data-focus="composer-input"]');
    assertFocus(draft.includes("周a"), `${vp.id}: IME composition did not insert text (draft=${JSON.stringify(draft)})`);
    assertFocus(active.modality === "pointer", `${vp.id}: IME composition switched the modality (${JSON.stringify(active)})`);
    assertFocus(pill?.boxShadow === tokens.composerFocus && !hasBlueFocus(pill, tokens), `${vp.id}: IME composition painted the pill blue (${pill?.boxShadow})`);

    await page.evaluate(() => {
      window.__focusGateKeydowns = [];
      document.addEventListener(
        "keydown",
        (event) => {
          window.__focusGateKeydowns.push({ key: event.key, keyCode: event.keyCode });
        },
        { capture: true },
      );
    });
    for (const init of [
      { key: "Process", code: "Process", windowsVirtualKeyCode: 229, nativeVirtualKeyCode: 229 },
      { key: "a", code: "KeyA", windowsVirtualKeyCode: 229, nativeVirtualKeyCode: 229 },
    ]) {
      await cdp.send("Input.dispatchKeyEvent", { type: "rawKeyDown", ...init });
      await cdp.send("Input.dispatchKeyEvent", { type: "keyUp", ...init });
    }
    await settleFocus(page);
    const imeKeys = await page.evaluate(() => window.__focusGateKeydowns);
    assertFocus(
      imeKeys.some((entry) => entry.key === "Process" || entry.keyCode === 229),
      `${vp.id}: CDP IME keydown fixture did not deliver Process/229 (${JSON.stringify(imeKeys)})`,
    );
    active = await focusActive(page);
    pill = await focusStyle(page, '[data-surface="focus-composer"] .composer__pill');
    assertFocus(active.modality === "pointer", `${vp.id}: IME keydown 229/Process switched the modality (${JSON.stringify(active)})`);
    assertFocus(pill?.boxShadow === tokens.composerFocus && !hasBlueFocus(pill, tokens), `${vp.id}: IME keydown 229/Process painted the pill blue (${pill?.boxShadow})`);

    // Tab / Shift+Tab, button focus, pointer and keyboard send refocus.
    await openFocusSample(page, baseUrl, vp.theme);
    await focusTouchTap(cdp, page, '[data-focus="composer-before"]');
    await focusTabTo(cdp, page, '[data-focus="composer-attach"]');
    active = await focusActive(page);
    pill = await focusStyle(page, '[data-surface="focus-composer"] .composer__pill');
    assertFocus(active.modality === "keyboard" && active.focus === "composer-attach", `${vp.id}: Tab to + did not stay keyboard (${JSON.stringify(active)})`);
    assertFocus(active.focusVisible && active.boxShadow === tokens.ring, `${vp.id}: Tab-focused + did not paint the ring (${active.boxShadow}; expected ${tokens.ring})`);
    assertFocus(pill?.boxShadow === tokens.composerRest && !hasBlueFocus(pill, tokens), `${vp.id}: focusing + lit the composer pill (${pill?.boxShadow})`);

    await focusKey(cdp, page, "Tab", "Tab", 9);
    active = await focusActive(page);
    pill = await focusStyle(page, '[data-surface="focus-composer"] .composer__pill');
    assertFocus(active.focus === "composer-input" && active.modality === "keyboard", `${vp.id}: Tab did not land on the composer input in keyboard mode (${JSON.stringify(active)})`);
    assertFocus(pill?.boxShadow === tokens.ring, `${vp.id}: keyboard-focused composer pill did not paint the ring (${pill?.boxShadow}; expected ${tokens.ring})`);
    assertFocus(!hasBlueFocus(active, tokens), `${vp.id}: inner textarea painted its own ring (${active.boxShadow})`);

    await focusKey(cdp, page, "Tab", "Tab", 9);
    active = await focusActive(page);
    pill = await focusStyle(page, '[data-surface="focus-composer"] .composer__pill');
    assertFocus(active.focus === "composer-send" && active.modality === "keyboard", `${vp.id}: Tab did not land on Send (${JSON.stringify(active)})`);
    assertFocus(active.focusVisible && active.boxShadow === tokens.ring, `${vp.id}: Tab-focused Send did not paint the ring (${active.boxShadow})`);
    assertFocus(pill?.boxShadow === tokens.composerRest && !hasBlueFocus(pill, tokens), `${vp.id}: focusing Send lit the composer pill (${pill?.boxShadow})`);

    await focusKey(cdp, page, "Tab", "Tab", 9, 8);
    active = await focusActive(page);
    pill = await focusStyle(page, '[data-surface="focus-composer"] .composer__pill');
    assertFocus(active.focus === "composer-input" && active.modality === "keyboard", `${vp.id}: Shift+Tab did not return to the composer input (${JSON.stringify(active)})`);
    assertFocus(pill?.boxShadow === tokens.ring, `${vp.id}: Shift+Tab back to the textarea lost the ring (${pill?.boxShadow})`);

    await focusTouchTap(cdp, page, '[data-focus="composer-send"]');
    active = await focusActive(page);
    pill = await focusStyle(page, '[data-surface="focus-composer"] .composer__pill');
    assertFocus(active.focus === "composer-input" && active.modality === "pointer", `${vp.id}: pointer Send did not refocus in pointer mode (${JSON.stringify(active)})`);
    assertFocus(pill?.boxShadow === tokens.composerFocus && !hasBlueFocus(pill, tokens), `${vp.id}: pointer Send refocus painted the pill blue (${pill?.boxShadow})`);

    await openFocusSample(page, baseUrl, vp.theme);
    await focusTouchTap(cdp, page, '[data-focus="composer-before"]');
    await focusTabTo(cdp, page, '[data-focus="composer-send"]');
    await focusKey(cdp, page, "Enter", "Enter", 13, 0, "\r");
    active = await focusActive(page);
    pill = await focusStyle(page, '[data-surface="focus-composer"] .composer__pill');
    assertFocus(active.focus === "composer-input" && active.modality === "keyboard", `${vp.id}: keyboard Send did not refocus in keyboard mode (${JSON.stringify(active)})`);
    assertFocus(pill?.boxShadow === tokens.ring, `${vp.id}: keyboard Send refocus lost the pill ring (${pill?.boxShadow}; expected ${tokens.ring})`);

    // Escape then touch the same + (step 10): FV stays true, ring stays off.
    await openFocusSample(page, baseUrl, vp.theme);
    await focusTouchTap(cdp, page, '[data-focus="composer-attach"]');
    active = await focusActive(page);
    assertFocus(active.focus === "menu-first" && active.modality === "pointer", `${vp.id}: pointer + did not focus the first menu item in pointer mode (${JSON.stringify(active)})`);
    assertFocus(!hasBlueFocus(active, tokens), `${vp.id}: pointer-opened menu first item painted blue (${JSON.stringify(active)})`);
    await focusKey(cdp, page, "Escape", "Escape", 27);
    active = await focusActive(page);
    assertFocus(active.focus === "composer-attach" && active.modality === "keyboard", `${vp.id}: Escape did not restore + in keyboard mode (${JSON.stringify(active)})`);
    assertFocus(active.boxShadow === tokens.ring, `${vp.id}: Escape-restored + lost its ring (${active.boxShadow})`);
    await focusTouchTap(cdp, page, '[data-focus="composer-attach"]');
    active = await focusActive(page);
    assertFocus(active.focus === "menu-first" && active.modality === "pointer", `${vp.id}: second touch on + did not reopen the menu in pointer mode (${JSON.stringify(active)})`);
    // Chromium keeps :focus-visible=true after the keyboard Escape; the
    // modality gate, not the UA heuristic, is what keeps the ring off.
    assertFocus(active.focusVisible, `${vp.id}: step 10 menu first item should keep :focus-visible=true (${JSON.stringify(active)})`);
    assertFocus(active.boxShadow === "none" && active.outlineStyle === "none", `${vp.id}: step 10 menu first item painted a ring (shadow=${active.boxShadow}, outline=${active.outlineStyle})`);

    // Pointer-opened sent image: Escape returns with data-pointer-return and no ring (step 36).
    await openFocusSample(page, baseUrl, vp.theme);
    await focusTouchTap(cdp, page, '[data-focus="image"]');
    const pointerReturn = await page.getAttribute('[data-focus="image"]', "data-pointer-return");
    active = await focusActive(page);
    assertFocus(pointerReturn === "true", `${vp.id}: pointer-opened image missed data-pointer-return (${pointerReturn})`);
    assertFocus(active.focus === "lightbox-close", `${vp.id}: pointer-opened lightbox did not focus its close control (${JSON.stringify(active)})`);
    await focusKey(cdp, page, "Escape", "Escape", 27);
    active = await focusActive(page);
    assertFocus(active.focus === "image" && active.modality === "keyboard", `${vp.id}: Escape did not return focus to the sent image (${JSON.stringify(active)})`);
    assertFocus(active.focusVisible, `${vp.id}: step 36 image should keep :focus-visible=true (${JSON.stringify(active)})`);
    assertFocus(active.boxShadow === "none" && active.outlineStyle === "none", `${vp.id}: step 36 pointer-return image painted a ring (shadow=${active.boxShadow}, outline=${active.outlineStyle})`);

    // Keyboard-opened sent image: Escape returns with the blue ring kept.
    await openFocusSample(page, baseUrl, vp.theme);
    await focusTouchTap(cdp, page, '[data-focus="image-before"]');
    await focusTabTo(cdp, page, '[data-focus="image"]');
    await focusKey(cdp, page, "Enter", "Enter", 13, 0, "\r");
    active = await focusActive(page);
    assertFocus(active.focus === "lightbox-close" && active.modality === "keyboard", `${vp.id}: keyboard-opened lightbox did not focus close in keyboard mode (${JSON.stringify(active)})`);
    await focusKey(cdp, page, "Escape", "Escape", 27);
    active = await focusActive(page);
    const keyboardReturn = await page.getAttribute('[data-focus="image"]', "data-pointer-return");
    assertFocus(active.focus === "image" && active.modality === "keyboard", `${vp.id}: keyboard image Escape return lost focus/mode (${JSON.stringify(active)})`);
    assertFocus(keyboardReturn === null, `${vp.id}: keyboard-opened image should not carry data-pointer-return (${keyboardReturn})`);
    assertFocus(active.boxShadow === tokens.ring, `${vp.id}: keyboard image Escape return lost the blue ring (${active.boxShadow}; expected ${tokens.ring})`);

    // Step 16: after keyboard focus, touching the same trigger reopens the
    // lightbox in pointer mode; the focused close control stays ringless.
    await focusTouchTap(cdp, page, '[data-focus="image"]');
    active = await focusActive(page);
    assertFocus(active.focus === "lightbox-close" && active.modality === "pointer", `${vp.id}: step 16 touch reopen did not focus close in pointer mode (${JSON.stringify(active)})`);
    assertFocus(active.boxShadow === "none" && active.outlineStyle === "none", `${vp.id}: step 16 pointer-opened lightbox close painted a ring (shadow=${active.boxShadow}, outline=${active.outlineStyle})`);

    // Group composer: pointer tap shows elevation, Tab/Shift+Tab shows the ring.
    await openFocusSample(page, baseUrl, vp.theme);
    await focusTouchTap(cdp, page, '[data-focus="group-input"]');
    active = await focusActive(page);
    let groupPill = await focusStyle(page, '[data-surface="focus-group"] .composer__pill');
    assertFocus(active.focus === "group-input" && active.modality === "pointer", `${vp.id}: group tap did not stay pointer (${JSON.stringify(active)})`);
    assertFocus(groupPill?.boxShadow === tokens.composerFocus && !hasBlueFocus(groupPill, tokens), `${vp.id}: group pointer pill should show elevation only (${groupPill?.boxShadow})`);
    await focusKey(cdp, page, "Tab", "Tab", 9, 8);
    await focusKey(cdp, page, "Tab", "Tab", 9);
    active = await focusActive(page);
    groupPill = await focusStyle(page, '[data-surface="focus-group"] .composer__pill');
    assertFocus(active.focus === "group-input" && active.modality === "keyboard", `${vp.id}: group Shift+Tab/Tab did not return to input in keyboard mode (${JSON.stringify(active)})`);
    assertFocus(groupPill?.boxShadow === tokens.ring, `${vp.id}: group keyboard pill lost its ring (${groupPill?.boxShadow})`);

    // Task reply: focus-within ink-3 on pointer, shell ring on keyboard.
    await focusTouchTap(cdp, page, '[data-focus="task-input"]');
    active = await focusActive(page);
    let taskShell = await focusStyle(page, '[data-surface="focus-task"] .task-dialog__type');
    assertFocus(active.focus === "task-input" && active.modality === "pointer", `${vp.id}: task tap did not stay pointer (${JSON.stringify(active)})`);
    assertFocus(taskShell?.borderTopColor === tokens.ink3 && !hasBlueFocus(taskShell, tokens), `${vp.id}: task pointer shell should keep ink-3 without a ring (border=${taskShell?.borderTopColor}, shadow=${taskShell?.boxShadow})`);
    await focusKey(cdp, page, "Tab", "Tab", 9);
    await focusKey(cdp, page, "Tab", "Tab", 9, 8);
    active = await focusActive(page);
    taskShell = await focusStyle(page, '[data-surface="focus-task"] .task-dialog__type');
    assertFocus(active.focus === "task-input" && active.modality === "keyboard", `${vp.id}: task Tab/Shift+Tab did not return in keyboard mode (${JSON.stringify(active)})`);
    assertFocus(taskShell?.boxShadow === tokens.ring, `${vp.id}: task keyboard shell lost its ring (${taskShell?.boxShadow})`);

    // Mobile text input and search shell: pointer ink without ring.
    await focusTouchTap(cdp, page, "#focus-name-input");
    active = await focusActive(page);
    assertFocus(active.id === "focus-name-input" && active.modality === "pointer", `${vp.id}: mobile input tap did not stay pointer (${JSON.stringify(active)})`);
    assertFocus(active.boxShadow === "none" && active.borderTopColor === tokens.ink, `${vp.id}: mobile input pointer focus should show ink without a ring (border=${active.borderTopColor}, shadow=${active.boxShadow})`);
    await focusTouchTap(cdp, page, "#focus-search-input");
    active = await focusActive(page);
    const mobileSearch = await focusStyle(page, '[data-surface="focus-inputs"] .search-input');
    assertFocus(active.id === "focus-search-input" && active.modality === "pointer", `${vp.id}: mobile search tap did not stay pointer (${JSON.stringify(active)})`);
    assertFocus(mobileSearch?.borderTopColor === tokens.ink && mobileSearch?.boxShadow === "none", `${vp.id}: mobile search pointer focus should show ink without a ring (border=${mobileSearch?.borderTopColor}, shadow=${mobileSearch?.boxShadow})`);

    assertFocus(errors.length === 0, `${vp.id}: page errors: ${errors.join("; ")}`);
    process.stdout.write(`ui-geometry: PASS ${vp.id}\n`);
  } finally {
    await context.close();
  }
}

async function verifyFocusDesktop(browser, baseUrl, vp) {
  const context = await browser.newContext({
    viewport: { width: vp.width, height: vp.height },
    colorScheme: vp.theme,
  });
  const page = await context.newPage();
  const errors = [];
  page.on("pageerror", (error) => errors.push(`pageerror: ${error.stack ?? error.message}`));
  page.on("console", (message) => {
    if (message.type() === "error") errors.push(`console.error: ${message.text()}`);
  });
  const cdp = await context.newCDPSession(page);
  try {
    await openFocusSample(page, baseUrl, vp.theme);
    const tokens = await focusTokens(page);

    await focusMouseClick(cdp, page, "#focus-name-input");
    let active = await focusActive(page);
    assertFocus(active.id === "focus-name-input" && active.modality === "pointer", `${vp.id}: mouse click on .input did not set pointer (${JSON.stringify(active)})`);
    assertFocus(active.focusVisible, `${vp.id}: clicked .input should still match :focus-visible (${JSON.stringify(active)})`);
    assertFocus(active.boxShadow === "none" && active.borderTopColor === tokens.ink, `${vp.id}: clicked .input should show ink without a ring (border=${active.borderTopColor}, shadow=${active.boxShadow})`);

    await focusMouseClick(cdp, page, "#focus-search-input");
    active = await focusActive(page);
    const searchShell = await focusStyle(page, '[data-surface="focus-inputs"] .search-input');
    assertFocus(active.id === "focus-search-input" && active.modality === "pointer", `${vp.id}: mouse click on search did not set pointer (${JSON.stringify(active)})`);
    assertFocus(active.focusVisible && active.boxShadow === "none", `${vp.id}: clicked search field painted a ring (${active.boxShadow})`);
    assertFocus(searchShell?.borderTopColor === tokens.ink && searchShell?.boxShadow === "none", `${vp.id}: clicked search shell should show ink without a ring (border=${searchShell?.borderTopColor}, shadow=${searchShell?.boxShadow})`);

    await focusMouseClick(cdp, page, '[data-focus="input-before"]');
    await focusKey(cdp, page, "Tab", "Tab", 9);
    active = await focusActive(page);
    assertFocus(active.id === "focus-name-input" && active.modality === "keyboard", `${vp.id}: Tab did not reach .input in keyboard mode (${JSON.stringify(active)})`);
    assertFocus(active.focusVisible && active.boxShadow === tokens.ring, `${vp.id}: Tab-focused .input did not paint the ring (${active.boxShadow}; expected ${tokens.ring})`);
    assertFocus(active.borderTopColor === tokens.ink, `${vp.id}: Tab-focused .input lost its ink edge (${active.borderTopColor})`);

    await focusMouseClick(cdp, page, "#focus-name-input");
    active = await focusActive(page);
    assertFocus(active.modality === "pointer" && active.boxShadow === "none", `${vp.id}: mouse re-click on .input kept a ring (${active.modality}, ${active.boxShadow})`);

    assertFocus(errors.length === 0, `${vp.id}: page errors: ${errors.join("; ")}`);
    process.stdout.write(`ui-geometry: PASS ${vp.id}\n`);
  } finally {
    await context.close();
  }
}

async function verifyFocusModality(browser, baseUrl) {
  for (const vp of FOCUS_MOBILE_VIEWPORTS) {
    await verifyFocusMobile(browser, baseUrl, vp);
  }
  for (const vp of FOCUS_DESKTOP_VIEWPORTS) {
    await verifyFocusDesktop(browser, baseUrl, vp);
  }
  process.stdout.write(
    `ui-geometry: focus modality ok: ${FOCUS_MOBILE_VIEWPORTS.length + FOCUS_DESKTOP_VIEWPORTS.length}/${FOCUS_MOBILE_VIEWPORTS.length + FOCUS_DESKTOP_VIEWPORTS.length} viewports passed\n`,
  );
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
    await verifyThreadStyles(browser, baseUrl);
    await verifyFocusModality(browser, baseUrl);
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
