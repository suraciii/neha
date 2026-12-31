#!/usr/bin/env node
// The release gate's browser smoke: drive the real `neha serve` binary and a
// local OpenAI-compatible model, with no external model or network.
//
// The flow matches the public-preview definition of done:
//   1. register the Owner on a fresh NEHA_HOME;
//   2. show a clear error for a base URL without /v1, then connect;
//   3. send the first Chat message while the model writes a file;
//   4. open the finished Run's activity from beside its reply;
//   5. restart `neha serve` and assert the Chat survives;
//   6. stop, `neha deployment backup` → verify → restore, and assert the
//      restored deployment signs in with the same account.
//
// `--server-only` runs steps 1, 5, and 6 through the same HTTP API and is the
// fallback for an environment without a browser.
import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repository = resolve(here, "..", "..");

function parseArguments(argv) {
  const options = {
    binary: process.env.NEHA_SMOKE_BINARY ?? join(repository, "target", "release", "neha"),
    ui: process.env.NEHA_SMOKE_UI ?? join(repository, "ui", "dist"),
    serverOnly: process.env.NEHA_SMOKE_SERVER_ONLY === "1",
    keep: process.env.NEHA_SMOKE_KEEP === "1",
    chromium: process.env.NEHA_SMOKE_CHROMIUM ?? "",
  };
  for (let index = 0; index < argv.length; index += 1) {
    const argument = argv[index];
    if (argument === "--server-only") options.serverOnly = true;
    else if (argument === "--keep") options.keep = true;
    else if (argument === "--binary") options.binary = argv[++index];
    else if (argument === "--ui") options.ui = argv[++index];
    else if (argument === "--chromium") options.chromium = argv[++index];
    else throw new Error(`unknown argument: ${argument}`);
  }
  return options;
}

function log(message) {
  process.stdout.write(`smoke: ${message}\n`);
}

function fail(message) {
  throw new Error(message);
}

function delay(milliseconds) {
  return new Promise((done) => setTimeout(done, milliseconds));
}

class MockModel {
  constructor() {
    this.requests = [];
    this.server = createServer((request, response) => this.handle(request, response));
    this.port = 0;
  }

  async start() {
    await new Promise((done, reject) => {
      this.server.once("error", reject);
      this.server.listen(0, "127.0.0.1", done);
    });
    this.port = this.server.address().port;
    return this;
  }

  get modelsUrl() {
    return `http://127.0.0.1:${this.port}/v1`;
  }

  async stop() {
    if (!this.server.listening) return;
    await new Promise((done) => this.server.close(done));
  }

