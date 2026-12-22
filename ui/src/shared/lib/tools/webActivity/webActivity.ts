// The client's reading of a Run's web search and page read work: the built-in
// `web_search` and `web_fetch` actions and the Models' native web activities.
// Both arrive from a Space (and a Model behind it) as partial data, so every
// helper bounds its strings, keeps only http(s) sources, and hands the caller
// one quiet row to render. A source that is not http(s) never enters the list;
// an http(s) URL the client's external link rule refuses stays visible as text
// but never becomes a link.

import type { WebActivityRecord, WebSource } from "@/shared/api";
import { clippedText, oneLine } from "@/shared/lib/chat";
import { externalLink } from "@/shared/lib/domain";

// The built-in web tool names. The Space's own constants are the authority;
// these copies name the client's rows.
export const WEB_SEARCH_TOOL = "web_search";
export const WEB_FETCH_TOOL = "web_fetch";

// The most characters one source title, URL, or excerpt shows.
export const WEB_SOURCE_TITLE_CHARS = 120;
export const WEB_SOURCE_URL_CHARS = 120;
export const WEB_SOURCE_SNIPPET_CHARS = 200;
// The most sources one view lists. The Space already bounds a record to 20.
export const WEB_SOURCE_LIMIT = 20;
// The most queries one native search row names; the Space bounds a record to 4.
export const WEB_QUERY_LIMIT = 4;
export const WEB_QUERY_CHARS = 80;

// The most characters a tool's result JSON may be before it is ignored.
const MAX_RESULT_JSON_CHARS = 2_000_000;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

