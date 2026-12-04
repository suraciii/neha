const assert = require("node:assert/strict");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");
const { test } = require("node:test");
const { EventEmitter, once } = require("node:events");
const childProcess = require("node:child_process");
const vm = require("node:vm");

const { localComputerId } = require("../src/local-computer");

function fixture(t, body) {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "neha-local-computer-"));
  t.after(() => fs.rmSync(home, { recursive: true, force: true }));
  const file = path.join(home, "computer.json");
  fs.writeFileSync(file, typeof body === "string" ? body : JSON.stringify(body));
  return file;
}

test("returns only the paired Computer id for the matching Local Space", (t) => {
  const file = fixture(t, {
    space_url: "http://127.0.0.1:7337",
    computer: "p1",
    token: "never expose this",
    workspace: "/work",
  });
  assert.equal(localComputerId(file, "http://127.0.0.1:7337"), "p1");
});

test("does not hand a Local Space another pairing's Computer id", (t) => {
  const file = fixture(t, {
    space_url: "http://127.0.0.1:7337",
    computer: "p1",
    token: "never expose this",
  });
  assert.equal(localComputerId(file, "http://127.0.0.1:7444"), null);
});

test("returns null for a missing or unreadable pairing", (t) => {
  assert.equal(localComputerId(path.join(os.tmpdir(), "missing-computer.json"), "http://127.0.0.1:7337"), null);
  const file = fixture(t, "not json");
  assert.equal(localComputerId(file, "http://127.0.0.1:7337"), null);
});

test("the native menu follows the daemon and Stop closes every viewer", { timeout: 5000 }, async (t) => {
  const updates = new EventEmitter();
  let menu;
  let daemon;
  const electron = {
    app: { requestSingleInstanceLock: () => false, quit() {}, getPath: os.tmpdir },
    protocol: { registerSchemesAsPrivileged() {} },
    Menu: { buildFromTemplate: value => value, setApplicationMenu(template) {
      menu = template.find(item => item.label === "Local Computer").submenu;
      updates.emit("menu");
    } },
    // No window, view or tray API: reporting activity needs only the native menu.
  };
  const src = path.join(__dirname, "../src");
  const context = vm.createContext({
    __dirname: src, console: { error() {} },
    process: { env: { NEHA_LOG: "off", NEHA_LOG_FORMAT: "text" }, platform: process.platform,
      stdout: { write() {} }, stderr: { write() {} } },
    require(name) {
      if (name === "electron") return electron;
      if (name === "./logs") return { redactText: String, configure: () => ({ info() {}, scope: () => ({ error() {} }) }) };
      if (name === "node:child_process") return { ...childProcess, spawn(_binary, args, options) {
        assert.deepEqual([...args.slice(0, 2)], ["computer", "run"]);
        assert.equal(options.env.NEHA_LOG_FORMAT, "json");
        assert.match(options.env.NEHA_LOG, /neha::computer::status=debug/);
        // Two open pipes stand in for established viewer connections. Like the
        // bridges in the bundled daemon, they live in the child being stopped.
        daemon = childProcess.spawn(process.execPath, ["-e", "process.stdin.pipe(process.stderr)"], {
          stdio: ["pipe", "pipe", "pipe", "pipe", "pipe"], windowsHide: true,
        });
        return daemon;
      } };
      return require(name.startsWith("./") ? path.join(src, name) : name);
    },
  });
  vm.runInContext(fs.readFileSync(path.join(src, "main.js"), "utf8"), context);
  vm.runInContext('runLocalComputer("http://127.0.0.1:7337")', context);
  t.after(() => { if (daemon.exitCode === null && daemon.signalCode === null) daemon.kill(); });
  assert.equal(menu[0].label, "Offline");
  const emit = async (event, fields, label) => {
    const next = once(updates, "menu");
    const line = JSON.stringify({ service: "neha-computer", target: "neha::computer::status", event, ...fields });
    daemon.stdin.write(line.slice(0, 12));
    daemon.stdin.write(line.slice(12) + "\n");
    await next;
    assert.equal(menu[0].label, label);
  };
  await emit("computer.connected", {}, "Online");
  await emit("computer.screen.opened", { viewers: 1, controlled: false }, "Being watched remotely");
  await emit("computer.control.changed", { viewers: 2, controlled: true }, "Controlled remotely");
  await emit("computer.control.changed", { viewers: 2, controlled: false }, "Being watched remotely");
  await emit("computer.disconnected", {}, "Offline");
  await emit("computer.connected", {}, "Online");
  await emit("computer.control.changed", { viewers: 2, controlled: true }, "Controlled remotely");
  const closed = Promise.all([once(daemon, "close"), ...daemon.stdio.slice(3).map(pipe => once(pipe, "close"))]);
  const stop = menu.find(item => item.label === "Stop Local Computer");
  assert.ok(stop.enabled);
  stop.click();
  await closed;
  assert.equal(menu[0].label, "Offline");
  assert.equal(menu.find(item => item.label === "Stop Local Computer").enabled, false);
});
