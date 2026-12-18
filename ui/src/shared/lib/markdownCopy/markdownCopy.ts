// The clipboard's one Markdown projection. A Bot Message copied from Chat
// arrives as semantic rich text for Word, WPS, and Feishu, and as readable
// plain text for WeChat. Both forms are derived from the same parsed tree the
// Markdown renderer walks: raw HTML is never interpreted, and a link keeps its
// URL only when the client's own link policy admits it.
import type { AlignType, List, ListItem, Nodes, PhrasingContent, Table, TableRow } from "mdast";
import { externalLink } from "../domain";
import { parseMarkdown } from "../markdown/parse";

export interface MarkdownClipboard {
  html: string;
  plain: string;
}

/** The safe rich-text and clean plain-text forms of one Message. */
export function markdownToClipboard(text: string): MarkdownClipboard {
  const parsed = parseMarkdown(text);
  if (!parsed) return { html: plainHtml(text), plain: text };
  const definitions = parsed.definitions;
  return {
    html: blocksHtml(parsed.tree.children, definitions),
    plain: blocksPlain(parsed.tree.children, definitions),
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

function blocksHtml(nodes: readonly Nodes[], definitions: Map<string, string>): string {
  return nodes.map((node) => blockHtml(node, definitions)).join("");
}

function blockHtml(node: Nodes, definitions: Map<string, string>): string {
  switch (node.type) {
    case "paragraph":
      return `<p>${inlineHtml(node.children, definitions)}</p>`;
    case "heading": {
      const depth = Math.min(Math.max(node.depth, 1), 6);
      return `<h${depth}>${inlineHtml(node.children, definitions)}</h${depth}>`;
    }
    case "list":
      return listHtml(node, definitions);
    case "blockquote":
      return `<blockquote>${blocksHtml(node.children, definitions)}</blockquote>`;
    case "thematicBreak":
      return "<hr />";
    case "code":
      return `<pre><code>${escapeHtml(node.value)}</code></pre>`;
    case "table":
      return tableHtml(node, definitions);
    case "html":
      return `<p>${textHtml(node.value)}</p>`;
    case "text":
      return textHtml(node.value);
    case "inlineCode":
      return `<code>${escapeHtml(node.value)}</code>`;
    case "strong":
      return `<strong>${inlineHtml(node.children, definitions)}</strong>`;
    case "emphasis":
      return `<em>${inlineHtml(node.children, definitions)}</em>`;
    case "delete":
      return `<del>${inlineHtml(node.children, definitions)}</del>`;
    case "link": {
      const href = linkHref(node.url);
      const children = inlineHtml(node.children, definitions);
      return href === null ? children : `<a href="${escapeHtml(href)}">${children}</a>`;
    }
    case "image":
      return textHtml(node.alt || node.url || "");
    case "imageReference":
      return textHtml(node.alt || "");
    case "linkReference": {
      const children = inlineHtml(node.children, definitions);
      const url = definitions.get(node.identifier.toUpperCase());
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
      return "children" in node ? blocksHtml(node.children, definitions) : "";
  }
}

function listHtml(node: List, definitions: Map<string, string>): string {
  const items = node.children.map((item) => listItemHtml(item, definitions)).join("");
  if (node.ordered === true) {
    const start = node.start !== null && node.start !== undefined && node.start !== 1;
    return `<ol${start ? ` start="${node.start}"` : ""}>${items}</ol>`;
  }
  return `<ul>${items}</ul>`;
}

function listItemHtml(item: ListItem, definitions: Map<string, string>): string {
  const mark = item.checked === true ? "☑ " : item.checked === false ? "☐ " : "";
  // A list item's own paragraph reads as the item's text; nested blocks stay
  // block elements so a nested list is still a list in a rich-text paste.
  const content = item.children
    .map((child) =>
      child.type === "paragraph"
        ? inlineHtml(child.children, definitions)
        : blockHtml(child, definitions),
    )
    .join("");
  return `<li>${mark}${content}</li>`;
}

function tableHtml(table: Table, definitions: Map<string, string>): string {
  const rows = table.children;
  const head = rows[0];
  const body = rows.slice(1);
  const headHtml =
    head === undefined ? "" : `<thead>${rowHtml(head, table.align, true, definitions)}</thead>`;
  const bodyHtml =
    body.length === 0
      ? ""
      : `<tbody>${body.map((row) => rowHtml(row, table.align, false, definitions)).join("")}</tbody>`;
  return `<table>${headHtml}${bodyHtml}</table>`;
}

function rowHtml(
  row: TableRow,
  align: AlignType[] | null | undefined,
  header: boolean,
  definitions: Map<string, string>,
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
      const content = inlineHtml(cell.children, definitions);
      return header ? `<th${style}>${content}</th>` : `<td${style}>${content}</td>`;
    })
    .join("");
  return `<tr>${cells}</tr>`;
}

function inlineHtml(nodes: readonly PhrasingContent[], definitions: Map<string, string>): string {
  return nodes.map((node) => blockHtml(node, definitions)).join("");
}

function blocksPlain(nodes: readonly Nodes[], definitions: Map<string, string>): string {
  return nodes
    .map((node) => blockPlain(node, definitions))
    .filter((part) => part !== "")
    .join("\n\n");
}

function blockPlain(node: Nodes, definitions: Map<string, string>): string {
  switch (node.type) {
    case "paragraph":
      return inlinePlain(node.children, definitions);
    case "heading":
      return inlinePlain(node.children, definitions);
    case "list":
      return listPlain(node, definitions);
    case "blockquote":
      return blocksPlain(node.children, definitions)
        .split("\n")
        .map((line) => `> ${line}`)
        .join("\n");
    case "thematicBreak":
      return "---";
    case "code":
      return node.value;
    case "table":
      return tablePlain(node, definitions);
    case "html":
      return node.value;
    case "text":
      return node.value;
    case "inlineCode":
      return node.value;
    case "strong":
    case "emphasis":
    case "delete":
      return inlinePlain(node.children, definitions);
    case "link":
      return linkPlain(inlinePlain(node.children, definitions), node.url);
    case "image":
      return node.alt || node.url || "";
    case "imageReference":
      return node.alt || "";
    case "linkReference": {
      const text = inlinePlain(node.children, definitions);
      const url = definitions.get(node.identifier.toUpperCase());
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
      return "children" in node ? blocksPlain(node.children, definitions) : "";
  }
}

function linkPlain(text: string, url: string): string {
  const href = linkHref(url);
  if (href === null) return text;
  if (text === "" || text === href) return href;
  return `${text} (${href})`;
}

function listPlain(node: List, definitions: Map<string, string>): string {
  const start = node.start ?? 1;
  return node.children
    .map((item, index) => {
      const marker = node.ordered === true ? `${start + index}. ` : "- ";
      const mark = item.checked === true ? "[x] " : item.checked === false ? "[ ] " : "";
      const body = blocksPlain(item.children, definitions).replace(/\n/g, "\n  ");
      return `${marker}${mark}${body}`;
    })
    .join("\n");
}

function tablePlain(table: Table, definitions: Map<string, string>): string {
  return table.children
    .map((row) => row.children.map((cell) => inlinePlain(cell.children, definitions)).join(" | "))
    .join("\n");
}

function inlinePlain(nodes: readonly PhrasingContent[], definitions: Map<string, string>): string {
  return nodes.map((node) => blockPlain(node, definitions)).join("");
}
