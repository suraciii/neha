export const MAX_VEGA_BYTES = 49_152;
export const MAX_VEGA_DEPTH = 14;
export const MAX_VEGA_ROWS = 2_000;
export const MAX_VEGA_NODES = 10_000;
export const MAX_VEGA_WIDTH = 960;
export const MAX_VEGA_HEIGHT = 640;
export const MAX_VEGA_SPACING = 64;
export const MAX_VEGA_DENSITY_STEPS = 256;
export const MAX_VEGA_TRANSFORMS = 12;
export const MAX_VEGA_EXPANSIONS = 2;
export const MAX_VEGA_VIEWS = 12;
const MIN_VEGA_WIDTH = 120;
const MIN_VEGA_HEIGHT = 80;
const MAX_STEP_PX = 64;
const MIN_STEP_PX = 8;
const MAX_TITLE_CHARS = 120;
const MAX_IMPUTE_KEYVALS = 64;
const MAX_REPEAT_FIELDS = 6;
const MAX_BINS = 64;

const PROTO_KEYS = new Set(["__proto__", "constructor", "prototype"]);

const SPEC_FORBIDDEN_KEYS = new Set([
  // Block every network/file fetch, image URL, navigation clickout, DOM binding,
  // interactive input/global event stream, and unbounded synthetic generator.
  "url",
  "href",
  "src",
  "bind",
  "element",
  "params",
  "selection",
  "sequence",
  "graticule",
  "sphere",
]);

