#!/usr/bin/env node
// A deterministic real-Chromium gate for the Board lanes reading geometry.
// It builds the real BoardView and AllTasksView against an in-memory command
// stub, then checks sticky geometry, native scrolling, focus, and state edges.
import { execFileSync, spawn } from "node:child_process";
import {
  appendFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { basename, dirname, extname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repository = resolve(here, "..", "..");
const repositoryReal = realpathSync(repository);

const COMBOS = [
  {
    id: "320-zh-light-reduce",
    viewport: { width: 320, height: 720 },
    locale: "zh-CN",
    theme: "light",
    reducedMotion: "reduce",
    stacked: true,
  },
  {
    id: "320-en-dark-motion",
    viewport: { width: 320, height: 720 },
    locale: "en-US",
    theme: "dark",
    reducedMotion: "no-preference",
    stacked: true,
  },
  {
    id: "390-en-dark-reduce",
    viewport: { width: 390, height: 844 },
    locale: "en-US",
    theme: "dark",
    reducedMotion: "reduce",
    stacked: true,
  },
  {
    id: "390-zh-light-motion",
    viewport: { width: 390, height: 844 },
    locale: "zh-CN",
    theme: "light",
    reducedMotion: "no-preference",
    stacked: true,
  },
  {
    id: "1440-en-light-motion",
    viewport: { width: 1440, height: 900 },
    locale: "en-US",
    theme: "light",
    reducedMotion: "no-preference",
    stacked: false,
  },
  {
    id: "1440-zh-dark-reduce",
    viewport: { width: 1440, height: 900 },
    locale: "zh-CN",
    theme: "dark",
    reducedMotion: "reduce",
    stacked: false,
  },
  {
    id: "879-en-light-motion",
    viewport: { width: 927, height: 900 },
    locale: "en-US",
    theme: "light",
    reducedMotion: "no-preference",
    stacked: true,
    expectedContentWidth: 879,
  },
  {
    id: "880-zh-dark-reduce",
    viewport: { width: 928, height: 900 },
    locale: "zh-CN",
    theme: "dark",
    reducedMotion: "reduce",
    stacked: false,
    expectedContentWidth: 880,
  },
];

const VIEWS = ["board", "all"];
const SCENARIOS = ["mixed", "single", "only-canceled", "filtered-empty"];
const STATE_SCENARIOS = SCENARIOS.filter((scenario) => scenario !== "mixed");
const MIME = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".svg": "image/svg+xml",
  ".woff2": "font/woff2",
  ".png": "image/png",
  ".jpg": "image/jpeg",
  ".webp": "image/webp",
};

function usage() {
  process.stdout.write(
    [
      "Usage: node scripts/e2e/board-lanes.mjs [options]",
      "",
      "Options:",
      "  --out <dir>          evidence directory outside the repository (default: OS temp)",
      "  --combo <id>         run one matrix combination; repeat or comma-separate ids",
      "  --view <board|all>   run one real page view (default: both)",
      "  --scenario <name>    mixed, single, only-canceled, filtered-empty, or all",
      "  --fail-fast          stop after the first failed combination/view",
      "  --workers <n>        concurrent Chromium contexts (default: 2, max: 4)",
      "  --baseline           overlay BoardLanes from NEHA_BROWSER_GATE_BASELINE_REF",
      "                       (default: HEAD) as an expected-red check",
      "  --keep               keep the temporary Vite build for debugging",
      "  --chromium <path>    use an existing Chromium executable",
      "  --help               show this help",
      "",
      "Install prerequisites:",
      "  pnpm --dir ui install --frozen-lockfile",
      "  pnpm --dir scripts/e2e install --frozen-lockfile",
      "  pnpm --dir scripts/e2e exec playwright install chromium",
      "",
    ].join("\n"),
  );
}

function parseArguments(argv) {
  const options = {
    out: process.env.NEHA_BROWSER_GATE_OUT ?? "",
    chromium: process.env.NEHA_BROWSER_GATE_CHROMIUM ?? process.env.NEHA_SMOKE_CHROMIUM ?? "",
    combos: [],
    view: "both",
    scenario: "all",
    failFast: false,
    workers: Number(process.env.NEHA_BROWSER_GATE_WORKERS ?? "2"),
    baseline: false,
    keep: false,
  };
  for (let index = 0; index < argv.length; index += 1) {
    const argument = argv[index];
    if (argument === "--out") options.out = argv[++index];
    else if (argument === "--combo") {
      const value = argv[++index];
      if (!value) throw new Error("--combo needs a matrix id");
      options.combos.push(
        ...value
          .split(",")
          .map((entry) => entry.trim())
          .filter(Boolean),
      );
    } else if (argument === "--view") options.view = argv[++index];
    else if (argument === "--scenario") options.scenario = argv[++index];
    else if (argument === "--fail-fast") options.failFast = true;
    else if (argument === "--workers") options.workers = Number(argv[++index]);
    else if (argument === "--baseline") options.baseline = true;
    else if (argument === "--keep") options.keep = true;
    else if (argument === "--chromium") options.chromium = argv[++index];
    else if (argument === "--help" || argument === "-h") {
      usage();
      process.exit(0);
    } else throw new Error(`unknown argument: ${argument}`);
  }
  if (!["both", ...VIEWS].includes(options.view)) {
    throw new Error(`--view must be one of ${VIEWS.join(", ")}`);
  }
  if (!["all", ...SCENARIOS].includes(options.scenario)) {
    throw new Error(`--scenario must be one of all, ${SCENARIOS.join(", ")}`);
  }
  if (!Number.isInteger(options.workers) || options.workers < 1 || options.workers > 4) {
    throw new Error("--workers must be an integer from 1 through 4");
  }
  if (options.combos.length > 0) {
    const unknown = options.combos.filter((id) => !COMBOS.some((combo) => combo.id === id));
    if (unknown.length > 0) throw new Error(`unknown matrix id(s): ${unknown.join(", ")}`);
  }
  if (options.chromium && !existsSync(options.chromium)) {
    throw new Error(`Chromium executable does not exist: ${options.chromium}`);
  }
  return options;
}

function isInside(parent, child) {
  const path = relative(parent, child);
  return path === "" || (path !== ".." && !path.startsWith(`..${sep}`) && !isAbsolute(path));
}

function realPathOfNearestExisting(target) {
  const missing = [];
  let current = resolve(target);
  while (!existsSync(current)) {
    const parent = dirname(current);
    if (parent === current) break;
    missing.unshift(basename(current));
    current = parent;
  }
  let realCurrent = current;
  try {
    realCurrent = realpathSync(current);
  } catch {
    // Keep the lexical ancestor when it cannot be resolved.
  }
  return resolve(realCurrent, ...missing);
}

function assertOutsideRepository(target, label) {
  const realTarget = realPathOfNearestExisting(target);
  if (isInside(repositoryReal, realTarget)) {
    throw new Error(`refusing to write ${label} inside the repository: ${target}`);
  }
  if (isInside(realTarget, repositoryReal)) {
    throw new Error(`refusing to write ${label} at a repository ancestor: ${target}`);
  }
  return realTarget;
}

function resolveOutDirectory(raw) {
  if (!raw) return mkdtempSync(join(tmpdir(), "neha-board-lanes-evidence-"));
  return assertOutsideRepository(raw, "--out");
}

function makeLogger(file) {
  writeFileSync(file, "");
  return (message) => {
    const line = `board-lanes: ${message}`;
    process.stdout.write(`${line}\n`);
    appendFileSync(file, `${new Date().toISOString()} ${line}\n`);
  };
}

function run(command, args, options = {}) {
  return new Promise((done, reject) => {
    const child = spawn(command, args, { ...options, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk) => {
      stdout += chunk;
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    child.once("error", reject);
    child.once("exit", (code) => {
      if (code === 0) done({ stdout, stderr });
      else reject(new Error(`${command} ${args.join(" ")} exited ${code}\n${stdout}\n${stderr}`));
    });
  });
}

async function nextFrames(page, count = 2) {
  await page.evaluate(
    (frames) =>
      new Promise((done) => {
        let remaining = frames;
        const tick = () => {
          remaining -= 1;
          if (remaining <= 0) done();
          else requestAnimationFrame(tick);
        };
        requestAnimationFrame(tick);
      }),
    count,
  );
}

async function settle(page) {
  await page.evaluate(async () => {
    if (document.fonts?.ready) await document.fonts.ready;
    await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
  });
}

function hostSelector(view) {
  return view === "board" ? ".board-view__body" : ".all-tasks__body";
}

async function inspectLayout(page, view) {
  return page.evaluate(
    ({ selector }) => {
      const host = document.querySelector(selector);
      const lanes = document.querySelector(".board-lanes");
      const reading = document.querySelector(".board-lanes__reading");
      const current = document.querySelector(".board-lanes__current");
      const titles = [...document.querySelectorAll(".board-lanes__lane-title")];
      const all = [...(lanes?.querySelectorAll("*") ?? [])];
      const rectOf = (element) => {
        if (!element) return null;
        const rect = element.getBoundingClientRect();
        return {
          top: rect.top,
          bottom: rect.bottom,
          left: rect.left,
          right: rect.right,
          width: rect.width,
          height: rect.height,
        };
      };
      const hostRect = rectOf(host);
      const currentRect = rectOf(current);
      const currentStyle = current ? getComputedStyle(current) : null;
      const sticky = [...(reading?.querySelectorAll("*") ?? [])]
        .filter((element) => {
          const position = getComputedStyle(element).position;
          return position === "sticky" || position === "fixed";
        })
        .map((element) => ({
          className: element.className?.toString?.() ?? "",
          current: element === current,
          position: getComputedStyle(element).position,
        }));
      return {
        viewport: { width: innerWidth, height: innerHeight },
        theme: document.documentElement.dataset.theme ?? null,
        lang: document.documentElement.lang,
        reducedMotion: matchMedia("(prefers-reduced-motion: reduce)").matches,
        overflow: {
          root: document.documentElement.scrollWidth <= innerWidth + 1,
          host: host ? host.scrollWidth <= host.clientWidth + 1 : false,
          rootWidth: document.documentElement.scrollWidth,
          hostWidth: host?.scrollWidth ?? null,
          hostClientWidth: host?.clientWidth ?? null,
        },
        hostRect,
        laneWidth: lanes?.getBoundingClientRect().width ?? null,
        laneCount: document.querySelectorAll(".board-lanes__lane").length,
        gridColumns: lanes
          ? getComputedStyle(lanes.querySelector(".board-lanes__lanes") ?? lanes)
              .gridTemplateColumns.split(" ")
              .filter(Boolean).length
          : 0,
        cardCount: document.querySelectorAll(".board-lanes__card").length,
        currentCount: document.querySelectorAll(".board-lanes__current").length,
        current: current
          ? {
              lane: current.dataset.current ?? null,
              position: currentStyle?.position ?? null,
              transform: currentStyle?.transform ?? null,
              rect: currentRect,
              buttonCount: current.querySelectorAll("button.board-lanes__jump-control").length,
              chevronCount: current.querySelectorAll('use[href$="#i-chevron-down"]').length,
            }
          : null,
        currentMarkers: document.querySelectorAll(".board-lanes [data-current]").length,
        currentClasses: document.querySelectorAll(".board-lanes .is-current").length,
        jumpControls: document.querySelectorAll(".board-lanes__jump-control").length,
        titles: titles.map((title) => ({
          lane: title.closest(".board-lanes__lane")?.getAttribute("data-lane") ?? null,
          className: title.className,
          srOnly: title.classList.contains("sr-only"),
          position: getComputedStyle(title).position,
          transform: getComputedStyle(title).transform,
          height: title.getBoundingClientRect().height,
        })),
        sticky,
        shiftNodes: all
          .filter((element) => {
            const inline = element.style.getPropertyValue("--board-lane-shift").trim();
            const computed = getComputedStyle(element)
              .getPropertyValue("--board-lane-shift")
              .trim();
            return inline !== "" || computed !== "";
          })
          .map((element) => element.className?.toString?.() ?? element.tagName),
        canceled: {
          count: document.querySelectorAll("details.board-lanes__canceled").length,
          open: document.querySelector("details.board-lanes__canceled")?.open === true,
        },
      };
    },
    { selector: hostSelector(view) },
  );
}

function record(result, id, ok, detail) {
  const entry = { id, ok: Boolean(ok), detail };
  result.checks.push(entry);
  if (!entry.ok) {
    result.ok = false;
    const rendered = typeof detail === "string" ? detail : JSON.stringify(detail);
    result.failures.push(`${id}: ${rendered}`);
  }
  return entry;
}

function assertCommonLayout(result, layout, combo, { expectCurrent = true } = {}) {
  record(
    result,
    "no-horizontal-overflow",
    layout.overflow.root && layout.overflow.host,
    layout.overflow,
  );
  if (combo.expectedContentWidth !== undefined) {
    record(
      result,
      "content-width-boundary",
      Math.abs(layout.laneWidth - combo.expectedContentWidth) <= 0.5,
      { expected: combo.expectedContentWidth, actual: layout.laneWidth, viewport: layout.viewport },
    );
  }
  record(result, "no-lane-shift", layout.shiftNodes.length === 0, layout.shiftNodes);
  record(
    result,
    "no-transform",
    [...layout.titles.map((title) => title.transform), layout.current?.transform ?? "none"].every(
      (transform) => transform === "none",
    ),
    {
      titles: layout.titles.map((title) => title.transform),
      current: layout.current?.transform ?? null,
    },
  );
  if (combo.stacked && expectCurrent) {
    record(result, "one-current-bar", layout.currentCount === 1, layout.currentCount);
    record(result, "current-is-sticky", layout.current?.position === "sticky", layout.current);
    record(
      result,
      "first-title-not-duplicated",
      layout.titles[0]?.srOnly === true || (layout.titles[0]?.height ?? Infinity) <= 1.5,
      layout.titles[0],
    );
    record(
      result,
      "later-titles-static",
      layout.titles.slice(1).every((title) => title.position === "static" && title.height > 0),
      layout.titles.slice(1),
    );
    record(
      result,
      "one-visual-sticky-bar",
      layout.sticky.length === 1 && layout.sticky[0]?.current === true,
      layout.sticky,
    );
  } else if (combo.stacked) {
    record(result, "stacked-no-current-bar", layout.currentCount === 0, layout.currentCount);
    record(result, "stacked-no-sticky-bar", layout.sticky.length === 0, layout.sticky);
  } else {
    record(result, "wide-no-current-bar", layout.currentCount === 0, layout.currentCount);
    record(
      result,
      "wide-no-current-markers",
      layout.currentMarkers === 0 && layout.currentClasses === 0,
      { attributes: layout.currentMarkers, classes: layout.currentClasses },
    );
    record(result, "wide-four-columns", layout.laneCount === 4 && layout.gridColumns === 4, {
      lanes: layout.laneCount,
      columns: layout.gridColumns,
    });
    record(result, "wide-no-jump-control", layout.jumpControls === 0, layout.jumpControls);
  }
}

async function startSampler(page, view) {
  await page.evaluate(
    ({ selector }) => {
      const state = { running: true, samples: [], missing: 0 };
      window.__boardLanesSampler = state;
      const tick = () => {
        if (!state.running) return;
        const host = document.querySelector(selector);
        const current = document.querySelector(".board-lanes__current");
        if (!host || !current) {
          state.missing += 1;
        } else {
          const hostRect = host.getBoundingClientRect();
          const rect = current.getBoundingClientRect();
          const point = {
            x: rect.left + Math.min(8, rect.width / 2),
            y: hostRect.top + 1,
          };
          const hit = document.elementFromPoint(point.x, point.y);
          const stack = document.elementsFromPoint(point.x, point.y).slice(0, 6);
          const currentStyle = getComputedStyle(current);
          state.samples.push({
            at: performance.now(),
            delta: rect.top - hostRect.top,
            bottomDelta: rect.bottom - hostRect.bottom,
            lane: current.dataset.current ?? null,
            hitCurrent: hit?.closest?.(".board-lanes__current") === current,
            hit: hit
              ? {
                  tag: hit.tagName,
                  className: hit.className?.toString?.() ?? "",
                  lane: hit.closest?.(".board-lanes__lane")?.getAttribute("data-lane") ?? null,
                }
              : null,
            hitStack: stack.map((element) => ({
              tag: element.tagName,
              className: element.className?.toString?.() ?? "",
              current:
                element === current || element.closest?.(".board-lanes__current") === current,
              position: getComputedStyle(element).position,
              zIndex: getComputedStyle(element).zIndex,
            })),
            currentStyle: {
              zIndex: currentStyle.zIndex,
              pointerEvents: currentStyle.pointerEvents,
              opacity: currentStyle.opacity,
              visibility: currentStyle.visibility,
            },
            scrollTop: host.scrollTop,
          });
        }
        requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    },
    { selector: hostSelector(view) },
  );
}

async function stopSampler(page) {
  return page.evaluate(() => {
    const state = window.__boardLanesSampler;
    if (state) state.running = false;
    return state ?? { running: false, samples: [], missing: 0 };
  });
}

function assertSampler(result, id, sampler, minimumSamples = 2) {
  const samples = sampler.samples.filter((sample) => Number.isFinite(sample.delta));
  const deltas = samples.map((sample) => sample.delta);
  const spread = deltas.length > 0 ? Math.max(...deltas) - Math.min(...deltas) : Infinity;
  record(result, `${id}-samples`, samples.length >= minimumSamples && sampler.missing === 0, {
    count: samples.length,
    missing: sampler.missing,
  });
  record(result, `${id}-no-jump`, spread <= 0.5, {
    spread,
    min: deltas.length > 0 ? Math.min(...deltas) : null,
    max: deltas.length > 0 ? Math.max(...deltas) : null,
  });
  record(
    result,
    `${id}-aligned`,
    deltas.length > 0 && deltas.every((delta) => Math.abs(delta) <= 0.5),
    deltas,
  );
  record(
    result,
    `${id}-not-clipped`,
    samples.every((sample) => sample.bottomDelta <= 0.5),
    samples.map((sample) => sample.bottomDelta),
  );
  record(
    result,
    `${id}-no-old-header`,
    samples.length > 0 && samples.every((sample) => sample.hitCurrent),
    samples
      .filter((sample) => !sample.hitCurrent)
      .map((sample) => ({
        at: sample.at,
        lane: sample.lane,
        hit: sample.hit,
        hitStack: sample.hitStack,
        currentStyle: sample.currentStyle,
      })),
  );
  return samples;
}

async function openJumpMenu(page) {
  const trigger = page.locator(".board-lanes__current button.board-lanes__jump-control");
  await trigger.click();
  const menu = page.locator(".board-lanes__jump-menu[role='menu']");
  await menu.waitFor({ state: "visible" });
  return { trigger, menu };
}

async function focusRemainsOnTrigger(page) {
  return page.evaluate(() => {
    const trigger = document.querySelector(
      ".board-lanes__current button.board-lanes__jump-control",
    );
    const active = document.activeElement;
    return Boolean(
      trigger?.isConnected &&
        active !== document.body &&
        (active === trigger || trigger.contains(active)),
    );
  });
}

async function tabToTask(page, startSelector, wantedTask) {
  await page.locator(startSelector).focus();
  for (let index = 0; index < 80; index += 1) {
    await page.keyboard.press("Tab");
    const activeTask = await page.evaluate(() => document.activeElement?.getAttribute("data-task"));
    if (activeTask === wantedTask) return true;
  }
  return false;
}

async function inspectFocus(page, task) {
  return page.evaluate((wanted) => {
    const card = document.querySelector(`[data-task="${wanted}"]`);
    const host = document.querySelector(".board-view__body, .all-tasks__body");
    if (!card || !host) return null;
    card.scrollIntoView({ block: "center", behavior: "auto" });
    const rect = card.getBoundingClientRect();
    const hostRect = host.getBoundingClientRect();
    const style = getComputedStyle(card);
    const stack = card.closest(".board-lanes__stack");
    const hit = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
    return {
      active: document.activeElement === card,
      shadow: style.boxShadow,
      outline: style.outlineStyle,
      stackOverflow: stack ? getComputedStyle(stack).overflow : null,
      withinHost:
        rect.top >= hostRect.top - 1 &&
        rect.bottom <= hostRect.bottom + 1 &&
        rect.left >= hostRect.left - 1 &&
        rect.right <= hostRect.right + 1,
      hitCard: hit?.closest?.("[data-task]") === card,
      rect: { top: rect.top, bottom: rect.bottom, left: rect.left, right: rect.right },
    };
  }, task);
}

async function checkFocusRow(result, page, task, label, stacked) {
  const focus = await inspectFocus(page, task);
  record(result, `${label}-tab-focus`, focus?.active === true, focus);
  record(
    result,
    `${label}-focus-ring`,
    Boolean(focus && focus.shadow !== "none" && (!stacked || focus.shadow.includes("inset"))),
    focus,
  );
  record(
    result,
    `${label}-ring-not-clipped`,
    Boolean(
      focus && focus.withinHost && focus.hitCard && (!stacked || focus.stackOverflow === "hidden"),
    ),
    focus,
  );
}

async function capture(page, result, name) {
  const directory = join(result.outDir, "screenshots");
  mkdirSync(directory, { recursive: true });
  const file = `screenshots/${result.combo}-${result.view}-${result.scenario}-${name}.png`;
  await page.screenshot({ path: join(result.outDir, file), animations: "disabled" });
  result.screenshots.push(file);
}

async function runWheelAcrossGroups(result, page, view) {
  const host = page.locator(hostSelector(view));
  const box = await host.boundingBox();
  if (!box) throw new Error("the task scroll host has no bounding box");
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await startSampler(page, view);
  const wheelCrossed = () => {
    const samples = window.__boardLanesSampler?.samples ?? [];
    if (samples.length < 8) return false;
    const lanes = new Set(samples.map((sample) => sample.lane).filter(Boolean));
    return lanes.size >= 2 && (samples.at(-1)?.scrollTop ?? 0) > 0;
  };
  for (let index = 0; index < 30; index += 1) {
    await page.mouse.wheel(0, 180);
    await nextFrames(page, 1);
    if (await page.evaluate(wheelCrossed)) break;
  }
  await page.waitForFunction(wheelCrossed, null, { timeout: 5_000 }).catch(() => {});
  const sampler = await stopSampler(page);
  const samples = assertSampler(result, "wheel", sampler, 8);
  const lanes = [...new Set(samples.map((sample) => sample.lane).filter(Boolean))];
  record(result, "wheel-crossed-groups", lanes.length >= 2, lanes);
  record(
    result,
    "wheel-scrolled",
    samples.at(-1)?.scrollTop > 0,
    samples.at(-1)?.scrollTop ?? null,
  );
}

async function runLongCanceledJump(result, page, view, reducedMotion) {
  const details = page.locator("details.board-lanes__canceled");
  if ((await details.getAttribute("open")) === null) await details.locator("summary").click();
  await page.waitForFunction(
    () => document.querySelector("details.board-lanes__canceled")?.open === true,
  );
  const selector = hostSelector(view);
  const host = page.locator(selector);
  await host.evaluate((element) => {
    element.scrollTop = element.scrollHeight;
  });
  await page
    .waitForFunction(
      (hostSel) => {
        const element = document.querySelector(hostSel);
        const current = document.querySelector(".board-lanes__current");
        return Boolean(element && element.scrollTop > 0 && current?.dataset.current === "canceled");
      },
      selector,
      { timeout: 5_000 },
    )
    .catch(() => {});
  await nextFrames(page, 2);
  const bottom = await host.evaluate((element) => element.scrollTop);
  const atBottom = await inspectLayout(page, view);
  record(
    result,
    "canceled-current-at-bottom",
    atBottom.current?.lane === "canceled",
    atBottom.current,
  );
  record(
    result,
    "canceled-bar-aligned",
    Math.abs(atBottom.current.rect.top - atBottom.hostRect.top) <= 0.5,
    {
      current: atBottom.current.rect,
      host: atBottom.hostRect,
    },
  );
  record(
    result,
    "canceled-one-sticky-bar",
    atBottom.sticky.length === 1 && atBottom.sticky[0]?.current,
    atBottom.sticky,
  );
  await capture(page, result, "canceled-bottom");

  const { trigger, menu } = await openJumpMenu(page);
  const canceledItem = menu.locator('[data-lane-jump="canceled"]');
  record(
    result,
    "canceled-menu-item",
    (await canceledItem.count()) === 1,
    await canceledItem.count(),
  );
  const first = menu.locator('[data-lane-jump="attention"]');
  await first.waitFor({ state: "visible" });
  await startSampler(page, view);
  await first.click();
  await page.waitForFunction(
    ({ selector, before }) => {
      const hostElement = document.querySelector(selector);
      return (
        document.querySelector(".board-lanes__current")?.dataset.current === "attention" &&
        hostElement instanceof HTMLElement &&
        hostElement.scrollTop < before - 50
      );
    },
    { selector: hostSelector(view), before: bottom },
  );
  await nextFrames(page, 3);
  const sampler = await stopSampler(page);
  assertSampler(result, "smooth-jump", sampler, reducedMotion === "reduce" ? 1 : 3);
  const after = await host.evaluate((element) => element.scrollTop);
  record(result, "jump-returned-to-active", after < bottom - 50, { before: bottom, after });
  record(
    result,
    "jump-focus-on-trigger",
    await focusRemainsOnTrigger(page),
    await trigger.getAttribute("aria-label"),
  );
}

async function interruptSmoothJump(result, page, view) {
  const { menu } = await openJumpMenu(page);
  const done = menu.locator('[data-lane-jump="done"]');
  await done.waitFor({ state: "visible" });
  await startSampler(page, view);
  await done.click();
  await nextFrames(page, 1);
  const host = page.locator(hostSelector(view));
  const box = await host.boundingBox();
  if (!box) throw new Error("the task scroll host has no bounding box");
  await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
  await page.mouse.wheel(0, 120);
  await nextFrames(page, 4);
  const sampler = await stopSampler(page);
  assertSampler(result, "interrupted-jump", sampler, 2);
  record(result, "interrupted-jump-focus", await focusRemainsOnTrigger(page), null);
}

async function runMixed(result, page, view, combo) {
  const layout = await inspectLayout(page, view);
  result.metrics.initial = layout;
  assertCommonLayout(result, layout, combo);
  if (view === "board") {
    // The tab strip can scroll internally even when the document fits. The
    // final tab must be readable at rest beside Filter and New Task.
    const tabs = await page.locator(".board-view__tabs").evaluate((row) => ({
      available: row.clientWidth,
      needed: row.scrollWidth,
    }));
    record(result, "board-tabs-fit", tabs.needed <= tabs.available + 1, tabs);
    const head = await page.locator(".board-view__head").evaluate((header) => {
      const label = header.querySelector(".board-scope__label");
      const button = header.querySelector("[data-board-new-task]");
      return {
        fits:
          header.scrollWidth <= header.clientWidth + 1 &&
          label.scrollWidth <= label.clientWidth + 1,
        iconOnly: button.innerText.trim() === "" && Boolean(button.getAttribute("aria-label")),
        oneRow: label.getBoundingClientRect().bottom > button.getBoundingClientRect().top,
      };
    });
    record(result, "board-header-fits", head.fits, head);
    const phone = combo.viewport.width <= 900;
    record(result, "board-header-density", head.iconOnly === phone && head.oneRow !== phone, head);
  }
  record(result, "fixture-has-long-canceled-list", layout.cardCount >= 40, layout.cardCount);
  if (combo.stacked) {
    record(result, "mixed-has-jump-control", layout.current?.buttonCount === 1, layout.current);
    record(result, "mixed-has-chevron", layout.current?.chevronCount === 1, layout.current);
    await capture(page, result, "initial");
    await runWheelAcrossGroups(result, page, view);
    await runLongCanceledJump(result, page, view, combo.reducedMotion);
    if (combo.reducedMotion !== "reduce") await interruptSmoothJump(result, page, view);
  } else {
    await capture(page, result, "initial");
  }

  const doneFocused = await tabToTask(page, ".board-lanes", "task-done-1");
  record(result, "done-tab-reached", doneFocused, doneFocused);
  await checkFocusRow(result, page, "task-done-1", "done", combo.stacked);
  if (combo.stacked) await capture(page, result, "focus-done");

  const details = page.locator("details.board-lanes__canceled");
  if ((await details.getAttribute("open")) === null) await details.locator("summary").click();
  await page.waitForFunction(
    () => document.querySelector("details.board-lanes__canceled")?.open === true,
  );
  const canceledFocused = await tabToTask(
    page,
    "details.board-lanes__canceled > summary",
    "task-canceled-01",
  );
  record(result, "canceled-tab-reached", canceledFocused, canceledFocused);
  await checkFocusRow(result, page, "task-canceled-01", "canceled", combo.stacked);
  if (combo.stacked) await capture(page, result, "focus-canceled");
}

async function runStateScenario(result, page, view, scenario, combo) {
  if (scenario === "filtered-empty") {
    const filter = page.locator(
      view === "board" ? ".board-lanes__filter-toggle" : "[data-all-filter]",
    );
    await filter.click();
    await page.locator("#board-task-filter-panel").waitFor({ state: "visible" });
    await page.locator("#board-task-assignee").selectOption("none");
    await page.locator(".board-lanes__empty").waitFor({ state: "visible" });
  } else if (scenario === "only-canceled") {
    await page.waitForFunction(
      () => document.querySelector("details.board-lanes__canceled")?.open === true,
    );
  } else {
    await page.locator(".board-lanes__current").waitFor({ state: "visible" });
  }
  await settle(page);
  const layout = await inspectLayout(page, view);
  result.metrics.initial = layout;
  assertCommonLayout(result, layout, combo, { expectCurrent: scenario === "single" });
  if (scenario === "single") {
    record(result, "single-current-lane", layout.current?.lane === "todo", layout.current);
    record(result, "single-static-no-button", layout.current?.buttonCount === 0, layout.current);
    record(result, "single-no-chevron", layout.current?.chevronCount === 0, layout.current);
    record(
      result,
      "single-no-menu",
      (await page.locator(".board-lanes__jump-menu").count()) === 0,
      null,
    );
    record(result, "single-one-lane", layout.laneCount === 1, layout.laneCount);
    record(result, "single-no-canceled", layout.canceled.count === 0, layout.canceled);
  } else if (scenario === "only-canceled") {
    record(result, "only-canceled-no-bar", layout.currentCount === 0, layout.currentCount);
    record(
      result,
      "only-canceled-no-menu",
      (await page.locator(".board-lanes__jump-menu").count()) === 0,
      null,
    );
    record(result, "only-canceled-no-jump-control", layout.jumpControls === 0, layout.jumpControls);
    record(result, "only-canceled-auto-open", layout.canceled.open, layout.canceled);
    record(result, "only-canceled-no-active-lanes", layout.laneCount === 0, layout.laneCount);
  } else {
    record(result, "filtered-empty-no-bar", layout.currentCount === 0, layout.currentCount);
    record(
      result,
      "filtered-empty-no-menu",
      (await page.locator(".board-lanes__jump-menu").count()) === 0,
      null,
    );
    record(
      result,
      "filtered-empty-no-jump-control",
      layout.jumpControls === 0,
      layout.jumpControls,
    );
    record(result, "filtered-empty-no-canceled", layout.canceled.count === 0, layout.canceled);
    record(result, "filtered-empty-no-cards", layout.cardCount === 0, layout.cardCount);
  }
  await capture(page, result, "state");
}

async function runResult(browser, origin, combo, view, scenario, options, log) {
  const started = Date.now();
  const outDir = options.outDir;
  const result = {
    combo: combo.id,
    view,
    scenario,
    ok: true,
    checks: [],
    failures: [],
    screenshots: [],
    metrics: {},
    commands: [],
    unknownCommands: [],
    outDir,
  };
  const context = await browser.newContext({
    viewport: combo.viewport,
    locale: combo.locale,
    colorScheme: combo.theme,
    reducedMotion: combo.reducedMotion,
    deviceScaleFactor: 1,
  });
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  const pageErrors = [];
  const consoleErrors = [];
  page.on("pageerror", (error) => pageErrors.push(String(error)));
  page.on("console", (message) => {
    if (message.type() === "error") consoleErrors.push(message.text());
  });
  try {
    const urlScenario = scenario === "filtered-empty" ? "mixed" : scenario;
    await page.goto(
      `${origin}/browser/board-lanes.html?view=${view}&scenario=${urlScenario}&lang=${combo.locale}&theme=${combo.theme}`,
      { waitUntil: "networkidle" },
    );
    await page.waitForFunction(() => window.__boardGate?.ready === true);
    await page.locator(hostSelector(view)).waitFor({ state: "visible" });
    await page.locator(".board-lanes").waitFor({ state: "visible" });

    const otherLocale = combo.locale === "en-US" ? "zh-CN" : "en-US";
    await page.evaluate((locale) => window.__boardGate?.setLocale(locale), otherLocale);
    await page.waitForFunction((locale) => document.documentElement.lang === locale, otherLocale);
    await page.evaluate((locale) => window.__boardGate?.setLocale(locale), combo.locale);
    await page.waitForFunction((locale) => document.documentElement.lang === locale, combo.locale);
    const otherTheme = combo.theme === "light" ? "dark" : "light";
    await page.evaluate((theme) => window.__boardGate?.setTheme(theme), otherTheme);
    await page.waitForFunction(
      (theme) => document.documentElement.dataset.theme === theme,
      otherTheme,
    );
    await page.evaluate((theme) => window.__boardGate?.setTheme(theme), combo.theme);
    await page.waitForFunction(
      (theme) => document.documentElement.dataset.theme === theme,
      combo.theme,
    );
    await settle(page);

    const environment = await page.evaluate(() => ({
      lang: document.documentElement.lang,
      theme: document.documentElement.dataset.theme,
      reducedMotion: matchMedia("(prefers-reduced-motion: reduce)").matches,
    }));
    record(result, "locale-switch", environment.lang === combo.locale, environment);
    record(result, "theme-switch", environment.theme === combo.theme, environment);
    record(
      result,
      "reduced-motion",
      environment.reducedMotion === (combo.reducedMotion === "reduce"),
      environment,
    );

    if (scenario === "mixed") await runMixed(result, page, view, combo);
    else await runStateScenario(result, page, view, scenario, combo);

    const snapshot = await page.evaluate(() => window.__boardGate?.snapshot() ?? null);
    result.commands = snapshot?.commands ?? [];
    result.unknownCommands = snapshot?.unknownCommands ?? [];
    record(
      result,
      "no-unknown-command",
      result.unknownCommands.length === 0,
      result.unknownCommands,
    );
    record(result, "no-pageerror", pageErrors.length === 0, pageErrors);
    const finalLayout = await inspectLayout(page, view);
    record(
      result,
      "final-no-horizontal-overflow",
      finalLayout.overflow.root && finalLayout.overflow.host,
      finalLayout.overflow,
    );
    result.metrics.final = finalLayout;
  } catch (error) {
    record(result, "unexpected-error", false, error?.stack ?? String(error));
    try {
      await capture(page, result, "error");
    } catch {
      // The page may already be gone.
    }
    try {
      result.bodyText = (await page.locator("body").innerText({ timeout: 2_000 })).slice(0, 2_000);
    } catch {
      // Best-effort diagnostic only.
    }
  } finally {
    result.consoleErrors = consoleErrors;
    result.pageErrors = pageErrors;
    result.durationMs = Date.now() - started;
    result.ok = result.checks.every((check) => check.ok);
    await context.close().catch(() => {});
  }
  log(
    `${result.ok ? "PASS" : "FAIL"} ${combo.id}/${view}/${scenario} ` +
      `(${result.durationMs}ms, ${result.checks.length} checks)`,
  );
  return result;
}

function startStaticServer(directory) {
  const server = createServer((request, response) => {
    try {
      const pathname = decodeURIComponent(
        new URL(request.url ?? "/", "http://board-gate.local").pathname,
      );
      const relativePath =
        pathname === "/" ? "browser/board-lanes.html" : pathname.replace(/^\/+/, "");
      const target = resolve(directory, relativePath);
      if (!isInside(directory, target)) {
        response.writeHead(403).end("forbidden");
        return;
      }
      const stat = statSync(target);
      if (!stat.isFile()) {
        response.writeHead(404).end("not found");
        return;
      }
      response.writeHead(200, {
        "content-type": MIME[extname(target)] ?? "application/octet-stream",
        "cache-control": "no-store",
      });
      response.end(readFileSync(target));
    } catch (error) {
      response.writeHead(error instanceof URIError ? 400 : 404).end("not found");
    }
  });
  return new Promise((done, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => done(server));
  });
}

function closeServer(server) {
  return new Promise((done) => {
    server.close(() => done());
    server.closeAllConnections?.();
  });
}

function commandCounts(commands = []) {
  const counts = {};
  for (const command of commands) counts[command.name] = (counts[command.name] ?? 0) + 1;
  return counts;
}

async function main() {
  const options = parseArguments(process.argv.slice(2));
  const startedAt = new Date().toISOString();
  const started = Date.now();
  options.outDir = resolveOutDirectory(options.out);
  mkdirSync(options.outDir, { recursive: true });
  assertOutsideRepository(realpathSync(options.outDir), "--out");
  const log = makeLogger(join(options.outDir, "run.log"));
  const proof = {
    schema: 1,
    gate: "board-lanes-browser",
    startedAt,
    repository,
    commit: execFileSync("git", ["rev-parse", "HEAD"], {
      cwd: repository,
      encoding: "utf8",
    }).trim(),
    baseline: options.baseline,
    baselineRef: options.baseline
      ? execFileSync(
          "git",
          [
            "rev-parse",
            "--verify",
            `${process.env.NEHA_BROWSER_GATE_BASELINE_REF ?? "HEAD"}^{commit}`,
          ],
          { cwd: repository, encoding: "utf8" },
        ).trim()
      : null,
    node: process.version,
    platform: process.platform,
    matrix: COMBOS,
    filters: {
      combos: options.combos,
      view: options.view,
      scenario: options.scenario,
      failFast: options.failFast,
      workers: options.workers,
    },
    results: [],
    failures: [],
  };
  const writeProof = () =>
    writeFileSync(join(options.outDir, "proof.json"), `${JSON.stringify(proof, null, 2)}\n`);
  writeProof();
  log(`evidence ${options.outDir}`);

  let browser;
  let server;
  let buildDir;
  let ownsBuildDir = false;
  let exitCode = 1;
  try {
    let chromium;
    try {
      ({ chromium } = await import("playwright"));
    } catch (error) {
      throw new Error(
        `Playwright is not installed: ${error.message}\n` +
          "Run: pnpm --dir scripts/e2e install --frozen-lockfile",
      );
    }
    const launchOptions = {
      headless: true,
      args: ["--no-sandbox", "--disable-dev-shm-usage", "--hide-scrollbars"],
    };
    if (options.chromium) launchOptions.executablePath = options.chromium;
    try {
      browser = await chromium.launch(launchOptions);
    } catch (error) {
      throw new Error(
        `Chromium could not start: ${error.message}\n` +
          "Run: pnpm --dir scripts/e2e exec playwright install chromium",
      );
    }
    proof.browserVersion = await browser.version();
    try {
      proof.playwrightVersion = JSON.parse(
        readFileSync(join(repository, "scripts/e2e/node_modules/playwright/package.json"), "utf8"),
      ).version;
    } catch {
      proof.playwrightVersion = null;
    }

    const prebuiltDist =
      !options.baseline && process.env.NEHA_BROWSER_GATE_PREBUILT_DIST
        ? resolve(process.env.NEHA_BROWSER_GATE_PREBUILT_DIST)
        : "";
    if (prebuiltDist) {
      if (!existsSync(prebuiltDist)) {
        throw new Error(`prebuilt browser gate dist does not exist: ${prebuiltDist}`);
      }
      buildDir = prebuiltDist;
      proof.build = { directory: buildDir, prebuilt: true, durationMs: 0 };
      log(`using prebuilt browser gate dist ${buildDir}`);
    } else {
      const vite = join(repository, "ui/node_modules/vite/bin/vite.js");
      if (!existsSync(vite)) {
        throw new Error("Vite is not installed. Run: pnpm --dir ui install --frozen-lockfile");
      }
      buildDir = mkdtempSync(join(tmpdir(), "neha-board-lanes-build-"));
      ownsBuildDir = true;
      proof.build = { directory: buildDir, log: "build.log" };
      const buildStarted = Date.now();
      log(
        `building real BoardView and AllTasksView${options.baseline ? " with baseline BoardLanes" : ""}`,
      );
      const build = await run(
        process.execPath,
        [vite, "build", "--config", join(repository, "ui/vite.browser.config.ts")],
        {
          cwd: join(repository, "ui"),
          env: {
            ...process.env,
            NEHA_BROWSER_GATE_DIST: buildDir,
            NEHA_BROWSER_GATE_BASELINE: options.baseline ? "1" : "0",
          },
        },
      );
      writeFileSync(join(options.outDir, "build.log"), `${build.stdout}\n${build.stderr}`);
      proof.build.durationMs = Date.now() - buildStarted;
      log(`build completed in ${proof.build.durationMs}ms`);
    }

    server = await startStaticServer(buildDir);
    const origin = `http://127.0.0.1:${server.address().port}`;
    proof.origin = origin;
    const combos =
      options.combos.length > 0
        ? COMBOS.filter((combo) => options.combos.includes(combo.id))
        : COMBOS;
    const views = options.view === "both" ? VIEWS : [options.view];
    const scenarios = options.scenario === "all" ? SCENARIOS : [options.scenario];
    const stateCombo = combos.find((combo) => combo.stacked) ?? combos[0];
    const jobs = [];
    for (const combo of combos) {
      for (const view of views) {
        if (scenarios.includes("mixed")) jobs.push({ combo, view, scenario: "mixed" });
        if (combo === stateCombo) {
          for (const scenario of STATE_SCENARIOS) {
            if (scenarios.includes(scenario)) jobs.push({ combo, view, scenario });
          }
        }
      }
    }
    proof.expectedRuns = jobs.length;
    let nextJob = 0;
    let stopped = false;
    let workerError = null;
    const worker = async () => {
      while (!stopped) {
        const index = nextJob;
        nextJob += 1;
        if (index >= jobs.length) return;
        const job = jobs[index];
        let result;
        try {
          result = await runResult(
            browser,
            origin,
            job.combo,
            job.view,
            job.scenario,
            options,
            log,
          );
        } catch (error) {
          workerError = error;
          stopped = true;
          return;
        }
        result.commandCounts = commandCounts(result.commands);
        proof.results.push(result);
        proof.failures.push(
          ...result.failures.map(
            (failure) => `${result.combo}/${result.view}/${result.scenario}/${failure}`,
          ),
        );
        writeProof();
        if (!result.ok && options.failFast) stopped = true;
      }
    };
    await Promise.all(
      Array.from({ length: Math.min(options.workers, jobs.length) }, () => worker()),
    );
    if (workerError) throw workerError;
    const checks = proof.results.flatMap((result) => result.checks);
    proof.summary = {
      ok: proof.failures.length === 0 && proof.results.length === proof.expectedRuns,
      runs: proof.results.length,
      expectedRuns: proof.expectedRuns,
      checks: checks.length,
      failedChecks: checks.filter((check) => !check.ok).length,
      failures: proof.failures.length,
    };
    proof.durationMs = Date.now() - started;
    proof.buildToFinishMs = proof.durationMs - (proof.build?.durationMs ?? 0);
    writeProof();
    log(`summary ${JSON.stringify(proof.summary)}; total ${proof.durationMs}ms`);
    exitCode = proof.summary.ok ? 0 : 1;
  } catch (error) {
    proof.failures.push(error?.stack ?? String(error));
    proof.summary = {
      ok: false,
      runs: proof.results.length,
      error: String(error?.message ?? error),
    };
    proof.durationMs = Date.now() - started;
    writeProof();
    process.stderr.write(`board-lanes: FAILED: ${error?.stack ?? error}\n`);
    exitCode = 1;
  } finally {
    if (server) await closeServer(server).catch(() => {});
    if (browser) await browser.close().catch(() => {});
    if (buildDir && ownsBuildDir && !options.keep) rmSync(buildDir, { recursive: true, force: true });
    else if (buildDir && ownsBuildDir) log(`kept build ${buildDir}`);
    writeProof();
  }
  log(`proof ${join(options.outDir, "proof.json")}`);
  process.exitCode = exitCode;
}

main().catch((error) => {
  process.stderr.write(`board-lanes: FAILED: ${error?.stack ?? error}\n`);
  process.exitCode = 1;
});