// The parsed URL when the value is an http(s) URL without embedded
// credentials; null for every other scheme, a malformed value, or a URL that
// carries another account's credentials.
function httpUrl(raw: unknown): URL | null {
  if (typeof raw !== "string") return null;
  const value = raw.trim();
  if (value === "" || value.length > 4_096) return null;
  let parsed: URL;
  try {
    parsed = new URL(value);
  } catch {
    return null;
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
  if (parsed.username !== "" || parsed.password !== "") return null;
  if (parsed.hostname === "") return null;
  return parsed;
}

/** Whether a tool name belongs to the built-in web tools. */
export function isWebTool(tool: string, server?: string | null): boolean {
  return (
    (server === null || server === undefined) &&
    (tool === WEB_SEARCH_TOOL || tool === WEB_FETCH_TOOL)
  );
}

/**
 * The href a source or page row may open: only an http(s) URL that passes the
 * client's external link rule. A plain http page outside loopback stays text.
 */
export function webSourceHref(url: unknown): string | null {
  if (httpUrl(url) === null) return null;
  return externalLink(url);
}

function sourceTitle(rawTitle: unknown, url: string): string {
  const title =
    typeof rawTitle === "string"
      ? clippedText(oneLine(rawTitle.trim()), WEB_SOURCE_TITLE_CHARS)
      : "";
  return title !== "" ? title : clippedText(oneLine(url), WEB_SOURCE_TITLE_CHARS);
}

function safeSnippet(value: unknown): string | undefined {
  if (typeof value !== "string") return undefined;
  const snippet = clippedText(oneLine(value.trim()), WEB_SOURCE_SNIPPET_CHARS);
  return snippet === "" ? undefined : snippet;
}

/** One source a web activity or search result may show, or null for a non-http(s) URL. */
export function safeWebSource(value: unknown): WebSource | null {
  if (!isRecord(value)) return null;
  const url = httpUrl(value.url);
  if (url === null) return null;
  const rawUrl = typeof value.url === "string" ? value.url.trim() : url.href;
  const snippet = safeSnippet(value.snippet);
  return {
    title: sourceTitle(value.title, rawUrl),
    url: rawUrl,
    ...(snippet === undefined ? {} : { snippet }),
  };
}

/** Bounds and filters a list of sources from any untrusted record. */
export function webSourcesOf(value: unknown): WebSource[] {
  if (!Array.isArray(value)) return [];
  const sources: WebSource[] = [];
  for (const entry of value.slice(0, WEB_SOURCE_LIMIT)) {
    const source = safeWebSource(entry);
    if (source !== null) sources.push(source);
  }
  return sources;
}

// The page title or URL a `web_fetch` result names, when its JSON parses.
function fetchTargetOf(parsed: unknown): { title: string; url: string } | null {
  if (!isRecord(parsed)) return null;
  const url = httpUrl(parsed.url);
  if (url === null) return null;
  const rawUrl = typeof parsed.url === "string" ? parsed.url.trim() : url.href;
  return { title: sourceTitle(parsed.title, rawUrl), url: rawUrl };
}

/**
 * The sources a finished `web_search` tool returned: its JSON output carries
 * `{ results: [{ title, url, snippet, summary }], note }`. Anything that is
 * not parseable JSON or not an http(s) source yields an empty list, so a row
 * simply keeps its query and status.
 */
export function webSearchSourcesFromOutput(output: string | null | undefined): WebSource[] {
  if (typeof output !== "string") return [];
  if (output.length === 0 || output.length > MAX_RESULT_JSON_CHARS) return [];
  let parsed: unknown;
  try {
    parsed = JSON.parse(output);
  } catch {
    return [];
  }
  if (!isRecord(parsed)) return [];
  return webSourcesOf(parsed.results);
}

/**
 * The page a finished `web_fetch` tool read, from its JSON output
 * `{ title, url, offset, total_chars, next_offset, content }`.
 */
export function webFetchPageFromOutput(
  output: string | null | undefined,
): { title: string; url: string } | null {
  if (typeof output !== "string") return null;
  if (output.length === 0 || output.length > MAX_RESULT_JSON_CHARS) return null;
  try {
    return fetchTargetOf(JSON.parse(output));
  } catch {
    return null;
  }
}

/**
 * The sources a finished built-in web tool left behind: a search's result
 * list or the page a fetch read. An empty list means there is nothing to show,
 * so the row keeps only its query or URL and status.
 */
export function webActionSources(
  tool: string,
  server: string | null | undefined,
  output: string | null | undefined,
): WebSource[] {
  if (!isWebTool(tool, server)) return [];
  if (tool === WEB_SEARCH_TOOL) return webSearchSourcesFromOutput(output);
  const page = webFetchPageFromOutput(output);
  return page === null ? [] : [{ title: page.title, url: page.url }];
}

function queriesOf(value: unknown): string[] {
  if (!Array.isArray(value)) return [];
  const queries: string[] = [];
  for (const entry of value.slice(0, WEB_QUERY_LIMIT)) {
    if (typeof entry !== "string") continue;
    const query = clippedText(oneLine(entry.trim()), WEB_QUERY_CHARS);
    if (query !== "") queries.push(query);
  }
  return queries;
}

/**
 * The recorded native web activities a reply, step, or run view carries,
 * bounded and filtered for display. An unknown value, an older record, or a
 * malformed entry simply contributes nothing.
 */
export function webActivitiesOf(value: unknown): WebActivityRecord[] {
  if (!Array.isArray(value)) return [];
  const activities: WebActivityRecord[] = [];
  for (const entry of value.slice(0, WEB_SOURCE_LIMIT)) {
    if (!isRecord(entry)) continue;
    const kind = entry.kind === "fetch" ? "fetch" : entry.kind === "search" ? "search" : null;
    if (kind === null) continue;
    const queries = queriesOf(entry.queries);
    const rawUrl = httpUrl(entry.url) === null ? null : (entry.url as string).trim();
    const sources = webSourcesOf(entry.sources);
    if (kind === "fetch" && rawUrl === null && sources.length === 0) continue;
    activities.push({
      kind,
      ...(queries.length === 0 ? {} : { queries }),
      ...(rawUrl === null ? {} : { url: rawUrl }),
      ...(sources.length === 0 ? {} : { sources }),
    });
  }
  return activities;
}

/**
 * The short label detail a native activity shows after its tool name: the
 * search queries or the page URL, bounded to one line.
 */
export function webActivityTarget(activity: WebActivityRecord): string | null {
  if (activity.kind === "fetch") {
    const url = activity.url?.trim() ?? "";
    return url === "" ? null : clippedText(oneLine(url), WEB_SOURCE_URL_CHARS);
  }
  const queries = activity.queries ?? [];
  if (queries.length === 0) return null;
  return clippedText(oneLine(queries.join(" · ")), WEB_QUERY_CHARS * 2);
}
