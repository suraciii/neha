import { VISUAL_FONT_FAMILY, VISUAL_MONO_FONT_FAMILY } from "./visualTheme";

export const MAX_MERMAID_BYTES = 32_768;
export const MAX_MERMAID_LINES = 250;
export const MAX_MERMAID_DIM = 4_096;
const MAX_AMPERSANDS_PER_LINE = 6;
const MAX_AMPERSANDS_TOTAL = 24;

// Only permit the five documented monochrome-compatible diagram headers.
const ALLOWED_MERMAID_HEADER =
  /^(?:(?:graph|flowchart)\b|sequenceDiagram\b|stateDiagram(?:-v2)?\b|classDiagram\b|erDiagram\b)/i;

// Strict SVG element allowlist emitted by `beautiful-mermaid`. Every active or
// external-resource tag (`script`, `foreignObject`, `image`, `feImage`, `use`,
// `a`, `iframe`, `animate*`, etc.) is refused structurally.
const ALLOWED_SVG_TAGS = new Set([
  "svg",
  "style",
  "defs",
  "marker",
  "clippath",
  "mask",
  "lineargradient",
  "radialgradient",
  "stop",
  "pattern",
  "g",
  "path",
  "rect",
  "circle",
  "ellipse",
  "line",
  "polyline",
  "polygon",
  "text",
  "tspan",
  "title",
  "desc",
]);

