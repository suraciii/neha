// Tolerant client-side parser and plain-text helpers for `kind: "view"`
// declarative presentational Cards. Lives in `shared/lib/chat` so model
// layers read previews without pulling in ViewCard's Markdown/CSS bundle.

import type {
  Card,
  ViewCardAction,
  ViewCardBadgeTone,
  ViewCardInput,
  ViewCardMeterTone,
  ViewCardNode,
  ViewCardTab,
  ViewCardTone,
} from "@/shared/api";
import { externalLink } from "@/shared/lib/domain";

export const VIEW_CARD_KIND = "view";

const MAX_NODES = 32;
const MAX_DEPTH = 4;
const MAX_ACTIONS = 3;
const MAX_ROW_ITEMS = 4;
const MAX_TABS = 5;
const MAX_IMAGES = 4;

// Mirrors the Rust `Id` UUID wire shape for image nodes, case-insensitively.
const UUID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

const METRIC_TONES = new Set<ViewCardTone>(["neutral", "success", "warning", "danger"]);
const BADGE_TONES = new Set<ViewCardBadgeTone>([
  "neutral",
  "accent",
  "subtle",
  "success",
  "warning",
  "danger",
]);
const METER_TONES = new Set<ViewCardMeterTone>(["accent", "success", "warning", "danger"]);

// biome-ignore lint/suspicious/noControlCharactersInRegex: rejecting control chars is this check's purpose.
const SINGLE_LINE_CONTROL = /[\u0000-\u001F\u007F-\u009F]/;
// Reject bidi overrides/isolates, Unicode line/paragraph separators, and
// invisible zero-width spaces while allowing ZWNJ (U+200C) and ZWJ (U+200D)
// for compound emojis and RTL/Indic scripts.
const BIDI_OR_ZERO_WIDTH = /[\u061C\u200B\u200E\u200F\u2028\u2029\u202A-\u202E\u2060-\u206F\uFEFF]/;

function isBareCard(card: Card): boolean {
  return (
    card.file == null &&
    card.result == null &&
    card.csp == null &&
    card.server == null &&
    card.question == null &&
    (card.permissions == null || card.permissions.length === 0)
  );
}

function asObject(value: unknown): Record<string, unknown> | null {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? (value as Record<string, unknown>)
    : null;
}

function readSingleLine(value: unknown): string | null {
  if (typeof value !== "string") return null;
  if (SINGLE_LINE_CONTROL.test(value) || BIDI_OR_ZERO_WIDTH.test(value)) return null;
  const trimmed = value.trim();
  return trimmed === "" ? null : trimmed;
}

function readOptionalSingleLine(value: unknown): string | undefined {
  return readSingleLine(value) ?? undefined;
}

function readExternalLink(value: unknown): string | undefined {
  const trimmed = readSingleLine(value);
  if (trimmed === null || /\s/.test(trimmed) || externalLink(trimmed) === null) return undefined;
  return trimmed;
}

function readMultiline(value: unknown): string | null {
  if (typeof value !== "string") return null;
  if (BIDI_OR_ZERO_WIDTH.test(value)) return null;
  const normalized = value.replace(/\r\n?/g, "\n").trim();
  if (normalized === "") return null;
  for (let i = 0; i < normalized.length; i += 1) {
    const code = normalized.charCodeAt(i);
    if ((code < 0x20 && code !== 0x09 && code !== 0x0a) || (code >= 0x7f && code <= 0x9f)) {
      return null;
    }
  }
  return normalized;
}

interface ParseBudget {
  nodes: number;
  images: number;
}

interface Nesting {
  inRow: boolean;
  inTabs: boolean;
  inFold: boolean;
}

