import { parse, View } from "vega";
import { expressionInterpreter } from "vega-interpreter";
import { compile, type TopLevelSpec } from "vega-lite";
import type { ResolvedTheme } from "@/shared/lib/interaction";
import { vegaLiteThemeConfig } from "./visualTheme";

export interface ChartTooltipEntry {
  label: string;
  value: string;
}

export interface ChartTooltipState {
  x: number;
  y: number;
  entries: ChartTooltipEntry[];
}

export type ChartTooltipHandler = (tooltip: ChartTooltipState | null) => void;

export interface MountedVegaChart {
  ready: Promise<void>;
  finalize: () => void;
}

export const MAX_RENDERED_VEGA_DIM = 4_096;
const MAX_TOOLTIP_LABEL_CHARS = 48;
const MAX_TOOLTIP_VALUE_CHARS = 120;

const BLOCKED_ERROR = "External data and link loads are disabled in inline charts";

// Fail-closed Vega loader: blocks every network, file, and link-navigation hook
// even if a spec constructs an indirect expression at runtime.
const BLOCKED_LOADER = {
  load: () => Promise.reject(new Error(BLOCKED_ERROR)),
  http: () => Promise.reject(new Error(BLOCKED_ERROR)),
  file: () => Promise.reject(new Error(BLOCKED_ERROR)),
  sanitize: () => Promise.reject(new Error(BLOCKED_ERROR)),
};

// Defense-in-depth runtime event hardening: disables DOM input bindings,
// external CSS selectors, global window listeners, and timer streams while
// keeping container resize and view pointer hover active.
const VEGA_HARDENED_CONFIG = {
  events: {
    bind: "none",
    selector: false,
    window: false,
    timer: false,
  },
};

function clipText(value: string, max: number): string {
  const trimmed = value.trim();
  return trimmed.length > max ? `${trimmed.slice(0, max - 1)}…` : trimmed;
}

function extractTooltipEntries(value: unknown): ChartTooltipEntry[] {
  if (value === null || value === undefined) return [];
  if (typeof value === "string" || typeof value === "number" || typeof value === "boolean") {
    const text = clipText(String(value), MAX_TOOLTIP_VALUE_CHARS);
    return text === "" ? [] : [{ label: "", value: text }];
  }
  if (typeof value === "object" && !Array.isArray(value)) {
    const entries: ChartTooltipEntry[] = [];
    for (const [key, raw] of Object.entries(value as Record<string, unknown>)) {
      if (raw === null || raw === undefined) continue;
      const text =
        typeof raw === "string" || typeof raw === "number" || typeof raw === "boolean"
          ? clipText(String(raw), MAX_TOOLTIP_VALUE_CHARS)
          : "";
      if (text === "") continue;
      entries.push({ label: clipText(key, MAX_TOOLTIP_LABEL_CHARS), value: text });
      if (entries.length >= 8) break;
    }
    return entries;
  }
  return [];
}

const ZERO_SAFE_WIDTH_EXPR =
  "isFinite(containerSize()[0]) && containerSize()[0] > 0 ? containerSize()[0] : ";
const VEGA_WIDTH_EXPR = "isFinite(containerSize()[0]) ? containerSize()[0] : ";

function guardZeroContainerWidth(compiledSpec: { signals?: unknown[] }): void {
  if (!Array.isArray(compiledSpec.signals)) return;
  for (const signal of compiledSpec.signals) {
    if (!signal || typeof signal !== "object") continue;
    const entry = signal as {
      name?: unknown;
      init?: unknown;
      on?: { update?: unknown }[];
    };
    if (entry.name !== "width") continue;
    if (typeof entry.init === "string") {
      entry.init = entry.init.replace(VEGA_WIDTH_EXPR, ZERO_SAFE_WIDTH_EXPR);
    }
    if (Array.isArray(entry.on)) {
      for (const listener of entry.on) {
        if (typeof listener.update === "string") {
          listener.update = listener.update.replace(VEGA_WIDTH_EXPR, ZERO_SAFE_WIDTH_EXPR);
        }
      }
    }
  }
}

function checkRenderedSvgBounds(mountNode: HTMLElement): void {
  const svg = mountNode.querySelector("svg");
  if (!svg) return;
  const w = Number(svg.getAttribute("width"));
  const h = Number(svg.getAttribute("height"));
  if (
    (Number.isFinite(w) && w > MAX_RENDERED_VEGA_DIM) ||
    (Number.isFinite(h) && h > MAX_RENDERED_VEGA_DIM)
  ) {
    throw new Error("Rendered Vega SVG exceeded maximum allowed dimensions");
  }
}

/**
 * Synchronously creates a Vega `View` inside an owned child mount node using
 * Vega's AST interpreter (zero `eval`/`new Function`), SVG renderer (zero
 * inline `<style>` tags), and hardened event config compatible with Neha's
 * strict CSP. Because the handle is returned synchronously and owns its own
 * mount node, cancelling an in-flight mount never wipes a newer chart or leaks
 * a Vega `View`.
 */
export function createVegaLiteChart(
  container: HTMLElement,
  spec: Record<string, unknown>,
  theme: ResolvedTheme,
  onTooltip: ChartTooltipHandler,
): MountedVegaChart {
  const compiled = compile(spec as unknown as TopLevelSpec, {
    config: vegaLiteThemeConfig(theme, container) as never,
  });
  guardZeroContainerWidth(compiled.spec as { signals?: unknown[] });
  const runtime = parse(compiled.spec, VEGA_HARDENED_CONFIG as never, { ast: true });

  const mountNode = document.createElement("div");
  mountNode.className = "md-visual__vega-root";
  container.appendChild(mountNode);

  let view: View;
  try {
    view = new View(runtime, {
      expr: expressionInterpreter,
      renderer: "svg",
      container: mountNode,
      hover: true,
      loader: BLOCKED_LOADER as never,
    });
  } catch (err) {
    mountNode.remove();
    throw err;
  }

  let disposed = false;
  const finalize = () => {
    if (disposed) return;
    disposed = true;
    onTooltip(null);
    view.finalize();
    mountNode.remove();
  };

  view.tooltip((_handler, event, _item, value) => {
    if (disposed) return;
    const entries = extractTooltipEntries(value);
    if (entries.length === 0) {
      onTooltip(null);
      return;
    }
    const rect = container.getBoundingClientRect();
    const mouse = event as MouseEvent;
    const rawX = Number.isFinite(mouse.clientX) ? mouse.clientX - rect.left : 0;
    const rawY = Number.isFinite(mouse.clientY) ? mouse.clientY - rect.top : 0;
    onTooltip({ x: rawX, y: rawY, entries });
  });

  const ready = (async () => {
    try {
      await view.runAsync();
      if (disposed) return;
      checkRenderedSvgBounds(mountNode);
    } catch (err) {
      finalize();
      throw err;
    }
  })();

  return { ready, finalize };
}
