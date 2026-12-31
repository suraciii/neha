import type { EntityRefKind } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";
import type { EntityLinkTarget } from "./entityLink";
import { parseEntityLink } from "./entityLink";

const MAX_WIDGET_LINK_CHARS = 4096;
// biome-ignore lint/suspicious/noControlCharactersInRegex: reject ASCII control chars in widget URLs.
const WIDGET_URL_CONTROLS = /[\u0000-\u001f\u007f]/;

/** Human kind labels for an internal entity link's non-gesture confirmation. */
export const ENTITY_KIND_LABEL_KEYS: Record<EntityRefKind, MessageKey> = {
  thread: "chat.entityRef.kind.thread",
  task: "chat.entityRef.kind.task",
  group: "chat.entityRef.kind.group",
  board: "chat.entityRef.kind.board",
  page: "chat.entityRef.kind.page",
  file: "chat.entityRef.kind.file",
  bot: "chat.entityRef.kind.bot",
};

/**
 * Validates a widget-requested external link strictly to `https:` or loopback
 * `http:` (matching the standalone widget shim), rejecting `mailto:`,
 * embedded credentials, control characters, and URLs longer than 4096 chars.
 */
export function safeWidgetExternalUrl(raw: unknown): string | null {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  if (
    trimmed === "" ||
    trimmed.length > MAX_WIDGET_LINK_CHARS ||
    WIDGET_URL_CONTROLS.test(trimmed)
  ) {
    return null;
  }
  try {
    const parsed = new URL(trimmed);
    if (parsed.username !== "" || parsed.password !== "") return null;
    if (parsed.protocol === "https:") return parsed.hostname !== "" ? parsed.href : null;
    if (
      parsed.protocol === "http:" &&
      (parsed.hostname === "localhost" ||
        parsed.hostname === "127.0.0.1" ||
        parsed.hostname === "[::1]")
    ) {
      return parsed.href;
    }
    return null;
  } catch {
    return null;
  }
}

export type WidgetLinkTarget =
  | { kind: "entity"; raw: string; target: EntityLinkTarget }
  | { kind: "external"; raw: string; url: string }
  | { kind: "ignored" };

/**
 * Classifies one link requested by a sandboxed widget or a promoted Page:
 * internal `neha:<kind>/<uuidv7>` entities, safe external `https:`/loopback
 * `http:` URLs, or silently ignored protocols and malformed values.
 */
export function classifyWidgetLink(raw: unknown): WidgetLinkTarget {
  const entity = parseEntityLink(raw);
  if (entity !== null) {
    return { kind: "entity", raw: raw as string, target: entity };
  }
  const external = safeWidgetExternalUrl(raw);
  if (external !== null) {
    return { kind: "external", raw: raw as string, url: external };
  }
  return { kind: "ignored" };
}