function parseNode(
  raw: unknown,
  depth: number,
  nesting: Nesting,
  budget: ParseBudget,
): ViewCardNode | null {
  if (depth > MAX_DEPTH || budget.nodes >= MAX_NODES) return null;
  const obj = asObject(raw);
  if (!obj || typeof obj.kind !== "string") return null;
  budget.nodes += 1;

  switch (obj.kind) {
    case "divider":
      if (nesting.inRow) return null;
      return { kind: "divider" };
    case "text": {
      const text = readMultiline(obj.text);
      if (text === null) return null;
      return {
        kind: "text",
        text,
        ...(obj.muted === true ? { muted: true } : {}),
      };
    }
    case "metric": {
      const label = readSingleLine(obj.label);
      const value = readSingleLine(obj.value);
      if (label === null || value === null) return null;
      const note = readOptionalSingleLine(obj.note);
      const tone =
        typeof obj.tone === "string" && METRIC_TONES.has(obj.tone as ViewCardTone)
          ? (obj.tone as ViewCardTone)
          : undefined;
      return {
        kind: "metric",
        label,
        value,
        ...(note === undefined ? {} : { note }),
        ...(tone === undefined ? {} : { tone }),
      };
    }
    case "detail": {
      const label = readSingleLine(obj.label);
      if (label === null) return null;
      const value = readOptionalSingleLine(obj.value);
      const note = readOptionalSingleLine(obj.note);
      const url = readExternalLink(obj.url);
      const tone =
        value !== undefined &&
        typeof obj.tone === "string" &&
        METRIC_TONES.has(obj.tone as ViewCardTone)
          ? (obj.tone as ViewCardTone)
          : undefined;
      return {
        kind: "detail",
        label,
        ...(value === undefined ? {} : { value }),
        ...(note === undefined ? {} : { note }),
        ...(url === undefined ? {} : { url }),
        ...(tone === undefined ? {} : { tone }),
      };
    }
    case "image": {
      const fileId = typeof obj.file_id === "string" ? obj.file_id : null;
      if (fileId === null || !UUID.test(fileId) || budget.images >= MAX_IMAGES) return null;
      const alt = readOptionalSingleLine(obj.alt);
      const caption = readOptionalSingleLine(obj.caption);
      budget.images += 1;
      return {
        kind: "image",
        file_id: fileId,
        ...(alt === undefined ? {} : { alt }),
        ...(caption === undefined ? {} : { caption }),
      };
    }
    case "badge": {
      const label = readSingleLine(obj.label);
      if (label === null) return null;
      const tone =
        typeof obj.tone === "string" && BADGE_TONES.has(obj.tone as ViewCardBadgeTone)
          ? (obj.tone as ViewCardBadgeTone)
          : undefined;
      return {
        kind: "badge",
        label,
        ...(tone === undefined ? {} : { tone }),
      };
    }
    case "meter": {
      const label = readSingleLine(obj.label);
      if (label === null) return null;
      const value = typeof obj.value === "number" && Number.isFinite(obj.value) ? obj.value : null;
      const max = typeof obj.max === "number" && Number.isFinite(obj.max) ? obj.max : null;
      if (value === null || max === null || value < 0 || max <= 0) return null;
      const value_text = readOptionalSingleLine(obj.value_text);
      const tone =
        typeof obj.tone === "string" && METER_TONES.has(obj.tone as ViewCardMeterTone)
          ? (obj.tone as ViewCardMeterTone)
          : undefined;
      return {
        kind: "meter",
        label,
        value,
        max,
        ...(value_text === undefined ? {} : { value_text }),
        ...(tone === undefined ? {} : { tone }),
      };
    }
    case "row": {
      if (nesting.inRow || !Array.isArray(obj.items)) return null;
      const imagesBefore = budget.images;
      const next: Nesting = { ...nesting, inRow: true };
      const items: ViewCardNode[] = [];
      for (const entry of obj.items.slice(0, MAX_ROW_ITEMS)) {
        const parsed = parseNode(entry, depth + 1, next, budget);
        if (parsed !== null) items.push(parsed);
      }
      if (items.length < 2) {
        budget.images = imagesBefore;
        return null;
      }
      return { kind: "row", items };
    }
    case "tabs": {
      if (nesting.inRow || nesting.inTabs || nesting.inFold || !Array.isArray(obj.items)) {
        return null;
      }
      const imagesBefore = budget.images;
      const next: Nesting = { ...nesting, inTabs: true };
      const items: ViewCardTab[] = [];
      for (const rawTab of obj.items.slice(0, MAX_TABS)) {
        const tabObj = asObject(rawTab);
        if (!tabObj || !Array.isArray(tabObj.body)) continue;
        const label = readSingleLine(tabObj.label);
        if (label === null) continue;
        const tabImagesBefore = budget.images;
        const body: ViewCardNode[] = [];
        for (const child of tabObj.body) {
          const parsed = parseNode(child, depth + 1, next, budget);
          if (parsed !== null) body.push(parsed);
        }
        if (body.length > 0) items.push({ label, body });
        else budget.images = tabImagesBefore;
      }
      if (items.length < 2) {
        budget.images = imagesBefore;
        return null;
      }
      return { kind: "tabs", items };
    }
    case "fold": {
      if (nesting.inFold || !Array.isArray(obj.body)) return null;
      const title = readSingleLine(obj.title);
      if (title === null) return null;
      const imagesBefore = budget.images;
      const next: Nesting = { ...nesting, inFold: true };
      const body: ViewCardNode[] = [];
      for (const child of obj.body) {
        const parsed = parseNode(child, depth + 1, next, budget);
        if (parsed !== null) body.push(parsed);
      }
      if (body.length === 0) {
        budget.images = imagesBefore;
        return null;
      }
      return {
        kind: "fold",
        title,
        body,
        ...(obj.default_open === true ? { default_open: true } : {}),
      };
    }
    default:
      budget.nodes -= 1;
      return null;
  }
}

