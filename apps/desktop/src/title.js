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

const SUFFIX = " — Neha";
// The same suffix read back, tolerating the whitespace a title may carry.
const SUFFIX_END = /\s*—\s*Neha$/;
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
 */
function formatSpaceTitle(label, waiting) {
  const count = Math.max(0, Math.floor(Number(waiting) || 0));
  return `${count > 0 ? `(${count}) ` : ""}${label}${SUFFIX}`;
}

module.exports = { formatSpaceTitle, parseSpaceTitle };
