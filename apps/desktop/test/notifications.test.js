const assert = require("node:assert/strict");
const { test } = require("node:test");

const {
  MAX_RATE_ENTRIES,
  MAX_LIVE_NOTIFICATIONS,
  NOTIFY_BURST_LIMIT,
  NOTIFY_BURST_WINDOW_MS,
  NOTIFY_INTERVAL_MS,
  allowNotification,
  decorateSpaceTitle,
  notificationFrom,
} = require("../src/notifications");

test("a payload names one bounded notification", () => {
  assert.equal(notificationFrom(null), null);
  assert.equal(notificationFrom("notice"), null);
  assert.equal(notificationFrom({ title: "Scout" }), null, "no Chat to open");
  assert.deepEqual(notificationFrom({ title: " Scout ", body: "Done.", chat: " h1 " }), {
    title: "Scout",
    body: "Done.",
    chat: "h1",
    message: null,
  });
  assert.deepEqual(notificationFrom({ title: "Scout", body: "Done.", chat: "h1", message: null }), {
    title: "Scout",
    body: "Done.",
    chat: "h1",
    message: null,
  });
  assert.equal(
    notificationFrom({ title: "Scout", chat: "h1", message: null }).message,
    null,
    "an explicit null stays null rather than the text 'null'",
  );
  assert.deepEqual(
    notificationFrom({
      title: "Launch",
      body: "Dev mentioned you in Launch.",
      chat: "g1",
      thread: " t9 ",
      message: "m9",
    }),
    {
      title: "Launch",
      body: "Dev mentioned you in Launch.",
      chat: "g1",
      thread: "t9",
      message: "m9",
    },
  );
});

test("a payload cannot carry control characters or unbounded text", () => {
  const notification = notificationFrom({
    title: `A\u202eB${"x".repeat(400)}`,
    body: `one\ntwo\u0007${"y".repeat(400)}`,
    chat: "h1",
  });
  assert.equal(notification.title.includes("\u202e"), false);
  assert.equal(notification.body.includes("\u0007"), false);
  assert.equal(notification.title.length, 120);
  assert.equal(notification.body.length, 240);
});

test("one Chat and title cannot notify faster than the interval", () => {
  const times = new Map();
  const now = 10_000;
  assert.equal(allowNotification(times, "local", "h1", "Scout", now), true);
  assert.equal(allowNotification(times, "local", "h1", "Scout", now + 10), false);
  assert.equal(allowNotification(times, "local", "h1", "Scout", now + NOTIFY_INTERVAL_MS), true);

  const other = new Map();
  assert.equal(allowNotification(other, "local", "h1", "Scout", now), true);
  assert.equal(allowNotification(other, "local", "h2", "Scout", now), true, "another Chat");
  assert.equal(allowNotification(other, "local", "h1", "Quill", now), true, "another title");
  assert.equal(allowNotification(other, "remote", "h1", "Scout", now), true, "another Space");
});

test("one Space cannot burst more than its limit in the window", () => {
  const times = new Map();
  const now = 50_000;
  for (let index = 0; index < NOTIFY_BURST_LIMIT; index += 1) {
    assert.equal(allowNotification(times, "local", `h${index}`, "Scout", now + index), true);
  }
  assert.equal(
    allowNotification(times, "local", "h9", "Scout", now + NOTIFY_BURST_LIMIT),
    false,
    "the Space's burst is capped even for a new Chat",
  );
  assert.equal(
    allowNotification(times, "remote", "h9", "Scout", now + NOTIFY_BURST_LIMIT),
    true,
    "another Space is unaffected",
  );
  assert.equal(
    allowNotification(times, "local", "h9", "Scout", now + NOTIFY_BURST_WINDOW_MS),
    true,
    "the burst window lets the Space notify again",
  );
});

test("the rate table drops expired entries and stays bounded", () => {
  const times = new Map();
  const now = 100_000;
  const keyCount = () => [...times.values()].reduce((total, rate) => total + rate.keys.size, 0);
  let created = 0;
  for (let space = 0; created < MAX_RATE_ENTRIES; space += 1) {
    for (let index = 0; index < NOTIFY_BURST_LIMIT && created < MAX_RATE_ENTRIES; index += 1) {
      assert.equal(allowNotification(times, `s${space}`, `c${index}`, "Scout", now), true);
      created += 1;
    }
  }
  assert.equal(keyCount(), MAX_RATE_ENTRIES);
  assert.equal(allowNotification(times, "extra", "c", "Scout", now), false, "the table is capped");
  assert.equal(times.has("extra"), false, "a rejected notice creates no entry");

  const later = now + NOTIFY_INTERVAL_MS;
  assert.equal(allowNotification(times, "fresh", "c", "Scout", later), true);
  assert.equal(keyCount(), 1, "expired keys are pruned and free capacity");
  const afterWindow = now + NOTIFY_BURST_WINDOW_MS;
  assert.equal(allowNotification(times, "fresh", "next", "Scout", afterWindow), true);
  assert.equal(keyCount(), 1, "the earlier key expired");
  assert.equal(times.size, 1, "Spaces with expired keys and bursts are removed");
  assert.equal(MAX_LIVE_NOTIFICATIONS, 32);
});

test("decorateSpaceTitle appends a background Space label without duplicating or exceeding the limit", () => {
  assert.equal(decorateSpaceTitle("Scout", "Team Space"), "Scout · Team Space");
  assert.equal(decorateSpaceTitle("Scout · Launch", "Team Space"), "Scout · Launch · Team Space");
  assert.equal(decorateSpaceTitle("Team Space", "Team Space"), "Team Space");
  assert.equal(decorateSpaceTitle("Scout · Team Space", "Team Space"), "Scout · Team Space");
  assert.equal(decorateSpaceTitle("Scout", ""), "Scout");
  assert.equal(decorateSpaceTitle("a".repeat(115), "Team Space").length, 120);
});
