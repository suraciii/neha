import type { ResolvedTheme } from "@/shared/lib/interaction";

export interface MermaidPalette {
  bg: string;
  fg: string;
  line: string;
  accent: string;
  muted: string;
  surface: string;
  border: string;
}

interface ResolvedTokens {
  ground: string;
  raised: string;
  sunken: string;
  ink: string;
  ink2: string;
  ink3: string;
  line: string;
  lineStrong: string;
}

export const LIGHT_FALLBACK: ResolvedTokens = {
  ground: "#ffffff",
  raised: "#ffffff",
  sunken: "#ebebeb",
  ink: "#0a0a0a",
  ink2: "#3c3c3c",
  ink3: "#525252",
  line: "#e8e8e8",
  lineStrong: "#d4d4d4",
};

export const DARK_FALLBACK: ResolvedTokens = {
  ground: "#0a0a0a",
  raised: "#1a1a1a",
  sunken: "#242424",
  ink: "#f5f5f5",
  ink2: "#c8c8c8",
  ink3: "#a3a3a3",
  line: "#2a2a2a",
  lineStrong: "#3a3a3a",
};

// Restrained ink-first categorical palettes: single-series charts stay pure
// monochrome ink, while multi-series charts distinguish series clearly with
// AA contrast on both light (#ffffff) and dark (#1a1a1a / #282828) surfaces.
// Keep in sync with `--chart-1`..`--chart-8` in tokens.css (enforced by theme.test.ts).
export const LIGHT_SERIES = [
  "#0a0a0a",
  "#525252",
  "#1e66c7",
  "#166f30",
  "#b45309",
  "#b42318",
  "#6d28d9",
  "#0f766e",
] as const;

export const DARK_SERIES = [
  "#f5f5f5",
  "#a3a3a3",
  "#58a6ff",
  "#3fb950",
  "#e3a008",
  "#f97066",
  "#a78bfa",
  "#2dd4bf",
] as const;

const CHART_TOKENS = [
  "--chart-1",
  "--chart-2",
  "--chart-3",
  "--chart-4",
  "--chart-5",
  "--chart-6",
  "--chart-7",
  "--chart-8",
] as const;

export const VISUAL_FONT_FAMILY =
  '"Inter", "Neha Sans SC", "Noto Sans SC", "PingFang SC", "Microsoft YaHei", sans-serif';

export const VISUAL_MONO_FONT_FAMILY =
  '"Geist Mono", "SFMono-Regular", "Cascadia Code", Consolas, monospace';

function readCssToken(name: string, fallback: string, scopeEl?: Element | null): string {
  if (typeof document === "undefined" || typeof getComputedStyle !== "function") {
    return fallback;
  }
  const target = scopeEl?.isConnected ? scopeEl : document.documentElement;
  const value = getComputedStyle(target).getPropertyValue(name).trim();
  return value || fallback;
}

function resolveTokens(theme: ResolvedTheme, scopeEl?: Element | null): ResolvedTokens {
  const fb = theme === "dark" ? DARK_FALLBACK : LIGHT_FALLBACK;
  // When running in jsdom or before theme attributes align, trust the explicit
  // `theme` argument if document.documentElement.dataset.theme disagrees.
  if (
    typeof document !== "undefined" &&
    document.documentElement.dataset.theme &&
    document.documentElement.dataset.theme !== theme
  ) {
    return fb;
  }
  return {
    ground: readCssToken("--ground", fb.ground, scopeEl),
    raised: readCssToken("--raised", fb.raised, scopeEl),
    sunken: readCssToken("--sunken", fb.sunken, scopeEl),
    ink: readCssToken("--ink", fb.ink, scopeEl),
    ink2: readCssToken("--ink-2", fb.ink2, scopeEl),
    ink3: readCssToken("--ink-3", fb.ink3, scopeEl),
    line: readCssToken("--line", fb.line, scopeEl),
    lineStrong: readCssToken("--line-strong", fb.lineStrong, scopeEl),
  };
}

