// The one title shape a Space page and the desktop shell agree on.
//
// A page spells its own waiting count into the title, because that is the only
// channel a browser tab already has and a hidden view can still use. The shell
// reads the same shape to title the window and to count work per Space.
//
//   {label} — Neha
//   ({n}) {label} — Neha
//
// `n` is the number of things in that Space waiting on the User.

const DEFAULT_APP_NAME = "Neha";
// Read back both the stable and dev suffixes, tolerating surrounding whitespace.
const SUFFIX_END = /\s*—\s*Neha(?:\s+Dev)?$/;
const PREFIX = /^\((\d+)\)\s+/;

/** The page's title as the shell reads it, or null when it names no Space. */
/** @param {unknown} title */
function parseSpaceTitle(title) {
  if (typeof title !== "string") return null;
  let rest = title.trim();
  if (!rest) return null;
  let waiting = 0;
  const prefixed = PREFIX.exec(rest);
  if (prefixed) {
    waiting = Number(prefixed[1]);
    rest = rest.slice(prefixed[0].length);
  }
  rest = rest.replace(SUFFIX_END, "").trim();
  if (!rest) return null;
  return { label: rest, waiting: Number.isSafeInteger(waiting) ? waiting : 0 };
}

/** The title for one Space, in the shape `parseSpaceTitle` reads. */
/**
 * @param {unknown} label
 * @param {unknown} waiting
 * @param {string} [appName]
 */
function formatSpaceTitle(label, waiting, appName = DEFAULT_APP_NAME) {
  const count = Math.max(0, Math.floor(Number(waiting) || 0));
  const brand =
    typeof appName === "string" && appName.trim() !== "" ? appName.trim() : DEFAULT_APP_NAME;
  return `${count > 0 ? `(${count}) ` : ""}${label} — ${brand}`;
}

module.exports = { formatSpaceTitle, parseSpaceTitle };
