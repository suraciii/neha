// The shell's native notification policy, free of Electron.
//
// A Space page supplies the words, so the main process bounds and rate limits
// them here: the payload names what happened, never work content, and a page
// cannot grow an unbounded notification queue.
const MAX_LIVE_NOTIFICATIONS = 32;
const NOTIFY_INTERVAL_MS = 1500;
const MAX_TITLE = 120;
const MAX_BODY = 240;
const MAX_ID = 80;

/** One bounded line of payload text; a page cannot size or shape the shell. */
function payloadText(value, maximum) {
  if (typeof value !== "string") return "";
  return value
    // Control and bidi characters would let the page shape the eye's reading
    // of the title or body, so the shell keeps them out.
    .replace(/[\u0000-\u001f\u007f-\u009f\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff]/g, " ")
    .trim()
    .slice(0, maximum);
}

/** The notification a payload names, or null when it names no Space Chat. */
function notificationFrom(payload) {
  if (payload === null || typeof payload !== "object") return null;
  const title = payloadText(payload.title, MAX_TITLE);
  const body = payloadText(payload.body, MAX_BODY);
  const chat = payloadText(payload.chat, MAX_ID);
  if (title === "" || chat === "") return null;
  const message =
    typeof payload.message === "string" ? payloadText(payload.message, MAX_ID) || null : null;
  return { title, body, chat, message };
}

/** Whether one Space may show a notification now, and records the time. */
function allowNotification(times, key, now) {
  const last = times.get(key) ?? 0;
  if (last + NOTIFY_INTERVAL_MS > now) return false;
  times.set(key, now);
  return true;
}

module.exports = {
  MAX_LIVE_NOTIFICATIONS,
  NOTIFY_INTERVAL_MS,
  allowNotification,
  notificationFrom,
};
