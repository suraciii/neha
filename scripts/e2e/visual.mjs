#!/usr/bin/env node
// The visual acceptance matrix for the Neha frontend surface: login, Chat,
// Search, Settings, Vault, Plugins, and Boards across light/dark and
// desktop/phone.
//
// It drives the real `neha serve` binary and `ui/dist` through Playwright with
// an in-process OpenAI-compatible mock, takes screenshots of the key surfaces
// in light/dark x desktop/phone, and writes every assertion to `proof.json`
// beside the screenshots. The evidence directory must live outside the
// repository; nothing this script writes belongs in git.
//
// Entry surfaces (light/dark at 1440x900, captured around the Owner bootstrap):
//   setup       the first-run Setup card on the uninitialized server
//   login       the Login card after the Owner exists, with no session cookie
//
// Surfaces in every signed-in matrix combination:
//   chat        Chat + ChatHeader while a reply is held (avatar, working
//               state, Stop, Composer)
//   search      Search Command Palette with a result, highlight, and Kbd foot
//   settings    Settings first screen (Preferences pane or phone section list)
//   settings-models the Models pane with its default Model and a connected
//               Provider's model row (deployment credit when one is funded)
//   account-phone Connect phone inside Settings: the in-place pairing subview
//               with its QR, one dialog, and a Back that returns to Account
//   vault       Vault flat list with at least one saved credential
//   plugins     Plugins DialogShell with at least one directory row (expanded
//               on desktop; the phone root has no back key and one close key)
//   boards      Board Task lanes and the created Task
//   boards-docked (desktop) the Task Thread docked beside the lanes at 1440
//   boards-docked-1280 (desktop) the same docked surface at the 1280px dock
//               boundary, where the Board's own container is below 880px
//   board-thread (phone) the Task Thread as its own surface
//
// Usage:
//   node scripts/e2e/visual.mjs \
//     --binary target/debug/neha \
//     --ui ui/dist \
//     --out "/tmp/neha-visual-evidence/<run-dir>"
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import {
  appendFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repository = resolve(here, "..", "..");

const OWNER = { username: "visual-owner", password: "visual-owner-password" };
const BOT_NAME = "Smoke";
const MODEL_NAME = "visual-model";
const SEARCH_QUERY = "Smoke";
const VAULT_LABEL = "Release API key";
const BOARD_NAME = "Release Board";
const TASK_TITLE = "Ship the visual matrix";
// The Account pane's Connect phone entry only exists when the deployment can
// name an external HTTPS origin (config.connect_enabled). Start `neha serve`
// with a documented --domain so the real pairing subview is reachable from the
// loopback Local browser origin; the QR itself is drawn client-side.
const CONNECT_DOMAIN = "visual.example.com";

// The light and dark palettes each name their ground and ink tokens in
// `ui/src/shared/styles/tokens.css`; the theme check asserts both the named
// theme and these resolved token values, not only that a theme was recorded.
const THEME_TOKENS = {
  light: { background: "#ffffff", ink: "#0a0a0a" },
  dark: { background: "#0d0d0d", ink: "#f5f5f5" },
};

const DESKTOP_SURFACES = [
  "chat",
  "search",
  "settings",
  "settings-models",
  "account-phone",
  "vault",
  "plugins",
  "boards",
  "boards-docked",
  "boards-docked-1280",
];
const PHONE_SURFACES = [
  "chat",
  "search",
  "settings",
  "settings-models",
  "account-phone",
  "vault",
  "plugins",
  "boards",
  "board-thread",
];
const ENTRY_SURFACES = ["setup", "login"];

// The entry pair brackets the Owner bootstrap: Setup only exists on an
// uninitialized server and Login only after the Owner exists. They run in
// fresh cookie-less contexts at desktop size so every state stays repeatable.
const ENTRY_MATRIX = [
  {
    id: "entry-light",
    theme: "light",
    viewport: { width: 1440, height: 900 },
    mobile: false,
    surfaces: ENTRY_SURFACES,
  },
  {
    id: "entry-dark",
    theme: "dark",
    viewport: { width: 1440, height: 900 },
    mobile: false,
    surfaces: ENTRY_SURFACES,
  },
];

const MATRIX = [
  {
    id: "desktop-light",
    theme: "light",
    viewport: { width: 1440, height: 900 },
    mobile: false,
    surfaces: DESKTOP_SURFACES,
  },
  {
    id: "desktop-dark",
    theme: "dark",
    viewport: { width: 1440, height: 900 },
    mobile: false,
    surfaces: DESKTOP_SURFACES,
  },
  {
    id: "phone-light",
    theme: "light",
    viewport: { width: 390, height: 800 },
    mobile: true,
    surfaces: PHONE_SURFACES,
  },
  {
    id: "phone-dark",
    theme: "dark",
    viewport: { width: 390, height: 800 },
    mobile: true,
    surfaces: PHONE_SURFACES,
  },
];

// The fixed acceptance design. `proof.json` is checked against this list, not
// against the loop that produced it, so a combination or surface dropped from
// the run cannot leave `proof.ok` true. Entry combinations come first so the
// recorded order matches the capture order.
const EXPECTED_MATRIX = [...ENTRY_MATRIX, ...MATRIX];

let outDir = "";
let logger = null;
let proof = null;

function parseArguments(argv) {
  const options = {
    binary:
      process.env.NEHA_VISUAL_BINARY ??
      process.env.NEHA_SMOKE_BINARY ??
      join(repository, "target", "debug", "neha"),
    ui: process.env.NEHA_VISUAL_UI ?? join(repository, "ui", "dist"),
    out: process.env.NEHA_VISUAL_OUT ?? "",
    chromium: process.env.NEHA_VISUAL_CHROMIUM ?? process.env.NEHA_SMOKE_CHROMIUM ?? "",
    keep: process.env.NEHA_VISUAL_KEEP === "1",
  };
  for (let index = 0; index < argv.length; index += 1) {
    const argument = argv[index];
    if (argument === "--binary") options.binary = argv[++index];
    else if (argument === "--ui") options.ui = argv[++index];
    else if (argument === "--out") options.out = argv[++index];
    else if (argument === "--chromium") options.chromium = argv[++index];
    else if (argument === "--keep") options.keep = true;
    else if (argument === "--help" || argument === "-h") {
      printUsage();
      process.exit(0);
    } else {
      throw new Error(`unknown argument: ${argument}`);
    }
  }
  return options;
}

function printUsage() {
  process.stdout.write(
    [
      "Usage: node scripts/e2e/visual.mjs --out <dir> [options]",
      "",
      "Options:",
      "  --binary <path>    neha binary (default: target/debug/neha, NEHA_VISUAL_BINARY)",
      "  --ui <path>        built UI directory (default: ui/dist, NEHA_VISUAL_UI)",
      "  --out <dir>        evidence directory outside the repository (required; NEHA_VISUAL_OUT)",
      "  --chromium <path>  Chromium executable (default: Playwright's managed browser)",
      "  --keep             keep the disposable NEHA_HOME for debugging",
      "  --help             show this help",
      "",
      "Matrix: light/dark entry pages (Setup/Login), then light/dark x",
      "1440x900/390x800 over Chat, Search, Settings, Vault, Plugins, Boards,",
      "and the docked Task Thread.",
      "",
    ].join("\n"),
  );
}

function isInside(parent, child) {
  const rel = relative(parent, child);
  return rel === "" || (rel !== ".." && !rel.startsWith(`..${sep}`) && !isAbsolute(rel));
}

function repositoryRoot() {
  try {
    return realpathSync(repository);
  } catch {
    return repository;
  }
}

// Resolves the nearest existing ancestor, then restores the missing children
// lexically. A symlinked ancestor that points into the repository is therefore
// caught even when the final evidence directory does not exist yet.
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

function rejectRepositoryPath(realTarget, shownPath, label) {
  const root = repositoryRoot();
  if (isInside(root, realTarget)) {
    throw new Error(
      `refusing to write visual evidence inside the repository: ${shownPath} resolves to ${realTarget}; ${label} must stay outside ${root}`,
    );
  }
  if (isInside(realTarget, root)) {
    throw new Error(
      `refusing to write visual evidence at a repository ancestor: ${shownPath} resolves to ${realTarget}; ${label} must stay outside the repository tree`,
    );
  }
}

function assertOutsideRepository(target, label) {
  const realTarget = realPathOfNearestExisting(target);
  rejectRepositoryPath(realTarget, target, label);
  return realTarget;
}

function resolveOutDirectory(raw) {
  if (!raw) {
    throw new Error(
      "no evidence directory; pass --out <dir> outside the repository (or set NEHA_VISUAL_OUT)",
    );
  }
  const out = resolve(raw);
  assertOutsideRepository(out, "--out");
  return out;
}

// Checks again after the directory exists, so a symlink ancestor or a linked
// final directory cannot redirect the screenshots, proof, or log into the
// repository between the first lexical check and the first write.
function verifyOutDirectoryAfterCreate() {
  rejectRepositoryPath(realpathSync(outDir), outDir, "--out");
  const screenshots = join(outDir, "screenshots");
  rejectRepositoryPath(realpathSync(screenshots), screenshots, "--out screenshots");
}

function makeLogger(file) {
  writeFileSync(file, "");
  return {
    write(message) {
      const line = `visual: ${message}`;
      process.stdout.write(`${line}\n`);
      appendFileSync(file, `${new Date().toISOString()} ${line}\n`);
    },
  };
}

function log(message) {
  logger?.write(message);
}

function delay(milliseconds) {
  return new Promise((resolveDelay) => setTimeout(resolveDelay, milliseconds));
}

function firstLine(error) {
  return String(error?.message ?? error).split("\n")[0];
}

function record(checks, id, ok, detail, label) {
  const entry = { id, ok: Boolean(ok), detail };
  checks.push(entry);
  if (!ok) {
    const rendered = typeof detail === "string" ? detail : JSON.stringify(detail);
    const failure = `${label}/${id}: ${rendered}`;
    proof.failures.push(failure);
    log(`FAIL ${failure}`);
  }
  return entry;
}

function lastUserText(parsed) {
  const messages = Array.isArray(parsed.messages) ? parsed.messages : [];
  for (let index = messages.length - 1; index >= 0; index -= 1) {
    const message = messages[index];
    if (message?.role !== "user") continue;
    if (typeof message.content === "string") return message.content;
    if (Array.isArray(message.content)) {
      return message.content
        .map((part) => (typeof part === "string" ? part : (part?.text ?? "")))
        .join("");
    }
  }
  return "";
}

class MockModel {
  constructor() {
    this.requests = [];
    this.gates = [];
    this.server = createServer((request, response) => this.handle(request, response));
    this.port = 0;
  }

  async start() {
    await new Promise((resolveListen, reject) => {
      this.server.once("error", reject);
      this.server.listen(0, "127.0.0.1", resolveListen);
    });
    this.port = this.server.address().port;
    return this;
  }

  get modelsUrl() {
    return `http://127.0.0.1:${this.port}/v1`;
  }

  async stop() {
    if (!this.server.listening) return;
    this.server.closeAllConnections?.();
    await new Promise((resolveClose) => this.server.close(resolveClose));
  }

  // Holds the reply to the one Chat completion that carries the needle, so a
  // Run stays visibly working long enough for the Chat screenshot. The release
  // callback is safe before or after the request arrives.
  holdFor(needle) {
    let release;
    const promise = new Promise((resolveGate) => {
      release = resolveGate;
    });
    this.gates.push({ needle, promise });
    let released = false;
    return () => {
      if (released) return;
      released = true;
      release();
    };
  }

  async takeGate(userText) {
    const index = this.gates.findIndex((gate) => userText.includes(gate.needle));
    if (index === -1) return;
    const [gate] = this.gates.splice(index, 1);
    await gate.promise;
  }

  handle(request, response) {
    const url = new URL(request.url ?? "/", "http://visual.local");
    if (request.method === "GET" && url.pathname === "/v1/models") {
      this.json(response, 200, {
        object: "list",
        data: [{ id: MODEL_NAME, object: "model", created: 0, owned_by: "neha-visual" }],
      });
      return;
    }
    if (request.method === "GET" && url.pathname === "/health") {
      this.json(response, 200, { ok: true });
      return;
    }
    if (request.method !== "POST" || url.pathname !== "/v1/chat/completions") {
      this.json(response, 404, { error: { message: "not found" } });
      return;
    }
    let body = "";
    request.setEncoding("utf8");
    request.on("data", (chunk) => {
      body += chunk;
    });
    request.on("end", () => {
      void this.complete(response, body);
    });
  }

  async complete(response, body) {
    let parsed;
    try {
      parsed = JSON.parse(body);
    } catch {
      this.json(response, 400, { error: { message: "invalid JSON" } });
      return;
    }
    this.requests.push(parsed);
    const userText = lastUserText(parsed);
    await this.takeGate(userText);
    if (response.destroyed || response.writableEnded) return;
    const content = `Visual matrix reply to: ${userText}`;
    const usage = { prompt_tokens: 12, completion_tokens: 8, total_tokens: 20 };
    try {
      if (parsed.stream === true) {
        this.stream(response, { name: parsed.model ?? MODEL_NAME, content, usage });
      } else {
        this.json(response, 200, {
          id: `chatcmpl_${this.requests.length}`,
          object: "chat.completion",
          created: 0,
          model: parsed.model ?? MODEL_NAME,
          choices: [
            {
              index: 0,
              message: { role: "assistant", content },
              finish_reason: "stop",
            },
          ],
          usage,
        });
      }
    } catch {
      // The browser may have closed the stream while the reply was held.
    }
  }

  stream(response, { name, content, usage }) {
    response.writeHead(200, {
      "content-type": "text/event-stream",
      "cache-control": "no-cache",
      connection: "keep-alive",
    });
    const base = { id: "chatcmpl_visual", object: "chat.completion.chunk", created: 0, model: name };
    const chunk = (delta, reason = null, extra = null) => ({
      ...base,
      choices: [{ index: 0, delta, finish_reason: reason }],
      ...(extra ?? {}),
    });
    response.write(
      `data: ${JSON.stringify(chunk({ role: "assistant", content }))}\n\n`,
    );
    response.write(`data: ${JSON.stringify(chunk({}, "stop", { usage }))}\n\n`);
    response.end("data: [DONE]\n\n");
  }

  json(response, status, body) {
    if (response.writableEnded || response.destroyed) return;
    response.writeHead(status, { "content-type": "application/json" });
    response.end(JSON.stringify(body));
  }
}

class Serve {
  constructor(binary, home, ui) {
    this.binary = binary;
    this.home = home;
    this.ui = ui;
    this.stdout = "";
    this.stderr = "";
    this.child = null;
    this.setupUrl = null;
    this.origin = null;
  }

  async start() {
    this.child = spawn(
      this.binary,
      ["serve", "--port", "0", "--ui", this.ui, "--domain", CONNECT_DOMAIN],
      {
        env: {
          ...process.env,
          NEHA_HOME: this.home,
          NEHA_ENV: "production",
          NEHA_LOG: "warn",
          NEHA_LOG_FORMAT: "text",
        },
        stdio: ["ignore", "pipe", "pipe"],
      },
    );
    this.child.stdout.setEncoding("utf8");
    this.child.stderr.setEncoding("utf8");
    this.child.stdout.on("data", (chunk) => {
      this.stdout += chunk;
      this.read();
    });
    this.child.stderr.on("data", (chunk) => {
      this.stderr += chunk;
    });
    await this.waitFor(
      () => this.origin !== null,
      90_000,
      "serve did not report a browser address",
    );
    return this;
  }

  read() {
    const setup = /Setup: (http:\/\/\S+)/.exec(this.stdout);
    if (setup) this.setupUrl = setup[1];
    const browser = /(?:Local browser|Open in a browser): (http:\/\/\S+)/.exec(this.stdout);
    if (browser) this.origin = browser[1].replace(/\/+$/, "");
  }

  async waitFor(predicate, timeout, message) {
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
      if (predicate()) return;
      if (this.child?.exitCode !== null && this.child?.exitCode !== undefined) {
        throw new Error(
          `${message}; serve exited ${this.child.exitCode}\nstdout:\n${this.stdout}\nstderr:\n${this.stderr}`,
        );
      }
      await delay(50);
    }
    throw new Error(`${message}\nstdout:\n${this.stdout}\nstderr:\n${this.stderr}`);
  }

  async stop() {
    if (!this.child || this.child.exitCode !== null) return;
    this.child.kill("SIGTERM");
    await Promise.race([
      new Promise((resolveExit) => this.child.once("exit", resolveExit)),
      delay(15_000).then(() => {
        this.child.kill("SIGKILL");
        return new Promise((resolveExit) => this.child.once("exit", resolveExit));
      }),
    ]);
  }
}

