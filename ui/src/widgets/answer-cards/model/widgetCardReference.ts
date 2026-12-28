import type { Card, WidgetCardInput, WidgetLib, WidgetTheme } from "@/shared/api";

export const WIDGET_CARD_KIND = "widget";
export const MIN_WIDGET_HEIGHT = 120;
export const MAX_WIDGET_HEIGHT = 560;
export const DEFAULT_WIDGET_HEIGHT = 320;
export const MAX_WIDGET_DOWNLOAD_BYTES = 2 * 1024 * 1024;
export const MAX_WIDGET_COPY_CHARS = 100_000;
export const MAX_PROPOSED_MESSAGE_CHARS = 1000;

const MAX_WIDGET_LINK_CHARS = 4096;
// biome-ignore lint/suspicious/noControlCharactersInRegex: reject ASCII control chars in widget URLs.
const WIDGET_URL_CONTROLS = /[\u0000-\u001f\u007f]/;

const ALLOWED_LIBS = new Set<WidgetLib>(["chart.js", "katex", "d3"]);
const ALLOWED_THEMES = new Set<WidgetTheme>(["app", "isolated"]);
const ALLOWED_DOWNLOAD_MIMES: Record<string, string> = {
  ".csv": "text/csv;charset=utf-8",
  ".json": "application/json;charset=utf-8",
  ".txt": "text/plain;charset=utf-8",
  ".md": "text/markdown;charset=utf-8",
};

export interface WidgetCardReference {
  file: string;
  input: WidgetCardInput;
}

/**
 * Parses and validates one `kind = "widget"` Card from the wire payload.
 * Returns `null` when required fields are missing or malformed so the caller
 * falls back to `CardPlaceholder`.
 */
export function widgetCardReference(card: Card | null | undefined): WidgetCardReference | null {
  if (card === null || card === undefined || card.kind !== WIDGET_CARD_KIND) return null;
  if (typeof card.file !== "string" || card.file.trim() === "") return null;
  if (card.input === null || typeof card.input !== "object" || Array.isArray(card.input)) {
    return null;
  }
  const raw = card.input as Record<string, unknown>;
  if (typeof raw.title !== "string" || raw.title.trim() === "") return null;

  const description =
    typeof raw.description === "string" && raw.description.trim() !== ""
      ? raw.description.trim()
      : undefined;

  const height =
    typeof raw.height === "number" && Number.isFinite(raw.height)
      ? clampWidgetHeight(raw.height)
      : undefined;

  const libs: WidgetLib[] = [];
  if (Array.isArray(raw.libs)) {
    for (const item of raw.libs) {
      if (typeof item === "string" && ALLOWED_LIBS.has(item as WidgetLib)) {
        const lib = item as WidgetLib;
        if (!libs.includes(lib)) libs.push(lib);
      }
    }
  }

  const theme: WidgetTheme =
    typeof raw.theme === "string" && ALLOWED_THEMES.has(raw.theme as WidgetTheme)
      ? (raw.theme as WidgetTheme)
      : "app";

  return {
    file: card.file,
    input: {
      title: raw.title.trim(),
      description,
      height,
      libs,
      theme,
    },
  };
}

export function clampWidgetHeight(height: number | null | undefined): number {
  if (typeof height !== "number" || !Number.isFinite(height)) return DEFAULT_WIDGET_HEIGHT;
  return Math.max(MIN_WIDGET_HEIGHT, Math.min(MAX_WIDGET_HEIGHT, Math.ceil(height)));
}

export interface SafeDownloadMeta {
  filename: string;
  mime: string;
}

/**
 * Normalizes a widget-requested download filename against the safe plain-data
 * allowlist (`.csv`, `.json`, `.txt`, `.md`) and derives the Blob MIME type
 * strictly from the allowlisted extension. Active markup (`.html`, `.svg`) is
 * excluded; full widget export uses the host card header's CSP-hardened Export HTML.
 */
export function safeWidgetDownloadMeta(raw: unknown): SafeDownloadMeta | null {
  if (typeof raw !== "string") return null;
  const cleaned = raw
    .replace(/[\r\n\t\0]/g, "")
    .replace(/^.*[/\\]/, "")
    .trim();
  if (cleaned === "" || cleaned.startsWith(".") || cleaned.length > 120) return null;
  const dot = cleaned.lastIndexOf(".");
  if (dot <= 0) return null;
  const ext = cleaned.slice(dot).toLowerCase();
  const mime = ALLOWED_DOWNLOAD_MIMES[ext];
  if (!mime) return null;
  return { filename: cleaned, mime };
}

export function safeWidgetDownloadFilename(raw: unknown): string | null {
  return safeWidgetDownloadMeta(raw)?.filename ?? null;
}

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

/** Builds a clean `.html` export filename from the widget title. */
export function widgetExportFilename(title: string): string {
  const slug = title
    .toLowerCase()
    .replace(/[^a-z0-9\u4e00-\u9fff]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 60);
  return `${slug || "widget"}.html`;
}
