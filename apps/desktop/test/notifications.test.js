const assert = require("node:assert/strict");
const { test } = require("node:test");

const {
  MAX_LIVE_NOTIFICATIONS,
  NOTIFY_INTERVAL_MS,
  allowNotification,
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

test("one Space cannot show notifications faster than the interval", () => {
  const times = new Map();
  const now = 10_000;
  assert.equal(allowNotification(times, "local", now), true);
  assert.equal(allowNotification(times, "local", now + 10), false);
  assert.equal(allowNotification(times, "local", now + NOTIFY_INTERVAL_MS), true);
  assert.equal(allowNotification(times, "remote", now + NOTIFY_INTERVAL_MS), true);
  assert.equal(MAX_LIVE_NOTIFICATIONS, 32);
});
