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
/**
 * @param {unknown} value
 * @param {number} maximum
 */
function payloadText(value, maximum) {
  if (typeof value !== "string") return "";
  return (
    value
      // Control and bidi characters would let the page shape the eye's reading
      // of the title or body, so the shell keeps them out.
      // biome-ignore lint/suspicious/noControlCharactersInRegex: control and bidi characters are the boundary this notice text rejects.
      .replace(/[\u0000-\u001f\u007f-\u009f\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff]/g, " ")
      .trim()
      .slice(0, maximum)
  );
}

/** The notification a payload names, or null when it names no Space Chat. */
/** @param {unknown} payload */
function notificationFrom(payload) {
  if (payload === null || typeof payload !== "object") return null;
  const record = /** @type {Record<string, unknown>} */ (payload);
  const title = payloadText(record.title, MAX_TITLE);
  const body = payloadText(record.body, MAX_BODY);
  const chat = payloadText(record.chat, MAX_ID);
  if (title === "" || chat === "") return null;
  const message =
    typeof record.message === "string" ? payloadText(record.message, MAX_ID) || null : null;
  return { title, body, chat, message };
}

/** Whether one Space may show a notification now, and records the time. */
/**
 * @param {Map<string, number>} times
 * @param {string} key
 * @param {number} now
 */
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