const SVG_NS = "http://www.w3.org/2000/svg";
const LOCAL_FRAGMENT_REF = /^#[A-Za-z0-9_-]+$/;
const CSS_COMMENT = /\/\*[\s\S]*?\*\//g;
// Respect quoted strings so semicolons inside Google Fonts URLs (`wght@400;500;600`)
// do not truncate the `@import` rule and corrupt subsequent CSS selectors.
const CSS_IMPORT_RULE = /@import\b(?:[^;'"]|'[^']*'|"[^"]*")*(?:;|$)/gi;
// Matches `url(...)` with single-quoted, double-quoted (including `)` inside
// quotes), or unquoted arguments so quoted external URLs cannot bypass stripping.
const CSS_URL_CALL = /url\(\s*(?:'([^']*)'|"([^"]*)"|([^)]*))\s*\)/gi;
const UNSAFE_SCHEME = /\b(?:javascript|vbscript|data)\s*:/i;

function firstDiagramHeader(source: string): string | null {
  for (const rawLine of source.split("\n")) {
    const line = rawLine.trim();
    if (line === "") continue;
    if (line.startsWith("%%{")) return null;
    if (line.startsWith("%%")) continue;
    return line;
  }
  return null;
}

/**
 * Validates and bounds raw Mermaid source before synchronous layout so
 * unsupported diagram types, init directives, or Cartesian `&` edge bombs
 * never reach ELK.js.
 */
export function validateMermaidSource(source: string): string | null {
  const trimmed = source.trim();
  if (trimmed.length === 0) return null;
  if (trimmed.includes("\0")) return null;
  if (new TextEncoder().encode(trimmed).length > MAX_MERMAID_BYTES) return null;

  const lines = trimmed.split("\n");
  if (lines.length > MAX_MERMAID_LINES) return null;

  const header = firstDiagramHeader(trimmed);
  if (header === null || !ALLOWED_MERMAID_HEADER.test(header)) return null;

  let totalAmpersands = 0;
  for (const line of lines) {
    if (line.trimStart().startsWith("%%{")) return null;
    let lineAmpersands = 0;
    for (let i = 0; i < line.length; i += 1) {
      if (line.charCodeAt(i) === 38) {
        lineAmpersands += 1;
        totalAmpersands += 1;
        if (lineAmpersands > MAX_AMPERSANDS_PER_LINE || totalAmpersands > MAX_AMPERSANDS_TOTAL) {
          return null;
        }
      }
    }
  }
  return trimmed;
}

/**
 * Rewrites CSS/SVG `url(...)` calls so only safe local fragment references
 * (`url(#id)`) survive. Returns null fail-closed if obfuscated escapes or any
 * unresolved `url(` / `@import` remains.
 */
function sanitizeCssText(raw: string): string | null {
  const withoutComments = raw.replace(CSS_COMMENT, "");
  // Backslash escapes inside CSS could hide `@import` or `url(`.
  if (withoutComments.includes("\\")) return null;
  const withoutImports = withoutComments.replace(CSS_IMPORT_RULE, "");
  if (/@import\b/i.test(withoutImports)) return null;

  const withoutExternalUrls = withoutImports.replace(
    CSS_URL_CALL,
    (_match, single?: string, double?: string, bare?: string) => {
      const target = (single ?? double ?? bare ?? "").trim();
      return LOCAL_FRAGMENT_REF.test(target) ? `url(${target})` : "none";
    },
  );

  // Fail closed if any malformed/unclosed `url(` survived rewrite.
  const remaining = withoutExternalUrls.replace(/url\(#[A-Za-z0-9_-]+\)/gi, "");
  if (/\burl\s*\(/i.test(remaining)) return null;
  if (UNSAFE_SCHEME.test(withoutExternalUrls)) return null;

  return withoutExternalUrls
    .replace(/font-family:\s*'Inter'[^;]*/g, `font-family: ${VISUAL_FONT_FAMILY}`)
    .replace(/font-family:\s*'JetBrains Mono'[^;]*/g, `font-family: ${VISUAL_MONO_FONT_FAMILY}`);
}

/**
 * Structurally parses and sanitizes Mermaid SVG output via DOMParser:
 * enforces a strict element allowlist, inspects element attributes (never
 * `<text>` content, avoiding false positives on labels like `online = true`),
 * strips external `@import` and non-fragment `url(...)`, and binds Neha's
 * local sans/mono font stacks.
 */
export function sanitizeMermaidSvg(rawSvg: string): string | null {
  const trimmed = rawSvg.trim();
  if (!trimmed.startsWith("<svg") || !trimmed.endsWith("</svg>")) return null;
  if (typeof DOMParser === "undefined" || typeof XMLSerializer === "undefined") return null;

  let doc: Document;
  try {
    doc = new DOMParser().parseFromString(trimmed, "image/svg+xml");
  } catch {
    return null;
  }
  const root = doc.documentElement;
  if (root?.localName.toLowerCase() !== "svg") return null;
  if (doc.querySelector("parsererror")) return null;

  const stack: Element[] = [root];
  while (stack.length > 0) {
    const el = stack.pop();
    if (!el) continue;
    if (el.namespaceURI !== SVG_NS) return null;
    const tag = el.localName.toLowerCase();
    if (!ALLOWED_SVG_TAGS.has(tag)) return null;

    for (const attr of Array.from(el.attributes)) {
      const name = attr.localName.toLowerCase();
      // `beautiful-mermaid` copies raw node labels into inert `data-*` attributes
      // (which are unused inside `<img>` and would false-positive on labels like
      // `Send data: JSON` or `/* glob`). Drop them instead of rejecting valid diagrams.
      if (name.startsWith("data-")) {
        el.removeAttribute(attr.name);
        continue;
      }
      const value = attr.value;
      if (name.startsWith("on")) return null;
      if (name === "href" || name === "src") {
        if (!LOCAL_FRAGMENT_REF.test(value.trim())) return null;
        continue;
      }
      if (UNSAFE_SCHEME.test(value)) return null;
      if (name === "style" || /url\s*\(/i.test(value) || value.includes("/*")) {
        const clean = sanitizeCssText(value);
        if (clean === null) return null;
        el.setAttribute(attr.name, clean);
      }
    }

    if (tag === "style") {
      const cleanStyle = sanitizeCssText(el.textContent ?? "");
      if (cleanStyle === null) return null;
      el.textContent = cleanStyle;
    }

    for (const child of Array.from(el.children)) {
      stack.push(child);
    }
  }

  return new XMLSerializer().serializeToString(root);
}

/** Encodes a sanitized SVG string as a `data:image/svg+xml` URI for `<img>` isolation. */
export function svgToDataUri(svg: string): string {
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

/** Extracts bounded positive dimensions from the root `<svg>` element. */
export function parseSvgDimensions(svg: string): { width: number; height: number } | null {
  const openTag = svg.match(/^<svg\b[^>]*>/i)?.[0];
  if (!openTag) return null;

  const viewBox = openTag.match(/\bviewBox\s*=\s*["']([^"']+)["']/i)?.[1];
  if (viewBox) {
    const parts = viewBox
      .trim()
      .split(/[\s,]+/)
      .map(Number);
    const width = parts[2];
    const height = parts[3];
    if (
      parts.length === 4 &&
      width !== undefined &&
      height !== undefined &&
      Number.isFinite(width) &&
      Number.isFinite(height) &&
      width > 0 &&
      height > 0 &&
      width <= MAX_MERMAID_DIM &&
      height <= MAX_MERMAID_DIM
    ) {
      return { width: Math.ceil(width), height: Math.ceil(height) };
    }
    return null;
  }

  const widthAttr = Number(openTag.match(/\bwidth\s*=\s*["']([\d.]+)/i)?.[1]);
  const heightAttr = Number(openTag.match(/\bheight\s*=\s*["']([\d.]+)/i)?.[1]);
  if (
    Number.isFinite(widthAttr) &&
    Number.isFinite(heightAttr) &&
    widthAttr > 0 &&
    heightAttr > 0 &&
    widthAttr <= MAX_MERMAID_DIM &&
    heightAttr <= MAX_MERMAID_DIM
  ) {
    return { width: Math.ceil(widthAttr), height: Math.ceil(heightAttr) };
  }
  return null;
}
