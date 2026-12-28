// The shell's native notification policy, free of Electron.
//
// A Space page supplies the words, so the main process bounds and rate limits
// them here: the payload names what happened, never work content, and a page
// cannot grow an unbounded notification queue or rate table.
const MAX_LIVE_NOTIFICATIONS = 32;
const NOTIFY_INTERVAL_MS = 1500;
const NOTIFY_BURST_WINDOW_MS = 5000;
const NOTIFY_BURST_LIMIT = 5;
const MAX_RATE_ENTRIES = 256;
const MAX_TITLE = 120;
const MAX_BODY = 240;
const MAX_ID = 80;

/** @typedef {{ keys: Map<string, number>, burst: number[] }} SpaceRate */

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
  const thread =
    typeof record.thread === "string" ? payloadText(record.thread, MAX_ID) || null : null;
  return thread !== null ? { title, body, chat, thread, message } : { title, body, chat, message };
}

/**
 * Appends a Space label to a background Space's notification title while
 * keeping the combined title within MAX_TITLE and avoiding duplicates.
 * @param {string} title
 * @param {unknown} spaceLabel
 */
function decorateSpaceTitle(title, spaceLabel) {
  const cleanTitle = payloadText(title, MAX_TITLE);
  const cleanSpace = payloadText(spaceLabel, MAX_TITLE);
  if (cleanTitle === "" || cleanSpace === "") return cleanTitle;
  if (cleanTitle === cleanSpace || cleanTitle.endsWith(` · ${cleanSpace}`)) {
    return cleanTitle;
  }
  return payloadText(`${cleanTitle} · ${cleanSpace}`, MAX_TITLE);
}

/** Whether one Space may show this Chat's notification now, and records it. */
/**
 * @param {Map<string, SpaceRate>} spaces
 * @param {string} spaceKey
 * @param {string} chat
 * @param {string} title
 * @param {number} now
 */
function allowNotification(spaces, spaceKey, chat, title, now) {
  // Drop expired keys and burst stamps first, so a page that invents Chats
  // cannot grow the table or keep stale entries alive.
  let entries = 0;
  for (const [space, rate] of spaces) {
    for (const [key, at] of rate.keys) {
      if (at + NOTIFY_INTERVAL_MS <= now) rate.keys.delete(key);
    }
    rate.burst = rate.burst.filter((at) => at + NOTIFY_BURST_WINDOW_MS > now);
    if (rate.keys.size === 0 && rate.burst.length === 0) {
      spaces.delete(space);
      continue;
    }
    entries += rate.keys.size;
  }
  const key = `${chat}\u0000${title}`;
  const current = spaces.get(spaceKey);
  // Two Chats or Bots in one Space notify independently; only the same Chat
  // and title wait out the interval.
  if (current?.keys.has(key)) return false;
  if (current !== undefined && current.burst.length >= NOTIFY_BURST_LIMIT) return false;
  if (entries >= MAX_RATE_ENTRIES) return false;
  /** @type {SpaceRate} */
  const rate = current ?? { keys: new Map(), burst: [] };
  rate.keys.set(key, now);
  rate.burst.push(now);
  spaces.set(spaceKey, rate);
  return true;
}

module.exports = {
  MAX_LIVE_NOTIFICATIONS,
  MAX_RATE_ENTRIES,
  NOTIFY_BURST_LIMIT,
  NOTIFY_BURST_WINDOW_MS,
  NOTIFY_INTERVAL_MS,
  allowNotification,
  decorateSpaceTitle,
  notificationFrom,
};
