import type { Root, RootContent } from "mdast";
import { fromMarkdown } from "mdast-util-from-markdown";
import { gfmFromMarkdown } from "mdast-util-gfm";
import { gfm } from "micromark-extension-gfm";

// A Message is untrusted Bot text. Bound what one Message can make the
// renderer hold and draw; a larger tree falls back to literal text.
export const MARKDOWN_TEXT_LIMIT = 256_000;
const MARKDOWN_NODE_LIMIT = 20_000;
const MARKDOWN_DEPTH_LIMIT = 48;

export interface ParsedMarkdown {
  tree: Root;
  /** Whether the text uses any Markdown beyond plain paragraphs. */
  rich: boolean;
  /** Link definitions by normalized identifier, for `[text][ref]` links. */
  definitions: Map<string, string>;
}

/** Parses one Message's Bot text, or null when it is too large or malformed. */
export function parseMarkdown(text: string): ParsedMarkdown | null {
  if (text.length > MARKDOWN_TEXT_LIMIT) return null;
  let tree: Root;
  try {
    // Raw HTML arrives as `html` nodes in the tree; the renderer paints their
    // source as text. No HTML parser or HTML string is involved.
    tree = fromMarkdown(text, {
      extensions: [gfm()],
      mdastExtensions: [gfmFromMarkdown()],
    });
  } catch {
    return null;
  }
  if (!withinLimits(tree)) return null;
  return { tree, rich: isRich(tree.children), definitions: linkDefinitions(tree) };
}

function linkDefinitions(tree: Root): Map<string, string> {
  const definitions = new Map<string, string>();
  for (const child of tree.children) {
    if (child.type === "definition") {
      definitions.set(child.identifier.toUpperCase(), child.url);
    }
  }
  return definitions;
}

// A single plain paragraph keeps the pre-wrap text bubble the Chat already
// had. Any heading, list, link, code, table, or extra block takes Markdown.
function isRich(children: readonly RootContent[]): boolean {
  if (children.length !== 1) return true;
  const only = children[0];
  if (only?.type !== "paragraph") return true;
  return only.children.some((child) => child.type !== "text");
}

function withinLimits(root: Root): boolean {
  let nodes = 0;
  const stack: { node: Root | RootContent; depth: number }[] = [{ node: root, depth: 0 }];
  while (stack.length > 0) {
    const current = stack.pop();
    if (!current) break;
    nodes += 1;
    if (nodes > MARKDOWN_NODE_LIMIT || current.depth > MARKDOWN_DEPTH_LIMIT) return false;
    if ("children" in current.node) {
      for (const child of current.node.children) {
        stack.push({ node: child, depth: current.depth + 1 });
      }
    }
  }
  return true;
}
