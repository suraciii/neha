// The clipboard's one Markdown projection. A Bot Message copied from Chat
// arrives as semantic rich text for Word, WPS, and Feishu, and as readable
// plain text for WeChat. Both forms are derived from the same parsed tree the
// Markdown renderer walks: raw HTML is never interpreted, and a link keeps its
// URL only when the client's own link policy admits it. An internal `neha:`
// reference degrades to its readable title only, never its URI or an anchor.
import type { AlignType, List, ListItem, Nodes, PhrasingContent, Table, TableRow } from "mdast";
import { type MessageKey, t } from "@/shared/i18n";
import {
  type EntityLinkTarget,
  type EntityRefKind,
  externalLink,
  parseEntityLink,
  splitBareEntityIds,
} from "@/shared/lib/domain";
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

const UUID_TEXT = /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;

/** The safe rich-text and clean plain-text forms of one Message. */
export type BareEntityLabelResolver = (id: string) => string | undefined;

export function markdownToClipboard(
  text: string,
  resolveEntity?: EntityLabelResolver,
  resolveBare?: BareEntityLabelResolver,
): MarkdownClipboard {
  const parsed = parseMarkdown(text);
  if (!parsed) return { html: plainHtml(text), plain: text };
  const definitions = parsed.definitions;
  return {
    html: blocksHtml(parsed.tree.children, definitions, resolveEntity, resolveBare),
    plain: blocksPlain(parsed.tree.children, definitions, resolveEntity, resolveBare),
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

function plainNodeText(node: Nodes): string {
  if (node.type === "text" || node.type === "inlineCode") return node.value;
  if (node.type === "image") return node.alt ?? "";
  if ("children" in node) return node.children.map((child) => plainNodeText(child)).join("");
  return "";
}

function entityLinkTitle(
  authorLabel: string,
  target: EntityLinkTarget,
  resolveEntity: EntityLabelResolver | undefined,
): string {
  // D1: the live authoritative title wins when the store knows the entity;
  // offline/standalone callers fall back to a readable author label, then the
  // localized kind word.
  const resolved = resolveEntity?.(target.kind, target.id)?.trim() ?? "";
  if (resolved !== "") return resolved;
  const trimmed = authorLabel.trim();
  if (trimmed !== "" && trimmed !== target.id && !UUID_TEXT.test(trimmed)) return trimmed;
  return t(KIND_LABEL_KEYS[target.kind]);
}

function textHtmlWithEntities(
  value: string,
  resolveBare: BareEntityLabelResolver | undefined,
): string {
  const resolved = resolveBare === undefined ? undefined : (id: string) => resolveBare(id);
  return splitBareEntityIds(value)
    .map((segment) => {
      if (segment.type === "text") return textHtml(segment.value);
      const title = resolved?.(segment.id)?.trim() ?? "";
      return title === "" ? textHtml(segment.id) : escapeHtml(title);
    })
    .join("");
}

function textPlainWithEntities(
  value: string,
  resolveBare: BareEntityLabelResolver | undefined,
): string {
  const resolved = resolveBare === undefined ? undefined : (id: string) => resolveBare(id);
  return splitBareEntityIds(value)
    .map((segment) => {
      if (segment.type === "text") return segment.value;
      const title = resolved?.(segment.id)?.trim() ?? "";
      return title === "" ? segment.id : title;
    })
    .join("");
}

function blocksHtml(
  nodes: readonly Nodes[],
  definitions: Map<string, string>,
  resolveEntity: EntityLabelResolver | undefined,
  resolveBare: BareEntityLabelResolver | undefined,
): string {
  return nodes.map((node) => blockHtml(node, definitions, resolveEntity, resolveBare)).join("");
}

function blockHtml(
  node: Nodes,
  definitions: Map<string, string>,
  resolveEntity: EntityLabelResolver | undefined,
  resolveBare: BareEntityLabelResolver | undefined,
): string {
  switch (node.type) {
    case "paragraph":
      return `<p>${inlineHtml(node.children, definitions, resolveEntity, resolveBare)}</p>`;
    case "heading": {
      const depth = Math.min(Math.max(node.depth, 1), 6);
      return `<h${depth}>${inlineHtml(node.children, definitions, resolveEntity, resolveBare)}</h${depth}>`;
    }
    case "list":
      return listHtml(node, definitions, resolveEntity, resolveBare);
    case "blockquote":
      return `<blockquote>${blocksHtml(node.children, definitions, resolveEntity, resolveBare)}</blockquote>`;
    case "thematicBreak":
      return "<hr />";
    case "code":
      return `<pre><code>${escapeHtml(node.value)}</code></pre>`;
    case "table":
      return tableHtml(node, definitions, resolveEntity, resolveBare);
    case "html":
      return textHtml(node.value);
    case "text":
      return textHtmlWithEntities(node.value, resolveBare);
    case "inlineCode":
      return `<code>${escapeHtml(node.value)}</code>`;
    case "strong":
      return `<strong>${inlineHtml(node.children, definitions, resolveEntity, resolveBare)}</strong>`;
    case "emphasis":
      return `<em>${inlineHtml(node.children, definitions, resolveEntity, resolveBare)}</em>`;
    case "delete":
      return `<del>${inlineHtml(node.children, definitions, resolveEntity, resolveBare)}</del>`;
    case "link": {
      const entity = parseEntityLink(node.url);
      if (entity !== null) {
        return textHtml(entityLinkTitle(plainNodeText(node), entity, resolveEntity));
      }
      const href = linkHref(node.url);
      const children = inlineHtml(node.children, definitions, resolveEntity, resolveBare);
      return href === null ? children : `<a href="${escapeHtml(href)}">${children}</a>`;
    }
    case "image":
      return textHtml(node.alt || node.url || "");
    case "imageReference":
      return textHtml(node.alt || "");
    case "linkReference": {
      const url = definitions.get(node.identifier.toUpperCase());
      if (url !== undefined) {
        const entity = parseEntityLink(url);
        if (entity !== null) {
          return textHtml(entityLinkTitle(plainNodeText(node), entity, resolveEntity));
        }
      }
      const children = inlineHtml(node.children, definitions, resolveEntity, resolveBare);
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
      return "children" in node
        ? blocksHtml(node.children, definitions, resolveEntity, resolveBare)
        : "";
  }
}

function listHtml(
  node: List,
  definitions: Map<string, string>,
  resolveEntity: EntityLabelResolver | undefined,
  resolveBare: BareEntityLabelResolver | undefined,
): string {
  const items = node.children
    .map((item) => listItemHtml(item, definitions, resolveEntity, resolveBare))
    .join("");
  if (node.ordered === true) {
    const start = node.start !== null && node.start !== undefined && node.start !== 1;
    return `<ol${start ? ` start="${node.start}"` : ""}>${items}</ol>`;
  }
  return `<ul>${items}</ul>`;
}

function listItemHtml(
  item: ListItem,
  definitions: Map<string, string>,
  resolveEntity: EntityLabelResolver | undefined,
  resolveBare: BareEntityLabelResolver | undefined,
): string {
  const mark = item.checked === true ? "☑ " : item.checked === false ? "☐ " : "";
  // A list item's own paragraph reads as the item's text; nested blocks stay
  // block elements so a nested list is still a list in a rich-text paste.
  const content = item.children
    .map((child) =>
      child.type === "paragraph"
        ? inlineHtml(child.children, definitions, resolveEntity, resolveBare)
        : blockHtml(child, definitions, resolveEntity, resolveBare),
    )
    .join("");
  return `<li>${mark}${content}</li>`;
}

function tableHtml(
  table: Table,
  definitions: Map<string, string>,
  resolveEntity: EntityLabelResolver | undefined,
  resolveBare: BareEntityLabelResolver | undefined,
): string {
  const rows = table.children;
  const head = rows[0];
  const body = rows.slice(1);
  const headHtml =
    head === undefined
      ? ""
      : `<thead>${rowHtml(head, table.align, true, definitions, resolveEntity, resolveBare)}</thead>`;
  const bodyHtml =
    body.length === 0
      ? ""
      : `<tbody>${body
          .map((row) => rowHtml(row, table.align, false, definitions, resolveEntity, resolveBare))
          .join("")}</tbody>`;
  return `<table>${headHtml}${bodyHtml}</table>`;
}

function rowHtml(
  row: TableRow,
  align: AlignType[] | null | undefined,
  header: boolean,
  definitions: Map<string, string>,
  resolveEntity: EntityLabelResolver | undefined,
  resolveBare: BareEntityLabelResolver | undefined,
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
      const content = inlineHtml(cell.children, definitions, resolveEntity, resolveBare);
      return header ? `<th${style}>${content}</th>` : `<td${style}>${content}</td>`;
    })
    .join("");
  return `<tr>${cells}</tr>`;
}

function inlineHtml(
  nodes: readonly PhrasingContent[],
  definitions: Map<string, string>,
  resolveEntity: EntityLabelResolver | undefined,
  resolveBare: BareEntityLabelResolver | undefined,
): string {
  return nodes.map((node) => blockHtml(node, definitions, resolveEntity, resolveBare)).join("");
}

function blocksPlain(
  nodes: readonly Nodes[],
  definitions: Map<string, string>,
  resolveEntity: EntityLabelResolver | undefined,
  resolveBare: BareEntityLabelResolver | undefined,
): string {
  return nodes
    .map((node) => blockPlain(node, definitions, resolveEntity, resolveBare))
    .filter((part) => part !== "")
    .join("\n\n");
}

function blockPlain(
  node: Nodes,
  definitions: Map<string, string>,
  resolveEntity: EntityLabelResolver | undefined,
  resolveBare: BareEntityLabelResolver | undefined,
): string {
  switch (node.type) {
    case "paragraph":
      return inlinePlain(node.children, definitions, resolveEntity, resolveBare);
    case "heading":
      return inlinePlain(node.children, definitions, resolveEntity, resolveBare);
    case "list":
      return listPlain(node, definitions, resolveEntity, resolveBare);
    case "blockquote":
      return blocksPlain(node.children, definitions, resolveEntity, resolveBare)
        .split("\n")
        .map((line) => `> ${line}`)
        .join("\n");
    case "thematicBreak":
      return "---";
    case "code":
      return node.value;
    case "table":
      return tablePlain(node, definitions, resolveEntity, resolveBare);
    case "html":
      return node.value;
    case "text":
      return textPlainWithEntities(node.value, resolveBare);
    case "inlineCode":
      return node.value;
    case "strong":
    case "emphasis":
    case "delete":
      return inlinePlain(node.children, definitions, resolveEntity, resolveBare);
    case "link": {
      const entity = parseEntityLink(node.url);
      if (entity !== null) return entityLinkTitle(plainNodeText(node), entity, resolveEntity);
      return linkPlain(
        inlinePlain(node.children, definitions, resolveEntity, resolveBare),
        node.url,
      );
    }
    case "image":
      return node.alt || node.url || "";
    case "imageReference":
      return node.alt || "";
    case "linkReference": {
      const url = definitions.get(node.identifier.toUpperCase());
      if (url !== undefined) {
        const entity = parseEntityLink(url);
        if (entity !== null) return entityLinkTitle(plainNodeText(node), entity, resolveEntity);
      }
      const text = inlinePlain(node.children, definitions, resolveEntity, resolveBare);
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
      return "children" in node
        ? blocksPlain(node.children, definitions, resolveEntity, resolveBare)
        : "";
  }
}

function linkPlain(text: string, url: string): string {
  const href = linkHref(url);
  if (href === null) return text;
  if (text === "" || text === href) return href;
  return `${text} (${href})`;
}

function listPlain(
  node: List,
  definitions: Map<string, string>,
  resolveEntity: EntityLabelResolver | undefined,
  resolveBare: BareEntityLabelResolver | undefined,
): string {
  const start = node.start ?? 1;
  return node.children
    .map((item, index) => {
      const marker = node.ordered === true ? `${start + index}. ` : "- ";
      const mark = item.checked === true ? "[x] " : item.checked === false ? "[ ] " : "";
      const body = blocksPlain(item.children, definitions, resolveEntity, resolveBare).replace(
        /\n/g,
        "\n  ",
      );
      return `${marker}${mark}${body}`;
    })
    .join("\n");
}

function tablePlain(
  table: Table,
  definitions: Map<string, string>,
  resolveEntity: EntityLabelResolver | undefined,
  resolveBare: BareEntityLabelResolver | undefined,
): string {
  return table.children
    .map((row) =>
      row.children
        .map((cell) => inlinePlain(cell.children, definitions, resolveEntity, resolveBare))
        .join(" | "),
    )
    .join("\n");
}

function inlinePlain(
  nodes: readonly PhrasingContent[],
  definitions: Map<string, string>,
  resolveEntity: EntityLabelResolver | undefined,
  resolveBare: BareEntityLabelResolver | undefined,
): string {
  return nodes.map((node) => blockPlain(node, definitions, resolveEntity, resolveBare)).join("");
}