function parseAction(raw: unknown): ViewCardAction | null {
  const obj = asObject(raw);
  if (!obj || typeof obj.kind !== "string") return null;
  if (obj.kind === "prompt") {
    const text = readSingleLine(obj.text);
    return text === null ? null : { kind: "prompt", text };
  }
  if (obj.kind === "copy") {
    const label = readSingleLine(obj.label);
    const text = readMultiline(obj.text);
    return label === null || text === null ? null : { kind: "copy", label, text };
  }
  if (obj.kind === "link") {
    const label = readSingleLine(obj.label);
    const url = readExternalLink(obj.url);
    return label === null || url === undefined ? null : { kind: "link", label, url };
  }
  return null;
}

/**
 * Parses one recorded `view` Card into a renderable `ViewCardInput`, or `null`
 * when the Card is malformed or yields no known body nodes.
 */
export function viewCardReference(card: Card): ViewCardInput | null {
  if (card.kind !== VIEW_CARD_KIND) return null;
  if (!isBareCard(card)) return null;
  const obj = asObject(card.input);
  if (!obj || !Array.isArray(obj.body)) return null;
  const title = readSingleLine(obj.title);
  if (title === null) return null;
  const subtitle = readOptionalSingleLine(obj.subtitle);

  const budget: ParseBudget = { nodes: 0, images: 0 };
  const nesting: Nesting = { inRow: false, inTabs: false, inFold: false };
  const body: ViewCardNode[] = [];
  for (const child of obj.body) {
    const parsed = parseNode(child, 1, nesting, budget);
    if (parsed !== null) body.push(parsed);
  }
  if (body.length === 0) return null;

  const actions: ViewCardAction[] = [];
  if (Array.isArray(obj.actions)) {
    for (const rawAction of obj.actions.slice(0, MAX_ACTIONS)) {
      const parsed = parseAction(rawAction);
      if (parsed !== null) actions.push(parsed);
    }
  }

  return {
    title,
    ...(subtitle === undefined ? {} : { subtitle }),
    body,
    ...(actions.length > 0 ? { actions } : {}),
  };
}