function binaryVersion(binary) {
  return new Promise((resolveVersion) => {
    const child = spawn(binary, ["--version"], { stdio: ["ignore", "pipe", "pipe"] });
    let output = "";
    const timer = setTimeout(() => child.kill("SIGKILL"), 15_000);
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk) => {
      output += chunk;
    });
    child.stderr.on("data", (chunk) => {
      output += chunk;
    });
    child.once("error", () => {
      clearTimeout(timer);
      resolveVersion(null);
    });
    child.once("exit", () => {
      clearTimeout(timer);
      resolveVersion(output.trim() || null);
    });
  });
}

async function settle(page) {
  await page.evaluate(async () => {
    if (document.fonts?.ready) await document.fonts.ready;
    await new Promise((resolveFrame) =>
      requestAnimationFrame(() => requestAnimationFrame(resolveFrame)),
    );
  });
}

async function waitVisible(page, selector, what, timeout = 60_000) {
  try {
    await page.locator(selector).first().waitFor({ state: "visible", timeout });
  } catch (error) {
    throw new Error(`${what} did not appear (${selector}): ${firstLine(error)}`);
  }
}

async function waitHidden(page, selector, what, timeout = 60_000) {
  try {
    await page.locator(selector).first().waitFor({ state: "hidden", timeout });
  } catch (error) {
    throw new Error(`${what} did not go away (${selector}): ${firstLine(error)}`);
  }
}

