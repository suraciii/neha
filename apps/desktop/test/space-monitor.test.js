const assert = require("node:assert/strict");
const { EventEmitter } = require("node:events");
const { test } = require("node:test");

const selection = require("../src/selection");
const {
  ACTIVE_POLL_MS,
  HIDDEN_POLL_MS,
  MAX_BACKOFF_MS,
  STAGGER_MS,
  backoffDelayMs,
  createSpaceMonitor,
  parseAttentionPayload,
} = require("../src/space-monitor");
const createWindows = require("../src/windows");

function createFakeClock(start = 1_000_000) {
  let now = start;
  let nextId = 1;
  /** @type {Map<number, { at: number, fn: () => void }>} */
  const timers = new Map();

  function setTimeoutFake(fn, delay = 0) {
    const id = nextId++;
    timers.set(id, { at: now + Math.max(0, Number(delay) || 0), fn });
    return id;
  }

  function clearTimeoutFake(id) {
    timers.delete(id);
  }

  async function flushMicrotasks() {
    for (let i = 0; i < 6; i += 1) {
      await Promise.resolve();
    }
  }

  async function advance(ms) {
    const target = now + ms;
    while (true) {
      let nextEntry = null;
      let nextKey = null;
      for (const [id, entry] of timers) {
        if (entry.at <= target && (nextEntry === null || entry.at < nextEntry.at)) {
          nextEntry = entry;
          nextKey = id;
        }
      }
      if (nextEntry === null || nextKey === null) break;
      timers.delete(nextKey);
      now = nextEntry.at;
      nextEntry.fn();
      await flushMicrotasks();
    }
    now = target;
    await flushMicrotasks();
  }

  return {
    get now() {
      return now;
    },
    Date: { now: () => now },
    setTimeout: setTimeoutFake,
    clearTimeout: clearTimeoutFake,
    advance,
    flushMicrotasks,
    pendingTimers: () => timers.size,
  };
}

function makeResponse(status, body) {
  const text = typeof body === "string" ? body : JSON.stringify(body);
  return {
    status,
    ok: status >= 200 && status < 300,
    async text() {
      return text;
    },
    body: null,
  };
}

function createHarness(remotes, fetcher) {
  const clock = createFakeClock();
  const powerMonitor = new EventEmitter();
  const notifications = [];
  let pushCount = 0;
  let menuCount = 0;
  let listCount = 0;

  const ctx = {
    model: {
      ...selection.emptyModel(),
      remotes: remotes.map((url, idx) => ({ url, label: `Space ${idx + 1}` })),
    },
    spaces: new Map(),
    effectiveLocale: () => "en-US",
    labelFor: (key) => {
      const found = ctx.model.remotes.find((r) => selection.originKey(r.url) === key);
      return found?.label ?? key;
    },
    readLimited: async (response, limit) => {
      const text = await response.text();
      return text.slice(0, limit);
    },
    showSpaceNotification: (key, payload) => {
      notifications.push({ key, payload });
      return true;
    },
    pushAttention: () => {
      pushCount += 1;
    },
    installMenu: () => {
      menuCount += 1;
    },
    refreshSpaceLists: () => {
      listCount += 1;
    },
  };

  const monitor = createSpaceMonitor({
    ctx,
    electron: {
      powerMonitor,
      session: { defaultSession: { fetch: fetcher } },
    },
    lib: {
      AbortController,
      Date: clock.Date,
      clearTimeout: clock.clearTimeout,
      selection,
      setTimeout: clock.setTimeout,
    },
  });

  return {
    clock,
    ctx,
    monitor,
    notifications,
    powerMonitor,
    counts: () => ({ pushCount, menuCount, listCount }),
  };
}