  handle(request, response) {
    const url = new URL(request.url ?? "/", "http://smoke.local");
    if (request.method === "GET" && url.pathname === "/v1/models") {
      this.json(response, 200, {
        object: "list",
        data: [{ id: "smoke-model", object: "model", created: 0, owned_by: "neha-smoke" }],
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
    request.on("end", async () => {
      let parsed;
      try {
        parsed = JSON.parse(body);
      } catch {
        this.json(response, 400, { error: { message: "invalid JSON" } });
        return;
      }
      this.requests.push(parsed);
      const messages = Array.isArray(parsed.messages) ? parsed.messages : [];
      const sawToolResult = messages.some((message) => message?.role === "tool");
      const hasTools = Array.isArray(parsed.tools) && parsed.tools.length > 0;
      if (hasTools && this.beforeReply) await this.beforeReply;
      const toolCall = !sawToolResult && hasTools
        ? {
            id: `call_${this.requests.length}`,
            type: "function",
            function: {
              name: "write_file",
              arguments: JSON.stringify({
                path: "smoke.txt",
                content: "Neha release smoke file.\n",
              }),
            },
          }
        : null;
      const content = sawToolResult
        ? "I wrote smoke.txt in the workspace. The release smoke is complete."
        : toolCall
          ? null
          : "The release smoke model is connected.";
      const finish = toolCall ? "tool_calls" : "stop";
      const usage = { prompt_tokens: 8, completion_tokens: 4, total_tokens: 12 };
      if (parsed.stream === true) {
        this.stream(response, {
          name: parsed.model ?? "smoke-model",
          content,
          toolCall,
          finish,
          usage,
        });
      } else {
        this.json(response, 200, {
          id: `chatcmpl_${this.requests.length}`,
          object: "chat.completion",
          created: 0,
          model: parsed.model ?? "smoke-model",
          choices: [
            {
              index: 0,
              message: {
                role: "assistant",
                content,
                ...(toolCall ? { tool_calls: [toolCall] } : {}),
              },
              finish_reason: finish,
            },
          ],
          usage,
        });
      }
    });
  }

  stream(response, { name, content, toolCall, finish, usage }) {
    response.writeHead(200, {
      "content-type": "text/event-stream",
      "cache-control": "no-cache",
      connection: "keep-alive",
    });
    const base = { id: "chatcmpl_smoke", object: "chat.completion.chunk", created: 0, model: name };
    const chunk = (delta, reason = null, extra = null) => ({
      ...base,
      choices: [{ index: 0, delta, finish_reason: reason }],
      ...(extra ?? {}),
    });
    if (toolCall) {
      response.write(`data: ${JSON.stringify(chunk({
        role: "assistant",
        tool_calls: [{ index: 0, ...toolCall }],
      }))}\n\n`);
    } else if (content) {
      response.write(`data: ${JSON.stringify(chunk({ role: "assistant", content }))}\n\n`);
    }
    // A streamed response carries its token usage on the final delta chunk,
    // the same shape the non-streamed choice above returns.
    response.write(`data: ${JSON.stringify(chunk({}, finish, { usage }))}\n\n`);
    response.end("data: [DONE]\n\n");
  }

  json(response, status, body) {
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
    this.child = spawn(this.binary, ["serve", "--port", "0", "--ui", this.ui], {
      env: {
        ...process.env,
        NEHA_HOME: this.home,
        NEHA_ENV: "production",
        NEHA_LOG: "warn",
        NEHA_LOG_FORMAT: "text",
      },
      stdio: ["ignore", "pipe", "pipe"],
    });
    this.child.stdout.setEncoding("utf8");
    this.child.stderr.setEncoding("utf8");
    this.child.stdout.on("data", (chunk) => {
      this.stdout += chunk;
      this.read();
    });
    this.child.stderr.on("data", (chunk) => {
      this.stderr += chunk;
    });
    // Wait for the address the browser uses. stdout arrives in fragments, and
    // resolving on the earlier Setup line would let a caller read a null
    // origin before the browser URL line has been parsed.
    await this.waitFor(() => this.origin !== null, 60_000, "serve did not report an address");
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
        fail(`${message}; serve exited ${this.child.exitCode}\n${this.stderr}`);
      }
      await delay(50);
    }
    fail(`${message}\nstdout:\n${this.stdout}\nstderr:\n${this.stderr}`);
  }

  async stop() {
    if (!this.child || this.child.exitCode !== null) return;
    this.child.kill("SIGTERM");
    await Promise.race([
      new Promise((done) => this.child.once("exit", done)),
      delay(15_000).then(() => {
        this.child.kill("SIGKILL");
        return new Promise((done) => this.child.once("exit", done));
      }),
    ]);
  }
}

function run(command, arguments_, options = {}) {
  return new Promise((done, reject) => {
    const child = spawn(command, arguments_, { ...options, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk) => { stdout += chunk; });
    child.stderr.on("data", (chunk) => { stderr += chunk; });
    child.once("error", reject);
    child.once("exit", (code) => {
      if (code === 0) done({ stdout, stderr });
      else reject(new Error(`${command} ${arguments_.join(" ")} exited ${code}\n${stdout}\n${stderr}`));
    });
  });
}

async function request(origin, path, { method = "GET", body, cookie } = {}) {
  const response = await fetch(`${origin}${path}`, {
    method,
    headers: {
      ...(body === undefined ? {} : { "content-type": "application/json" }),
      ...(cookie ? { cookie } : {}),
    },
    body: body === undefined ? undefined : JSON.stringify(body),
    redirect: "manual",
  });
  const text = await response.text();
  let json = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    json = null;
  }
  const setCookie = response.headers.getSetCookie?.() ?? [];
  return { status: response.status, text, json, setCookie };
}

function cookieOf(response) {
  return response.setCookie.map((value) => value.split(";")[0]).join("; ");
}

