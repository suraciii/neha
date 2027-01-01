import type { Message } from "@/shared/api";
import { plainPreview } from "@/shared/lib/format";
import { parseMarkdown } from "@/shared/ui/Markdown";
import { startsDay } from "./rows";

// A Group run of short plain replies keeps its seam and one byline only when
// the two turns are genuinely the same voice in the same breath. These are
// data predicates, never a measurement of rendered height.
export const GROUP_CONTINUATION_MAX_CODE_POINTS = 120;
export const GROUP_CONTINUATION_MAX_GAP_MS = 5 * 60 * 1000;

function hasBlockMarkdown(message: Message): boolean {
  const text = message.text;
  if (/[\r\n]/.test(text)) return true;
  if (message.author.kind !== "bot") return false;
  const parsed = parseMarkdown(text);
  if (parsed === null) return true;
  const children = parsed.tree.children;
  if (children.length !== 1) return true;
  const only = children[0];
  if (only?.type !== "paragraph") return true;
  // A single paragraph may keep inline emphasis, code, or a link; a hard
  // break, image, raw HTML, or footnote would stop it being one short line.
  const stack = [...only.children];
  while (stack.length > 0) {
    const node = stack.pop();
    if (node === undefined) break;
    if (
      node.type === "break" ||
      node.type === "image" ||
      node.type === "imageReference" ||
      node.type === "html" ||
      node.type === "footnoteReference"
    ) {
      return true;
    }
    if ("children" in node) stack.push(...node.children);
  }
  return false;
}

/** The text a reader sees for one Message, with Bot Markdown reduced to text. */
export function groupDisplayText(message: Message): string {
  return message.author.kind === "bot" ? plainPreview(message.text) : message.text;
}

/** Whether one Message is ordinary single-line short text (≤120 code points). */
export function isGroupPlainShortText(message: Message): boolean {
  if (hasBlockMarkdown(message)) return false;
  const shown = groupDisplayText(message).trim();
  if (shown === "") return false;
  return [...shown].length <= GROUP_CONTINUATION_MAX_CODE_POINTS;
}

export interface GroupContinuationOptions {
  // The row has its own card, attachment, failure, topic, etc.
  beforeBoundary: boolean;
  currentBoundary: boolean;
  // Defaults to true; false when a hidden row or a loaded-window edge sits
  // between the two visible Messages.
  adjacent?: boolean;
  windowStart?: boolean;
  detached?: boolean;
  tz?: string;
}

/**
 * Whether `current` may hide its byline as the continuation of `before` on the
 * desktop Group main stream. Everything that gives a turn its own visual or
 * semantic identity reopens the run.
 */
export function canGroupContinue(
  before: Message,
  current: Message,
  options: GroupContinuationOptions,
): boolean {
  if (options.beforeBoundary || options.currentBoundary) return false;
  if (options.adjacent === false) return false;
  if (options.windowStart === true || options.detached === true) return false;
  if (before.author.kind !== current.author.kind || before.author.id !== current.author.id) {
    return false;
  }
  if (startsDay(before, current, options.tz)) return false;
  const beforeAt = Date.parse(before.at);
  const currentAt = Date.parse(current.at);
  if (!Number.isFinite(beforeAt) || !Number.isFinite(currentAt)) return false;
  const gap = currentAt - beforeAt;
  if (gap < 0 || gap >= GROUP_CONTINUATION_MAX_GAP_MS) return false;
  return isGroupPlainShortText(before) && isGroupPlainShortText(current);
}