test("parseAttentionPayload validates schema and backoffDelayMs caps at 5 minutes", () => {
  assert.equal(parseAttentionPayload("not-json"), null);
  assert.equal(parseAttentionPayload("{}"), null);
  assert.equal(parseAttentionPayload(JSON.stringify({ waiting_bots: -1, items: [] })), null);
  assert.deepEqual(
    parseAttentionPayload(
      JSON.stringify({
        waiting_bots: 2,
        items: [
          { id: "w1", kind: "approval", bot_name: "Scout", conversation: "c1", muted: false },
          { id: "w2", kind: "vault", bot_name: "Pilot", conversation: "c2", muted: true },
          {
            id: "w3",
            kind: "control_request",
            bot_name: "Scout",
            conversation: "c1",
            muted: false,
          },
          { id: "w4", kind: "takeover", bot_name: "Scout", conversation: "c1", muted: false },
          { id: "bad", kind: "unknown", bot_name: "X", conversation: "c3", muted: false },
        ],
      }),
    ),
    {
      waitingBots: 2,
      items: [
        { id: "w1", kind: "approval", botName: "Scout", conversation: "c1", muted: false },
        { id: "w2", kind: "vault", botName: "Pilot", conversation: "c2", muted: true },
        { id: "w3", kind: "control_request", botName: "Scout", conversation: "c1", muted: false },
        { id: "w4", kind: "control_request", botName: "Scout", conversation: "c1", muted: false },
      ],
    },
  );

  assert.equal(backoffDelayMs(1, ACTIVE_POLL_MS), 20_000);
  assert.equal(backoffDelayMs(2, ACTIVE_POLL_MS), 40_000);
  assert.equal(backoffDelayMs(3, ACTIVE_POLL_MS), 80_000);
  assert.equal(backoffDelayMs(4, ACTIVE_POLL_MS), 160_000);
  assert.equal(backoffDelayMs(5, ACTIVE_POLL_MS), MAX_BACKOFF_MS);
  assert.equal(backoffDelayMs(10, ACTIVE_POLL_MS), MAX_BACKOFF_MS);
});

test("evicted Space inherits waiting count, baselines seen IDs without duplicate popup, and notifies on new unmuted items", async () => {
  const key = "https://space-five.example";
  let pollNumber = 0;
  const requests = [];
  const h = createHarness([key], async (url, init) => {
    requests.push({ url, redirect: init.redirect });
    pollNumber += 1;
    if (pollNumber === 1) {
      return makeResponse(200, {
        waiting_bots: 1,
        items: [
          {
            id: "old-1",
            kind: "approval",
            bot_name: "Scout",
            conversation: "chat-1",
            muted: false,
          },
        ],
      });
    }
    return makeResponse(200, {
      waiting_bots: 2,
      items: [
        { id: "old-1", kind: "approval", bot_name: "Scout", conversation: "chat-1", muted: false },
        { id: "new-2", kind: "question", bot_name: "Pilot", conversation: "chat-2", muted: false },
        { id: "muted-3", kind: "vault", bot_name: "Muted", conversation: "chat-3", muted: true },
      ],
    });
  });

  // Space starts resident, then is evicted with 1 waiting Bot.
  h.ctx.spaces.set(key, { key, waiting: 1, online: true });
  h.monitor.start();
  h.monitor.seedEvicted(key, 1);
  h.ctx.spaces.delete(key);
  h.monitor.sync();
  assert.deepEqual(h.monitor.stateFor(key), { waiting: 1, online: true });

  // First poll after eviction: records old-1 silently without re-notifying.
  await h.clock.advance(ACTIVE_POLL_MS);
  assert.equal(requests.length, 1);
  assert.equal(requests[0].url, `${key}/api/space/attention`);
  assert.equal(requests[0].redirect, "error");
  assert.equal(h.notifications.length, 0);
  assert.deepEqual(h.monitor.stateFor(key), { waiting: 1, online: true });

  // Second poll: notifies ONLY for new-2 (unmuted), skips old-1 and muted-3.
  await h.clock.advance(ACTIVE_POLL_MS);
  assert.equal(requests.length, 2);
  assert.deepEqual(h.monitor.stateFor(key), { waiting: 2, online: true });
  assert.equal(h.notifications.length, 1);
  assert.deepEqual(h.notifications[0], {
    key,
    payload: {
      title: "Space 1",
      body: "Pilot has a question for you.",
      chat: "chat-2",
      message: null,
    },
  });

  h.monitor.stop();
});