async function ownerSetup(origin, setupUrl, username, password) {
  const url = new URL(setupUrl);
  const token = decodeURIComponent(url.hash.replace(/^#/, ""));
  if (!token) fail("the setup URL carries no one-time token");
  const setup = await request(origin, "/api/host/setup", {
    method: "POST",
    body: { token, username, password },
  });
  if (setup.status !== 200 || setup.json?.id === undefined) {
    fail(`owner setup failed (${setup.status}): ${setup.text}`);
  }
  const cookie = cookieOf(setup);
  const me = await request(origin, "/api/host/me", { cookie });
  if (me.status !== 200 || me.json?.id !== setup.json.id) {
    fail(`the setup session does not read back the owner (${me.status}): ${me.text}`);
  }
  return { account: setup.json, cookie };
}

async function accountSurvives(serve, username, password, accountId) {
  const login = await request(serve.origin, "/api/host/login", {
    method: "POST",
    body: { identifier: username, password },
  });
  if (login.status !== 200) fail(`login after restore failed (${login.status}): ${login.text}`);
  const cookie = cookieOf(login);
  const me = await request(serve.origin, "/api/host/me", { cookie });
  if (me.status !== 200 || me.json?.id !== accountId) {
    fail(`the restored deployment returned the wrong account (${me.status}): ${me.text}`);
  }
}

async function backupVerifyRestore(binary, home, backup) {
  await run(binary, ["deployment", "backup", "--data", home, "--to", backup]);
  await run(binary, ["deployment", "verify", "--from", backup]);
  await run(binary, ["deployment", "restore", "--from", backup, "--data", home, "--force"]);
}

/**
 * Finds one file under the deployment home. The Bot's `write_file` lands on
 * the deployment's own filesystem, so reading it back is the direct proof the
 * tool call succeeded instead of only the model claiming it did.
 */
function findDeploymentFile(root, name) {
  const pending = [root];
  while (pending.length > 0) {
    const directory = pending.pop();
    let entries;
    try {
      entries = readdirSync(directory, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const entry of entries) {
      const target = join(directory, entry.name);
      if (entry.isDirectory()) {
        if (entry.name !== "cache" && entry.name !== "logs") pending.push(target);
      } else if (entry.name === name) {
        return target;
      }
    }
  }
  return null;
}

function assertSmokeFile(root, when) {
  const path = findDeploymentFile(root, "smoke.txt");
  if (path === null) fail(`the model's write_file did not land in the deployment ${when}`);
  const body = readFileSync(path, "utf8");
  if (body !== "Neha release smoke file.\n") {
    fail(`the Bot's smoke.txt has unexpected contents ${when}: ${JSON.stringify(body)}`);
  }
  log(`the Bot's write_file landed in the deployment ${when}`);
}

async function withBrowser(options, mock, home, username, password) {
  let chromium;
  try {
    ({ chromium } = await import("playwright"));
  } catch (error) {
    fail(`Playwright is not installed: ${error.message}`);
  }
  const launchOptions = { headless: true };
  if (options.chromium) launchOptions.executablePath = options.chromium;
  const browser = await chromium.launch(launchOptions);
  const context = await browser.newContext({ locale: "en-US" });
  const page = await context.newPage();
  const phone = { width: 390, height: 800 };
  const desktop = { width: 1280, height: 720 };
  // The phone's Back walks browser history, so load the app in the phone
  // layout: its first Chat is pushed over the Roster entry, which is the
  // stack a phone user has when they leave a Chat.
  await page.setViewportSize(phone);
  const consoleErrors = [];
  page.on("pageerror", (error) => consoleErrors.push(String(error)));
  const serves = [];
  const startServe = async () => {
    const serve = await new Serve(options.binary, home, options.ui).start();
    serves.push(serve);
    return serve;
  };
  try {
    const serve = await startServe();
    if (!serve.setupUrl) fail("the first serve did not print a Setup URL");
    log(`owner registration at ${serve.origin}`);
    await page.goto(serve.setupUrl, { waitUntil: "networkidle" });
    await page.locator('input[name="identifier"]').fill(username);
    await page.locator('input[name="password"]').fill(password);
    await page.locator('button[type="submit"]').first().click();
    try {
      const custom = page.getByRole("button", { name: /custom endpoint/i });
      await custom.waitFor();
      if (await page.locator('textarea[name="message"]').isVisible()) {
        fail("the first Chat must give the Provider form the space of the unavailable message box");
      }
      await custom.click();
      await page.locator('input[name="base_url"]').waitFor({ timeout: 60_000 });
    } catch (error) {
      const alerts = await page.locator('[role="alert"], .form__error, .field__error').allTextContents();
      fail(
        `the Provider form did not open at ${page.url()}; alerts=${JSON.stringify(alerts)}; ` +
          `text=${(await page.locator("body").innerText()).slice(0, 800)}`,
      );
    }
    log("owner registered; the Provider form is open");

    // A base URL without /v1 must be diagnosed and corrected in one step.
    const bad = `http://127.0.0.1:${mock.port}`;
    await page.locator('input[name="base_url"]').fill(bad);
    await page.locator('input[name="api_key"]').fill("smoke-key");
    await page.getByRole("button", { name: /enter model ids manually/i }).click();
    await page.locator('[name="model"]').fill("smoke-model");
    await page.getByRole("button", { name: /test connection/i }).click();
    const probe = page.locator(".provider-test").first();
    await probe.waitFor({ timeout: 20_000 });
    const message = (await probe.textContent())?.trim() ?? "";
    if (!/\/v1|listing|endpoint/i.test(message)) {
      fail(`the bad base URL was not diagnosed: ${message}`);
    }
    log(`bad base URL reported: ${message.slice(0, 100)}`);
    const suggested = probe.locator("button").first();
    if ((await suggested.count()) > 0) await suggested.click();
    if (!(await page.locator('input[name="base_url"]').inputValue()).includes("/v1")) {
      await page.locator('input[name="base_url"]').fill(mock.modelsUrl);
    }
    await page.getByRole("button", { name: /fetch available models/i }).click();
    await page.locator('input[name="discover_smoke-model"]').waitFor({ timeout: 20_000 });
    await page.locator('input[name="discover_smoke-model"]').check();
    // The submit label changes with the selection count ("Connect the 1
    // selected Models"), so the form's submit button is the stable selector.
    await page.locator('form.provider-connect button[type="submit"]').first().click();
    // New already offers Groups before the Provider connects. Wait for setup
    // to finish before opening the menu that also offers New Bot.
    await page.locator("form.provider-connect").first().waitFor({ state: "hidden" });
    // On a phone the Roster is a screen of its own: leave the first Chat,
    // then create the Bot from the Roster the way a phone user does.
    const back = page.getByRole("button", { name: "Back to Chats" });
    await back.click();
    await page.getByRole("button", { name: /^new$/i }).click();
    await page.getByRole("menuitem", { name: /new bot/i }).click();
    // A short name can't catch a missing slot opposite Back on a phone.
    const botName = "Smoke release verification assistant";
    await page.locator('input[name="bot_name"]').fill(botName);
    await page.getByRole("button", { name: /create bot/i }).click();
    // The previous Chat can still have a mounted composer while navigation settles.
    await page.locator(".chat__head").getByText(botName, { exact: true }).waitFor();
    await page.locator('textarea[name="message"]').waitFor({ timeout: 60_000 });
    log("provider connected; the first Bot and its Chat are open");

    const composer = page.locator('textarea[name="message"]');
    await page.evaluate(() => document.fonts.ready);
    await back.click();
    const primary = page.locator("[data-bot-item]", { has: page.locator("[data-primary-bot]") });
    const primaryActions = primary.getByRole("button", { name: "Actions for Neha" });
    await primaryActions.waitFor({ state: "attached" });
    const open = await primary.locator("[data-bot-row]").boundingBox();
    const name = await primary.locator(".roster__name").boundingBox();
    const more = await primaryActions.boundingBox();
    const moreStyle = await primaryActions.evaluate((element) => {
      const style = getComputedStyle(element);
      return { opacity: Number.parseFloat(style.opacity), pointerEvents: style.pointerEvents };
    });
    const moreHiddenAtRest = moreStyle.pointerEvents === "none" && moreStyle.opacity === 0;
    if (!open || !name || !more || more.width < 40 || more.height < 40 ||
        (!moreHiddenAtRest && open.x + open.width > more.x) ||
        Math.abs(open.x + open.width / 2 - phone.width / 2) > 1 ||
        Math.abs(name.x + name.width / 2 - phone.width / 2) > 1) {
      fail(`the primary Chat and its menu must not compete for a tap: ${JSON.stringify({ open, name, more, moreStyle })}`);
    }
    await page.locator("[data-bot-row]").filter({ hasText: botName }).click();
    const nextPaint = () => page.evaluate(() => new Promise((done) =>
      requestAnimationFrame(() => requestAnimationFrame(() => done())),
    ));
    const identity = page.locator(".chat__head .chat__name");
    const title = identity.getByText(botName, { exact: true });
    await title.waitFor();
    // The header mirrors its side controls after a ResizeObserver pass; wait
    // for the settled idle layout before comparing it with the working one.
    await nextPaint();
    const idle = await identity.boundingBox();
    const text = await title.boundingBox();
    if (!idle || idle.height < 44 || Math.abs(idle.x + idle.width / 2 - phone.width / 2) > 1 ||
        !text || text.width <= 0 || text.x < idle.x || text.x + text.width > idle.x + idle.width + 1) {
      fail(`the centered Bot control must contain its long name: ${JSON.stringify({ idle, text })}`);
    }
    const navigation = await page.locator(".chat__head :is(.chat__back, .chat__more)").evaluateAll(
      (buttons) => buttons.map((button) => button.getBoundingClientRect().toJSON()),
    );
    if (!navigation.length || navigation.some((rect) => rect.width < 44 || rect.height < 44)) {
      fail("phone navigation must keep full touch targets");
    }
    const pill = page.locator(".composer__pill");
    const compact = await pill.boundingBox();
    // Use the browser's actual line wrapping. Typing, deleting and pasting a
    // short draft should leave the text beside Send, not above an empty row.
    for (const value of ["Hi", "Hi\nthere", "Hi"]) {
      await composer.fill(value);
      await nextPaint();
      const bounds = await pill.boundingBox();
      if (!compact || !bounds || (value.includes("\n")
          ? bounds.height <= compact.height
          : Math.abs(bounds.height - compact.height) > 1)) {
        fail(`the phone composer must grow only for multiple lines: ${JSON.stringify({ value, compact, bounds })}`);
      }
    }
    await composer.fill("");
    await composer.click();
    await composer.pressSequentially("Create smoke.txt for the release gate.", { delay: 15 });
    await nextPaint();
    if ((await composer.inputValue()) === "") {
      fail("the composer dropped the typed Message");
    }
    const draft = await composer.boundingBox();
    const send = await page.getByRole("button", { name: "Send Message" }).boundingBox();
    if (!draft || !send || draft.y + draft.height > send.y || draft.x + draft.width < send.x + send.width - 1) {
      fail(`the phone draft needs the full line above Send: ${JSON.stringify({ draft, send })}`);
    }
    // Hold the model response so even a fast local Run shows its working UI.
    let release;
    mock.beforeReply = new Promise((resolve) => { release = resolve; });
    try {
      await page.locator('button[aria-label="Send Message"]').click({ timeout: 60_000 });
      await page.locator(".chat__live .activity__title").waitFor();
      const stop = pill.getByRole("button", { name: `Stop ${botName}`, exact: true });
      await stop.waitFor();
      await nextPaint();
      const cleared = await pill.boundingBox();
      if (!compact || !cleared || Math.abs(cleared.height - compact.height) > 1) {
        fail(`a sent draft must collapse even while working: ${JSON.stringify({ compact, cleared })}`);
      }
      const square = await stop.boundingBox();
      await composer.fill("Hi");
      await nextPaint();
      const arrow = await pill.getByRole("button", { name: "Send Message" }).boundingBox();
      if (!square || !arrow || ["x", "y", "width", "height"].some((key) => Math.abs(square[key] - arrow[key]) > 1)) {
        fail(`typing during work moved the primary action: ${JSON.stringify({ square, arrow })}`);
      }
      await composer.fill("");
      await stop.waitFor();
      const working = await identity.boundingBox();
      if (!idle || !working || Math.abs(idle.width - working.width) > 1 ||
          Math.abs(working.x + working.width / 2 - phone.width / 2) > 1 ||
          Math.abs(working.x - idle.x) > 1) {
        fail(`the Bot title moved or stretched during work: ${JSON.stringify({ idle, working })}`);
      }
    } finally {
      release();
    }
    if (desktop) await page.setViewportSize(desktop);
    // The reply proves the Run finished with the file the model wrote.
    try {
      await page
        .getByText(/I wrote smoke\.txt in the workspace/i)
        .first()
        .waitFor({ timeout: 120_000 });
    } catch {
      await page.screenshot({ path: "/tmp/neha-smoke-chat.png", fullPage: true });
      fail(
        `the Chat reply never arrived; text=${(await page.locator("body").innerText()).slice(-1500)}`,
      );
    }
    const turn = page.locator(".chat__turn", { hasText: /I wrote smoke\.txt in the workspace/i });
    const bubble = turn.locator(".chat__bubble");
    const reader = page.getByRole("dialog", { name: "Work details" });
    if (await reader.isVisible()) fail("Work details opened without a request");
    // On desktop, pointing reveals actions without moving the reply.
    const copy = turn.getByRole("button", { name: "Copy message" });
    const actions = turn.locator(".chat__bot-actions");
    await composer.hover();
    if (await actions.evaluate((el) => getComputedStyle(el).pointerEvents !== "none")) {
      fail("the reply actions should wait for hover or keyboard focus");
    }
    await bubble.hover();
    await copy.click({ trial: true });
    // Attach and Send stay at the bottom. The corners must not grow into them.
    if (desktop) {
      const measureDraft = async (value) => {
        await composer.fill(value);
        await nextPaint();
        return pill.evaluate((el) => {
          const { height } = el.getBoundingClientRect();
          const style = getComputedStyle(el);
          // Computed radii are not yet clamped to the height of the box.
          const corners = [style.borderBottomLeftRadius, style.borderBottomRightRadius]
            .map((radius) => Math.min(parseFloat(radius), height / 2));
          return { height, corners };
        });
      };
      const oneLine = await measureDraft("Hi");
      const threeLines = await measureDraft("Hi\n\n");
      await composer.fill("");
      if (threeLines.height <= oneLine.height ||
          !threeLines.corners.every((r, i) => Math.abs(r - oneLine.corners[i]) <= 1)) {
        fail(`desktop composer corners changed with draft height: ${JSON.stringify({ oneLine, threeLines })}`);
      }
      log("the three-line desktop draft kept both composer corners fixed");
    }
    // On narrow screens one menu keeps the bubble wide and the text selectable.
    await composer.hover();
    await page.setViewportSize(phone);
    // Both layouts have a Message actions button. Wait for the narrow one
    // before measuring the bubble, not the outgoing desktop toolbar.
    const menu = turn.locator("[data-compact]").getByRole("button", { name: "Message actions" });
    await menu.waitFor();
    const box = await bubble.boundingBox();
    const rect = await menu.boundingBox();
    if (!box || !rect || rect.x < box.x + box.width - 1 || rect.x + rect.width > phone.width ||
        rect.width < 40 || rect.height < 40 || (await copy.count()) ||
        Math.abs(rect.y + rect.height / 2 - box.y - box.height / 2) > 1) {
      fail(`one touch menu must sit beside the reply: ${JSON.stringify({ box, rect })}`);
    }
    await menu.click();
    await page.getByRole("menuitem", { name: "Copy message" }).waitFor();
    await page.getByRole("menuitem", { name: /View process.*1 action\b/i }).click();
    await reader.getByText(/smoke\.txt/i).first().waitFor();
    await reader.getByRole("button", { name: "Close" }).click();
    await reader.waitFor({ state: "hidden" });
    if (desktop) await page.setViewportSize(desktop);
    assertSmokeFile(home, "before the restart");
    log("hover revealed Copy; the phone menu opened View process and returned to Chat");
    await page.waitForTimeout(500);
    const chatUrl = page.url();

    log("restarting neha serve; the Chat must survive");
    await serve.stop();
    const restarted = await startServe();
    // The restart binds a new loopback port, so keep the Chat's own path on
    // the restarted origin instead of the old origin captured before.
    const chat = new URL(chatUrl);
    await page.goto(`${restarted.origin}${chat.pathname}${chat.search}${chat.hash}`, {
      waitUntil: "networkidle",
    });
    if (new URL(page.url()).origin !== restarted.origin) {
      fail(`the restarted Chat left its origin: ${page.url()}`);
    }
    if (new URL(page.url()).pathname !== chat.pathname) {
      fail(`the restarted Chat changed its path: ${page.url()}`);
    }
    await page.getByText(/I wrote smoke\.txt in the workspace/i).first().waitFor({ timeout: 30_000 });
    log("the Chat survived the restart");

    await restarted.stop();
    const backup = `${home}-snapshot`;
    rmSync(backup, { recursive: true, force: true });
    await backupVerifyRestore(options.binary, home, backup);
    const restored = await startServe();
    if (!restored.origin) fail("the restored deployment did not start");
    await page.goto(restored.origin, { waitUntil: "networkidle" });
    await page.locator('input[name="identifier"]').fill(username);
    await page.locator('input[name="password"]').fill(password);
    await page.locator('button[type="submit"]').first().click();
    await page.getByText(/I wrote smoke\.txt in the workspace/i).first().waitFor({ timeout: 60_000 });
    assertSmokeFile(home, "after the restore");
    log("the restored deployment kept the Chat");
    await restored.stop();
    if (consoleErrors.length > 0) fail(`the page reported errors: ${consoleErrors.join("; ")}`);
  } finally {
    // A failed step must not leave a serve process behind for the next gate.
    for (const serve of serves) {
      try {
        await serve.stop();
      } catch {
        // The process may already be gone.
      }
    }
    await browser.close();
  }
}

async function serverOnly(options, home, username, password) {
  let serve = await new Serve(options.binary, home, options.ui).start();
  try {
    return await serverOnlyRun(options, serve, home, username, password);
  } finally {
    await serve.stop();
  }
}

async function serverOnlyRun(options, firstServe, home, username, password) {
  let serve = firstServe;
  if (!serve.setupUrl) fail("the first serve did not print a Setup URL");
  const { account } = await ownerSetup(serve.origin, serve.setupUrl, username, password);
  log(`owner registered through the real HTTP API (${account.id})`);
  const page = await request(serve.origin, "/setup");
  if (page.status !== 200 || !page.text.includes("<!doctype html")) {
    fail(`the bundled UI is not served (${page.status})`);
  }
  log("the bundled UI is served from the release layout");

  await serve.stop();
  const backup = `${home}-snapshot`;
  rmSync(backup, { recursive: true, force: true });
  await backupVerifyRestore(options.binary, home, backup);
  log("deployment backup, verify, and restore completed");

  const restarted = await new Serve(options.binary, home, options.ui).start();
  try {
    await accountSurvives(restarted, username, password, account.id);
    log("the restored deployment signs in with the same account");
  } finally {
    await restarted.stop();
  }
}

async function main() {
  const options = parseArguments(process.argv.slice(2));
  if (!options.binary) fail("no neha binary; pass --binary or NEHA_SMOKE_BINARY");
  const home = mkdtempSync(join(tmpdir(), "neha-e2e-"));
  const username = "smoke-owner";
  const password = "smoke-owner-password";
  const mock = await new MockModel().start();
  log(`mock model on ${mock.modelsUrl}`);
  try {
    if (options.serverOnly) {
      await serverOnly(options, home, username, password);
    } else {
      await withBrowser(options, mock, home, username, password);
    }
    log("ok: the public-preview release smoke passed");
  } finally {
    await mock.stop();
    if (!options.keep) {
      // The backup and the restore's safety copy are siblings of the
      // deployment home, so removing only the home leaves both behind.
      rmSync(home, { recursive: true, force: true });
      rmSync(`${home}-snapshot`, { recursive: true, force: true });
      cleanRestoreLeftovers(home);
    } else {
      log(`kept ${home}`);
    }
  }
}

function cleanRestoreLeftovers(home) {
  const parent = dirname(home);
  const prefix = `${basename(home)}.before-restore-`;
  let entries;
  try {
    entries = readdirSync(parent);
  } catch {
    return;
  }
  for (const entry of entries) {
    if (entry.startsWith(prefix)) {
      rmSync(join(parent, entry), { recursive: true, force: true });
    }
  }
}

main().catch((error) => {
  process.stderr.write(`smoke: FAILED: ${error.stack ?? error}\n`);
  process.exit(1);
});
