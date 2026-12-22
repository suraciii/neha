#!/usr/bin/env node
// Deterministic verification driver for a real local `neha` binary and `ui/dist`.
//
// Subcommands:
//   doctor      Read-only check of toolchain, binary, ui/dist, and Playwright readiness.
//   launch      Start an isolated detached `neha serve` (and optional mock OpenAI server).
//   setup-owner Complete first-run Owner setup via the one-time setup token and persist session.
//   cli         Run the exact managed `neha` binary against the isolated NEHA_HOME.
//   smoke       Run end-to-end verification (`--browser` or `--server-only`) and write evidence.
//   teardown    Stop ONLY PIDs recorded in `--state` and clean disposable NEHA_HOME (never evidence).
//
// Safety invariants:
//   - Refuses to write state, disposable homes, or evidence inside the repository root.
//   - Never weakens `--browser` into `--server-only` when Playwright is missing.
//   - Never calls pkill/killall; teardown terminates only PIDs recorded in `--state`.
import { spawn, spawnSync } from "node:child_process";
import { createServer } from "node:http";
import {
  chmodSync,
  closeSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readFileSync,
  readdirSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { homedir, tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, parse, relative, resolve, sep } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = resolve(HERE, "..", "..", "..");
const REPO_REAL = realpathSync(REPO_ROOT);
const DEFAULT_STATE = join(tmpdir(), "neha-verify-state.json");
const SCRUBBED_BOT_ENV = ["NEHA_BOT_TOKEN", "NEHA_SPACE_URL", "NEHA_CHAT", "NEHA_BOT_HOST"];

function cleanChildEnv(overrides = {}) {
  const env = { ...process.env, ...overrides };
  for (const key of SCRUBBED_BOT_ENV) delete env[key];
  return env;
}

function fail(message) {
  throw new Error(message);
}

function delay(ms) {
  return new Promise((done) => setTimeout(done, ms));
}

function canonicalPath(candidatePath) {
  let cursor = resolve(candidatePath);
  const tail = [];
  while (!existsSync(cursor)) {
    const parent = dirname(cursor);
    if (parent === cursor) break;
    tail.unshift(basename(cursor));
    cursor = parent;
  }
  const base = existsSync(cursor) ? realpathSync(cursor) : cursor;
  return tail.length > 0 ? join(base, ...tail) : base;
}

function pathContains(parentPath, childPath) {
  const rel = relative(parentPath, childPath);
  return rel === "" || (rel !== ".." && !rel.startsWith(`..${sep}`) && !isAbsolute(rel));
}

function assertOutsideRepo(candidatePath, label) {
  const real = canonicalPath(candidatePath);
  if (pathContains(REPO_REAL, real)) {
    fail(`${label} (${real}) must live outside the repository (${REPO_REAL})`);
  }
  if (pathContains(real, REPO_REAL)) {
    fail(`${label} (${real}) must not be an ancestor of the repository (${REPO_REAL})`);
  }
  return real;
}

function assertSafeDisposableDir(candidatePath, label) {
  const real = assertOutsideRepo(candidatePath, label);
  const protectedRoots = new Set([
    parse(real).root,
    canonicalPath(tmpdir()),
    canonicalPath(homedir()),
  ]);
  if (protectedRoots.has(real)) {
    fail(`${label} (${real}) must be a dedicated subdirectory, not a shared system root`);
  }
  return real;
}

function assertDisjointPaths(pathA, pathB, labelA, labelB) {
  const realA = canonicalPath(pathA);
  const realB = canonicalPath(pathB);
  if (pathContains(realB, realA) || pathContains(realA, realB)) {
    fail(`${labelA} (${realA}) and ${labelB} (${realB}) must not overlap`);
  }
}

function detectBinary(explicit) {
  if (explicit) return resolve(explicit);
  if (process.env.NEHA_VERIFY_BINARY) return resolve(process.env.NEHA_VERIFY_BINARY);
  const exe = process.platform === "win32" ? "neha.exe" : "neha";
  const roots = [];
  if (process.env.CARGO_TARGET_DIR) roots.push(resolve(process.env.CARGO_TARGET_DIR));
  roots.push(join(REPO_ROOT, "target"));
  for (const targetDir of roots) {
    for (const profile of ["release-fast", "release", "debug"]) {
      const candidate = join(targetDir, profile, exe);
      if (existsSync(candidate)) return candidate;
    }
  }
  return join(roots[0], "release-fast", exe);
}

function detectUi(explicit) {
  if (explicit) return resolve(explicit);
  if (process.env.NEHA_VERIFY_UI) return resolve(process.env.NEHA_VERIFY_UI);
  return join(REPO_ROOT, "ui", "dist");
}

async function loadPlaywright() {
  const localEntry = join(REPO_ROOT, "scripts", "e2e", "node_modules", "playwright", "index.mjs");
  if (existsSync(localEntry)) {
    return import(pathToFileURL(localEntry).href);
  }
  return import("playwright");
}

function writeJsonSecure(filePath, data) {
  mkdirSync(dirname(filePath), { recursive: true });
  writeFileSync(filePath, `${JSON.stringify(data, null, 2)}\n`, { encoding: "utf8", mode: 0o600 });
  try {
    chmodSync(filePath, 0o600);
  } catch {
    // Ignore on filesystems without POSIX modes.
  }
}

function readState(statePath) {
  if (!existsSync(statePath)) {
    fail(`state file not found: ${statePath}; run 'launch' first`);
  }
  return JSON.parse(readFileSync(statePath, "utf8"));
}

function isPidAlive(pid) {
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (error) {
    return error?.code === "EPERM";
  }
}

async function stopPid(pid, label) {
  if (!Number.isInteger(pid) || pid <= 0 || !isPidAlive(pid)) {
    return { label, pid, status: "already-stopped" };
  }
  try {
    process.kill(pid, "SIGTERM");
  } catch (error) {
    if (error?.code === "ESRCH") return { label, pid, status: "already-stopped" };
    throw error;
  }
  const deadline = Date.now() + 10_000;
  while (Date.now() < deadline) {
    if (!isPidAlive(pid)) return { label, pid, status: "stopped-sigterm" };
    await delay(100);
  }
  try {
    if (process.platform !== "win32") {
      try {
        process.kill(-pid, "SIGKILL");
      } catch {
        process.kill(pid, "SIGKILL");
      }
    } else {
      process.kill(pid, "SIGKILL");
    }
  } catch (error) {
    if (error?.code === "ESRCH") return { label, pid, status: "stopped-race" };
    throw error;
  }
  const killDeadline = Date.now() + 3_000;
  while (Date.now() < killDeadline) {
    if (!isPidAlive(pid)) return { label, pid, status: "stopped-sigkill" };
    await delay(50);
  }
  fail(`process ${label} (pid=${pid}) did not exit after SIGKILL`);
}

function runCommand(command, args, options = {}) {
  const { env = cleanChildEnv(), ...rest } = options;
  return new Promise((done, reject) => {
    const child = spawn(command, args, { ...rest, env, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk) => { stdout += chunk; });
    child.stderr.on("data", (chunk) => { stderr += chunk; });
    child.once("error", reject);
    child.once("exit", (code) => {
      done({ exitCode: code ?? 1, stdout, stderr });
    });
  });
}

async function httpRequest(origin, path, { method = "GET", body, cookie } = {}) {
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

function cookieHeaderOf(response) {
  return response.setCookie.map((value) => value.split(";")[0]).join("; ");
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

const COMMAND_FLAGS = {
  doctor: { bools: new Set(), values: new Set(["binary", "ui", "chromium"]), passthrough: false },
  launch: {
    bools: new Set(["with-mock-model"]),
    values: new Set(["state", "binary", "ui", "home", "port", "hosted"]),
    passthrough: false,
  },
  "setup-owner": {
    bools: new Set(),
    values: new Set(["state", "username", "password"]),
    passthrough: false,
  },
  "create-space": {
    bools: new Set(),
    values: new Set(["state", "name", "address"]),
    passthrough: false,
  },
  cli: {
    bools: new Set(),
    values: new Set(["state", "binary", "home"]),
    passthrough: true,
  },
  smoke: {
    bools: new Set(["browser", "server-only"]),
    values: new Set(["state", "evidence-dir", "chromium"]),
    passthrough: false,
  },
  teardown: {
    bools: new Set(["keep-home"]),
    values: new Set(["state"]),
    passthrough: false,
  },
  "_mock-model": {
    bools: new Set(),
    values: new Set(["port-file"]),
    passthrough: false,
  },
};

function parseFlags(argv, command) {
  const spec = COMMAND_FLAGS[command];
  if (!spec) fail(`unknown command: ${command}`);
  const flags = {};
  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--") {
      if (!spec.passthrough) fail(`${command} does not accept '--' passthrough arguments`);
      flags["--"] = argv.slice(i + 1);
      break;
    }
    if (!token.startsWith("--")) {
      fail(`unexpected positional argument for ${command}: ${token}`);
    }
    const body = token.slice(2);
    const eqIndex = body.indexOf("=");
    const key = eqIndex === -1 ? body : body.slice(0, eqIndex);
    const inlineValue = eqIndex === -1 ? null : body.slice(eqIndex + 1);

    if (spec.bools.has(key)) {
      if (inlineValue === null) {
        flags[key] = true;
      } else if (inlineValue === "true" || inlineValue === "1") {
        flags[key] = true;
      } else if (inlineValue === "false" || inlineValue === "0") {
        flags[key] = false;
      } else {
        fail(`invalid boolean value for --${key}: ${inlineValue}`);
      }
      continue;
    }
    if (spec.values.has(key)) {
      if (inlineValue !== null) {
        if (!inlineValue) fail(`--${key} requires a non-empty value`);
        flags[key] = inlineValue;
      } else {
        const next = argv[i + 1];
        if (next === undefined || next.startsWith("--")) {
          fail(`--${key} requires a value`);
        }
        flags[key] = next;
        i += 1;
      }
      continue;
    }
    fail(`unknown flag for ${command}: --${key}`);
  }
  return { flags };
}

// ---------------------------------------------------------------------------
// Detached mock OpenAI-compatible server (matches scripts/e2e/smoke.mjs)
// ---------------------------------------------------------------------------

async function runMockModelServer(portFile) {
  const requests = [];
  const server = createServer((request, response) => {
    const url = new URL(request.url ?? "/", "http://verify.local");
    const sendJson = (status, body) => {
      response.writeHead(status, { "content-type": "application/json" });
      response.end(JSON.stringify(body));
    };
    if (request.method === "GET" && url.pathname === "/v1/models") {
      sendJson(200, {
        object: "list",
        data: [{ id: "smoke-model", object: "model", created: 0, owned_by: "neha-verify" }],
      });
      return;
    }
    if (request.method === "GET" && url.pathname === "/health") {
      sendJson(200, { ok: true, requests: requests.length });
      return;
    }
    if (request.method !== "POST" || url.pathname !== "/v1/chat/completions") {
      sendJson(404, { error: { message: "not found" } });
      return;
    }
    let body = "";
    request.setEncoding("utf8");
    request.on("data", (chunk) => { body += chunk; });
    request.on("end", () => {
      let parsed;
      try {
        parsed = JSON.parse(body);
      } catch {
        sendJson(400, { error: { message: "invalid JSON" } });
        return;
      }
      requests.push(parsed);
      const messages = Array.isArray(parsed.messages) ? parsed.messages : [];
      const sawToolResult = messages.some((m) => m?.role === "tool");
      const hasTools = Array.isArray(parsed.tools) && parsed.tools.length > 0;
      const toolCall = !sawToolResult && hasTools
        ? {
            id: `call_${requests.length}`,
            type: "function",
            function: {
              name: "write_file",
              arguments: JSON.stringify({
                path: "verify.txt",
                content: "Neha verify-neha live proof.\n",
              }),
            },
          }
        : null;
      const content = sawToolResult
        ? "I wrote verify.txt in the workspace. Verification is complete."
        : toolCall
          ? null
          : "The verification model is connected.";
      const finish = toolCall ? "tool_calls" : "stop";
      const usage = { prompt_tokens: 8, completion_tokens: 4, total_tokens: 12 };
      if (parsed.stream === true) {
        response.writeHead(200, {
          "content-type": "text/event-stream",
          "cache-control": "no-cache",
          connection: "keep-alive",
        });
        const base = {
          id: "chatcmpl_verify",
          object: "chat.completion.chunk",
          created: 0,
          model: parsed.model ?? "smoke-model",
        };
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
        response.write(`data: ${JSON.stringify(chunk({}, finish, { usage }))}\n\n`);
        response.end("data: [DONE]\n\n");
      } else {
        sendJson(200, {
          id: `chatcmpl_${requests.length}`,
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
  });

  await new Promise((done, reject) => {
    server.once("error", reject);
    server.listen(0, "127.0.0.1", done);
  });
  const port = server.address().port;
  writeFileSync(portFile, `${port}\n`, "utf8");
  const shutdown = () => {
    server.close(() => process.exit(0));
    server.closeAllConnections?.();
  };
  process.on("SIGTERM", shutdown);
  process.on("SIGINT", shutdown);
}

// ---------------------------------------------------------------------------
// Subcommands
// ---------------------------------------------------------------------------

async function cmdDoctor(flags) {
  const binary = detectBinary(flags.binary);
  const ui = detectUi(flags.ui);
  const binaryOk = existsSync(binary) && statSync(binary).isFile();
  const uiOk = existsSync(join(ui, "index.html"));

  let doctorJson = null;
  const py = spawnSync(
    "python3",
    [join(REPO_ROOT, "scripts", "doctor.py"), "--root", REPO_ROOT, "--json"],
    { encoding: "utf8", env: { ...process.env, PYTHONDONTWRITEBYTECODE: "1" } },
  );
  if (py.stdout) {
    try {
      doctorJson = JSON.parse(py.stdout);
    } catch {
      doctorJson = { raw: py.stdout.trim() };
    }
  }

  let playwrightStatus = "missing";
  let playwrightError = null;
  let chromiumPath = flags.chromium ?? process.env.NEHA_SMOKE_CHROMIUM ?? null;
  try {
    const { chromium } = await loadPlaywright();
    chromiumPath = chromiumPath || chromium.executablePath();
    if (chromiumPath && existsSync(chromiumPath)) {
      playwrightStatus = "ok";
    } else {
      playwrightStatus = "browser-missing";
      playwrightError = `Playwright installed, but Chromium executable missing at ${chromiumPath}`;
    }
  } catch (error) {
    playwrightError = error.message;
  }

  let binaryVersion = null;
  let binaryRunnable = false;
  if (binaryOk) {
    try {
      const versionRun = await runCommand(binary, ["--version"]);
      binaryRunnable = versionRun.exitCode === 0;
      binaryVersion = binaryRunnable ? versionRun.stdout.trim() : null;
    } catch {
      binaryRunnable = false;
    }
  }

  const readyServerOnly = binaryOk && binaryRunnable && uiOk;
  const readyBrowser = readyServerOnly && playwrightStatus === "ok";
  const report = {
    ok: readyServerOnly,
    readyServerOnly,
    readyBrowser,
    binary: { path: binary, exists: binaryOk, runnable: binaryRunnable, version: binaryVersion },
    ui: { path: ui, exists: uiOk },
    playwright: { status: playwrightStatus, chromiumPath, error: playwrightError },
    toolchain: doctorJson
      ? { ok: doctorJson.ok, build_ok: doctorJson.build_ok, ci_ok: doctorJson.ci_ok }
      : { ok: false, error: py.stderr?.trim() || "scripts/doctor.py failed" },
    hints: [
      ...(!readyServerOnly && !(binaryOk && binaryRunnable) ? ["Build neha binary: cargo build --locked --profile release-fast -p neha-app --bin neha (or just build)"] : []),
      ...(!uiOk ? ["Build UI bundle: pnpm --dir ui run build"] : []),
      ...(playwrightStatus === "missing" ? ["Install browser smoke deps for --browser: pnpm --dir scripts/e2e install --frozen-lockfile"] : []),
      ...(playwrightStatus === "browser-missing" ? ["Install Chromium for Playwright: pnpm --dir scripts/e2e exec playwright install chromium"] : []),
    ],
  };
  process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
  process.exit(readyServerOnly ? 0 : 1);
}

async function launchServeProcess({ binary, ui, home, logDir, port, hosted, databaseUrl, databaseInitUrl }) {
  mkdirSync(logDir, { recursive: true });
  const stdoutPath = join(logDir, "serve.stdout.log");
  const stderrPath = join(logDir, "serve.stderr.log");
  const stdoutStartOffset = existsSync(stdoutPath) ? statSync(stdoutPath).size : 0;
  const stderrStartOffset = existsSync(stderrPath) ? statSync(stderrPath).size : 0;
  const outFd = openSync(stdoutPath, "a");
  const errFd = openSync(stderrPath, "a");
  let spawnError = null;
  const hostedEnv =
    hosted === undefined
      ? {}
      : {
          NEHA_DEPLOYMENT_MODE: "standalone",
          NEHA_DOMAIN: "localhost",
          NEHA_PUBLIC_URL: `http://localhost:${port}`,
          NEHA_PG_RUNTIME_ROLE: "neha_runtime",
          NEHA_PG_GATEWAY_ROLE: "neha_gateway",
          ...(databaseUrl === undefined ? {} : { NEHA_DATABASE_URL: databaseUrl }),
          ...(databaseInitUrl === undefined ? {} : { NEHA_PG_INIT_DATABASE_URL: databaseInitUrl }),
          ...(hosted === "multi" ? { NEHA_MULTI_SPACE: "1" } : {}),
        };
  if (hosted !== undefined && !/^\d+$/.test(String(port))) {
    fail("launch --hosted needs an explicit --port");
  }
  const child = spawn(binary, ["serve", "--port", String(port), "--ui", ui], {
    detached: true,
    env: cleanChildEnv({
      NEHA_HOME: home,
      NEHA_ENV: "production",
      NEHA_LOG: "warn",
      NEHA_LOG_FORMAT: "text",
      ...hostedEnv,
    }),
    stdio: ["ignore", outFd, errFd],
  });
  child.once("error", (err) => { spawnError = err; });
  child.unref();
  closeSync(outFd);
  closeSync(errFd);

  const readSinceStart = (filePath, offset) =>
    existsSync(filePath) ? readFileSync(filePath).subarray(offset).toString("utf8") : "";

  let origin = hosted === undefined ? null : `http://localhost:${port}`;
  let setupUrl = null;
  const deadline = Date.now() + 60_000;
  while (Date.now() < deadline) {
    if (spawnError) fail(`failed to spawn neha serve (${binary}): ${spawnError.message}`);
    if (!child.pid || !isPidAlive(child.pid)) {
      const stderr = readSinceStart(stderrPath, stderrStartOffset);
      const stdout = readSinceStart(stdoutPath, stdoutStartOffset);
      fail(`neha serve exited early\nstdout:\n${stdout}\nstderr:\n${stderr}`);
    }
    const text = readSinceStart(stdoutPath, stdoutStartOffset);
    const setupMatch = /Setup: (http:\/\/\S+)/.exec(text);
    if (setupMatch) setupUrl = setupMatch[1];
    const originMatch = /(?:Local browser|Open in a browser): (http:\/\/\S+)/.exec(text);
    if (originMatch && hosted === undefined) origin = originMatch[1].replace(/\/+$/, "");
    // A subdomain deployment writes the one-time Operator token to a file and
    // prints how to use it; answer with the same URL shape the browser opens.
    if (hosted === "multi" && setupUrl === null && existsSync(join(home, "host", "operator-token"))) {
      const token = readFileSync(join(home, "host", "operator-token"), "utf8").trim();
      if (token !== "") setupUrl = `${origin}/setup#${token}`;
    }
    if (origin !== null) {
      try {
        const probe = await httpRequest(origin, "/api/host/config");
        if (probe.status === 200) {
          // The one-time setup line is printed just after the listener opens;
          // read it once more so a hosted run records the Operator entry.
          if (hosted !== undefined && setupUrl === null) {
            for (let attempt = 0; attempt < 20 && setupUrl === null; attempt += 1) {
              const finalText = readSinceStart(stdoutPath, stdoutStartOffset);
              const finalSetup = /Setup: (http:\/\/\S+)/.exec(finalText);
              if (finalSetup) setupUrl = finalSetup[1];
              else await delay(100);
            }
            if (setupUrl === null && existsSync(join(home, "host", "operator-token"))) {
              const token = readFileSync(join(home, "host", "operator-token"), "utf8").trim();
              if (token !== "") setupUrl = `${origin}/setup#${token}`;
            }
          }
          return { pid: child.pid, origin, setupUrl, stdoutPath, stderrPath };
        }
      } catch {
        // Still listening/binding; retry until deadline.
      }
    }
    await delay(100);
  }
  await stopPid(child.pid, "neha-serve");
  const stderr = readSinceStart(stderrPath, stderrStartOffset);
  const stdout = readSinceStart(stdoutPath, stdoutStartOffset);
  fail(`neha serve did not become ready within 60s\nstdout:\n${stdout}\nstderr:\n${stderr}`);
}

// A Hosted Deployment runs on PostgreSQL. Start a disposable one on an
// ephemeral loopback port so a verification run needs no preconfigured database.
async function launchVerifyPostgres(logDir) {
  mkdirSync(logDir, { recursive: true });
  const container = `neha-verify-pg-${process.pid}-${Date.now().toString(36)}`;
  const started = await runCommand("docker", [
    "run", "-d", "--name", container,
    "--tmpfs", "/var/lib/postgresql/data:rw,size=2g",
    "-e", "POSTGRES_USER=postgres", "-e", "POSTGRES_PASSWORD=postgres", "-e", "POSTGRES_DB=neha",
    "-p", "127.0.0.1::5432", "postgres:17-alpine",
  ]);
  if (started.exitCode !== 0) {
    fail(`a Hosted verification run needs Docker for its disposable PostgreSQL: ${started.stderr.trim()}`);
  }
  try {
    const deadline = Date.now() + 60_000;
    let ready = false;
    while (Date.now() < deadline) {
      const probe = await runCommand("docker", ["exec", container, "pg_isready", "-U", "neha", "-d", "neha"]);
      if (probe.exitCode === 0) { ready = true; break; }
      await delay(1000);
    }
    if (!ready) fail("the disposable PostgreSQL did not become ready within 60s");
    // The Deployment refuses a superuser or BYPASSRLS runtime role; the Space
    // tables are owned by a plain login role.
    const createRole = await runCommand("docker", [
      "exec", container, "psql", "-U", "postgres", "-d", "neha", "-v", "ON_ERROR_STOP=1", "-c",
      "CREATE ROLE neha_runtime LOGIN PASSWORD 'neha_runtime' NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS;"
      + " CREATE ROLE neha_gateway LOGIN PASSWORD 'neha_gateway' NOSUPERUSER NOCREATEDB NOCREATEROLE NOBYPASSRLS;",
    ]);
    if (createRole.exitCode !== 0) fail(`could not create the verification role: ${createRole.stderr.trim()}`);
    const mapped = await runCommand("docker", ["port", container, "5432"]);
    const line = mapped.stdout.trim().split("\n").find((entry) => entry.includes(":")) ?? "";
    const port = line.slice(line.lastIndexOf(":") + 1);
    if (!/^\d+$/.test(port)) fail(`could not read the disposable PostgreSQL port: ${mapped.stdout.trim()}`);
    return {
      container,
      url: `postgres://neha_runtime:neha_runtime@127.0.0.1:${port}/neha`,
      initUrl: `postgres://postgres:postgres@127.0.0.1:${port}/neha`,
    };
  } catch (error) {
    await runCommand("docker", ["rm", "-f", container]);
    throw error;
  }
}

async function launchMockModel(logDir) {
  mkdirSync(logDir, { recursive: true });
  const portFile = join(logDir, "mock-model.port");
  const logFile = join(logDir, "mock-model.log");
  rmSync(portFile, { force: true });
  const fd = openSync(logFile, "a");
  let spawnError = null;
  const child = spawn(process.execPath, [fileURLToPath(import.meta.url), "_mock-model", "--port-file", portFile], {
    detached: true,
    stdio: ["ignore", fd, fd],
  });
  child.once("error", (err) => { spawnError = err; });
  child.unref();
  closeSync(fd);

  const deadline = Date.now() + 15_000;
  while (Date.now() < deadline) {
    if (spawnError) fail(`failed to spawn mock model server: ${spawnError.message}`);
    if (!child.pid || !isPidAlive(child.pid)) {
      const log = existsSync(logFile) ? readFileSync(logFile, "utf8") : "";
      fail(`mock model server exited early:\n${log}`);
    }
    if (existsSync(portFile)) {
      const raw = readFileSync(portFile, "utf8").trim();
      if (/^\d+$/.test(raw)) {
        const port = Number(raw);
        const health = await httpRequest(`http://127.0.0.1:${port}`, "/health").catch(() => null);
        if (health?.status === 200) {
          return { mockPid: child.pid, mockUrl: `http://127.0.0.1:${port}/v1`, mockPort: port };
        }
      }
    }
    await delay(50);
  }
  await stopPid(child.pid, "mock-model");
  fail("mock model server did not become ready within 15s");
}

async function cmdLaunch(flags) {
  const statePath = assertOutsideRepo(flags.state ?? DEFAULT_STATE, "--state");
  if (existsSync(statePath)) {
    const existing = readState(statePath);
    if (isPidAlive(existing.pid) || isPidAlive(existing.mockPid)) {
      fail(`state file ${statePath} already tracks running process(es); run 'teardown --state ${statePath}' first`);
    }
  }
  const binary = detectBinary(flags.binary);
  const ui = detectUi(flags.ui);
  if (!existsSync(binary) || !statSync(binary).isFile()) {
    fail(`neha binary not found at ${binary}; run 'just build' first`);
  }
  if (!existsSync(join(ui, "index.html"))) fail(`UI bundle not found at ${ui}; run 'pnpm --dir ui run build'`);

  const home = flags.home
    ? assertSafeDisposableDir(flags.home, "--home")
    : assertSafeDisposableDir(mkdtempSync(join(tmpdir(), "neha-verify-home-")), "--home");
  mkdirSync(home, { recursive: true });
  const logDir = assertSafeDisposableDir(`${home}-logs`, "logDir");
  mkdirSync(logDir, { recursive: true });
  const port = flags.port ?? "0";
  const hosted = flags.hosted;
  if (hosted !== undefined && hosted !== "single" && hosted !== "multi") {
    fail("--hosted takes 'single' or 'multi'");
  }
  if (hosted !== undefined && port === "0") {
    fail("launch --hosted needs an explicit --port");
  }

  let mock = { mockPid: null, mockUrl: null, mockPort: null };
  if (flags["with-mock-model"]) {
    mock = await launchMockModel(logDir);
  }
  let postgres = { container: null, url: null, initUrl: null };
  if (hosted !== undefined && !process.env.NEHA_DATABASE_URL) {
    postgres = await launchVerifyPostgres(logDir);
  }
  let serve;
  try {
    serve = await launchServeProcess({
      binary,
      ui,
      home,
      logDir,
      port,
      hosted,
      databaseUrl: process.env.NEHA_DATABASE_URL ?? postgres.url ?? undefined,
      databaseInitUrl: process.env.NEHA_PG_INIT_DATABASE_URL ?? postgres.initUrl ?? undefined,
    });
  } catch (error) {
    if (mock.mockPid) await stopPid(mock.mockPid, "mock-model");
    if (postgres.container) await runCommand("docker", ["rm", "-f", postgres.container]);
    throw error;
  }

  const state = {
    pid: serve.pid,
    hosted: hosted ?? null,
    postgresContainer: postgres.container,
    mockPid: mock.mockPid,
    origin: serve.origin,
    setupUrl: serve.setupUrl,
    mockUrl: mock.mockUrl,
    mockPort: mock.mockPort,
    home,
    logDir,
    binary,
    ui,
    stdoutPath: serve.stdoutPath,
    stderrPath: serve.stderrPath,
    owner: null,
    startedAt: new Date().toISOString(),
  };
  writeJsonSecure(statePath, state);
  process.stdout.write(`${JSON.stringify({ ok: true, statePath, ...state }, null, 2)}\n`);
}

async function doSetupOwner(state, username, password) {
  if (!state.setupUrl) fail("state has no setupUrl (Space may already be initialized)");
  const url = new URL(state.setupUrl);
  const token = decodeURIComponent(url.hash.replace(/^#/, ""));
  if (!token) fail("setupUrl carries no one-time setup token");
  // A Hosted Deployment identifies its Accounts by email; a Local one by
  // username. The caller passes the address in --username for a Hosted run.
  const identifier =
    state.hosted === null
      ? { username }
      : { email: username.includes("@") ? username : `${username}@example.test` };
  const setup = await httpRequest(state.origin, "/api/host/setup", {
    method: "POST",
    body: { token, ...identifier, display_name: "Verify Owner", password },
  });
  if (setup.status !== 200 || setup.json?.id === undefined) {
    fail(`owner setup failed (${setup.status}): ${setup.text}`);
  }
  const cookie = cookieHeaderOf(setup);
  const me = await httpRequest(state.origin, "/api/host/me", { cookie });
  if (me.status !== 200 || me.json?.id !== setup.json.id) {
    fail(`/api/host/me did not match setup owner (${me.status}): ${me.text}`);
  }
  return {
    accountId: setup.json.id,
    username: state.hosted === null ? username : identifier.email,
    password,
    cookie,
  };
}

async function cmdSetupOwner(flags) {
  const statePath = resolve(flags.state ?? DEFAULT_STATE);
  assertOutsideRepo(statePath, "--state");
  const state = readState(statePath);
  const username = String(flags.username ?? "verify-owner");
  const password = String(flags.password ?? "verify-owner-password");
  const owner = await doSetupOwner(state, username, password);
  state.owner = owner;
  writeJsonSecure(statePath, state);
  process.stdout.write(`${JSON.stringify({
    ok: true,
    accountId: owner.accountId,
    username: owner.username,
    origin: state.origin,
  }, null, 2)}\n`);
}

async function cmdCreateSpace(flags) {
  const statePath = assertOutsideRepo(flags.state ?? DEFAULT_STATE, "--state");
  const state = readState(statePath);
  if (!state.owner?.cookie) fail("create-space needs the Owner from 'setup-owner' first");
  const name = String(flags.name ?? "Work");
  const body = { name, ...(flags.address === undefined ? {} : { address: String(flags.address) }) };
  const created = await httpRequest(state.origin, "/api/host/spaces", {
    method: "POST",
    body,
    cookie: state.owner.cookie,
  });
  const taken = created.status === 403 && /address is taken/.test(created.text);
  if (created.status !== 200 && created.status !== 201 && created.status !== 409 && !taken) {
    fail(`Space creation failed (${created.status}): ${created.text}`);
  }
  const spaces = await httpRequest(state.origin, "/api/host/spaces", {
    cookie: state.owner.cookie,
  });
  const list = spaces.json?.spaces ?? [];
  state.spaces = list;
  writeJsonSecure(statePath, state);
  process.stdout.write(`${JSON.stringify({
    ok: true,
    created: created.json ?? null,
    spaces: list.map((space) => ({ id: space.id, address: space.address, name: space.name })),
  }, null, 2)}\n`);
}

async function cmdCli(flags) {
  const statePath = assertOutsideRepo(flags.state ?? DEFAULT_STATE, "--state");
  const args = flags["--"] ?? [];
  if (args.length === 0) fail("pass CLI arguments after '--', e.g.: cli -- --version");
  let binary;
  let home;
  if (existsSync(statePath)) {
    const state = readState(statePath);
    binary = state.binary;
    home = state.home;
  } else {
    binary = detectBinary(flags.binary);
    home = flags.home ? assertOutsideRepo(flags.home, "--home") : null;
  }
  if (!existsSync(binary)) fail(`neha binary not found: ${binary}`);
  const env = cleanChildEnv(home ? { NEHA_HOME: home } : {});
  const result = await runCommand(binary, args, { env });
  process.stdout.write(`${JSON.stringify({
    ok: result.exitCode === 0,
    exitCode: result.exitCode,
    binary,
    args,
    stdout: result.stdout,
    stderr: result.stderr,
  }, null, 2)}\n`);
  process.exit(result.exitCode);
}

async function cmdSmoke(flags) {
  const wantBrowser = Boolean(flags.browser);
  const wantServerOnly = Boolean(flags["server-only"]);
  if (wantBrowser && wantServerOnly) fail("pass at most one of --browser or --server-only");
  const mode = wantBrowser ? "browser" : "server-only";

  const statePath = assertOutsideRepo(flags.state ?? DEFAULT_STATE, "--state");
  const state = readState(statePath);

  const evidenceDir = assertOutsideRepo(
    flags["evidence-dir"] ?? join(tmpdir(), `neha-verify-evidence-${Date.now()}`),
    "--evidence-dir",
  );
  if (state.home) assertDisjointPaths(evidenceDir, state.home, "--evidence-dir", "state.home");
  const logDir = state.logDir ?? (state.home ? `${state.home}-logs` : null);
  if (logDir) assertDisjointPaths(evidenceDir, logDir, "--evidence-dir", "state.logDir");
  mkdirSync(evidenceDir, { recursive: true });

  if (mode === "browser") {
    let chromium;
    try {
      ({ chromium } = await loadPlaywright());
    } catch (error) {
      fail(
        `--browser requires Playwright (never silently degrading to --server-only): ${error.message}\n` +
          "Install with: pnpm --dir scripts/e2e install --frozen-lockfile",
      );
    }
    const launchOptions = { headless: true };
    const chromiumExec = flags.chromium ?? process.env.NEHA_SMOKE_CHROMIUM ?? "";
    if (chromiumExec) launchOptions.executablePath = chromiumExec;
    const browser = await chromium.launch(launchOptions);
    const context = await browser.newContext({ locale: "en-US" });
    const page = await context.newPage();
    const pageErrors = [];
    page.on("pageerror", (err) => pageErrors.push(String(err)));
    try {
      const targetUrl = state.setupUrl ?? state.origin;
      const response = await page.goto(targetUrl, { waitUntil: "networkidle" });
      const httpStatus = response?.status() ?? null;
      const httpOk = Boolean(response && response.ok());
      const screenshotPath = join(evidenceDir, "browser-entry.png");
      await page.screenshot({ path: screenshotPath, fullPage: true });
      const proof = {
        ok: httpOk && pageErrors.length === 0,
        mode: "browser",
        verifiedAt: new Date().toISOString(),
        origin: state.origin,
        url: page.url(),
        httpStatus,
        title: await page.title(),
        screenshot: screenshotPath,
        pageErrors,
      };
      writeFileSync(join(evidenceDir, "proof.json"), `${JSON.stringify(proof, null, 2)}\n`, "utf8");
      process.stdout.write(`${JSON.stringify(proof, null, 2)}\n`);
      if (!httpOk) fail(`entry page returned HTTP ${httpStatus ?? "no-response"} at ${targetUrl}`);
      if (pageErrors.length > 0) fail(`page errors observed: ${pageErrors.join("; ")}`);
    } finally {
      await browser.close();
    }
    return;
  }

  // Server-only live proof against the real `neha` binary + bundled UI + offline backup/verify/restore.
  const checks = {};
  const configResp = await httpRequest(state.origin, "/api/host/config");
  if (configResp.status !== 200) fail(`/api/host/config returned ${configResp.status}`);
  checks.hostConfig = { status: configResp.status, deploymentMode: configResp.json?.deployment_mode ?? null };

  const setupHtml = await httpRequest(state.origin, "/setup");
  if (setupHtml.status !== 200 || !setupHtml.text.toLowerCase().includes("<!doctype html")) {
    fail(`/setup did not serve bundled UI HTML (${setupHtml.status})`);
  }
  checks.bundledUi = { status: setupHtml.status, bytes: setupHtml.text.length };

  const unauthMe = await httpRequest(state.origin, "/api/host/me");
  if (unauthMe.status !== 401) {
    fail(`unauthenticated /api/host/me must return 401, got ${unauthMe.status}`);
  }
  checks.unauthenticatedMeRejected = { status: unauthMe.status };

  let owner = state.owner;
  if (!owner) {
    owner = await doSetupOwner(state, "verify-owner", "verify-owner-password");
    state.owner = owner;
    writeJsonSecure(statePath, state);
  }
  const authedMe = await httpRequest(state.origin, "/api/host/me", { cookie: owner.cookie });
  if (authedMe.status !== 200 || authedMe.json?.id !== owner.accountId) {
    fail(`authenticated /api/host/me mismatch (${authedMe.status}): ${authedMe.text}`);
  }
  checks.ownerSession = { status: authedMe.status, accountId: owner.accountId, username: owner.username };

  if (state.mockUrl) {
    const modelsResp = await httpRequest(state.mockUrl.replace(/\/v1$/, ""), "/v1/models");
    if (modelsResp.status !== 200) fail(`mock model /v1/models returned ${modelsResp.status}`);
    checks.mockModel = { status: modelsResp.status, models: modelsResp.json?.data?.map((m) => m.id) ?? [] };
  }

  // Offline deployment backup -> verify -> restore -> restart -> login survival proof.
  await stopPid(state.pid, "neha-serve");
  state.pid = null;
  writeJsonSecure(statePath, state);
  const backupDir = `${state.home}-verify-snapshot`;
  rmSync(backupDir, { recursive: true, force: true });
  try {
    for (const [stepName, args] of [
      ["backup", ["deployment", "backup", "--data", state.home, "--to", backupDir]],
      ["verify", ["deployment", "verify", "--from", backupDir]],
      ["restore", ["deployment", "restore", "--from", backupDir, "--data", state.home, "--force"]],
    ]) {
      const res = await runCommand(state.binary, args);
      if (res.exitCode !== 0) {
        fail(`neha ${args.join(" ")} failed (${res.exitCode}):\n${res.stdout}\n${res.stderr}`);
      }
      checks[`deployment_${stepName}`] = { exitCode: res.exitCode };
    }
  } finally {
    rmSync(backupDir, { recursive: true, force: true });
    cleanRestoreLeftovers(state.home);
  }

  const restarted = await launchServeProcess({
    binary: state.binary,
    ui: state.ui,
    home: state.home,
    logDir: state.logDir ?? `${state.home}-logs`,
    port: "0",
  });
  state.pid = restarted.pid;
  state.origin = restarted.origin;
  state.setupUrl = restarted.setupUrl;
  writeJsonSecure(statePath, state);

  const login = await httpRequest(state.origin, "/api/host/login", {
    method: "POST",
    body: { identifier: owner.username, password: owner.password },
  });
  if (login.status !== 200) fail(`login after restore failed (${login.status}): ${login.text}`);
  const restoredCookie = cookieHeaderOf(login);
  const restoredMe = await httpRequest(state.origin, "/api/host/me", { cookie: restoredCookie });
  if (restoredMe.status !== 200 || restoredMe.json?.id !== owner.accountId) {
    fail(`account after restore mismatch (${restoredMe.status}): ${restoredMe.text}`);
  }
  state.owner = { ...owner, cookie: restoredCookie };
  writeJsonSecure(statePath, state);
  checks.loginAfterRestore = { status: restoredMe.status, accountId: restoredMe.json.id };

  const proof = {
    ok: true,
    mode: "server-only",
    verifiedAt: new Date().toISOString(),
    binary: state.binary,
    origin: state.origin,
    evidenceDir,
    checks,
  };
  const proofPath = join(evidenceDir, "proof.json");
  writeFileSync(proofPath, `${JSON.stringify(proof, null, 2)}\n`, "utf8");
  process.stdout.write(`${JSON.stringify({ ...proof, proofPath }, null, 2)}\n`);
}

async function cmdTeardown(flags) {
  const statePath = assertOutsideRepo(flags.state ?? DEFAULT_STATE, "--state");
  if (!existsSync(statePath)) {
    process.stdout.write(`${JSON.stringify({ ok: true, status: "no-state-file", statePath }, null, 2)}\n`);
    return;
  }
  const state = readState(statePath);
  const stopped = [];
  if (state.pid) stopped.push(await stopPid(state.pid, "neha-serve"));
  if (state.mockPid) stopped.push(await stopPid(state.mockPid, "mock-model"));
  if (state.postgresContainer) {
    const removed = await runCommand("docker", ["rm", "-f", state.postgresContainer]);
    stopped.push({ label: "postgres", container: state.postgresContainer, status: removed.exitCode === 0 ? "removed" : "missing" });
  }

  let homeRemoved = false;
  if (!flags["keep-home"] && state.home) {
    const safeHome = assertSafeDisposableDir(state.home, "state.home");
    const safeLogDir = assertSafeDisposableDir(state.logDir ?? `${safeHome}-logs`, "state.logDir");
    const safeSnapshotDir = assertSafeDisposableDir(`${safeHome}-verify-snapshot`, "snapshotDir");
    rmSync(safeHome, { recursive: true, force: true });
    rmSync(safeLogDir, { recursive: true, force: true });
    rmSync(safeSnapshotDir, { recursive: true, force: true });
    cleanRestoreLeftovers(safeHome);
    homeRemoved = true;
  }
  rmSync(statePath, { force: true });
  process.stdout.write(`${JSON.stringify({
    ok: true,
    stopped,
    homeRemoved,
    stateRemoved: true,
    note: "evidence directories are never deleted by teardown",
  }, null, 2)}\n`);
}

async function main() {
  const [command, ...rest] = process.argv.slice(2);
  if (!command || !COMMAND_FLAGS[command]) {
    fail("usage: control-neha.mjs <doctor|launch|setup-owner|create-space|cli|smoke|teardown> [flags]");
  }
  const { flags } = parseFlags(rest, command);
  switch (command) {
    case "doctor":
      await cmdDoctor(flags);
      break;
    case "launch":
      await cmdLaunch(flags);
      break;
    case "setup-owner":
      await cmdSetupOwner(flags);
      break;
    case "create-space":
      await cmdCreateSpace(flags);
      break;
    case "cli":
      await cmdCli(flags);
      break;
    case "smoke":
      await cmdSmoke(flags);
      break;
    case "teardown":
      await cmdTeardown(flags);
      break;
    case "_mock-model":
      if (!flags["port-file"]) fail("_mock-model requires --port-file");
      await runMockModelServer(resolve(flags["port-file"]));
      break;
    default:
      fail("usage: control-neha.mjs <doctor|launch|setup-owner|create-space|cli|smoke|teardown> [flags]");
  }
}

main().catch((error) => {
  process.stderr.write(`control-neha: ERROR: ${error.stack ?? error}\n`);
  process.exit(1);
});