test("stops polling on 401/403 (until refreshAuth) and 404 (unsupported)", async () => {
  const authKey = "https://auth-expired.example";
  const legacyKey = "https://legacy-space.example";
  const hits = { [authKey]: 0, [legacyKey]: 0 };
  let authFixed = false;

  const h = createHarness([authKey, legacyKey], async (url) => {
    const origin = new URL(url).origin;
    hits[origin] += 1;
    if (origin === authKey) {
      return authFixed
        ? makeResponse(200, { waiting_bots: 1, items: [] })
        : makeResponse(401, { error: "unauthorized" });
    }
    return makeResponse(404, { error: "not found" });
  });

  h.monitor.start();
  await h.clock.advance(STAGGER_MS * 2 + 100);
  assert.equal(hits[authKey], 1);
  assert.equal(hits[legacyKey], 1);
  assert.deepEqual(h.monitor.stateFor(authKey), { waiting: 0, online: false });
  assert.deepEqual(h.monitor.stateFor(legacyKey), { waiting: 0, online: false });

  // Advancing several intervals must NOT poll either stopped Space again.
  await h.clock.advance(ACTIVE_POLL_MS * 5);
  assert.equal(hits[authKey], 1);
  assert.equal(hits[legacyKey], 1);

  // Refreshing auth after catalog sync resumes auth-stopped Spaces but NOT 404 legacy Spaces.
  authFixed = true;
  h.monitor.refreshAuth();
  await h.clock.advance(STAGGER_MS + 100);
  assert.equal(hits[authKey], 2);
  assert.equal(hits[legacyKey], 1);
  assert.deepEqual(h.monitor.stateFor(authKey), { waiting: 1, online: true });

  h.monitor.stop();
});

test("backs off exponentially on 5xx / network errors, marks online=false, and pauses on suspend", async () => {
  const key = "https://flaky.example";
  let polls = 0;
  let healthy = true;

  const h = createHarness([key], async () => {
    polls += 1;
    if (!healthy) return makeResponse(503, "unavailable");
    return makeResponse(200, { waiting_bots: 0, items: [] });
  });

  h.monitor.start();
  await h.clock.advance(10);
  assert.equal(polls, 1);
  assert.deepEqual(h.monitor.stateFor(key), { waiting: 0, online: true });

  // Switch to 503: failure #1 -> online=false, backoff 20s; failure #2 -> backoff 40s.
  healthy = false;
  await h.clock.advance(ACTIVE_POLL_MS);
  assert.equal(polls, 2);
  assert.deepEqual(h.monitor.stateFor(key), { waiting: 0, online: false });

  await h.clock.advance(ACTIVE_POLL_MS);
  assert.equal(polls, 3);

  // Only 20s after failure #2 must NOT fire yet (backoff is now 40s).
  await h.clock.advance(ACTIVE_POLL_MS);
  assert.equal(polls, 3);
  await h.clock.advance(ACTIVE_POLL_MS);
  assert.equal(polls, 4);

  // Recover and check hidden cadence (60s) + suspend/resume pause.
  healthy = true;
  await h.clock.advance(80_000);
  assert.equal(polls, 5);
  assert.deepEqual(h.monitor.stateFor(key), { waiting: 0, online: true });

  h.monitor.setForeground(false);
  await h.clock.advance(ACTIVE_POLL_MS);
  assert.equal(polls, 6);
  // Now scheduled 60s out because window is hidden.
  await h.clock.advance(ACTIVE_POLL_MS * 2);
  assert.equal(polls, 6);
  await h.clock.advance(HIDDEN_POLL_MS - ACTIVE_POLL_MS * 2);
  assert.equal(polls, 7);

  // System suspend pauses polling indefinitely until resume.
  h.powerMonitor.emit("suspend");
  await h.clock.advance(HIDDEN_POLL_MS * 5);
  assert.equal(polls, 7);

  h.powerMonitor.emit("resume");
  await h.clock.advance(10);
  assert.equal(polls, 8);

  h.monitor.stop();
});