const STRIPPED_TOP_LEVEL_KEYS = new Set(["$schema", "usermeta", "background", "config", "padding"]);
const TITLE_TEXT_KEYS = new Set(["title", "text", "subtitle"]);
const DANGEROUS_EXPRESSION_CALL = /\b(?:sequence|timeSequence|utcSequence|regexp|pad)\s*\(/i;

const MULTI_VIEW_KEYS = ["facet", "hconcat", "vconcat", "concat", "repeat"] as const;
const VIEW_ARRAY_KEYS = new Set(["layer", "hconcat", "vconcat", "concat"]);
const VIEW_KEYS = ["mark", "layer", "spec", ...MULTI_VIEW_KEYS] as const;

export interface SanitizedVegaSpec {
  spec: Record<string, unknown>;
  title?: string;
}

interface WalkCounters {
  nodes: number;
  rows: number;
  expansions: number;
  views: number;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function textOfTitlePart(value: unknown): string | undefined {
  if (typeof value === "string") return value;
  if (Array.isArray(value)) {
    const parts = value.filter((item): item is string => typeof item === "string");
    return parts.length > 0 ? parts.join(" ") : undefined;
  }
  return undefined;
}

function sanitizeTitle(raw: unknown): string | undefined {
  let candidate: string | undefined;
  if (typeof raw === "string") {
    candidate = raw;
  } else if (isPlainObject(raw)) {
    const main = textOfTitlePart(raw.text);
    const sub = textOfTitlePart(raw.subtitle);
    candidate = main && sub ? `${main} — ${sub}` : main;
  }
  if (!candidate) return undefined;
  // biome-ignore lint/suspicious/noControlCharactersInRegex: strip control characters from chart titles.
  const cleaned = candidate.replace(/[\u0000-\u001F\u007F-\u009F]/g, " ").trim();
  if (cleaned === "") return undefined;
  return cleaned.length > MAX_TITLE_CHARS ? `${cleaned.slice(0, MAX_TITLE_CHARS - 1)}…` : cleaned;
}

function clampDimension(value: unknown, min: number, max: number): number | "container" | null {
  if (value === "container") return "container";
  if (typeof value === "number" && Number.isFinite(value)) {
    return Math.min(max, Math.max(min, Math.round(value)));
  }
  return null;
}

function clampStep(entry: unknown): { step: number } | null {
  if (isPlainObject(entry) && typeof entry.step === "number" && Number.isFinite(entry.step)) {
    return { step: Math.min(MAX_STEP_PX, Math.max(MIN_STEP_PX, Math.round(entry.step))) };
  }
  return null;
}

function isImageMark(value: unknown): boolean {
  if (value === "image") return true;
  return isPlainObject(value) && value.type === "image";
}

function sanitizeTransform(
  transform: unknown,
  depth: number,
  counters: WalkCounters,
): Record<string, unknown> {
  if (!isPlainObject(transform)) {
    throw new Error("Transform entries must be objects");
  }
  if ("flatten" in transform) {
    counters.expansions += 1;
    if (counters.expansions > MAX_VEGA_EXPANSIONS) {
      throw new Error("Too many row-expanding transforms");
    }
    if (!Array.isArray(transform.flatten) || transform.flatten.length > 2) {
      throw new Error("Flatten field count exceeded");
    }
  }
  if ("fold" in transform) {
    counters.expansions += 1;
    if (counters.expansions > MAX_VEGA_EXPANSIONS) {
      throw new Error("Too many row-expanding transforms");
    }
    if (!Array.isArray(transform.fold) || transform.fold.length > 8) {
      throw new Error("Fold field count exceeded");
    }
  }
  if ("impute" in transform && "keyvals" in transform) {
    const keyvals = transform.keyvals;
    if (!Array.isArray(keyvals) || keyvals.length > MAX_IMPUTE_KEYVALS) {
      throw new Error("Impute keyvals must be a bounded array");
    }
  }
  const cleaned = walkSpec(transform, depth + 1, counters, false, "transform") as Record<
    string,
    unknown
  >;
  if ("density" in cleaned || "kde" in cleaned) {
    const rawSteps = cleaned.steps;
    if (rawSteps !== undefined) {
      if (typeof rawSteps !== "number" || !Number.isFinite(rawSteps)) {
        throw new Error("Invalid density steps");
      }
      cleaned.steps = Math.min(MAX_VEGA_DENSITY_STEPS, Math.max(2, Math.round(rawSteps)));
    }
  }
  if ("quantile" in cleaned) {
    const rawStep = cleaned.step;
    if (rawStep !== undefined) {
      if (typeof rawStep !== "number" || !Number.isFinite(rawStep) || rawStep <= 0) {
        throw new Error("Invalid quantile step");
      }
      cleaned.step = Math.min(1, Math.max(1 / MAX_VEGA_DENSITY_STEPS, rawStep));
    }
    const rawProbs = cleaned.probs;
    if (rawProbs !== undefined) {
      if (!Array.isArray(rawProbs) || rawProbs.length > MAX_VEGA_DENSITY_STEPS) {
        throw new Error("Invalid or oversized quantile probs");
      }
    }
  }
  return cleaned;
}

function walkSpec(
  value: unknown,
  depth: number,
  counters: WalkCounters,
  inData: boolean,
  parentKey?: string,
): unknown {
  if (depth > MAX_VEGA_DEPTH) throw new Error("Spec nesting too deep");
  counters.nodes += 1;
  if (counters.nodes > MAX_VEGA_NODES) throw new Error("Spec node count exceeded");

  if (
    value === null ||
    typeof value === "string" ||
    typeof value === "boolean" ||
    (typeof value === "number" && Number.isFinite(value))
  ) {
    // Reject dangerous Vega expression functions across every non-data spec
    // string (covering `calculate`, `filter`, `filter.{and,or,not}`, `labelExpr`,
    // `expr`, etc.) while keeping plain display titles unrestricted.
    if (
      !inData &&
      typeof value === "string" &&
      !(parentKey && TITLE_TEXT_KEYS.has(parentKey)) &&
      DANGEROUS_EXPRESSION_CALL.test(value)
    ) {
      throw new Error(`Disallowed expression call in ${parentKey ?? "spec"}`);
    }
    return value;
  }
  if (typeof value === "number") {
    throw new Error("Non-finite number in spec");
  }

  if (Array.isArray(value)) {
    return value.map((item) => walkSpec(item, depth + 1, counters, inData));
  }

  if (!isPlainObject(value)) {
    throw new Error("Unsupported value type in spec");
  }

  if (!inData && "mark" in value) {
    counters.views += 1;
    if (counters.views > MAX_VEGA_VIEWS) throw new Error("Too many views in spec");
  }

  const out: Record<string, unknown> = {};
  for (const [key, entry] of Object.entries(value)) {
    if (PROTO_KEYS.has(key)) {
      throw new Error(`Forbidden property: ${key}`);
    }
    if (inData) {
      out[key] = walkSpec(entry, depth + 1, counters, true, key);
      continue;
    }
    if (SPEC_FORBIDDEN_KEYS.has(key)) {
      throw new Error(`Forbidden Vega-Lite property: ${key}`);
    }
    if (depth === 0 && STRIPPED_TOP_LEVEL_KEYS.has(key)) {
      continue;
    }
    if (key === "mark" && isImageMark(entry)) {
      throw new Error("Image marks are disabled");
    }

    // Inline `data.values` MUST be a bounded JSON array (never a CSV/TSV string
    // that bypasses row counting) and is the ONLY data subtree where arbitrary
    // column names like `url` are permitted.
    if (parentKey === "data" && key === "values") {
      if (!Array.isArray(entry)) {
        throw new Error("Inline data.values must be an array");
      }
      counters.rows += entry.length;
      if (counters.rows > MAX_VEGA_ROWS) throw new Error("Dataset row limit exceeded");
      out[key] = entry.map((row) => walkSpec(row, depth + 2, counters, true));
      continue;
    }

    if (key === "datasets" && isPlainObject(entry)) {
      const datasetsOut: Record<string, unknown> = {};
      for (const [dsName, dsValue] of Object.entries(entry)) {
        if (PROTO_KEYS.has(dsName)) throw new Error("Invalid dataset name");
        if (!Array.isArray(dsValue)) {
          throw new Error("Inline dataset values must be an array");
        }
        counters.rows += dsValue.length;
        if (counters.rows > MAX_VEGA_ROWS) throw new Error("Dataset row limit exceeded");
        datasetsOut[dsName] = dsValue.map((row) => walkSpec(row, depth + 2, counters, true));
      }
      out[key] = datasetsOut;
      continue;
    }

    if (key === "transform") {
      if (!Array.isArray(entry) || entry.length > MAX_VEGA_TRANSFORMS) {
        throw new Error("Transform list invalid or too long");
      }
      out[key] = entry.map((step) => sanitizeTransform(step, depth, counters));
      continue;
    }

    if (VIEW_ARRAY_KEYS.has(key)) {
      if (!Array.isArray(entry) || entry.length > 8) {
        throw new Error(`Too many views in ${key}`);
      }
      out[key] = entry.map((child) => walkSpec(child, depth + 1, counters, false, key));
      continue;
    }

    if (key === "repeat") {
      if (Array.isArray(entry)) {
        if (entry.length > MAX_REPEAT_FIELDS) throw new Error("Too many repeat fields");
      } else if (isPlainObject(entry)) {
        for (const axis of ["row", "column", "layer"] as const) {
          const list = entry[axis];
          if (Array.isArray(list) && list.length > MAX_REPEAT_FIELDS) {
            throw new Error("Too many repeat fields");
          }
        }
      }
      out[key] = walkSpec(entry, depth + 1, counters, false, key);
      continue;
    }

    if (key === "spacing") {
      if (typeof entry === "number" && Number.isFinite(entry)) {
        out[key] = Math.min(MAX_VEGA_SPACING, Math.max(0, Math.round(entry)));
      } else if (isPlainObject(entry)) {
        const clampedSpacing: Record<string, number> = {};
        for (const [sKey, sVal] of Object.entries(entry)) {
          if (typeof sVal === "number" && Number.isFinite(sVal)) {
            clampedSpacing[sKey] = Math.min(MAX_VEGA_SPACING, Math.max(0, Math.round(sVal)));
          }
        }
        out[key] = clampedSpacing;
      }
      continue;
    }

    if (key === "maxbins" && typeof entry === "number" && Number.isFinite(entry)) {
      out[key] = Math.min(MAX_BINS, Math.max(2, Math.round(entry)));
      continue;
    }

    if (key === "width") {
      const clamped = clampDimension(entry, MIN_VEGA_WIDTH, MAX_VEGA_WIDTH);
      if (clamped !== null) {
        out[key] = clamped;
      } else {
        const step = clampStep(entry);
        if (step !== null) out[key] = step;
      }
      continue;
    }

    if (key === "height") {
      const clamped = clampDimension(entry, MIN_VEGA_HEIGHT, MAX_VEGA_HEIGHT);
      if (clamped !== null && clamped !== "container") {
        out[key] = clamped;
      } else {
        const step = clampStep(entry);
        if (step !== null) out[key] = step;
      }
      continue;
    }

    out[key] = walkSpec(entry, depth + 1, counters, false, key);
  }
  return out;
}

function hasInlineData(spec: Record<string, unknown>): boolean {
  if (isPlainObject(spec.data) && Array.isArray(spec.data.values)) return true;
  if (isPlainObject(spec.datasets) && Object.keys(spec.datasets).length > 0) return true;
  for (const key of ["layer", "hconcat", "vconcat", "concat"] as const) {
    const children = spec[key];
    if (Array.isArray(children)) {
      if (children.some((child) => isPlainObject(child) && hasInlineData(child))) {
        return true;
      }
    }
  }
  if (isPlainObject(spec.spec) && hasInlineData(spec.spec)) return true;
  return false;
}

/**
 * Parses and strictly validates untrusted Vega-Lite JSON from a fenced code block.
 * Returns null whenever the spec is malformed, exceeds bounds, or attempts external
 * network/image/href/DOM-binding/expression-DoS access.
 */
export function sanitizeVegaLiteSource(source: string): SanitizedVegaSpec | null {
  const trimmed = source.trim();
  if (trimmed.length === 0) return null;
  if (new TextEncoder().encode(trimmed).length > MAX_VEGA_BYTES) return null;

  let parsed: unknown;
  try {
    parsed = JSON.parse(trimmed);
  } catch {
    return null;
  }
  if (!isPlainObject(parsed)) return null;
  if (!VIEW_KEYS.some((key) => key in parsed)) return null;

  const counters: WalkCounters = { nodes: 0, rows: 0, expansions: 0, views: 0 };
  let cleaned: Record<string, unknown>;
  try {
    cleaned = walkSpec(parsed, 0, counters, false) as Record<string, unknown>;
  } catch {
    return null;
  }
  if (!hasInlineData(cleaned)) return null;

  const title = sanitizeTitle(cleaned.title);
  // Always strip top-level `title` so VisualFrame's header owns chart titling
  // and malformed/expression titles never render inside the Vega SVG.
  if ("title" in cleaned) {
    delete cleaned.title;
  }

  const isMultiView = MULTI_VIEW_KEYS.some((key) => key in cleaned);
  if (isMultiView) {
    if (cleaned.width === "container") {
      delete cleaned.width;
    }
  } else {
    if (cleaned.width === undefined) {
      cleaned.width = "container";
    }
    if (cleaned.height === undefined) {
      cleaned.height = 240;
    }
    if (cleaned.autosize === undefined && cleaned.width === "container") {
      cleaned.autosize = { type: "fit-x", contains: "padding" };
    }
  }

  return {
    spec: cleaned,
    title,
  };
}
