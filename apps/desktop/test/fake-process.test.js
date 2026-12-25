// The DI shell harness keeps OS termination aimed at a synthetic child pid
// inside the test without global monkey-patching: a real process that owns
// that number on the runner must not be killed.
const assert = require("node:assert/strict");
const childProcess = require("node:child_process");
const { EventEmitter } = require("node:events");
const { test } = require("node:test");
const { createTestShell, fakePid, flush } = require("./support/shell-harness");

test("OS termination aimed at a fake pid leaves real processes alone", async (t) => {
  const child = childProcess.spawn(process.execPath, ["-e", "setInterval(() => {}, 60000)"], {
    stdio: "ignore",
    windowsHide: true,
  });
  t.after(() => {
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
  });
  fakePid(child.pid);

  const shell = createTestShell(t);

  // No taskkill is launched for the fake pid; the injected spawnSync answers
  // with success even when the tool does not exist on this platform.
  const killed = shell.lib.spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
    windowsHide: true,
  });
  assert.equal(killed.status, 0);
  assert.equal(killed.error, undefined);

  // Forced daemon stops through the harness's stopComputerDaemon keep OS
  // signals and taskkill off the real child process on both Unix and Windows.
  for (const platform of [process.platform, "win32"]) {
    const synthetic = new EventEmitter();
    synthetic.pid = child.pid;
    synthetic.exitCode = null;
    synthetic.signalCode = null;
    synthetic.stdin = { writableEnded: false, end() {} };
    const stopping = shell.lib.stopComputerDaemon(synthetic, { force: true, platform });
    synthetic.emit("close", 0, null);
    await stopping;
  }
  await flush();
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(child.exitCode, null);
  assert.equal(child.signalCode, null);
  assert.equal(process.kill(child.pid, 0), true);
});
