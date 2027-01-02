// Keeping this computer awake for Remote Access.
const assert = require("node:assert/strict");
const { test } = require("node:test");

const {
  createSleepBlocker,
  shouldPreventDisplaySleep,
  shouldPreventSleep,
} = require("../src/power");

test("keep awake needs the switch on, power connected, and a paired Space or Remote Access", () => {
  for (const keepAwake of [false, true]) {
    for (const onAc of [false, true]) {
      for (const remoteEnabled of [false, true]) {
        for (const spaceRunning of [false, true]) {
          for (const hasConnectedPairedSpace of [false, true]) {
            assert.equal(
              shouldPreventSleep({
                remoteEnabled,
                spaceRunning,
                hasConnectedPairedSpace,
                keepAwake,
                onAc,
              }),
              keepAwake === true &&
                onAc === true &&
                ((remoteEnabled === true && spaceRunning === true) ||
                  hasConnectedPairedSpace === true),
              JSON.stringify({
                remoteEnabled,
                spaceRunning,
                hasConnectedPairedSpace,
                keepAwake,
                onAc,
              }),
            );
          }
        }
      }
    }
  }
  // A missing or non-boolean field never blocks sleep.
  assert.equal(shouldPreventSleep(), false);
  assert.equal(
    shouldPreventSleep({ remoteEnabled: "true", spaceRunning: "yes", keepAwake: 1 }),
    false,
  );
});

test("prevent auto-lock needs its own switch and power connected", () => {
  for (const preventAutoLock of [false, true]) {
    for (const onAc of [false, true]) {
      assert.equal(
        shouldPreventDisplaySleep({ preventAutoLock, onAc }),
        preventAutoLock === true && onAc === true,
        JSON.stringify({ preventAutoLock, onAc }),
      );
    }
  }
  assert.equal(shouldPreventDisplaySleep(), false);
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
  assert.equal(blocker.apply({ remoteEnabled: true, keepAwake: true, spaceRunning: false }), false);
  assert.deepEqual(calls, []);

  assert.equal(blocker.apply({ remoteEnabled: true, keepAwake: true, spaceRunning: true }), true);
  assert.equal(blocker.apply({ remoteEnabled: true, keepAwake: true, spaceRunning: true }), true);
  assert.deepEqual(calls, [["start", "prevent-app-suspension"]]);
  assert.equal(blocker.id(), 7);

  assert.equal(blocker.apply({ remoteEnabled: true, keepAwake: false, spaceRunning: true }), false);
  assert.deepEqual(calls, [
    ["start", "prevent-app-suspension"],
    ["stop", 7],
  ]);

  blocker.apply({ remoteEnabled: true, keepAwake: true, spaceRunning: true });
  blocker.release();
  assert.deepEqual(calls.at(-1), ["stop", 7]);
  assert.equal(blocker.active(), false);
  // A released blocker stays released when shutdown applies one more state.
  blocker.release();
  assert.equal(calls.length, 4);
});

test("a shell without Electron's powerSaveBlocker is a safe no-op", () => {
  const blocker = createSleepBlocker({});
  assert.equal(blocker.apply({ remoteEnabled: true, keepAwake: true, spaceRunning: true }), false);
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

  remote.apply({ remoteEnabled: true, keepAwake: true, spaceRunning: true });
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
