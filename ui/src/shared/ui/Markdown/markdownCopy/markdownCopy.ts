// The clipboard's one Markdown projection. A Bot Message copied from Chat
// arrives as semantic rich text for Word, WPS, and Feishu, and as readable
// plain text for WeChat. Both forms are derived from the same parsed tree the
// Markdown renderer walks: raw HTML is never interpreted, and a link keeps its
// URL only when the client's own link policy admits it. An internal `neha:`
// reference degrades to its readable title only, never its URI or an anchor.
import type { AlignType, List, ListItem, Nodes, PhrasingContent, Table, TableRow } from "mdast";
import { type MessageKey, t } from "@/shared/i18n";
import {
  BARE_ENTITY_LIMIT,
  type EntityLinkTarget,
  type EntityRefKind,
  externalLink,
  isReadableEntityLabel,
  parseEntityLink,
  splitBareEntityIds,
  splitInlineEntityTokens,
} from "@/shared/lib/domain";
import { collectBareEntityIds } from "../bareEntityIds";
import { parseMarkdown } from "../parse";

export interface MarkdownClipboard {
  html: string;
  plain: string;
}

export type EntityLabelResolver = (kind: EntityRefKind, id: string) => string | undefined;

const KIND_LABEL_KEYS: Record<EntityRefKind, MessageKey> = {
  thread: "chat.entityRef.kind.thread",
  task: "chat.entityRef.kind.task",
  group: "chat.entityRef.kind.group",
  board: "chat.entityRef.kind.board",
  page: "chat.entityRef.kind.page",
  file: "chat.entityRef.kind.file",
  bot: "chat.entityRef.kind.bot",
};

/** The safe rich-text and clean plain-text forms of one Message. */
export type BareEntityLabelResolver = (id: string) => string | undefined;

interface ClipboardContext {
  definitions: Map<string, string>;
  resolveEntity: EntityLabelResolver | undefined;
  resolveBare: BareEntityLabelResolver | undefined;
  allowedBare: ReadonlySet<string>;
}

const NO_BARE_ENTITY_IDS: ReadonlySet<string> = new Set();

// Matches Markdown.tsx: an external link's label never upgrades bare IDs.
function externalLinkContext(context: ClipboardContext): ClipboardContext {
  return { ...context, allowedBare: NO_BARE_ENTITY_IDS };
}

export function markdownToClipboard(
  text: string,
  resolveEntity?: EntityLabelResolver,
  resolveBare?: BareEntityLabelResolver,
): MarkdownClipboard {
  const parsed = parseMarkdown(text);
  if (!parsed) return { html: plainHtml(text), plain: text };
  const context: ClipboardContext = {
    definitions: parsed.definitions,
    resolveEntity,
    resolveBare,
    allowedBare: collectBareEntityIds(parsed.tree),
  };
  return {
    html: blocksHtml(parsed.tree.children, context),
    plain: blocksPlain(parsed.tree.children, context),
  };
}

