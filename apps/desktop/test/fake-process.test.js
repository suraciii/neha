// The harness keeps OS termination aimed at a synthetic child pid inside the
// test: a real process that owns that number on the runner must not be killed.
const assert = require("node:assert/strict");
const childProcess = require("node:child_process");
const { test } = require("node:test");
const { fakePid } = require("./support/main-harness");

test("OS termination aimed at a fake pid leaves real processes alone", async (t) => {
  const child = childProcess.spawn(process.execPath, ["-e", "setInterval(() => {}, 60000)"], {
    stdio: "ignore",
    windowsHide: true,
  });
  t.after(() => {
    if (child.exitCode === null && child.signalCode === null) child.kill("SIGKILL");
  });
  fakePid(child.pid);

  // No taskkill is launched for the number; the harness answers with success
  // even when the tool does not exist on this platform.
  const killed = childProcess.spawnSync("taskkill", ["/PID", String(child.pid), "/T", "/F"], {
    windowsHide: true,
  });
  assert.equal(killed.status, 0);
  assert.equal(killed.error, undefined);
  // A signal aimed at the fake pid is a no-op too, so the real child lives.
  assert.equal(process.kill(child.pid, "SIGKILL"), true);
  await new Promise((resolve) => setTimeout(resolve, 50));
  assert.equal(child.exitCode, null);
  assert.equal(child.signalCode, null);
});