/**
 * Returns one concise preview line (`title — subtitle` or `title`) for a
 * `view` Card when its Message carries no prose text.
 */
export function viewCardSummary(card: Card | null | undefined): string {
  if (!card) return "";
  const parsed = viewCardReference(card);
  if (!parsed) return "";
  return parsed.subtitle ? `${parsed.title} — ${parsed.subtitle}` : parsed.title;
}

function inlinePlainNode(node: ViewCardNode): string | null {
  switch (node.kind) {
    case "metric":
      return node.note
        ? `${node.label}: ${node.value} (${node.note})`
        : `${node.label}: ${node.value}`;
    case "detail": {
      let rendered = node.label;
      if (node.value !== undefined) rendered = `${rendered}: ${node.value}`;
      if (node.note) rendered = `${rendered} (${node.note})`;
      if (node.url) rendered = `${rendered} — ${node.url}`;
      return rendered;
    }
    case "badge":
      return `[${node.label}]`;
    case "meter":
      return `${node.label}: ${node.value_text ?? `${node.value} / ${node.max}`}`;
    default:
      return null;
  }
}

function renderNodesPlain(nodes: readonly ViewCardNode[], indent: number, out: string[]): void {
  const pad = "  ".repeat(indent);
  for (const node of nodes) {
    switch (node.kind) {
      case "divider":
        out.push(`${pad}---`);
        break;
      case "text":
        for (const line of node.text.split("\n")) {
          out.push(`${pad}${line}`);
        }
        break;
      case "metric":
      case "detail":
      case "badge":
      case "meter": {
        const inline = inlinePlainNode(node);
        if (inline) out.push(`${pad}- ${inline}`);
        break;
      }
      case "image": {
        const label = node.caption ?? node.alt;
        out.push(label ? `${pad}- [Image: ${label}]` : `${pad}- [Image]`);
        break;
      }
      case "row": {
        const inlineItems = node.items.map(inlinePlainNode);
        if (inlineItems.every((item): item is string => item !== null)) {
          out.push(`${pad}${inlineItems.join(" · ")}`);
        } else {
          renderNodesPlain(node.items, indent, out);
        }
        break;
      }
      case "tabs":
        for (const tab of node.items) {
          out.push(`${pad}[${tab.label}]`);
          renderNodesPlain(tab.body, indent + 1, out);
        }
        break;
      case "fold":
        out.push(`${pad}[${node.title}]`);
        renderNodesPlain(node.body, indent + 1, out);
        break;
    }
  }
}

/**
 * Renders one `view` Card as plain text for message-level Copy on card-only turns.
 */
export function viewCardPlainText(card: Card | null | undefined): string | undefined {
  if (!card) return undefined;
  const parsed = viewCardReference(card);
  if (!parsed) return undefined;
  const lines: string[] = [parsed.title];
  if (parsed.subtitle) lines.push(parsed.subtitle);
  renderNodesPlain(parsed.body, 0, lines);
  const text = lines.join("\n").trim();
  return text === "" ? undefined : text;
}

function widgetCardFields(card: Card | null | undefined): {
  title: string;
  description?: string;
} | null {
  if (!card || card.kind !== "widget") return null;
  if (card.input === null || typeof card.input !== "object" || Array.isArray(card.input)) {
    return null;
  }
  const raw = card.input as Record<string, unknown>;
  if (typeof raw.title !== "string" || raw.title.trim() === "") return null;
  const description =
    typeof raw.description === "string" && raw.description.trim() !== ""
      ? raw.description.trim()
      : undefined;
  return { title: raw.title.trim(), description };
}

/**
 * Single-line summary of a `widget` Card for live chat and thread previews.
 */
export function widgetCardSummary(card: Card | null | undefined): string {
  const fields = widgetCardFields(card);
  if (!fields) return "";
  return fields.description
    ? `${fields.title} — ${fields.description.replace(/\s+/g, " ")}`
    : fields.title;
}

