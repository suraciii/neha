import type { Nodes, Root } from "mdast";
import { BARE_ENTITY_LIMIT, findBareEntityIds } from "@/shared/lib/domain";

/**
 * Collects the one per-Message whitelist of bare UUIDv7 candidates that may
 * upgrade to references. Only prose text nodes outside code, links, images,
 * and raw HTML contribute; candidates are deduplicated in first-seen order and
 * capped at {@link BARE_ENTITY_LIMIT} for the whole Message.
 */
export function collectBareEntityIds(tree: Root | undefined): ReadonlySet<string> {
  const allowed = new Set<string>();
  if (tree === undefined) return allowed;
  const visit = (node: Nodes): void => {
    if (allowed.size >= BARE_ENTITY_LIMIT) return;
    if (node.type === "text") {
      const remaining = BARE_ENTITY_LIMIT - allowed.size;
      for (const id of findBareEntityIds(node.value, remaining)) {
        allowed.add(id);
        if (allowed.size >= BARE_ENTITY_LIMIT) break;
      }
      return;
    }
    if (
      node.type === "code" ||
      node.type === "inlineCode" ||
      node.type === "link" ||
      node.type === "linkReference" ||
      node.type === "image" ||
      node.type === "imageReference" ||
      node.type === "html" ||
      node.type === "definition"
    ) {
      return;
    }
    if ("children" in node) {
      for (const child of node.children) visit(child);
    }
  };
  for (const child of tree.children) visit(child);
  return allowed;
}
