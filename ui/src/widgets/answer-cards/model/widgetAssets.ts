import { spaceEndpoints } from "@/generated/endpoints";
import type { PromoteWidgetResult, WidgetCardInput, WidgetLib } from "@/shared/api";

export const WIDGET_SANDBOX_URL = spaceEndpoints.widgetsSandbox;

// Mirrors `ISOLATED_WIDGET_SCROLLBAR_CSS` in
// `crates/neha-space/src/server/widget_sandbox.rs` for isolated standalone Pages;
// isolated inline mounts and client exports share this same thin-scrollbar rule.
export const ISOLATED_WIDGET_SCROLLBAR_CSS = "* { scrollbar-width: thin; }";

const MAX_HTML_CACHE_ENTRIES = 24;
let assetCache = new Map<string, Promise<string>>();
let htmlCache = new Map<string, string>();

async function fetchWidgetAsset(name: string): Promise<string> {
  const cache = assetCache;
  const cached = cache.get(name);
  if (cached) return cached;
  const promise = fetch(spaceEndpoints.widgetsAssetsByName(name), {
    credentials: "same-origin",
  })
    .then(async (response) => {
      if (!response.ok) throw new Error(`widget asset ${name} returned ${response.status}`);
      return response.text();
    })
    .catch((error) => {
      cache.delete(name);
      throw error;
    });
  cache.set(name, promise);
  return promise;
}

export function clearWidgetAssetCache(): void {
  // Pending fetches still belong to the previous session's maps.
  assetCache = new Map();
  htmlCache = new Map();
}

export interface LoadedWidgetAssets {
  baseCss: string;
  libStyles: string[];
  libScripts: string[];
}

/**
 * Fetches and caches the offline CSS/JS assets required by one widget Card.
 * Propagates errors when a declared library cannot be fetched so the card
 * surfaces a clear Retry state rather than mounting a broken widget.
 */
export async function loadWidgetAssets(input: WidgetCardInput): Promise<LoadedWidgetAssets> {
  const baseCssPromise =
    input.theme === "isolated"
      ? Promise.resolve(ISOLATED_WIDGET_SCROLLBAR_CSS)
      : fetchWidgetAsset("base.css").catch(() => "");

  const libStylePromises: Promise<string>[] = [];
  const libScriptPromises: Promise<string>[] = [];

  for (const lib of input.libs ?? []) {
    collectLibPromises(lib, libStylePromises, libScriptPromises);
  }

  const [baseCss, libStyles, libScripts] = await Promise.all([
    baseCssPromise,
    Promise.all(libStylePromises),
    Promise.all(libScriptPromises),
  ]);

  return {
    baseCss,
    libStyles: libStyles.filter((css) => css !== ""),
    libScripts: libScripts.filter((js) => js !== ""),
  };
}

function collectLibPromises(
  lib: WidgetLib,
  styles: Promise<string>[],
  scripts: Promise<string>[],
): void {
  if (lib === "chart.js") {
    scripts.push(fetchWidgetAsset("chart.js"));
  } else if (lib === "katex") {
    styles.push(fetchWidgetAsset("katex.css"));
    scripts.push(fetchWidgetAsset("katex.js"));
  } else if (lib === "d3") {
    scripts.push(fetchWidgetAsset("d3.js"));
  }
}

export async function loadWidgetHtml(fileId: string, signal?: AbortSignal): Promise<string> {
  const cache = htmlCache;
  const cached = cache.get(fileId);
  if (cached !== undefined) {
    // Refresh LRU order.
    cache.delete(fileId);
    cache.set(fileId, cached);
    return cached;
  }
  const response = await fetch(spaceEndpoints.widgetsByFileIdContent(fileId), {
    credentials: "same-origin",
    signal,
  });
  if (!response.ok) {
    throw new Error(`widget content returned ${response.status}`);
  }
  const text = await response.text();
  cache.set(fileId, text);
  if (cache.size > MAX_HTML_CACHE_ENTRIES) {
    const oldest = cache.keys().next().value;
    if (oldest !== undefined) cache.delete(oldest);
  }
  return text;
}

export async function loadStandaloneShim(): Promise<string> {
  return fetchWidgetAsset("shim.js");
}

export async function promoteWidgetToPage(messageId: string): Promise<PromoteWidgetResult> {
  const response = await fetch(spaceEndpoints.widgetsByMessageIdPromote(messageId), {
    method: "POST",
    credentials: "same-origin",
  });
  if (!response.ok) {
    throw new Error(`widget promote returned ${response.status}`);
  }
  return (await response.json()) as PromoteWidgetResult;
}

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

function escapeClosingScript(code: string): string {
  return code.replace(/<\/script/gi, "<\\/script");
}

function escapeClosingStyle(css: string): string {
  return css.replace(/<\/style/gi, "<\\/style");
}

/**
 * Builds a 100% offline standalone HTML document for client-side Export HTML.
 * Strips only an optional leading `<!doctype ...>` and prepends the trusted
 * CSP, base stylesheet, standalone shim, and bundled libraries without ever
 * searching untrusted HTML or passing code through `String.prototype.replace`.
 */
export function assembleExportHtml(
  rawHtml: string,
  input: WidgetCardInput,
  assets: LoadedWidgetAssets,
  standaloneShim: string,
): string {
  const head: string[] = [
    '<meta charset="utf-8">',
    '<meta name="viewport" content="width=device-width,initial-scale=1">',
    "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src data:; media-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'\">",
    `<title>${escapeHtml(input.title)}</title>`,
  ];
  if (assets.baseCss) {
    head.push(`<style>\n${escapeClosingStyle(assets.baseCss)}\n</style>`);
  }
  for (const css of assets.libStyles) {
    head.push(`<style>\n${escapeClosingStyle(css)}\n</style>`);
  }
  if (standaloneShim) {
    head.push(`<script>\n${escapeClosingScript(standaloneShim)}\n</script>`);
  }
  for (const js of assets.libScripts) {
    head.push(`<script>\n${escapeClosingScript(js)}\n</script>`);
  }
  const stripped = rawHtml.replace(/^\s*<!doctype\s+[^>]*>/i, "");
  return `<!doctype html>\n${head.join("\n")}\n${stripped}\n`;
}