/**
 * Plain-text copy projection for a `widget` Card on card-only turns.
 */
export function widgetCardPlainText(card: Card | null | undefined): string | undefined {
  const fields = widgetCardFields(card);
  if (!fields) return undefined;
  return fields.description ? `${fields.title}\n${fields.description}` : fields.title;
}

/**
 * Single-line summary of a `view` or `widget` Card for live previews.
 */
export function cardSummary(card: Card | null | undefined): string {
  return viewCardSummary(card) || widgetCardSummary(card) || taskStatusCardSummary(card);
}

/**
 * Plain-text copy projection of a `view` or `widget` Card.
 */
export function cardPlainText(card: Card | null | undefined): string | undefined {
  return viewCardPlainText(card) ?? widgetCardPlainText(card) ?? taskStatusCardPlainText(card);
}

const TASK_REF_KIND = "task_ref";
const TASK_LIST_KIND = "task_list";
const TASK_DETAIL_KIND = "task_detail";

function taskText(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const trimmed = value.trim();
  return trimmed === "" ? undefined : trimmed;
}

function taskStatusCardSummary(card: Card | null | undefined): string {
  if (
    !card ||
    (card.kind !== TASK_REF_KIND && card.kind !== TASK_LIST_KIND && card.kind !== TASK_DETAIL_KIND)
  ) {
    return "";
  }
  const input = asObject(card.input);
  if (!input) return "";
  if (card.kind === TASK_REF_KIND || card.kind === TASK_LIST_KIND) {
    if (card.kind === TASK_LIST_KIND) {
      const items = Array.isArray(input.items) ? input.items : [];
      if (items.length === 0) return "";
    }
    return taskText(input.title) ?? "";
  }
  const failure = asObject(input.failure);
  const reason = taskText(failure?.reason);
  if (reason) return reason;
  const completed = Array.isArray(input.completed) ? input.completed : [];
  for (const item of completed) {
    const text = taskText(asObject(item)?.text);
    if (text) return text;
  }
  const nextSteps = Array.isArray(input.next_steps) ? input.next_steps : [];
  for (const step of nextSteps) {
    const text = taskText(asObject(step)?.text);
    if (text) return text;
  }
  return "";
}

function taskStatusCardPlainText(card: Card | null | undefined): string | undefined {
  if (!card) return undefined;
  if (card.kind === TASK_REF_KIND) {
    const input = asObject(card.input);
    return taskText(input?.title);
  }
  if (card.kind === TASK_LIST_KIND) {
    const input = asObject(card.input);
    if (!input) return undefined;
    const title = taskText(input.title);
    const items = Array.isArray(input.items) ? input.items : [];
    if (items.length === 0) return undefined;
    const lines = items
      .map((item) => taskText(asObject(item)?.title))
      .filter((value): value is string => value !== undefined)
      .map((value) => `- ${value}`);
    const body = [title, ...lines].filter((value): value is string => Boolean(value));
    return body.length > 0 ? body.join("\n") : undefined;
  }
  if (card.kind === TASK_DETAIL_KIND) {
    const input = asObject(card.input);
    if (!input) return undefined;
    const lines: string[] = [];
    const failure = asObject(input.failure);
    const reason = taskText(failure?.reason);
    if (reason) lines.push(reason);
    const completed = Array.isArray(input.completed) ? input.completed : [];
    for (const item of completed) {
      const text = taskText(asObject(item)?.text);
      if (text) lines.push(`- ${text}`);
    }
    const nextSteps = Array.isArray(input.next_steps) ? input.next_steps : [];
    for (const step of nextSteps) {
      const text = taskText(asObject(step)?.text);
      if (text) lines.push(`- ${text}`);
    }
    return lines.length > 0 ? lines.join("\n") : undefined;
  }
  return undefined;
}