function resolveSeries(theme: ResolvedTheme, scopeEl?: Element | null): string[] {
  const fb = theme === "dark" ? DARK_SERIES : LIGHT_SERIES;
  if (
    typeof document !== "undefined" &&
    document.documentElement.dataset.theme &&
    document.documentElement.dataset.theme !== theme
  ) {
    return [...fb];
  }
  return CHART_TOKENS.map((token, index) => readCssToken(token, fb[index] ?? "", scopeEl));
}

/** Monochrome paper-and-ink colors for Mermaid diagram rendering. */
export function mermaidPalette(theme: ResolvedTheme, scopeEl?: Element | null): MermaidPalette {
  const t = resolveTokens(theme, scopeEl);
  return {
    bg: t.raised,
    fg: t.ink,
    line: t.ink3,
    accent: t.ink,
    muted: t.ink3,
    surface: t.sunken,
    border: t.lineStrong,
  };
}

/** Paper-and-ink Vega-Lite config object aligned with Neha's design tokens. */
export function vegaLiteThemeConfig(
  theme: ResolvedTheme,
  scopeEl?: Element | null,
): Record<string, unknown> {
  const t = resolveTokens(theme, scopeEl);
  const category = resolveSeries(theme, scopeEl);
  return {
    background: "transparent",
    font: VISUAL_FONT_FAMILY,
    padding: { top: 8, right: 12, bottom: 8, left: 8 },
    view: { stroke: "transparent" },
    title: {
      color: t.ink,
      font: VISUAL_FONT_FAMILY,
      fontSize: 14,
      fontWeight: 600,
      anchor: "start",
      offset: 10,
    },
    mark: {
      color: t.ink,
      tooltip: true,
    },
    bar: {
      color: t.ink,
      cornerRadiusTopLeft: 2,
      cornerRadiusTopRight: 2,
    },
    line: {
      color: t.ink,
      strokeWidth: 2,
    },
    area: {
      color: t.ink,
      fillOpacity: 0.16,
      line: { strokeWidth: 2 },
    },
    point: {
      color: t.ink,
      filled: true,
      size: 48,
    },
    arc: {
      stroke: t.raised,
      strokeWidth: 1.5,
    },
    rect: {
      color: t.ink,
    },
    rule: {
      color: t.lineStrong,
    },
    text: {
      color: t.ink,
      font: VISUAL_FONT_FAMILY,
      fontSize: 12,
    },
    axis: {
      domainColor: t.lineStrong,
      domainWidth: 1,
      gridColor: t.line,
      gridWidth: 1,
      tickColor: t.lineStrong,
      tickSize: 4,
      labelColor: t.ink3,
      labelFont: VISUAL_FONT_FAMILY,
      labelFontSize: 12,
      labelLimit: 140,
      titleColor: t.ink2,
      titleFont: VISUAL_FONT_FAMILY,
      titleFontSize: 12,
      titleFontWeight: 500,
      titlePadding: 8,
    },
    axisX: {
      grid: false,
    },
    axisY: {
      grid: true,
      domain: false,
      tickCount: 5,
    },
    legend: {
      labelColor: t.ink2,
      labelFont: VISUAL_FONT_FAMILY,
      labelFontSize: 12,
      labelLimit: 160,
      titleColor: t.ink,
      titleFont: VISUAL_FONT_FAMILY,
      titleFontSize: 12,
      titleFontWeight: 500,
      symbolSize: 80,
      orient: "bottom",
      direction: "horizontal",
    },
    header: {
      labelColor: t.ink2,
      labelFont: VISUAL_FONT_FAMILY,
      labelFontSize: 12,
      titleColor: t.ink,
      titleFont: VISUAL_FONT_FAMILY,
      titleFontSize: 12,
      titleFontWeight: 500,
    },
    range: {
      category,
      ordinal: category,
    },
  };
}
