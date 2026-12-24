// Runs one quiesce scenario in its own process.
//
// The parent test owns a hard timeout, so a regression that spins the event
// loop in a microtask queue kills this probe instead of hanging the test run.
const assert = require("node:assert/strict");
const vm = require("node:vm");
const { fakeComputerChild, flush, loadMain } = require("./main-harness");

const LOCAL_URL = "http://127.0.0.1:7337";

async function scenario(spawnFails) {
  const child = fakeComputerChild({
    pid: spawnFails ? undefined : 4242,
    exitCode: spawnFails ? null : 0,
  });
  const main = loadMain({ after() {} }, { childProcess: { spawn: () => child } });
  try {
    vm.runInContext(
      `runLocalComputer(computerController("local"), ${JSON.stringify(LOCAL_URL)})`,
      main.context,
    );
    assert.equal(vm.runInContext('computerController("local").daemon', main.context), child);
    let ticks = 0;
    main.context.__tick = () => {
      ticks += 1;
    };
    vm.runInContext("setTimeout(__tick, 0)", main.context);

    if (spawnFails) {
      child.emit("error", new Error("spawn ENOENT"));
      assert.equal(vm.runInContext('computerController("local").daemon', main.context), undefined);
      assert.equal(vm.runInContext('computerController("local").status', main.context), "Offline");
      await vm.runInContext("quiesce()", main.context);
      assert.equal(vm.runInContext("hasLocalServices()", main.context), false);
      assert.equal(vm.runInContext("cleanupDone", main.context), true);
      return;
    }

    // The child exited but its "close" is still pending. The old microtask
    // loop would spin here forever; the bounded loop yields for the timer.
    await vm.runInContext("quiesce()", main.context);
    assert.equal(ticks, 1, "a queued timer ran while quiesce waited");
    assert.equal(vm.runInContext('computerController("local").daemon', main.context), undefined);
    assert.equal(vm.runInContext('computerController("local").status', main.context), "Offline");
    assert.equal(vm.runInContext("hasLocalServices()", main.context), false);
    assert.equal(vm.runInContext("cleanupDone", main.context), true);
  } finally {
    main.cleanup();
  }
}

async function beforeQuit() {
  const localComputer = require("../../src/local-computer");
  const child = fakeComputerChild({ pid: 4242, exitCode: 0 });
  // Keep stopComputerDaemon's real wait path while widening closeMs so slow
  // CI ticks never outrace the default 500ms grace before we assert quit
  // waits for the pending close event.
  const main = loadMain(
    { after() {} },
    {
      childProcess: { spawn: () => child },
      modules: {
        "./local-computer": {
          ...localComputer,
          stopComputerDaemon: (daemon, options) =>
            localComputer.stopComputerDaemon(daemon, { closeMs: 10_000, ...options }),
        },
      },
    },
  );
  try {
    vm.runInContext(
      `runLocalComputer(computerController("local"), ${JSON.stringify(LOCAL_URL)})`,
      main.context,
    );
    let ticks = 0;
    let resolveTick;
    const ticked = new Promise((resolve) => {
      resolveTick = resolve;
    });
    main.context.__tick = () => {
      ticks += 1;
      resolveTick();
    };
    vm.runInContext("setTimeout(__tick, 0)", main.context);

    let prevented = false;
    main.handlers.get("before-quit")({
      preventDefault: () => {
        prevented = true;
      },
    });
    assert.equal(prevented, true);
    assert.equal(main.quitCalls(), 0);

    await ticked;
    await flush();
    assert.equal(ticks, 1, "timers run while quiesce waits for the close");
    assert.equal(main.quitCalls(), 0, "quit does not pass while the handle is live");

    child.emit("close", 0, null);
    for (let attempt = 0; attempt < 50 && main.quitCalls() === 0; attempt += 1) {
      await flush();
    }
    assert.equal(main.quitCalls(), 1, "quit happens after the handle clears");
    assert.equal(vm.runInContext("hasLocalServices()", main.context), false);
    assert.equal(vm.runInContext("cleanupDone", main.context), true);
  } finally {
    main.cleanup();
  }
}

async function main() {
  const name = process.argv[2];
  try {
    if (name === "spawn-error") await scenario(true);
    else if (name === "exit-before-close") await scenario(false);
    else if (name === "before-quit") await beforeQuit();
    else throw new Error(`unknown quiesce scenario: ${name}`);
    process.exit(0);
  } catch (error) {
    console.error(error?.stack || String(error));
    process.exit(1);
  }
}

main();
