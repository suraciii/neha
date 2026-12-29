// Keeping this computer awake for Remote Access.
const assert = require("node:assert/strict");
const { test } = require("node:test");

const { createSleepBlocker, shouldPreventSleep } = require("../src/power");

test("sleep prevention needs Remote Access on, its switch on, and the Space running", () => {
  for (const remoteEnabled of [false, true]) {
    for (const preventSleep of [false, true]) {
      for (const spaceRunning of [false, true]) {
        assert.equal(
          shouldPreventSleep({ remoteEnabled, preventSleep, spaceRunning }),
          remoteEnabled === true && preventSleep === true && spaceRunning === true,
          JSON.stringify({ remoteEnabled, preventSleep, spaceRunning }),
        );
      }
    }
  }
  // A missing or non-boolean field never blocks sleep.
  assert.equal(shouldPreventSleep(), false);
  assert.equal(
    shouldPreventSleep({ remoteEnabled: "true", preventSleep: 1, spaceRunning: "yes" }),
    false,
  );
});

test("the blocker starts once, stops when a rule turns false, and releases", () => {
  const calls = [];
  const powerSaveBlocker = {
    start(type) {
      calls.push(["start", type]);
      return 7;
    },
    isStarted(id) {
      return id === 7;
    },
    stop(id) {
      calls.push(["stop", id]);
    },
  };
  const blocker = createSleepBlocker({ powerSaveBlocker });
  assert.equal(
    blocker.apply({ remoteEnabled: true, preventSleep: true, spaceRunning: false }),
    false,
  );
  assert.deepEqual(calls, []);

  assert.equal(
    blocker.apply({ remoteEnabled: true, preventSleep: true, spaceRunning: true }),
    true,
  );
  assert.equal(
    blocker.apply({ remoteEnabled: true, preventSleep: true, spaceRunning: true }),
    true,
  );
  assert.deepEqual(calls, [["start", "prevent-app-suspension"]]);
  assert.equal(blocker.id(), 7);

  assert.equal(
    blocker.apply({ remoteEnabled: true, preventSleep: false, spaceRunning: true }),
    false,
  );
  assert.deepEqual(calls, [
    ["start", "prevent-app-suspension"],
    ["stop", 7],
  ]);

  blocker.apply({ remoteEnabled: true, preventSleep: true, spaceRunning: true });
  blocker.release();
  assert.deepEqual(calls.at(-1), ["stop", 7]);
  assert.equal(blocker.active(), false);
  // A released blocker stays released when shutdown applies one more state.
  blocker.release();
  assert.equal(calls.length, 4);
});

test("a shell without Electron's powerSaveBlocker is a safe no-op", () => {
  const blocker = createSleepBlocker({});
  assert.equal(
    blocker.apply({ remoteEnabled: true, preventSleep: true, spaceRunning: true }),
    false,
  );
  assert.equal(blocker.active(), false);
  assert.doesNotThrow(() => blocker.release());
});

test("independent blockers start, stop, and release without touching each other", () => {
  const calls = [];
  const running = new Set();
  let nextId = 7;
  const logs = [];
  const powerSaveBlocker = {
    start(type) {
      const id = nextId;
      nextId += 1;
      running.add(id);
      calls.push(["start", type, id]);
      return id;
    },
    isStarted(id) {
      return running.has(id);
    },
    stop(id) {
      running.delete(id);
      calls.push(["stop", id]);
    },
  };
  const remote = createSleepBlocker({ powerSaveBlocker, log: (line) => logs.push(line) });
  const voice = createSleepBlocker({
    powerSaveBlocker,
    label: "Voice call",
    log: (line) => logs.push(line),
  });

  remote.apply({ remoteEnabled: true, preventSleep: true, spaceRunning: true });
  voice.applyActive(true);
  voice.applyActive(true);
  assert.equal(remote.active(), true);
  assert.equal(voice.active(), true);
  assert.notEqual(remote.id(), voice.id());
  assert.deepEqual(
    calls.filter(([kind]) => kind === "start"),
    [
      ["start", "prevent-app-suspension", 7],
      ["start", "prevent-app-suspension", 8],
    ],
  );
  assert.deepEqual(logs, [
    "Remote Access prevents app suspension (prevent-app-suspension)",
    "Voice call prevents app suspension (prevent-app-suspension)",
  ]);

  // Ending the call releases only the voice blocker; Remote Access keeps its
  // own blocker, and repeated releases are no-ops.
  voice.applyActive(false);
  voice.applyActive(false);
  voice.release();
  assert.equal(voice.active(), false);
  assert.equal(remote.active(), true);
  assert.deepEqual(calls.at(-1), ["stop", 8]);
  assert.equal(calls.filter(([kind]) => kind === "stop").length, 1);

  remote.release();
  assert.equal(remote.active(), false);
  assert.deepEqual(calls.at(-1), ["stop", 7]);
  assert.equal(calls.filter(([kind]) => kind === "stop").length, 2);
});