test("stops polling and aborts in-flight fetch when Space becomes resident", async () => {
  const key = "https://resident-soon.example";
  let aborted = false;
  let fetchCount = 0;

  const h = createHarness([key], (_url, init) => {
    fetchCount += 1;
    return new Promise((_resolve, reject) => {
      init.signal.addEventListener("abort", () => {
        aborted = true;
        reject(new Error("aborted"));
      });
    });
  });

  h.monitor.start();
  await h.clock.advance(10);
  assert.equal(fetchCount, 1);

  h.ctx.spaces.set(key, { key, waiting: 0, online: true });
  h.monitor.onResident(key);
  assert.equal(aborted, true);
  assert.equal(h.monitor.stateFor(key), null);

  await h.clock.advance(ACTIVE_POLL_MS * 3);
  assert.equal(fetchCount, 1);

  h.monitor.stop();
});

test("enforces max concurrency of 2 across multiple non-resident Spaces", async () => {
  const keys = [
    "https://s1.example",
    "https://s2.example",
    "https://s3.example",
    "https://s4.example",
  ];
  let active = 0;
  let peak = 0;
  const resolvers = [];

  const h = createHarness(keys, () => {
    active += 1;
    peak = Math.max(peak, active);
    return new Promise((resolve) => {
      resolvers.push(() => {
        active -= 1;
        resolve(makeResponse(200, { waiting_bots: 0, items: [] }));
      });
    });
  });

  h.monitor.start();
  await h.clock.advance(STAGGER_MS * 5);
  assert.equal(peak, 2);
  assert.equal(active, 2);

  while (resolvers.length > 0) {
    resolvers.shift()();
    await h.clock.flushMicrotasks();
  }
  assert.equal(peak, 2);
  h.monitor.stop();
});

test("windows pushAttention aggregates resident + monitored waiting counts and updates OS badge safely", () => {
  const badges = [];
  const sent = [];
  const activeKey = "https://s1.example";
  const otherResidentKey = "https://s2.example";
  const monitoredKey = "https://s5.example";

  const ctx = {
    activeKey,
    mainWindow: { setTitle() {} },
    model: {
      ...selection.emptyModel(),
      remotes: [
        { url: activeKey, label: "S1" },
        { url: otherResidentKey, label: "S2" },
        { url: monitoredKey, label: "S5" },
      ],
    },
    spaces: new Map([
      [
        activeKey,
        {
          key: activeKey,
          waiting: 1,
          online: true,
          view: { webContents: { send: (ch, payload) => sent.push({ ch, payload }) } },
        },
      ],
      [otherResidentKey, { key: otherResidentKey, waiting: 2, online: true, view: null }],
    ]),
    spaceMonitor: {
      allStates: () => [[monitoredKey, { waiting: 3, online: true }]],
      stateFor: (k) => (k === monitoredKey ? { waiting: 3, online: true } : null),
    },
    labelFor: (k) => k,
    effectiveLocale: () => "en-US",
    localOrigin: null,
  };

  let shouldThrow = false;
  const windows = createWindows({
    ctx,
    electron: {
      app: {
        setBadgeCount: (count) => {
          if (shouldThrow) throw new Error("unsupported");
          badges.push(count);
          return true;
        },
      },
      BrowserWindow: class {},
      Notification: class {},
      WebContentsView: class {},
      nativeTheme: {},
      session: { defaultSession: {} },
      shell: {},
    },
    lib: {
      URL,
      hidesOnClose: () => false,
      logs: {},
      parseSpaceTitle: () => null,
      path: require("node:path"),
      process,
      selection,
    },
  });

  windows.pushAttention();
  // Active Space receives otherWaiting (2 resident + 3 monitored = 5).
  assert.deepEqual(sent, [
    { ch: "desktop:space-attention", payload: { waiting: 5, label: activeKey } },
  ]);
  // OS badge receives totalWaiting across ALL Spaces (1 + 2 + 3 = 6).
  assert.deepEqual(badges, [6]);

  // spaceEntries includes monitored non-resident Spaces' waiting and online state.
  const entries = windows.spaceEntries();
  const s5 = entries.spaces.find((s) => s.key === monitoredKey);
  assert.equal(s5?.waiting, 3);
  assert.equal(s5?.online, true);

  // A throwing app.setBadgeCount must not break pushAttention.
  shouldThrow = true;
  assert.doesNotThrow(() => windows.pushAttention());
});
