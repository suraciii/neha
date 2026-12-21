import { renderMermaidSVG } from "beautiful-mermaid";
import type { ResolvedTheme } from "@/shared/lib/interaction";
import {
  parseSvgDimensions,
  sanitizeMermaidSvg,
  svgToDataUri,
  validateMermaidSource,
} from "./mermaidSanitize";
import { mermaidPalette } from "./visualTheme";

export interface RenderedMermaid {
  dataUri: string;
  width: number;
  height: number;
}

/**
 * Lazily-loaded Mermaid SVG renderer backed by `beautiful-mermaid`.
 * Returns a sanitized `data:image/svg+xml` URI ready for an isolated `<img>`.
 */
export function renderMermaidDiagram(
  source: string,
  theme: ResolvedTheme,
  scopeEl?: Element | null,
): RenderedMermaid | null {
  const valid = validateMermaidSource(source);
  if (valid === null) return null;

  let rawSvg: string;
  try {
    rawSvg = renderMermaidSVG(valid, {
      ...mermaidPalette(theme, scopeEl),
      font: "Inter",
      padding: 24,
      transparent: true,
    });
  } catch {
    return null;
  }

  const sanitized = sanitizeMermaidSvg(rawSvg);
  if (sanitized === null) return null;

  const dims = parseSvgDimensions(sanitized);
  if (dims === null) return null;

  return {
    dataUri: svgToDataUri(sanitized),
    width: dims.width,
    height: dims.height,
  };
}