function escapeHtml(value: string): string {
  return value
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

function textHtml(value: string): string {
  return escapeHtml(value).replace(/\n/g, "<br />");
}

function plainHtml(text: string): string {
  return `<p>${textHtml(text)}</p>`;
}

function linkHref(url: string): string | null {
  return externalLink(url);
}

function imageText(alt: string | null | undefined, url: string, context: ClipboardContext): string {
  const entity = parseEntityLink(url);
  if (entity !== null) return entityLinkTitle(alt ?? "", entity, context);
  const href = linkHref(url);
  return alt || href || "";
}

function plainNodeText(node: Nodes): string {
  if (node.type === "text" || node.type === "inlineCode") return node.value;
  if (node.type === "image") return node.alt ?? "";
  if ("children" in node) return node.children.map((child) => plainNodeText(child)).join("");
  return "";
}

function entityLinkTitle(
  authorLabel: string,
  target: EntityLinkTarget,
  context: ClipboardContext,
): string {
  // D1: the live authoritative title wins when the store knows the entity;
  // offline/standalone callers fall back to a readable author label, then the
  // localized kind word.
  const resolved = context.resolveEntity?.(target.kind, target.id)?.trim() ?? "";
  if (resolved !== "") return resolved;
  if (isReadableEntityLabel(authorLabel, target.id)) return authorLabel.trim();
  return t(KIND_LABEL_KEYS[target.kind]);
}

function textHtmlWithEntities(value: string, context: ClipboardContext): string {
  return splitInlineEntityTokens(value, {
    allowedOrigins: [],
    bareLimit: 0,
    parseMarkdownSyntax: false,
  })
    .map((segment) => {
      if (segment.type === "entityLink") {
        return escapeHtml(entityLinkTitle("", { kind: segment.kind, id: segment.id }, context));
      }
      if (segment.type === "code") return textHtml(segment.value);
      if (segment.type === "bareEntityId") return textHtml(segment.id);
      const resolved = context.resolveBare;
      return splitBareEntityIds(segment.value, BARE_ENTITY_LIMIT, context.allowedBare)
        .map((part) => {
          if (part.type === "text") return textHtml(part.value);
          const title = resolved?.(part.id)?.trim() ?? "";
          return title === "" ? textHtml(part.id) : escapeHtml(title);
        })
        .join("");
    })
    .join("");
}

function textPlainWithEntities(value: string, context: ClipboardContext): string {
  return splitInlineEntityTokens(value, {
    allowedOrigins: [],
    bareLimit: 0,
    parseMarkdownSyntax: false,
  })
    .map((segment) => {
      if (segment.type === "entityLink") {
        return entityLinkTitle("", { kind: segment.kind, id: segment.id }, context);
      }
      if (segment.type === "code") return segment.value;
      if (segment.type === "bareEntityId") return segment.id;
      const resolved = context.resolveBare;
      return splitBareEntityIds(segment.value, BARE_ENTITY_LIMIT, context.allowedBare)
        .map((part) => {
          if (part.type === "text") return part.value;
          const title = resolved?.(part.id)?.trim() ?? "";
          return title === "" ? part.id : title;
        })
        .join("");
    })
    .join("");
}

function blocksHtml(nodes: readonly Nodes[], context: ClipboardContext): string {
  return nodes.map((node) => blockHtml(node, context)).join("");
}

function blockHtml(node: Nodes, context: ClipboardContext): string {
  switch (node.type) {
    case "paragraph":
      return `<p>${inlineHtml(node.children, context)}</p>`;
    case "heading": {
      const depth = Math.min(Math.max(node.depth, 1), 6);
      return `<h${depth}>${inlineHtml(node.children, context)}</h${depth}>`;
    }
    case "list":
      return listHtml(node, context);
    case "blockquote":
      return `<blockquote>${blocksHtml(node.children, context)}</blockquote>`;
    case "thematicBreak":
      return "<hr />";
    case "code":
      return `<pre><code>${escapeHtml(node.value)}</code></pre>`;
    case "table":
      return tableHtml(node, context);
    case "html":
      return textHtml(node.value);
    case "text":
      return textHtmlWithEntities(node.value, context);
    case "inlineCode":
      return `<code>${escapeHtml(node.value)}</code>`;
    case "strong":
      return `<strong>${inlineHtml(node.children, context)}</strong>`;
    case "emphasis":
      return `<em>${inlineHtml(node.children, context)}</em>`;
    case "delete":
      return `<del>${inlineHtml(node.children, context)}</del>`;
    case "link": {
      const entity = parseEntityLink(node.url);
      if (entity !== null) {
        return textHtml(entityLinkTitle(plainNodeText(node), entity, context));
      }
      const href = linkHref(node.url);
      const children = inlineHtml(node.children, externalLinkContext(context));
      return href === null ? children : `<a href="${escapeHtml(href)}">${children}</a>`;
    }
    case "image":
      return textHtml(imageText(node.alt, node.url, context));
    case "imageReference":
      return textHtml(node.alt || "");
    case "linkReference": {
      const url = context.definitions.get(node.identifier.toUpperCase());
      if (url !== undefined) {
        const entity = parseEntityLink(url);
        if (entity !== null) {
          return textHtml(entityLinkTitle(plainNodeText(node), entity, context));
        }
      }
      const children = inlineHtml(node.children, externalLinkContext(context));
      const href = url === undefined ? null : linkHref(url);
      return href === null ? children : `<a href="${escapeHtml(href)}">${children}</a>`;
    }
    case "break":
      return "<br />";
    case "footnoteReference":
      return textHtml(`[${node.label ?? node.identifier}]`);
    case "definition":
    case "footnoteDefinition":
      return "";
    default:
      return "children" in node ? blocksHtml(node.children, context) : "";
  }
}

function listHtml(node: List, context: ClipboardContext): string {
  const items = node.children.map((item) => listItemHtml(item, context)).join("");
  if (node.ordered === true) {
    const start = node.start !== null && node.start !== undefined && node.start !== 1;
    return `<ol${start ? ` start="${node.start}"` : ""}>${items}</ol>`;
  }
  return `<ul>${items}</ul>`;
}

function listItemHtml(item: ListItem, context: ClipboardContext): string {
  const mark = item.checked === true ? "☑ " : item.checked === false ? "☐ " : "";
  // A list item's own paragraph reads as the item's text; nested blocks stay
  // block elements so a nested list is still a list in a rich-text paste.
  const content = item.children
    .map((child) =>
      child.type === "paragraph" ? inlineHtml(child.children, context) : blockHtml(child, context),
    )
    .join("");
  return `<li>${mark}${content}</li>`;
}

function tableHtml(table: Table, context: ClipboardContext): string {
  const rows = table.children;
  const head = rows[0];
  const body = rows.slice(1);
  const headHtml =
    head === undefined ? "" : `<thead>${rowHtml(head, table.align, true, context)}</thead>`;
  const bodyHtml =
    body.length === 0
      ? ""
      : `<tbody>${body.map((row) => rowHtml(row, table.align, false, context)).join("")}</tbody>`;
  return `<table>${headHtml}${bodyHtml}</table>`;
}

function rowHtml(
  row: TableRow,
  align: AlignType[] | null | undefined,
  header: boolean,
  context: ClipboardContext,
): string {
  const cells = row.children
    .map((cell, index) => {
      const alignment = align?.[index];
      const style =
        alignment === "center"
          ? ' style="text-align:center"'
          : alignment === "right"
            ? ' style="text-align:right"'
            : "";
      const content = inlineHtml(cell.children, context);
      return header ? `<th${style}>${content}</th>` : `<td${style}>${content}</td>`;
    })
    .join("");
  return `<tr>${cells}</tr>`;
}

function inlineHtml(nodes: readonly PhrasingContent[], context: ClipboardContext): string {
  return nodes.map((node) => blockHtml(node, context)).join("");
}

function blocksPlain(nodes: readonly Nodes[], context: ClipboardContext): string {
  return nodes
    .map((node) => blockPlain(node, context))
    .filter((part) => part !== "")
    .join("\n\n");
}

function blockPlain(node: Nodes, context: ClipboardContext): string {
  switch (node.type) {
    case "paragraph":
      return inlinePlain(node.children, context);
    case "heading":
      return inlinePlain(node.children, context);
    case "list":
      return listPlain(node, context);
    case "blockquote":
      return blocksPlain(node.children, context)
        .split("\n")
        .map((line) => `> ${line}`)
        .join("\n");
    case "thematicBreak":
      return "---";
    case "code":
      return node.value;
    case "table":
      return tablePlain(node, context);
    case "html":
      return node.value;
    case "text":
      return textPlainWithEntities(node.value, context);
    case "inlineCode":
      return node.value;
    case "strong":
    case "emphasis":
    case "delete":
      return inlinePlain(node.children, context);
    case "link": {
      const entity = parseEntityLink(node.url);
      if (entity !== null) return entityLinkTitle(plainNodeText(node), entity, context);
      return linkPlain(inlinePlain(node.children, externalLinkContext(context)), node.url);
    }
    case "image":
      return imageText(node.alt, node.url, context);
    case "imageReference":
      return node.alt || "";
    case "linkReference": {
      const url = context.definitions.get(node.identifier.toUpperCase());
      if (url !== undefined) {
        const entity = parseEntityLink(url);
        if (entity !== null) return entityLinkTitle(plainNodeText(node), entity, context);
      }
      const text = inlinePlain(node.children, externalLinkContext(context));
      return url === undefined ? text : linkPlain(text, url);
    }
    case "break":
      return "\n";
    case "footnoteReference":
      return `[${node.label ?? node.identifier}]`;
    case "definition":
    case "footnoteDefinition":
      return "";
    default:
      return "children" in node ? blocksPlain(node.children, context) : "";
  }
}

function linkPlain(text: string, url: string): string {
  const href = linkHref(url);
  if (href === null) return text;
  if (text === "" || text === href) return href;
  return `${text} (${href})`;
}

function listPlain(node: List, context: ClipboardContext): string {
  const start = node.start ?? 1;
  return node.children
    .map((item, index) => {
      const marker = node.ordered === true ? `${start + index}. ` : "- ";
      const mark = item.checked === true ? "[x] " : item.checked === false ? "[ ] " : "";
      const body = blocksPlain(item.children, context).replace(/\n/g, "\n  ");
      return `${marker}${mark}${body}`;
    })
    .join("\n");
}

function tablePlain(table: Table, context: ClipboardContext): string {
  return table.children
    .map((row) => row.children.map((cell) => inlinePlain(cell.children, context)).join(" | "))
    .join("\n");
}

function inlinePlain(nodes: readonly PhrasingContent[], context: ClipboardContext): string {
  return nodes.map((node) => blockPlain(node, context)).join("");
}
