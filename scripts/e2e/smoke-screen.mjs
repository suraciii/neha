#!/usr/bin/env node
// Focused, offline smoke for the Computer Use control plane and the local
// Computer MCP host.
//
// It runs three checks that need neither an external network nor a browser:
//   1. a loopback-only fixture page answers with its marker text;
//   2. the real `neha serve` binary serves the bundled UI and accepts Owner
//      setup and `/api/host/config`;
//   3. `neha computer mcp add|list|test` starts a loopback stdio echo server
//      over the machine's own Computer home and lists its tool.
//
// A Hosted worker's screen capture, noVNC takeover, and Hosted browser tools
// need a Hosted Deployment with a Docker worker container and are covered by
// the Rust screen/browser tests and the Hosted worker harness; this script
// records that path as SKIPPED with the exact prerequisite instead of
// pretending it ran. `--require-hosted` turns that skip into a failure.
import { spawn, spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repository = resolve(here, "..", "..");

function parseArguments(argv) {
  const options = {
    binary: process.env.NEHA_SMOKE_BINARY ?? join(repository, "target", "release-fast", "neha"),
    ui: process.env.NEHA_SMOKE_UI ?? join(repository, "ui", "dist"),
    keep: process.env.NEHA_SMOKE_KEEP === "1",
    requireHosted: false,
    evidence: null,
  };
  for (let index = 0; index < argv.length; index += 1) {
    const argument = argv[index];
    if (argument === "--keep") options.keep = true;
    else if (argument === "--require-hosted") options.requireHosted = true;
    else if (argument === "--binary") options.binary = argv[++index];
    else if (argument === "--ui") options.ui = argv[++index];
    else if (argument === "--evidence") options.evidence = argv[++index];
    else throw new Error(`unknown argument: ${argument}`);
  }
  return options;
}

function log(message) {
  process.stdout.write(`smoke-screen: ${message}\n`);
}

function fail(message) {
  throw new Error(message);
}

function delay(milliseconds) {
  return new Promise((done) => setTimeout(done, milliseconds));
}

function run(command, arguments_, options = {}) {
  const result = spawnSync(command, arguments_, {
    encoding: "utf8",
    env: { ...process.env, ...(options.env ?? {}) },
  });
  if (result.error) throw result.error;
  return result;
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
    this.exited = false;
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
      const setup = /Setup: (http:\/\/\S+)/.exec(this.stdout);
      if (setup) this.setupUrl = setup[1];
      const browser = /(?:Local browser|Open in a browser): (http:\/\/\S+)/.exec(this.stdout);
      if (browser) this.origin = browser[1].replace(/\/+$/, "");
    });
    this.child.stderr.on("data", (chunk) => {
      this.stderr += chunk;
    });
    this.child.once("exit", () => {
      this.exited = true;
    });
    const deadline = Date.now() + 60_000;
    while (Date.now() < deadline) {
      if (this.exited) {
        fail(`neha serve exited early\nstdout:\n${this.stdout}\nstderr:\n${this.stderr}`);
      }
      if (this.origin && this.setupUrl) {
        const probe = await request(this.origin, "/api/host/config").catch(() => null);
        if (probe?.status === 200) return this;
      }
      await delay(50);
    }
    fail(`neha serve did not report its URLs in 60s\nstdout:\n${this.stdout}\nstderr:\n${this.stderr}`);
  }

  async stop() {
    if (!this.child || this.exited) return;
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

const ECHO_SERVER = `#!/usr/bin/env node
// Minimal newline-delimited JSON-RPC MCP server used by smoke-screen.
const readline = require("node:readline");
const lines = readline.createInterface({ input: process.stdin });
const send = (value) => process.stdout.write(JSON.stringify(value) + "\\n");
lines.on("line", (line) => {
  if (!line.trim()) return;
  let message;
  try { message = JSON.parse(line); } catch { return; }
  if (message.method === "initialize") {
    send({ jsonrpc: "2.0", id: message.id, result: {
      protocolVersion: "2025-06-18",
      capabilities: { tools: {} },
      serverInfo: { name: "echo", version: "1" },
    }});
  } else if (message.method === "tools/list") {
    send({ jsonrpc: "2.0", id: message.id, result: { tools: [{
      name: "echo",
      description: "Echo the given text.",
      inputSchema: { type: "object", properties: { text: { type: "string" } } },
    }]}});
  } else if (message.method === "tools/call") {
    const text = message.params?.arguments?.text ?? "";
    send({ jsonrpc: "2.0", id: message.id, result: {
      content: [{ type: "text", text: String(text) }],
    }});
  } else if (message.id !== undefined) {
    send({ jsonrpc: "2.0", id: message.id, result: {} });
  }
});
`;

async function main() {
  const options = parseArguments(process.argv.slice(2));
  if (!existsSync(options.binary)) fail(`neha binary not found at ${options.binary}`);
  if (!existsSync(join(options.ui, "index.html"))) fail(`UI bundle not found at ${options.ui}`);
  const checks = {};

  // 1. A loopback-only page stands in for the page a Hosted browser opens;
  //    it needs no network.
  const marker = `neha-screen-smoke-${process.pid}`;
  const page = createServer((request, response) => {
    response.writeHead(200, { "content-type": "text/html" });
    response.end(`<!doctype html><title>Smoke</title><p id="marker">${marker}</p>`);
  });
  await new Promise((done) => page.listen(0, "127.0.0.1", done));
  const pageUrl = `http://127.0.0.1:${page.address().port}/`;
  try {
    const fetched = await fetch(pageUrl);
    const html = await fetched.text();
    if (fetched.status !== 200 || !html.includes(marker)) fail("loopback fixture page did not answer");
    checks.loopbackPage = { url: pageUrl, marker };
    log(`loopback fixture page answered at ${pageUrl}`);
  } finally {
    await new Promise((done) => page.close(done));
  }

  const scratch = mkdtempSync(join(tmpdir(), "neha-smoke-screen-"));
  const home = join(scratch, "deployment");
  const computerHome = join(scratch, "computer-home");
  const echoPath = join(scratch, "echo-mcp.cjs");
  writeFileSync(echoPath, ECHO_SERVER, "utf8");
  let serve = null;
  try {
    // 2. Real server entry: Owner setup, bundled UI, and host config.
    serve = await new Serve(options.binary, home, options.ui).start();
    const token = decodeURIComponent(new URL(serve.setupUrl).hash.replace(/^#/, ""));
    const setup = await request(serve.origin, "/api/host/setup", {
      method: "POST",
      body: { token, username: "smoke-owner", password: "smoke-owner-password" },
    });
    if (setup.status !== 200 || setup.json?.id === undefined) {
      fail(`Owner setup failed (${setup.status}): ${setup.text}`);
    }
    const cookie = setup.setCookie.map((value) => value.split(";")[0]).join("; ");
    const config = await request(serve.origin, "/api/host/config", { cookie });
    if (config.status !== 200) fail(`/api/host/config returned ${config.status}`);
    const ui = await request(serve.origin, "/setup");
    if (ui.status !== 200 || !ui.text.toLowerCase().includes("<!doctype html>")) {
      fail(`bundled UI was not served (${ui.status})`);
    }
    checks.controlPlane = {
      origin: serve.origin,
      owner: setup.json.id,
      configStatus: config.status,
      bundledUiBytes: ui.text.length,
    };
    log("owner setup, /api/host/config, and bundled UI passed");
    await serve.stop();
    serve = null;

    // 3. Computer MCP host through the real CLI, pointing at the loopback
    //    echo stdio server in a disposable Computer home.
    const env = { NEHA_COMPUTER_HOME: computerHome };
    const add = run(
      options.binary,
      ["computer", "mcp", "add", "echo", "--command", process.execPath, "--args", echoPath],
      { env },
    );
    if (add.status !== 0) fail(`computer mcp add failed: ${add.stderr}`);
    const list = run(options.binary, ["computer", "mcp", "list"], { env });
    if (list.status !== 0 || !list.stdout.includes("echo\tconfigured")) {
      fail(`computer mcp list did not name the server: ${list.stdout}${list.stderr}`);
    }
    const test = run(options.binary, ["computer", "mcp", "test", "echo"], { env });
    if (test.status !== 0 || !test.stdout.includes("echo: connected") || !test.stdout.includes("- echo")) {
      fail(`computer mcp test failed: ${test.stdout}${test.stderr}`);
    }
    checks.computerMcpEcho = {
      configured: true,
      connected: true,
      tool: "echo",
    };
    log("neha computer mcp add/list/test connected the echo server over stdio");

    // 4. Hosted worker screen/browser/noVNC path: record a truthful skip.
    const workerImage = run("docker", ["image", "inspect", "neha-worker:dev"]);
    const dockerAvailable = workerImage.status === 0;
    const hosted = {
      status: "SKIPPED",
      prerequisite: "a Hosted Deployment plus a Docker worker container (neha-worker:dev)",
      dockerWorkerImagePresent: dockerAvailable,
      note: "Hosted screen frames, noVNC takeover, browser_navigate/browser_snapshot, and frame dedup are exercised by the Rust Hosted screen/browser tests and the Hosted worker harness; this offline script does not start containers.",
    };
    checks.hostedWorkerScreen = hosted;
    log(`hosted worker screen/browser: ${hosted.status} (${hosted.prerequisite}; image present: ${dockerAvailable})`);
    if (options.requireHosted) {
      fail("--require-hosted was set, but this script does not drive a Hosted worker container");
    }
  } finally {
    if (serve) await serve.stop();
    if (!options.keep) rmSync(scratch, { recursive: true, force: true });
    else log(`kept ${scratch}`);
  }

  const proof = {
    ok: true,
    mode: "server-only+cli",
    verifiedAt: new Date().toISOString(),
    binary: options.binary,
    ui: options.ui,
    checks,
  };
  if (options.evidence) {
    writeFileSync(join(options.evidence, "smoke-screen.proof.json"), `${JSON.stringify(proof, null, 2)}\n`, "utf8");
  }
  process.stdout.write(`${JSON.stringify(proof, null, 2)}\n`);
}

main().catch((error) => {
  process.stderr.write(`smoke-screen: FAILED: ${error.stack ?? error}\n`);
  process.exit(1);
});