function escapeRegExp(text) {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

async function inspectPage(page, { containers, elements, viewport, theme, themeTokens }) {
  return page.evaluate(
    ({
      containers: containerSelectors,
      elements: elementSpecs,
      viewport: wanted,
      theme: wantedTheme,
      tokens: wantedTokens,
    }) => {
      const normalized = (text) => (text ?? "").replace(/\s+/g, " ").trim();
      const isVisible = (element) => {
        if (!(element instanceof HTMLElement)) return false;
        const rect = element.getBoundingClientRect();
        if (rect.width <= 0 || rect.height <= 0) return false;
        const style = getComputedStyle(element);
        if (style.display === "none" || style.visibility === "hidden") return false;
        // Opacity is not inherited, so a transparent ancestor still hides the
        // element; walk the chain instead of reading only the element's value.
        for (let node = element; node instanceof HTMLElement; node = node.parentElement) {
          if (Number.parseFloat(getComputedStyle(node).opacity) <= 0) return false;
        }
        return true;
      };
      const rectOf = (element) => {
        const rect = element.getBoundingClientRect();
        const round = (value) => Math.round(value * 10) / 10;
        return {
          x: round(rect.x),
          y: round(rect.y),
          width: round(rect.width),
          height: round(rect.height),
          right: round(rect.right),
          bottom: round(rect.bottom),
        };
      };
      // The built stylesheet minifies `#ffffff` to `#fff`; compare canonical
      // colors so both source and build spellings match the expected token.
      const normalizeColor = (value) => {
        const text = (value ?? "").trim().toLowerCase();
        const hex = /^#([0-9a-f]{3}|[0-9a-f]{6})$/.exec(text);
        if (hex) {
          const digits =
            hex[1].length === 3
              ? [...hex[1]].map((channel) => channel + channel).join("")
              : hex[1];
          return `#${digits}`;
        }
        const rgb = /^rgba?\(\s*([0-9.]+)[,\s]+([0-9.]+)[,\s]+([0-9.]+)/.exec(text);
        if (rgb) {
          const channels = [rgb[1], rgb[2], rgb[3]].map((channel) =>
            Math.round(Number(channel)).toString(16).padStart(2, "0"),
          );
          return `#${channels.join("")}`;
        }
        return text;
      };
      const innerWidth = window.innerWidth;
      const innerHeight = window.innerHeight;
      const root = document.documentElement;
      const rootStyle = getComputedStyle(root);
      const overflow = {
        ok: root.scrollWidth <= innerWidth + 1,
        scrollWidth: root.scrollWidth,
        bodyScrollWidth: document.body ? document.body.scrollWidth : null,
        innerWidth,
      };
      const rawBackground = rootStyle.getPropertyValue("--bg").trim().toLowerCase();
      const rawInk = rootStyle.getPropertyValue("--ink").trim().toLowerCase();
      const backgroundToken = normalizeColor(rawBackground);
      const inkToken = normalizeColor(rawInk);
      const expectedBackground = normalizeColor(wantedTokens.background);
      const expectedInk = normalizeColor(wantedTokens.ink);
      const datasetOk = root.dataset.theme === wantedTheme;
      const colorSchemeOk = rootStyle.colorScheme.split(/\s+/).includes(wantedTheme);
      const backgroundOk = backgroundToken === expectedBackground;
      const inkOk = inkToken === expectedInk;
      const themeState = {
        ok: datasetOk && colorSchemeOk && backgroundOk && inkOk,
        expected: wantedTheme,
        expectedTokens: { background: expectedBackground, ink: expectedInk },
        dataset: root.dataset.theme ?? null,
        datasetOk,
        colorScheme: rootStyle.colorScheme,
        colorSchemeOk,
        backgroundToken,
        rawBackgroundToken: rawBackground,
        expectedBackgroundToken: expectedBackground,
        backgroundOk,
        inkToken,
        rawInkToken: rawInk,
        expectedInkToken: expectedInk,
        inkOk,
      };
      const viewportState = {
        ok:
          innerWidth === wanted.width &&
          innerHeight === wanted.height &&
          window.matchMedia("(max-width: 900px)").matches === (wanted.width <= 900),
        innerWidth,
        innerHeight,
        expectedWidth: wanted.width,
        expectedHeight: wanted.height,
        narrowMedia: window.matchMedia("(max-width: 900px)").matches,
        devicePixelRatio: window.devicePixelRatio,
      };
      const containerResults = containerSelectors.map((selector) => {
        const element = document.querySelector(selector);
        if (!element) {
          return { id: `container:${selector}`, selector, ok: false, reason: "missing" };
        }
        const rect = element.getBoundingClientRect();
        const style = getComputedStyle(element);
        const visible = isVisible(element);
        const withinViewport = rect.left >= -1 && rect.right <= innerWidth + 1;
        const fitsWidth = element.scrollWidth <= element.clientWidth + 1;
        return {
          id: `container:${selector}`,
          selector,
          ok: visible && withinViewport && fitsWidth,
          visible,
          withinViewport,
          fitsWidth,
          rect: rectOf(element),
          clientWidth: element.clientWidth,
          scrollWidth: element.scrollWidth,
          overflowX: style.overflowX,
          ...(visible ? {} : { reason: "not visible" }),
          ...(withinViewport ? {} : { reason: "outside viewport" }),
          ...(fitsWidth ? {} : { reason: "content wider than container" }),
        };
      });
      const elementResults = elementSpecs.map((spec) => {
        const found = [...document.querySelectorAll(spec.selector)];
        const shown = found.filter(isVisible);
        const minCount = spec.minCount ?? 1;
        const source =
          spec.visibility === "hidden"
            ? []
            : spec.visibility === "any"
              ? found
              : shown;
        const text = normalized(source.map((element) => element.textContent ?? "").join(" | "));
        let ok;
        if (spec.visibility === "hidden") {
          ok = shown.length === 0;
        } else {
          const base = spec.visibility === "any" ? found.length : shown.length;
          ok = base >= minCount;
          if (spec.textRegex) ok = ok && new RegExp(spec.textRegex, "i").test(text);
          if (spec.value !== undefined) {
            ok = ok && found.some((element) => element.value === spec.value);
          }
          if (spec.withinViewport) {
            ok =
              ok &&
              shown.some((element) => {
                const rect = element.getBoundingClientRect();
                return (
                  rect.left >= -1 &&
                  rect.right <= innerWidth + 1 &&
                  rect.top >= -1 &&
                  rect.bottom <= innerHeight + 1
                );
              });
          }
        }
        return {
          id: spec.id ?? `element:${spec.selector}`,
          selector: spec.selector,
          ok,
          count: found.length,
          visibleCount: shown.length,
          text: text.slice(0, 240),
          rect: shown[0] ? rectOf(shown[0]) : null,
          ...(spec.value !== undefined
            ? { value: found[0]?.value ?? null, expectedValue: spec.value }
            : {}),
          ...(spec.textRegex ? { textRegex: spec.textRegex } : {}),
          ...(spec.visibility ? { visibility: spec.visibility } : {}),
        };
      });
      return {
        overflow,
        theme: themeState,
        viewport: viewportState,
        containers: containerResults,
        elements: elementResults,
        metrics: {
          title: document.title,
          datasetTheme: root.dataset.theme ?? null,
          backgroundToken,
          inkToken,
          innerWidth,
          innerHeight,
        },
      };
    },
    { containers, elements, viewport, theme, tokens: themeTokens },
  );
}

async function captureSurface(page, combo, name, spec = {}) {
  const viewport = spec.viewport ?? combo.viewport;
  await settle(page);
  const dom = await inspectPage(page, {
    containers: spec.containers ?? [],
    elements: spec.elements ?? [],
    viewport,
    theme: combo.theme,
    themeTokens: THEME_TOKENS[combo.theme],
  });
  const checks = [];
  const label = `${combo.id}/${name}`;
  record(
    checks,
    "pageerror",
    combo.pageErrors.length === 0,
    { count: combo.pageErrors.length, messages: [...combo.pageErrors] },
    label,
  );
  record(checks, "no-horizontal-overflow", dom.overflow.ok, dom.overflow, label);
  record(checks, "viewport", dom.viewport.ok, dom.viewport, label);
  record(checks, "theme", dom.theme.ok, dom.theme, label);
  for (const container of dom.containers) {
    record(checks, container.id, container.ok, container, label);
  }
  for (const element of dom.elements) {
    record(checks, element.id, element.ok, element, label);
  }
  const extras = typeof spec.checks === "function" ? await spec.checks() : (spec.checks ?? []);
  for (const extra of extras) {
    record(checks, extra.id, extra.ok, extra.detail, label);
  }
  const screenshot = `screenshots/${combo.id}-${name}.png`;
  await page.screenshot({ path: join(outDir, screenshot), animations: "disabled" });
  const surface = {
    name,
    screenshot,
    viewport,
    theme: combo.theme,
    checks,
    metrics: { ...dom.metrics, ...(spec.metrics ?? {}) },
  };
  combo.surfaces.push(surface);
  log(`captured ${screenshot}`);
  return surface;
}

async function bootstrap(page, shared) {
  const label = "bootstrap";
  proof.bootstrap.owner = OWNER.username;
  proof.bootstrap.bot = BOT_NAME;
  proof.bootstrap.model = MODEL_NAME;
  await page.goto(shared.serve.setupUrl, { waitUntil: "domcontentloaded" });
  await waitVisible(page, 'input[name="identifier"]', "the first-run account form", 60_000);
  await page.locator('input[name="identifier"]').fill(OWNER.username);
  await page.locator('input[name="password"]').fill(OWNER.password);
  await page.locator('button[type="submit"]').first().click();
  try {
    await page.getByRole("button", { name: /custom endpoint/i }).click({ timeout: 90_000 });
    await waitVisible(page, 'input[name="base_url"]', "the Provider form", 60_000);
  } catch (error) {
    const alerts = await page
      .locator('[role="alert"], .form__error, .field__error')
      .allTextContents()
      .catch(() => []);
    throw new Error(
      `the Provider form did not open at ${page.url()}; alerts=${JSON.stringify(alerts)}; ` +
        firstLine(error),
    );
  }
  const me = await page.evaluate(async () => {
    const response = await fetch("/api/host/me", { credentials: "same-origin" });
    let json = null;
    try {
      json = await response.json();
    } catch {
      json = null;
    }
    return { status: response.status, id: json?.id ?? null };
  });
  record(
    proof.bootstrap.checks,
    "owner-registered",
    me.status === 200 && me.id !== null,
    me,
    label,
  );
  log("owner registered; the Provider form is open");

  await page.locator('input[name="base_url"]').fill(shared.mock.modelsUrl);
  await page.locator('input[name="api_key"]').fill("visual-matrix-key");
  await page.getByRole("button", { name: /fetch available models/i }).click();
  await waitVisible(
    page,
    `input[name="discover_${MODEL_NAME}"]`,
    "the discovered Model checkbox",
    30_000,
  );
  await page.locator(`input[name="discover_${MODEL_NAME}"]`).check();
  await page.locator('form.provider-connect button[type="submit"]').first().click();
  await waitHidden(page, "form.provider-connect", "the Provider form", 60_000);
  record(
    proof.bootstrap.checks,
    "provider-connected",
    true,
    { baseUrl: shared.mock.modelsUrl, model: MODEL_NAME },
    label,
  );
  log("Provider connected; creating the first Bot");

  await page.getByRole("button", { name: /^new$/i }).click();
  await page.getByRole("menuitem", { name: /new bot/i }).click();
  await waitVisible(page, 'input[name="bot_name"]', "the New Bot form", 30_000);
  await page.locator('input[name="bot_name"]').fill(BOT_NAME);
  await page.getByRole("button", { name: /create bot/i }).click();
  await waitVisible(page, ".chat__head .chat__name-text", "the first Bot's Chat", 60_000);
  await page
    .locator(".chat__head .chat__name-text")
    .filter({ hasText: BOT_NAME })
    .first()
    .waitFor({ timeout: 60_000 });
  await waitVisible(page, 'textarea[name="message"]', "the Chat composer", 60_000);
  const headerText = (await page.locator(".chat__head").innerText()).replace(/\s+/g, " ");
  record(
    proof.bootstrap.checks,
    "bot-created",
    headerText.includes(BOT_NAME),
    { bot: BOT_NAME, header: headerText.slice(0, 200) },
    label,
  );
  log("first Bot and Chat are open");
}

function newReport(combo) {
  return {
    id: combo.id,
    theme: combo.theme,
    viewport: combo.viewport,
    mobile: combo.mobile,
    surfaces: [],
    pageErrors: [],
  };
}

async function withEntryPage(browser, combo, report, name, run) {
  const context = await browser.newContext({
    viewport: combo.viewport,
    colorScheme: combo.theme,
    locale: "en-US",
  });
  const page = await context.newPage();
  page.setDefaultTimeout(60_000);
  page.on("pageerror", (error) => {
    report.pageErrors.push(String(error));
  });
  try {
    await run(page);
  } catch (error) {
    const detail = `${report.id}/${name}: ${error.message}`;
    report.error = `${name}: ${error.message}`;
    proof.failures.push(detail);
    log(`FAIL ${detail}`);
    try {
      const screenshot = `screenshots/${report.id}-${name}-error.png`;
      await page.screenshot({ path: join(outDir, screenshot), animations: "disabled" });
      report.errorScreenshot = screenshot;
    } catch {
      // The page may already be gone.
    }
    try {
      report.bodyText = (await page.locator("body").innerText({ timeout: 5_000 })).slice(0, 1500);
    } catch {
      // Best-effort diagnostic only.
    }
  } finally {
    await context.close().catch(() => {});
  }
}

// Setup only exists before the Owner registers, so the entry pair brackets the
// bootstrap: capture Setup on the fresh server, register the Owner, then capture
// Login in a cookie-less context. Both pages are otherwise unreachable in the
// signed-in matrix that follows.
async function captureSetupEntry(browser, combo, shared, report) {
  await withEntryPage(browser, combo, report, "setup", async (page) => {
    if (!shared.serve.setupUrl) throw new Error("the first serve did not print a Setup URL");
    await page.goto(shared.serve.setupUrl, { waitUntil: "domcontentloaded" });
    await waitVisible(page, ".auth__card", "the Setup card", 60_000);
    await waitVisible(page, 'input[name="identifier"]', "the first-run account form", 60_000);
    await page.locator(".auth__card h2").filter({ hasText: /set up/i }).waitFor({ timeout: 60_000 });
    await captureSurface(page, report, "setup", {
      containers: [".auth", ".auth__main", ".auth__card"],
      elements: [
        {
          id: "setup.title",
          selector: ".auth__card h2",
          textRegex: "set up",
          withinViewport: true,
        },
        { id: "setup.brand", selector: ".auth__head .brand", withinViewport: true },
        { id: "setup.locale", selector: ".auth__head .locale-switch", withinViewport: true },
        {
          id: "setup.identifier",
          selector: 'input[name="identifier"]',
          withinViewport: true,
        },
        { id: "setup.password", selector: 'input[name="password"]', withinViewport: true },
        {
          id: "setup.submit",
          selector: '.auth__card button[type="submit"]',
          withinViewport: true,
        },
      ],
      checks: [
        {
          id: "setup.path",
          ok: new URL(page.url()).pathname === "/setup",
          detail: { pathname: new URL(page.url()).pathname },
        },
      ],
    });
  });
}

async function captureLoginEntry(browser, combo, shared, report) {
  await withEntryPage(browser, combo, report, "login", async (page) => {
    await page.goto(`${shared.serve.origin}/login`, { waitUntil: "domcontentloaded" });
    await waitVisible(page, ".auth__card", "the Login card", 60_000);
    await waitVisible(page, 'input[name="identifier"]', "the sign-in form", 60_000);
    await page
      .locator(".auth__card h2")
      .filter({ hasText: /sign in/i })
      .waitFor({ timeout: 60_000 });
    await captureSurface(page, report, "login", {
      containers: [".auth", ".auth__main", ".auth__card"],
      elements: [
        {
          id: "login.title",
          selector: ".auth__card h2",
          textRegex: "sign in",
          withinViewport: true,
        },
        { id: "login.brand", selector: ".auth__head .brand", withinViewport: true },
        { id: "login.locale", selector: ".auth__head .locale-switch", withinViewport: true },
        {
          id: "login.identifier",
          selector: 'input[name="identifier"]',
          withinViewport: true,
        },
        { id: "login.password", selector: 'input[name="password"]', withinViewport: true },
        {
          id: "login.submit",
          selector: '.auth__card button[type="submit"]',
          withinViewport: true,
        },
      ],
      checks: [
        {
          id: "login.path",
          ok: new URL(page.url()).pathname === "/login",
          detail: { pathname: new URL(page.url()).pathname },
        },
      ],
    });
  });
}

async function bootstrapOwner(browser, shared) {
  if (!shared.serve.setupUrl) throw new Error("the first serve did not print a Setup URL");
  const combo = MATRIX[0];
  const context = await browser.newContext({
    viewport: combo.viewport,
    colorScheme: combo.theme,
    locale: "en-US",
  });
  const page = await context.newPage();
  page.setDefaultTimeout(60_000);
  const pageErrors = [];
  page.on("pageerror", (error) => {
    pageErrors.push(String(error));
  });
  try {
    await bootstrap(page, shared);
    record(
      proof.bootstrap.checks,
      "bootstrap.pageerrors",
      pageErrors.length === 0,
      { count: pageErrors.length, messages: pageErrors },
      "bootstrap",
    );
    shared.cookies = (await context.storageState()).cookies;
  } finally {
    await context.close().catch(() => {});
  }
}

async function runChat(page, combo, shared, alreadyOpen) {
  if (!alreadyOpen) {
    await page
      .locator("[data-bot-row]")
      .filter({ hasText: BOT_NAME })
      .first()
      .click();
    await waitVisible(
      page,
      ".chat__head .chat__name-text",
      "the Bot's Chat header",
      60_000,
    );
    await page
      .locator(".chat__head .chat__name-text")
      .filter({ hasText: BOT_NAME })
      .first()
      .waitFor({ timeout: 60_000 });
    await waitVisible(page, 'textarea[name="message"]', "the Chat composer", 60_000);
  }
  await settle(page);
  const message = `${SEARCH_QUERY} visual check for ${combo.id}.`;
  const release = shared.mock.holdFor(message);
  const stopButton = `.composer__pill button[aria-label="Stop ${BOT_NAME}"]`;
  let stopShown = false;
  try {
    const composer = page.locator('textarea[name="message"]');
    await composer.click();
    await composer.pressSequentially(message, { delay: 10 });
    await page.waitForFunction(
      (expected) => document.querySelector('textarea[name="message"]')?.value === expected,
      message,
      { timeout: 15_000 },
    );
    await page.locator('button[aria-label="Send Message"]').click();
    try {
      await waitVisible(page, stopButton, "the Chat Stop button", 60_000);
      await page.locator(".chat__head .chat__avatar .bav--working").waitFor({ timeout: 60_000 });
      await waitVisible(
        page,
        ".chat__live .activity__title",
        "the working Run's activity",
        60_000,
      );
      stopShown = true;
    } catch {
      stopShown = false;
    }
    await captureSurface(page, combo, "chat", {
      containers: [".app", ".main", ".chat", ".chat__head", ".composer"],
      elements: [
        { id: "chat.header-name", selector: ".chat__head .chat__name-text", textRegex: BOT_NAME },
        {
          id: "chat.avatar",
          selector: ".chat__head .chat__avatar .bav",
          withinViewport: true,
        },
        {
          id: "chat.avatar-working",
          selector: ".chat__head .chat__avatar .bav--working",
          withinViewport: true,
        },
        { id: "chat.status-stop", selector: stopButton, withinViewport: true },
        {
          id: "chat.no-duplicate-stop",
          selector: ".chat__live .chat__job-stop, .chat__live .chat__job-pipe",
          visibility: "hidden",
        },
        {
          id: "chat.activity",
          selector: ".chat__live .activity__title",
          withinViewport: true,
        },
        {
          id: "chat.message-sent",
          selector: ".chat__turn",
          textRegex: escapeRegExp(message),
        },
        {
          id: "chat.composer",
          selector: 'textarea[name="message"]',
          withinViewport: true,
        },
        {
          id: "chat.send-hidden-while-working",
          selector: 'button[aria-label="Send Message"]',
          visibility: "hidden",
        },
      ],
      checks: [
        {
          id: "chat.run-stop-visible",
          ok: stopShown,
          detail: stopShown
            ? "Stop, the working avatar, and the activity title were visible while the reply was held"
            : "the held Run did not show Stop, the working avatar, or activity in time",
        },
      ],
    });
  } finally {
    release();
  }
  const reply = `Visual matrix reply to: ${message}`;
  try {
    await page
      .locator(".chat__turn")
      .filter({ hasText: reply })
      .first()
      .waitFor({ timeout: 120_000 });
  } catch (error) {
    throw new Error(
      `the Chat reply never arrived: ${firstLine(error)}; ` +
        `text=${(await page.locator("body").innerText()).slice(-1200)}`,
    );
  }
  await waitHidden(page, stopButton, "the Chat Stop button after the reply", 60_000);
  if (combo.id === MATRIX[0].id) {
    record(
      proof.bootstrap.checks,
      "mock-model-reply",
      shared.mock.requests.length >= 1,
      { requests: shared.mock.requests.length },
      "bootstrap",
    );
  }
  log(`chat reply completed for ${combo.id}`);
}

async function returnToRoster(page, combo) {
  if (combo.mobile) {
    await page.locator(".chat__back").click();
    await waitVisible(page, "#bot-roster", "the roster", 30_000);
  }
  await page
    .locator("[data-bot-row]")
    .filter({ hasText: BOT_NAME })
    .first()
    .waitFor({ state: "visible", timeout: 30_000 });
}

async function runSearch(page, combo) {
  await waitVisible(page, "#bot-roster", "the roster before Search", 30_000);
  await page.locator(".roster__search").click();
  await waitVisible(page, ".dialog.search", "the Search dialog", 30_000);
  const field = page.locator('.dialog.search input[role="combobox"]');
  await field.waitFor({ state: "visible", timeout: 30_000 });
  await field.click();
  await field.pressSequentially(SEARCH_QUERY, { delay: 25 });
  await page.locator('.dialog.search [role="option"]').first().waitFor({ timeout: 60_000 });
  await page.locator(".dialog.search mark.search__mark").first().waitFor({ timeout: 30_000 });
  if (!combo.mobile) {
    await page.locator(".dialog.search .search__foot kbd").first().waitFor({ timeout: 30_000 });
  }
  const footerElements = combo.mobile
    ? [
        {
          id: "search.footer-keys",
          selector: ".dialog.search .search__foot kbd",
          visibility: "hidden",
        },
        {
          id: "search.footer",
          selector: ".dialog.search .search__foot",
          visibility: "hidden",
        },
      ]
    : [
        {
          id: "search.footer-keys",
          selector: ".dialog.search .search__foot kbd",
          minCount: 3,
          withinViewport: true,
        },
        {
          id: "search.footer",
          selector: ".dialog.search .search__foot",
          textRegex: "Open",
        },
      ];
  await captureSurface(page, combo, "search", {
    containers: [".app", ".dialog.search", ".search__body"],
    elements: [
      {
        id: "search.dialog",
        selector: '[role="dialog"][aria-label="Search"]',
        withinViewport: true,
      },
      {
        id: "search.field",
        selector: '.dialog.search input[role="combobox"]',
        value: SEARCH_QUERY,
        withinViewport: true,
      },
      {
        id: "search.results",
        selector: '.dialog.search [role="option"]',
        withinViewport: true,
      },
      {
        id: "search.highlight",
        selector: ".dialog.search mark.search__mark",
        textRegex: SEARCH_QUERY,
        withinViewport: true,
      },
      ...footerElements,
    ],
    checks: async () => {
      const counts = await page.evaluate(() => ({
        options: document.querySelectorAll('.dialog.search [role="option"]').length,
        marks: document.querySelectorAll(".dialog.search mark.search__mark").length,
        keys: document.querySelectorAll(".dialog.search .search__foot kbd").length,
        footerVisible: (() => {
          const foot = document.querySelector(".dialog.search .search__foot");
          return Boolean(foot && foot.getBoundingClientRect().height > 0);
        })(),
        groups: [...document.querySelectorAll(".dialog.search .search__group")].map((group) =>
          group.getAttribute("aria-label"),
        ),
      }));
      return [
        { id: "search.result-count", ok: counts.options >= 1, detail: counts },
        { id: "search.highlight-count", ok: counts.marks >= 1, detail: counts },
        { id: "search.kbd-count", ok: counts.keys >= 3, detail: counts },
        {
          id: "search.footer-visibility",
          ok: combo.mobile ? !counts.footerVisible : counts.footerVisible,
          detail: {
            ...counts,
            expectedVisible: !combo.mobile,
            note: combo.mobile
              ? "the phone hides the hardware-keyboard hint footer below 560px by design"
              : "the desktop footer shows the keyboard hints",
          },
        },
      ];
    },
  });
  await page.locator(".dialog.search").getByRole("button", { name: "Cancel", exact: true }).click();
  await waitHidden(page, ".dialog.search", "the Search dialog", 30_000);
}

async function openSettings(page) {
  await waitVisible(page, "#bot-roster", "the roster before Settings", 30_000);
  await page.getByRole("button", { name: /account menu for/i }).click();
  const item = page.getByRole("menuitem", { name: "Settings", exact: true });
  await item.waitFor({ state: "visible", timeout: 15_000 });
  await item.click();
  await waitVisible(page, ".dialog.settings", "the Settings dialog", 30_000);
  await waitVisible(page, ".settings__nav", "the Settings section list", 30_000);
}

async function captureSettings(page, combo) {
  const elements = [
    { id: "settings.nav", selector: ".settings__nav", withinViewport: true },
    {
      id: "settings.vault-row",
      selector: '.settings__item[data-section="vault"]',
      textRegex: "Vault",
      withinViewport: true,
    },
    {
      id: "settings.preferences-row",
      selector: '.settings__item[data-section="preferences"]',
      textRegex: "Preferences",
      withinViewport: true,
    },
  ];
  let containers;
  if (combo.mobile) {
    elements.push({
      id: "settings.mobile-section-list",
      selector: ".settings__item",
      minCount: 6,
      withinViewport: true,
    });
    elements.push({
      id: "settings.mobile-pane-hidden",
      selector: ".settings__pane",
      visibility: "hidden",
    });
    containers = [".app", ".dialog.settings", ".settings__body", ".settings__nav"];
  } else {
    await waitVisible(page, ".settings__heading", "the Preferences heading", 30_000);
    await page
      .locator(".settings__pane")
      .getByText("Theme", { exact: true })
      .first()
      .waitFor({ timeout: 30_000 });
    elements.push({
      id: "settings.pane",
      selector: ".settings__pane",
      textRegex: "Theme",
      withinViewport: true,
    });
    elements.push({
      id: "settings.heading",
      selector: ".settings__heading",
      textRegex: "Preferences",
      withinViewport: true,
    });
    // A fresh local Home is a solo Local Space whose navigation is one
    // untitled group; a multi-group Space adds its titled groups on top.
    elements.push({ id: "settings.groups", selector: ".settings__group", minCount: 1 });
    containers = [
      ".app",
      ".dialog.settings",
      ".settings__body",
      ".settings__nav",
      ".settings__pane",
    ];
  }
  await captureSurface(page, combo, "settings", { containers, elements });
}

// A phone's section pane replaces the navigation list; its fixed-head Back
// returns to the list. The desktop pane keeps the list beside the section.
async function openSettingsSection(page, combo, section) {
  const item = page.locator(`.settings__item[data-section="${section}"]`).first();
  if (!(await item.isVisible())) {
    if (!combo.mobile) throw new Error(`the Settings section ${section} is missing from the list`);
    await page.locator(".dialog.settings .settings__back").first().click();
    await waitVisible(page, ".settings__item", "the Settings section list", 30_000);
  }
  await page.locator(`.settings__item[data-section="${section}"]`).first().click();
}

async function captureSettingsModels(page, combo) {
  await openSettingsSection(page, combo, "models");
  await waitVisible(page, ".settings-models", "the Models pane", 30_000);
  await page
    .locator(".dialog.settings .settings__heading, .dialog.settings .dialog__title")
    .filter({ hasText: /^Models$/ })
    .first()
    .waitFor({ timeout: 30_000 });
  await page
    .locator(".settings-models .model-default-card")
    .waitFor({ state: "visible", timeout: 30_000 });
  // The connected Provider card arrives collapsed; open it so the model row is
  // on screen for the geometry/copy assertions and the screenshot.
  await page
    .locator(".settings-models [data-provider-toggle]")
    .first()
    .waitFor({ state: "visible", timeout: 60_000 });
  if ((await page.locator(".settings-models .model-row").count()) === 0) {
    await page.locator(".settings-models [data-provider-toggle]").first().click();
  }
  await page.locator(".settings-models .model-row").first().waitFor({ timeout: 30_000 });
  await captureSurface(page, combo, "settings-models", {
    containers: [".app", ".dialog.settings", ".settings__pane", ".settings-models"],
    elements: [
      {
        id: "settings-models.title",
        selector: ".dialog.settings .settings__heading, .dialog.settings .dialog__title",
        textRegex: "Models",
        withinViewport: true,
      },
      {
        id: "settings-models.default",
        selector: ".settings-models .model-default-card",
        withinViewport: true,
      },
      { id: "settings-models.provider", selector: ".settings-models .provider-card" },
      {
        id: "settings-models.model-row",
        selector: ".settings-models .model-row",
        textRegex: escapeRegExp(MODEL_NAME),
      },
    ],
    checks: async () => {
      // A fresh Local solo Space has no hosted deployment credit, so the Meter
      // is not on this screen. If a future environment does show it, the check
      // still pins the spent-of-grant reading instead of skipping silently.
      const credit = await page.evaluate(() => {
        const root = document.querySelector(".settings-models .model-credit");
        if (!root) return { present: false };
        const meter = root.querySelector('[role="progressbar"]');
        const line = (root.querySelector(".model-credit__line")?.textContent ?? "")
          .replace(/\s+/g, " ")
          .trim();
        return {
          present: true,
          line,
          hasMeter: Boolean(meter),
          meterClass: meter?.className ?? null,
          valueNow: meter?.getAttribute("aria-valuenow") ?? null,
          valueMax: meter?.getAttribute("aria-valuemax") ?? null,
          valueText: meter?.getAttribute("aria-valuetext") ?? null,
        };
      });
      if (!credit.present) return [];
      const valueText = credit.valueText ?? "";
      return [
        {
          id: "settings-models.credit",
          ok:
            credit.hasMeter &&
            credit.meterClass?.includes("model-credit__meter") === true &&
            /spent of/.test(valueText) &&
            /remaining/.test(credit.line) &&
            /spent of/.test(credit.line) &&
            credit.valueNow !== null &&
            credit.valueMax !== null,
          detail: credit,
        },
      ];
    },
  });
}

async function captureAccountPhone(page, combo) {
  await openSettingsSection(page, combo, "account");
  await waitVisible(page, ".settings-account", "the Account pane", 30_000);
  const opener = page.locator("[data-phone-connect-open]").first();
  await opener.waitFor({ state: "visible", timeout: 30_000 });
  await opener.click();
  await waitVisible(page, ".phone-connect-page", "the Connect phone subview", 30_000);
  await page
    .locator(".phone-connect__qr svg.invite__qr")
    .waitFor({ state: "visible", timeout: 60_000 });
  const surface = await captureSurface(page, combo, "account-phone", {
    containers: [".app", ".dialog.settings", ".settings__pane", ".phone-connect-page"],
    elements: [
      { id: "account-phone.subview", selector: ".phone-connect-page", withinViewport: true },
      {
        id: "account-phone.qr",
        selector: ".phone-connect__qr",
        withinViewport: true,
      },
      {
        id: "account-phone.back",
        selector: ".dialog.settings .settings__back",
        withinViewport: true,
      },
    ],
    checks: async () => {
      const state = await page.evaluate(() => {
        const account = document.querySelector(".settings-account");
        const subview = document.querySelector(".phone-connect-page");
        const qr = document.querySelector(".phone-connect__qr");
        const qrSvg = qr?.querySelector("svg.invite__qr") ?? null;
        const qrRect = qrSvg?.getBoundingClientRect() ?? null;
        const dialogs = document.querySelectorAll('[role="dialog"]');
        const layers = document.querySelectorAll(".dialog-layer");
        return {
          dialogs: dialogs.length,
          dialogLayers: layers.length,
          accountVisible: Boolean(account && account.getBoundingClientRect().height > 0),
          subviewVisible: Boolean(
            subview &&
              subview.getBoundingClientRect().width > 0 &&
              subview.getBoundingClientRect().height > 0,
          ),
          qrDrawn: Boolean(
            qrRect &&
              qrRect.width > 0 &&
              qrRect.height > 0 &&
              qrSvg?.getAttribute("aria-label") === "Connection QR code",
          ),
        };
      });
      return [
        {
          id: "account-phone.single-dialog",
          ok: state.dialogs === 1 && state.dialogLayers === 1,
          detail: state,
        },
        {
          id: "account-phone.in-place",
          ok: state.subviewVisible && !state.accountVisible,
          detail: state,
        },
        {
          id: "account-phone.qr-drawn",
          ok: state.qrDrawn,
          detail: state,
        },
      ];
    },
  });
  await page.locator(".dialog.settings .settings__back").first().click();
  await page.locator(".settings-account").waitFor({ state: "visible", timeout: 30_000 });
  await page.waitForFunction(
    () => {
      const account = document.querySelector(".settings-account");
      const opener = document.querySelector("[data-phone-connect-open]");
      return (
        document.querySelector(".phone-connect-page") === null &&
        account !== null &&
        opener !== null &&
        document.activeElement === opener
      );
    },
    null,
    { timeout: 30_000 },
  );
  const afterBack = await page.evaluate(() => {
    const account = document.querySelector(".settings-account");
    const opener = document.querySelector("[data-phone-connect-open]");
    return {
      dialogs: document.querySelectorAll('[role="dialog"]').length,
      dialogLayers: document.querySelectorAll(".dialog-layer").length,
      accountVisible: Boolean(account && account.getBoundingClientRect().height > 0),
      subviewGone: document.querySelector(".phone-connect-page") === null,
      openerVisible: Boolean(opener && opener.getBoundingClientRect().height > 0),
      focusOnOpener: opener !== null && document.activeElement === opener,
    };
  });
  record(
    surface.checks,
    "account-phone.back-returns",
    afterBack.dialogs === 1 &&
      afterBack.dialogLayers === 1 &&
      afterBack.accountVisible &&
      afterBack.subviewGone &&
      afterBack.openerVisible &&
      afterBack.focusOnOpener,
    afterBack,
    `${combo.id}/account-phone`,
  );
}

async function captureVault(page, combo) {
  await openSettingsSection(page, combo, "vault");
  await waitVisible(page, ".vault-list-pane", "the Vault list", 30_000);
  await page.waitForFunction(
    () => {
      const pane = document.querySelector(".vault-list-pane");
      return Boolean(
        pane &&
          (pane.querySelector("[data-vault-entry]") || pane.querySelector(".vault-empty")),
      );
    },
    null,
    { timeout: 60_000 },
  );
  if ((await page.locator("[data-vault-entry]").count()) === 0) {
    log(`no Vault credential yet; adding one for ${combo.id}`);
    await page.getByRole("button", { name: /add credential/i }).click();
    await page.getByRole("menuitem", { name: "Environment secret" }).click();
    await waitVisible(page, "#vault-create-label", "the Vault create form", 30_000);
    await page.locator("#vault-create-label").fill(VAULT_LABEL);
    await page.locator("#vault-create-hint").fill("Used by the release visual matrix");
    await waitVisible(
      page,
      'input[name="vault-create-field-value"]',
      "the Vault secret field",
      30_000,
    );
    await page.locator('input[name="vault-create-field-value"]').fill("sk-visual-matrix-secret");
    await page.getByRole("button", { name: /add credential/i }).click();
    await page
      .locator("[data-vault-entry]")
      .filter({ hasText: VAULT_LABEL })
      .first()
      .waitFor({ timeout: 60_000 });
  }
  await page
    .locator("[data-vault-entry]")
    .filter({ hasText: VAULT_LABEL })
    .first()
    .waitFor({ state: "visible", timeout: 30_000 });
  await captureSurface(page, combo, "vault", {
    containers: [
      ".app",
      ".dialog.settings",
      ".settings__pane",
      ".vault-list-pane",
      ".vault-rows",
    ],
    elements: [
      {
        id: "vault.entry",
        selector: "[data-vault-entry]",
        textRegex: VAULT_LABEL,
        withinViewport: true,
      },
      {
        id: "vault.entry-label",
        selector: ".vault-entry__label",
        textRegex: VAULT_LABEL,
        withinViewport: true,
      },
      {
        id: "vault.add",
        selector: 'button[aria-label="Add credential"]',
        withinViewport: true,
      },
      { id: "vault.filters", selector: ".vault-groups", withinViewport: true },
      { id: "vault.rows", selector: ".vault-rows", withinViewport: true },
    ],
  });
}

async function closeSettings(page) {
  await page.getByRole("button", { name: /close settings/i }).click();
  await waitHidden(page, ".dialog.settings", "the Settings dialog", 30_000);
}

async function openPlugins(page) {
  await waitVisible(page, "#bot-roster", "the roster before Plugins", 30_000);
  await page.locator(".roster__apps").click();
  const item = page.locator('[data-workspace-item="plugins"]');
  await item.waitFor({ state: "visible", timeout: 15_000 });
  await item.click();
  await waitVisible(page, ".dialog.library-frame", "the Plugins dialog", 30_000);
  await page.locator(".dialog.library-frame [data-browse-name]").first().waitFor({
    timeout: 90_000,
  });
}

async function runPlugins(page, combo) {
  await openPlugins(page);
  if (!combo.mobile) {
    await page.locator("[data-plugins-resize]").click();
    await page.locator(".dialog--expanded").waitFor({ state: "visible", timeout: 15_000 });
  }
  const elements = [
    {
      id: "plugins.dialog",
      selector: '[role="dialog"][aria-label="Plugins"]',
      withinViewport: true,
    },
    {
      id: "plugins.heading",
      selector: ".library__head h1",
      textRegex: "Plugins",
      withinViewport: true,
    },
    {
      id: "plugins.discover",
      selector: ".browse__section-head h2",
      textRegex: "Discover",
      withinViewport: true,
    },
    {
      id: "plugins.entry",
      selector: "[data-browse-name]",
      withinViewport: true,
    },
    { id: "plugins.row", selector: ".browse__item", minCount: 1 },
    { id: "plugins.search", selector: ".browse__search", withinViewport: true },
  ];
  if (combo.mobile) {
    elements.push({
      id: "plugins.mobile-expand-hidden",
      selector: "[data-plugins-resize]",
      visibility: "hidden",
    });
  } else {
    elements.push({
      id: "plugins.expanded",
      selector: ".dialog--expanded",
      withinViewport: true,
    });
    elements.push({
      id: "plugins.expand-control",
      selector: '[data-plugins-resize][aria-expanded="true"]',
      withinViewport: true,
    });
  }
  await captureSurface(page, combo, "plugins", {
    containers: [
      ".app",
      ".dialog.library-frame",
      ".library-scroll",
    ],
    elements,
    checks: async () => {
      const state = await page.evaluate(() => {
        const isVisible = (element) => {
          if (!(element instanceof HTMLElement)) return false;
          const rect = element.getBoundingClientRect();
          if (rect.width <= 0 || rect.height <= 0) return false;
          const style = getComputedStyle(element);
          return style.display !== "none" && style.visibility !== "hidden";
        };
        const close = [...document.querySelectorAll("[data-plugins-close]")];
        const back = [...document.querySelectorAll("[data-plugins-back]")];
        return {
          entries: document.querySelectorAll("[data-browse-name]").length,
          expanded: document.querySelectorAll(".dialog--expanded").length > 0,
          resizeControls: document.querySelectorAll("[data-plugins-resize]").length,
          backCount: back.length,
          visibleBackCount: back.filter(isVisible).length,
          closeCount: close.length,
          visibleCloseCount: close.filter(isVisible).length,
        };
      });
      return [
        {
          id: "plugins.entry-count",
          ok: state.entries >= 1,
          detail: state,
        },
        {
          id: "plugins.expanded-state",
          ok: combo.mobile ? !state.expanded : state.expanded,
          detail: { ...state, expectedExpanded: !combo.mobile },
        },
        {
          id: "plugins.root-no-back",
          ok: state.backCount === 0 && state.visibleBackCount === 0,
          detail: state,
        },
        {
          id: "plugins.single-close",
          ok: state.closeCount === 1 && state.visibleCloseCount === 1,
          detail: state,
        },
      ];
    },
  });
  await page.locator("[data-plugins-close]").click();
  await waitHidden(page, ".dialog.library-frame", "the Plugins dialog", 30_000);
}

async function openBoardsAndEnsureTask(page, combo) {
  await waitVisible(page, "#bot-roster", "the roster before Boards", 30_000);
  await page.locator(".roster__apps").click();
  const item = page.locator('[data-workspace-item="boards"]');
  await item.waitFor({ state: "visible", timeout: 15_000 });
  await item.click();
  await waitVisible(page, "section.boards-page", "the Boards surface", 30_000);
  await page.waitForFunction(
    (name) => {
      const label = `Open ${name}`;
      if (
        [...document.querySelectorAll("button[aria-label]")].some(
          (button) => button.getAttribute("aria-label") === label,
        )
      ) {
        return true;
      }
      const section = document.querySelector("section.boards-page");
      return Boolean(section && section.querySelector(".boards-page__empty .empty-state"));
    },
    BOARD_NAME,
    { timeout: 60_000 },
  );
  const openBoard = page.getByRole("button", { name: `Open ${BOARD_NAME}` });
  if ((await openBoard.count()) > 0) {
    await openBoard.first().click();
  } else {
    log(`creating the Board ${BOARD_NAME} for ${combo.id}`);
    await page.getByRole("button", { name: "New Board" }).first().click();
    await waitVisible(page, 'input[name="board_name"]', "the New Board form", 30_000);
    await page.locator('input[name="board_name"]').fill(BOARD_NAME);
    await page
      .locator('input[name="board_description"]')
      .fill("Tracks the visual acceptance matrix release checks.");
    await page.getByRole("button", { name: "Create Board" }).click();
    await waitHidden(page, ".dialog.board-form", "the New Board form", 60_000);
  }
  await waitVisible(page, "section.board-view", "the Board view", 60_000);
  await page.waitForFunction(
    () => {
      const view = document.querySelector("section.board-view");
      if (!view) return false;
      if (view.querySelector("[data-task]")) return true;
      return [...view.querySelectorAll("button")].some(
        (button) => button.textContent?.trim() === "New Task",
      );
    },
    null,
    { timeout: 60_000 },
  );
  if ((await page.locator("[data-task]").count()) === 0) {
    log(`creating the Task ${TASK_TITLE} for ${combo.id}`);
    await page.getByRole("button", { name: "New Task" }).first().click();
    await waitVisible(page, 'textarea[name="task_text"]', "the New Task form", 30_000);
    await page.locator('textarea[name="task_text"]').fill(TASK_TITLE);
    await page.locator('input[name="task_tags"]').fill("release, visual");
    await page.getByRole("button", { name: "Create Task" }).click();
    await waitHidden(page, "textarea[name=\"task_text\"]", "the New Task form", 60_000);
  }
  await page.locator("[data-task]").filter({ hasText: TASK_TITLE }).first().waitFor({
    timeout: 60_000,
  });
  await waitVisible(page, ".board-lanes", "the Board lanes", 30_000);
  await waitVisible(page, ".board-lanes__card", "the Task card", 30_000);
}

async function laneLayout(page) {
  return page.evaluate(() => {
    const lanes = document.querySelector(".board-lanes");
    const grid = document.querySelector(".board-lanes__lanes");
    const cards = [...document.querySelectorAll(".board-lanes__card")];
    if (!lanes || !grid || cards.length === 0) {
      return { ok: false, reason: "missing Board lanes or cards" };
    }
    const laneRect = lanes.getBoundingClientRect();
    const gridRect = grid.getBoundingClientRect();
    const gridStyle = getComputedStyle(grid);
    const tracks = gridStyle.gridTemplateColumns.split(" ").filter(Boolean);
    const cardDisplay = getComputedStyle(cards[0]).display;
    const containerWidth = Math.round(lanes.clientWidth);
    const stacked = lanes.clientWidth < 880;
    // A sparse Board (only "To start" Tasks) lays its lanes out as one column
    // even when the container is wide, so that case also expects one track.
    const sparse = lanes.classList.contains("board-lanes--sparse");
    const expectedTracks = stacked || sparse ? 1 : 4;
    const expectedDisplay = stacked ? "grid" : "flex";
    const cardsInside = cards.every((card) => {
      const rect = card.getBoundingClientRect();
      return (
        rect.width > 0 && rect.left >= laneRect.left - 1 && rect.right <= laneRect.right + 1
      );
    });
    const cardsInsideGrid = cards.every((card) => {
      const rect = card.getBoundingClientRect();
      return rect.left >= gridRect.left - 1 && rect.right <= gridRect.right + 1;
    });
    const gridFits = grid.scrollWidth <= grid.clientWidth + 1;
    const lanesFit = lanes.scrollWidth <= lanes.clientWidth + 1;
    const ok =
      tracks.length === expectedTracks &&
      cardDisplay === expectedDisplay &&
      cardsInside &&
      cardsInsideGrid &&
      gridFits &&
      lanesFit;
    return {
      ok,
      containerWidth,
      stacked,
      sparse,
      tracks: tracks.length,
      expectedTracks,
      gridTemplateColumns: gridStyle.gridTemplateColumns,
      cardDisplay,
      expectedDisplay,
      cards: cards.length,
      cardsInside,
      cardsInsideGrid,
      gridFits,
      lanesFit,
      laneLeft: Math.round(laneRect.left),
      laneRight: Math.round(laneRect.right),
    };
  });
}

async function filterToggleGeometry(page) {
  return page.evaluate(() => {
    const button = document.querySelector(
      ".board-view__bar-actions .board-lanes__filter-toggle",
    );
    const icon = button?.querySelector("svg") ?? null;
    if (!button || !icon) return { ok: false, reason: "missing the Filter toggle or its icon" };
    const round = (value) => Math.round(value * 100) / 100;
    const buttonRect = button.getBoundingClientRect();
    const iconRect = icon.getBoundingClientRect();
    const buttonCenterX = buttonRect.left + buttonRect.width / 2;
    const iconCenterX = iconRect.left + iconRect.width / 2;
    const deltaX = Math.abs(buttonCenterX - iconCenterX);
    return {
      ok:
        buttonRect.width > 0 &&
        buttonRect.height > 0 &&
        iconRect.width > 0 &&
        iconRect.height > 0 &&
        deltaX <= 2,
      deltaX: round(deltaX),
      buttonCenterX: round(buttonCenterX),
      iconCenterX: round(iconCenterX),
      button: {
        x: round(buttonRect.x),
        y: round(buttonRect.y),
        width: round(buttonRect.width),
        height: round(buttonRect.height),
      },
      icon: {
        x: round(iconRect.x),
        y: round(iconRect.y),
        width: round(iconRect.width),
        height: round(iconRect.height),
      },
    };
  });
}

async function dockedGeometry(page) {
  return page.evaluate(() => {
    const docked = document.querySelector(".board-view--docked");
    const main = document.querySelector(".board-view__mainpane");
    const detail = document.querySelector(".board-view__detailpane");
    const thread = document.querySelector(".board-thread");
    const lanes = document.querySelector(".board-lanes");
    if (!docked || !main || !detail || !thread || !lanes) {
      return { ok: false, reason: "missing docked Board panes" };
    }
    const round = (value) => Math.round(value * 10) / 10;
    const rectOf = (element) => {
      const rect = element.getBoundingClientRect();
      return {
        x: round(rect.x),
        y: round(rect.y),
        width: round(rect.width),
        height: round(rect.height),
        right: round(rect.right),
        bottom: round(rect.bottom),
      };
    };
    const innerWidth = window.innerWidth;
    const mainRect = main.getBoundingClientRect();
    const detailRect = detail.getBoundingClientRect();
    const threadRect = thread.getBoundingClientRect();
    const lanesRect = lanes.getBoundingClientRect();
    const row = getComputedStyle(docked).flexDirection === "row";
    const sideBySide =
      mainRect.right <= detailRect.left + 1 &&
      mainRect.left >= -1 &&
      detailRect.right <= innerWidth + 1 &&
      mainRect.width > 200 &&
      detailRect.width > 200;
    const threadFitsDetail =
      threadRect.left >= detailRect.left - 1 &&
      threadRect.right <= detailRect.right + 1 &&
      threadRect.width > 200;
    const lanesFitMain =
      lanesRect.left >= mainRect.left - 1 && lanesRect.right <= mainRect.right + 1;
    return {
      ok: row && sideBySide && threadFitsDetail && lanesFitMain && innerWidth > 900,
      innerWidth,
      above900: innerWidth > 900,
      row,
      sideBySide,
      threadFitsDetail,
      lanesFitMain,
      main: rectOf(main),
      detail: rectOf(detail),
      thread: rectOf(thread),
      lanes: rectOf(lanes),
    };
  });
}

async function runBoards(page, combo) {
  await openBoardsAndEnsureTask(page, combo);
  const baseElements = [
    {
      id: "boards.view",
      selector: `section.board-view[aria-label="${BOARD_NAME}"]`,
      withinViewport: true,
    },
    {
      id: "boards.title",
      selector: ".board-view .page__titles h1",
      textRegex: BOARD_NAME,
      withinViewport: true,
    },
    {
      id: "boards.task",
      selector: "[data-task]",
      textRegex: TASK_TITLE,
      withinViewport: true,
    },
    {
      id: "boards.task-name",
      selector: ".board-lanes__card-name",
      textRegex: TASK_TITLE,
      withinViewport: true,
    },
    {
      id: "boards.new-task",
      selector: ".board-view__bar-actions",
      textRegex: "New Task",
      withinViewport: true,
    },
    { id: "boards.lanes", selector: ".board-lanes", withinViewport: true },
    { id: "boards.lanes-grid", selector: ".board-lanes__lanes", withinViewport: true },
  ];
  const baseContainers = [
    ".app",
    ".boards-page",
    ".board-view__mainpane",
    ".board-lanes",
    ".board-lanes__lanes",
  ];
  await captureSurface(page, combo, "boards", {
    containers: baseContainers,
    elements: baseElements,
    checks: async () => {
      const lanes = await laneLayout(page);
      const checks = [{ id: "boards.lanes-container-consistency", ok: lanes.ok, detail: lanes }];
      if (combo.mobile) {
        // A phone shrinks the Filter chip to its 40px round icon button; its
        // funnel has to sit on the button's centre, not against the left edge.
        const filter = await filterToggleGeometry(page);
        checks.push({ id: "boards.filter-icon-centered", ok: filter.ok, detail: filter });
      }
      return checks;
    },
  });

  if (combo.mobile) {
    await page.locator("[data-task]").filter({ hasText: TASK_TITLE }).first().click();
    await waitVisible(page, ".board-thread", "the Task Thread", 60_000);
    await waitVisible(page, 'textarea[name="board_reply"]', "the Thread composer", 60_000);
    await page.locator(".board-thread h1").filter({ hasText: TASK_TITLE }).waitFor({
      timeout: 60_000,
    });
    await waitHidden(page, ".board-view__mainpane", "the Board lanes on a phone", 30_000);
    await captureSurface(page, combo, "board-thread", {
      containers: [
        ".app",
        ".boards-page",
        ".board-view__detailpane",
        ".board-thread",
        ".board-thread__body",
      ],
      elements: [
        {
          id: "thread.view",
          selector: ".board-thread",
          textRegex: TASK_TITLE,
          withinViewport: true,
        },
        {
          id: "thread.title",
          selector: ".board-thread h1",
          textRegex: TASK_TITLE,
          withinViewport: true,
        },
        {
          id: "thread.back",
          selector: ".board-thread .page__back",
          withinViewport: true,
        },
        {
          id: "thread.composer",
          selector: ".board-thread__composer",
          withinViewport: true,
        },
        {
          id: "thread.input",
          selector: 'textarea[name="board_reply"]',
          withinViewport: true,
        },
        { id: "thread.send", selector: ".board-thread__send", withinViewport: true },
        {
          id: "thread.not-docked",
          selector: ".board-view--docked",
          visibility: "hidden",
        },
        {
          id: "thread.detail-not-docked",
          selector: ".board-view__detailpane--docked",
          visibility: "hidden",
        },
        {
          id: "thread.mainpane-hidden",
          selector: ".board-view__mainpane",
          visibility: "hidden",
        },
      ],
      checks: async () => {
        const geometry = await page.evaluate(() => {
          const detail = document.querySelector(".board-view__detailpane");
          if (!detail) return { ok: false, reason: "missing Thread pane" };
          const rect = detail.getBoundingClientRect();
          return {
            ok: rect.width >= window.innerWidth * 0.95 && rect.left >= -1 && rect.right <= window.innerWidth + 1,
            innerWidth: window.innerWidth,
            paneWidth: Math.round(rect.width),
          };
        });
        return [{ id: "thread.full-width-pane", ok: geometry.ok, detail: geometry }];
      },
    });
    return;
  }

  await page.locator("[data-task]").filter({ hasText: TASK_TITLE }).first().click();
  await waitVisible(page, ".board-view--docked", "the docked Board layout", 60_000);
  await waitVisible(page, ".board-view__detailpane--docked", "the docked Thread pane", 60_000);
  await waitVisible(page, ".board-thread", "the docked Task Thread", 60_000);
  await waitVisible(page, 'textarea[name="board_reply"]', "the Thread composer", 60_000);
  await page.locator(".board-thread h1").filter({ hasText: TASK_TITLE }).waitFor({
    timeout: 60_000,
  });
  const dockedElements = [
    { id: "boards.docked", selector: ".board-view--docked", withinViewport: true },
    {
      id: "boards.docked-pane",
      selector: ".board-view__detailpane--docked",
      withinViewport: true,
    },
    { id: "boards.shell-docked", selector: ".app--board-docked" },
    { id: "boards.roster-hidden", selector: "#bot-roster", visibility: "hidden" },
    {
      id: "boards.thread",
      selector: ".board-thread",
      textRegex: TASK_TITLE,
      withinViewport: true,
    },
    {
      id: "boards.thread-title",
      selector: ".board-thread h1",
      textRegex: TASK_TITLE,
      withinViewport: true,
    },
    {
      id: "boards.thread-composer",
      selector: ".board-thread__composer",
      withinViewport: true,
    },
    {
      id: "boards.thread-input",
      selector: 'textarea[name="board_reply"]',
      withinViewport: true,
    },
    {
      id: "boards.task",
      selector: "[data-task]",
      textRegex: TASK_TITLE,
      withinViewport: true,
    },
    { id: "boards.lanes", selector: ".board-lanes", withinViewport: true },
  ];
  const dockedContainers = [
    ".app",
    ".boards-page",
    ".board-view__mainpane",
    ".board-lanes",
    ".board-lanes__lanes",
    ".board-view__detailpane",
    ".board-thread__body",
  ];
  await captureSurface(page, combo, "boards-docked", {
    containers: dockedContainers,
    elements: dockedElements,
    checks: async () => {
      const lanes = await laneLayout(page);
      const geometry = await dockedGeometry(page);
      return [
        { id: "boards.lanes-container-consistency", ok: lanes.ok, detail: lanes },
        { id: "boards.docked-layout", ok: geometry.ok, detail: geometry },
      ];
    },
  });

  // The dock opens at 1280px (shell.css hides the roster and BoardView turns
  // the Thread pane into a docked column). At that boundary the Board's own
  // container is just under 880px, so the lanes must switch to one stacked
  // column instead of tearing into four squeezed columns.
  const boundary = { width: 1280, height: 900 };
  await page.setViewportSize(boundary);
  await page.waitForFunction(
    () => {
      const lanes = document.querySelector(".board-lanes");
      const grid = document.querySelector(".board-lanes__lanes");
      const card = document.querySelector(".board-lanes__card");
      const docked = document.querySelector(".board-view--docked");
      if (!lanes || !grid || !card || !docked) return false;
      if (Math.abs(window.innerWidth - 1280) > 1) return false;
      const tracks = getComputedStyle(grid).gridTemplateColumns.split(" ").filter(Boolean).length;
      const display = getComputedStyle(card).display;
      return lanes.clientWidth < 880
        ? tracks === 1 && display === "grid"
        : tracks === 4 && display === "flex";
    },
    null,
    { timeout: 15_000 },
  );
  const boundarySurface = await captureSurface(page, combo, "boards-docked-1280", {
    viewport: boundary,
    containers: dockedContainers,
    elements: dockedElements,
    checks: async () => {
      const lanes = await laneLayout(page);
      const geometry = await dockedGeometry(page);
      return [
        { id: "boards.lanes-container-consistency", ok: lanes.ok, detail: lanes },
        { id: "boards.docked-layout", ok: geometry.ok, detail: geometry },
        {
          id: "boards.docked-at-1280",
          ok:
            geometry.ok &&
            geometry.innerWidth === 1280 &&
            lanes.stacked &&
            lanes.tracks === 1 &&
            lanes.cardDisplay === "grid" &&
            lanes.ok,
          detail: {
            innerWidth: geometry.innerWidth,
            containerWidth: lanes.containerWidth,
            tracks: lanes.tracks,
            cardDisplay: lanes.cardDisplay,
            stacked: lanes.stacked,
          },
        },
      ];
    },
  });
  // One pixel below the new breakpoint the dock must let go: the roster comes
  // back, the lanes leave the open Task, and the Thread fills the page.
  await page.setViewportSize({ width: 1279, height: 900 });
  await page.waitForFunction(
    () =>
      Math.abs(window.innerWidth - 1279) <= 1 &&
      !document.querySelector(".board-view--docked"),
    null,
    { timeout: 15_000 },
  );
  const belowBoundary = await page.evaluate(() => {
    const isVisible = (element) => {
      if (!(element instanceof HTMLElement)) return false;
      const rect = element.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) return false;
      const style = getComputedStyle(element);
      return style.display !== "none" && style.visibility !== "hidden";
    };
    const docked = document.querySelector(".board-view--docked");
    const roster = document.querySelector("#bot-roster");
    const detail = document.querySelector(".board-view__detailpane");
    const lanes = document.querySelector(".board-lanes");
    const boardView = document.querySelector(".board-view");
    const detailWidth = detail ? Math.round(detail.getBoundingClientRect().width) : null;
    const boardViewWidth = boardView ? Math.round(boardView.getBoundingClientRect().width) : null;
    return {
      ok:
        window.innerWidth === 1279 &&
        docked === null &&
        isVisible(roster) &&
        isVisible(detail) &&
        !isVisible(lanes) &&
        detailWidth !== null &&
        boardViewWidth !== null &&
        detailWidth >= boardViewWidth * 0.95,
      innerWidth: window.innerWidth,
      docked: Boolean(docked),
      rosterVisible: isVisible(roster),
      detailVisible: isVisible(detail),
      detailWidth,
      boardViewWidth,
      lanesVisible: isVisible(lanes),
    };
  });
  record(
    boundarySurface.checks,
    "boards.docked-below-1280",
    belowBoundary.ok,
    belowBoundary,
    `${combo.id}/boards-docked-1280`,
  );
  await page.setViewportSize(combo.viewport);
}

async function runCombo(browser, combo, shared) {
  const report = newReport(combo);
  proof.matrix.push(report);
  const bag = {
    id: combo.id,
    theme: combo.theme,
    viewport: combo.viewport,
    mobile: combo.mobile,
    surfaces: report.surfaces,
    pageErrors: report.pageErrors,
  };
  const context = await browser.newContext({
    viewport: combo.viewport,
    colorScheme: combo.theme,
    locale: "en-US",
    storageState: { cookies: shared.cookies ?? [], origins: [] },
  });
  const page = await context.newPage();
  page.setDefaultTimeout(60_000);
  page.on("pageerror", (error) => {
    report.pageErrors.push(String(error));
  });
  let step = "open";
  try {
    await page.goto(shared.serve.origin, { waitUntil: "domcontentloaded" });
    await waitVisible(page, "#bot-roster", "the roster", 60_000);
    await page
      .locator("[data-bot-row]")
      .filter({ hasText: BOT_NAME })
      .first()
      .waitFor({ timeout: 90_000 });
    step = "chat";
    await runChat(page, bag, shared, false);
    await returnToRoster(page, bag);
    step = "search";
    await runSearch(page, bag);
    step = "settings";
    await openSettings(page);
    await captureSettings(page, bag);
    step = "settings-models";
    await captureSettingsModels(page, bag);
    step = "account-phone";
    await captureAccountPhone(page, bag);
    step = "vault";
    await captureVault(page, bag);
    await closeSettings(page);
    step = "plugins";
    await runPlugins(page, bag);
    step = "boards";
    await runBoards(page, bag);
  } catch (error) {
    const detail = `${combo.id}/${step}: ${error.message}`;
    report.error = `${step}: ${error.message}`;
    proof.failures.push(detail);
    log(`FAIL ${detail}`);
    try {
      const screenshot = `screenshots/${combo.id}-${step}-error.png`;
      await page.screenshot({ path: join(outDir, screenshot), animations: "disabled" });
      report.errorScreenshot = screenshot;
    } catch {
      // The page may already be gone.
    }
    try {
      report.bodyText = (await page.locator("body").innerText({ timeout: 5_000 })).slice(0, 1500);
    } catch {
      // Best-effort diagnostic only.
    }
  } finally {
    await context.close().catch(() => {});
  }
}

function createProof(options) {
  return {
    script: "scripts/e2e/visual.mjs",
    purpose: "Frontend UI systematization visual acceptance matrix",
    ok: false,
    startedAt: new Date().toISOString(),
    finishedAt: null,
    environment: {
      node: process.version,
      platform: `${process.platform} ${process.arch}`,
      repository,
      binary: resolve(options.binary),
      binaryVersion: null,
      ui: resolve(options.ui),
      chromium: options.chromium || "(Playwright managed)",
      browser: null,
      nehaHome: "(ephemeral, removed)",
    },
    matrixDesign: EXPECTED_MATRIX.map((combo) => ({
      id: combo.id,
      theme: combo.theme,
      viewport: combo.viewport,
      surfaces: [...combo.surfaces],
    })),
    bootstrap: { checks: [] },
    matrix: [],
    failures: [],
    totals: {},
  };
}

// Validates the recorded run against the fixed acceptance design, not against
// whatever the loop happened to execute: every combination must be present
// once, in order, with its exact surface list (names, count, order), exact
// theme/viewport, and the expected screenshot file on disk.
function validateMatrixShape() {
  const problems = [];
  const expectedIds = EXPECTED_MATRIX.map((combo) => combo.id);
  const actualIds = proof.matrix.map((combo) => combo.id);
  const comboOrderOk =
    actualIds.length === expectedIds.length &&
    actualIds.every((id, index) => id === expectedIds[index]);
  if (!comboOrderOk) {
    problems.push(
      `combinations [${actualIds.join(", ")}] do not equal the required [${expectedIds.join(", ")}]`,
    );
  }
  const unexpectedIds = actualIds.filter((id) => !expectedIds.includes(id));
  if (unexpectedIds.length > 0) {
    problems.push(`unexpected combinations: ${[...new Set(unexpectedIds)].join(", ")}`);
  }
  const surfacesReport = {};
  const seen = new Set();
  for (const expected of EXPECTED_MATRIX) {
    const matches = proof.matrix.filter((combo) => combo.id === expected.id);
    const combo = matches[0];
    if (matches.length !== 1) {
      problems.push(
        `combination ${expected.id} ran ${matches.length} time(s); expected exactly 1`,
      );
    }
    if (!combo) {
      surfacesReport[expected.id] = { expected: expected.surfaces, actual: [], ok: false };
      continue;
    }
    if (
      combo.theme !== expected.theme ||
      combo.viewport?.width !== expected.viewport.width ||
      combo.viewport?.height !== expected.viewport.height
    ) {
      problems.push(
        `combination ${expected.id} recorded ${combo.theme} ${combo.viewport?.width}x${combo.viewport?.height}; ` +
          `expected ${expected.theme} ${expected.viewport.width}x${expected.viewport.height}`,
      );
    }
    const actualSurfaces = combo.surfaces.map((surface) => surface.name);
    const surfacesOk =
      actualSurfaces.length === expected.surfaces.length &&
      actualSurfaces.every((name, index) => name === expected.surfaces[index]);
    if (!surfacesOk) {
      problems.push(
        `combination ${expected.id} surfaces [${actualSurfaces.join(", ")}] do not equal the required [${expected.surfaces.join(", ")}]`,
      );
    }
    for (const surface of combo.surfaces) {
      const key = `${expected.id}/${surface.name}`;
      if (seen.has(key)) {
        problems.push(`combination ${expected.id} recorded surface ${surface.name} more than once`);
      }
      seen.add(key);
    }
    for (const surfaceName of expected.surfaces) {
      const surface = combo.surfaces.find((entry) => entry.name === surfaceName);
      if (!surface) continue;
      const expectedScreenshot = `screenshots/${expected.id}-${surfaceName}.png`;
      if (surface.screenshot !== expectedScreenshot) {
        problems.push(
          `combination ${expected.id}/${surfaceName} screenshot ${surface.screenshot} does not equal ${expectedScreenshot}`,
        );
      }
      if (!surface.screenshot || !existsSync(join(outDir, surface.screenshot))) {
        problems.push(
          `combination ${expected.id}/${surfaceName} screenshot is missing: ${surface.screenshot ?? "(none)"}`,
        );
      }
    }
    surfacesReport[expected.id] = {
      expected: expected.surfaces,
      actual: actualSurfaces,
      ok: surfacesOk,
    };
  }
  proof.validation = {
    expectedCombos: expectedIds,
    actualCombos: actualIds,
    comboOrderOk,
    surfaces: surfacesReport,
    ok: problems.length === 0,
    problems,
  };
  for (const problem of problems) {
    const failure = `matrix-shape: ${problem}`;
    proof.failures.push(failure);
    log(`FAIL ${failure}`);
  }
  return problems.length === 0;
}

function writeProof(fatal) {
  proof.finishedAt = new Date().toISOString();
  const shapeOk = validateMatrixShape();
  const surfaces = proof.matrix.flatMap((combo) => combo.surfaces);
  const checks = [
    ...proof.bootstrap.checks,
    ...surfaces.flatMap((surface) => surface.checks),
  ];
  const failedChecks = checks.filter((entry) => !entry.ok).length;
  proof.totals = {
    combos: proof.matrix.length,
    expectedCombos: EXPECTED_MATRIX.length,
    surfaces: surfaces.length,
    expectedSurfaces: EXPECTED_MATRIX.reduce(
      (count, combo) => count + combo.surfaces.length,
      0,
    ),
    screenshots: surfaces.length + proof.matrix.filter((combo) => combo.errorScreenshot).length,
    checks: checks.length,
    failedChecks,
    failures: proof.failures.length,
  };
  proof.ok =
    fatal === null &&
    shapeOk &&
    proof.failures.length === 0 &&
    failedChecks === 0 &&
    proof.matrix.length === EXPECTED_MATRIX.length &&
    proof.matrix.every((combo) => !combo.error);
  if (fatal) proof.error = String(fatal.stack ?? fatal);
  writeFileSync(join(outDir, "proof.json"), `${JSON.stringify(proof, null, 2)}\n`);
}

async function main() {
  const options = parseArguments(process.argv.slice(2));
  outDir = resolveOutDirectory(options.out);
  const screenshotsDir = join(outDir, "screenshots");
  rmSync(screenshotsDir, { recursive: true, force: true });
  mkdirSync(screenshotsDir, { recursive: true });
  verifyOutDirectoryAfterCreate();
  logger = makeLogger(join(outDir, "run.log"));
  proof = createProof(options);
  let fatal = null;
  let mock = null;
  let serve = null;
  let browser = null;
  let home = null;
  try {
    if (!existsSync(options.binary)) {
      throw new Error(`neha binary not found at ${options.binary}; pass --binary`);
    }
    if (!existsSync(join(options.ui, "index.html"))) {
      throw new Error(
        `the UI bundle is not built at ${options.ui}; run "pnpm --dir ui run build" or pass --ui`,
      );
    }
    proof.environment.binaryVersion = await binaryVersion(options.binary);
    log(`binary ${options.binary} (${proof.environment.binaryVersion ?? "version unknown"})`);
    log(`ui ${options.ui}`);
    home = mkdtempSync(join(tmpdir(), "neha-visual-"));
    mock = await new MockModel().start();
    log(`mock model on ${mock.modelsUrl}`);
    serve = await new Serve(options.binary, home, options.ui).start();
    log(`neha serve at ${serve.origin}`);
    let chromium;
    try {
      ({ chromium } = await import("playwright"));
    } catch (error) {
      throw new Error(
        `Playwright is not installed: ${firstLine(error)}; run "pnpm --dir scripts/e2e install --frozen-lockfile"`,
      );
    }
    const launchOptions = { headless: true };
    if (options.chromium) launchOptions.executablePath = options.chromium;
    browser = await chromium.launch(launchOptions);
    const executable = options.chromium || chromium.executablePath();
    proof.environment.browser = { version: browser.version(), executable };
    log(`chromium ${browser.version()} at ${executable}`);
    const shared = { serve, mock, cookies: null };
    // Setup exists only before the Owner registers and Login only after it, so
    // the entry pair brackets the bootstrap; the signed-in matrix follows.
    const entryReports = [];
    for (const combo of ENTRY_MATRIX) {
      log(`entry ${combo.id} (${combo.theme}, ${combo.viewport.width}x${combo.viewport.height})`);
      const report = newReport(combo);
      proof.matrix.push(report);
      entryReports.push({ combo, report });
      await captureSetupEntry(browser, combo, shared, report);
    }
    log("owner bootstrap");
    await bootstrapOwner(browser, shared);
    for (const { combo, report } of entryReports) {
      await captureLoginEntry(browser, combo, shared, report);
    }
    for (const combo of MATRIX) {
      log(`combo ${combo.id} (${combo.theme}, ${combo.viewport.width}x${combo.viewport.height})`);
      await runCombo(browser, combo, shared);
    }
    log("visual matrix finished");
  } catch (error) {
    fatal = error;
    log(`FATAL ${error.stack ?? error}`);
  } finally {
    try {
      if (browser) await browser.close();
    } catch {
      // The browser may already be gone.
    }
    try {
      if (serve) await serve.stop();
    } catch {
      // The serve process may already be gone.
    }
    try {
      if (mock) await mock.stop();
    } catch {
      // The mock server may already be closed.
    }
    try {
      if (home) {
        if (options.keep) {
          log(`kept the disposable NEHA_HOME at ${home}`);
          proof.environment.nehaHome = home;
        } else {
          rmSync(home, { recursive: true, force: true });
        }
      }
    } catch {
      // Cleanup is best-effort; a leftover tmp home is outside the repository.
    }
    writeProof(fatal);
    log(
      proof.ok
        ? "ok: the visual acceptance matrix passed"
        : `FAILED: ${proof.failures.length} failure(s); see ${join(outDir, "proof.json")}`,
    );
  }
  if (!proof.ok) process.exitCode = 1;
}

main().catch((error) => {
  if (logger) {
    log(`FAILED: ${error.stack ?? error}`);
  } else {
    process.stderr.write(`visual: FAILED: ${error.stack ?? error}\n`);
  }
  process.exit(1);
});
